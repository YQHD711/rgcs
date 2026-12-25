//! analytic_tune — 解析调参（AnalyticTune）：SysID 频率响应估计、闭环预测与增益/滤波候选比较。
//!
//! ## 来源与许可
//!
//! - 参考上游：ArduPilot WebTools（GPL-3.0-only），commit 6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49，
//!   文件 AnalyticTune/AnalyticTune.js（92311 bytes）与 AnalyticTune/index.html。RGCS 为 GPL-3.0-or-later。
//! - 本文件是 Rust 重写：只移植算法（FFT 频率响应 H1 估计、PID/低通/陷波/谐波陷波传递函数、闭环预测、
//!   指标计算），不复制其页面/JS/资源；WebTools 仅用于生成验收黄金（不进分发）。
//! - 修改说明（相对上游）：
//!   1) 上游 calculate_predicted_TF 在分配长度为 L 的数组后循环 k<=L（越界 1 点），使 att_ctrl_ff、sys_stab
//!      末尾多出 NaN；上游 evaluate_transfer_functions 用 array_from_range 的浮点 floor 计算频点数，在
//!      sample_rate≈400.10005、window=2048/256 时会少 1 个频点（1023/127），导致预测曲线相对实测错位并
//!      在尾部产生 NaN。RGCS 一律使用正确长度 L = window_size/2（第 i 个频点 = (i+1)*sample_rate/window），
//!      所有预测数组与实测数组逐点对齐。黄金测试比较上游有效前缀，并断言上游尾部异常为 null。
//!   2) 上游用全局变量 / DOM 读取参数和数组；这里全部显式传参。缺失参数取上游页面表单默认值（见
//!      defaults_map），日志 PARM 覆盖默认值，用户 params 再覆盖日志值。
//!   3) 上游在多条消息长度不一致时 run_fft / array_sub 会读越界（undefined → NaN）；这里按最短序列
//!      截断并写 warnings（正常同速率日志长度一致，不触发）。
//!   4) 上游保存参数 .param 未移植；本实现输出 params.effective（全部生效表单值）与 params.changed。
//!   5) 上游的 HNTCH mode 4（ESC 遥测动态 RPM）在 get_filters 中没有分支，按配置的固定 FREQ 计算；
//!      本实现保持同样行为（文档化，不增加动态 RPM 估计）。
//!   6) 上游页面只展示曲线；本实现额外输出启发式指标（带宽/峰值/裕度/相干性/拟合误差）、候选比较和
//!      advisory 建议。这些不是 WebTools 输出，需实飞复核。
//!
//! ## 算法要点（与上游同口径）
//!
//! - 数据（Copter/VTOL）：PilotInput=SIDD.Targ，ActInput=RATE.ROut/POut/YOut，RateTgt=RATE.RDes/PDes/YDes，
//!   Rate=RATE.R/P/Y，AttTgt/Att=ANG（无 ANG 时 ATT）的 DesRoll/Roll 等，GyroRaw=SIDD.Gx/Gy/Gz；
//!   除 ActInput 外都 ×0.01745（上游常数，非 π/180）。固定翼：SIDP + SIDD（字段映射见 load_series）。
//! - 采样率：从 RATE（固定翼 SIDD）时间戳按 样本数/(末-首) 计算，保留上游切片不含末端点造成的
//!   400.10005 Hz 这类 quirk。
//! - 频响：Hanning 窗、50% 重叠、每窗 FFT 后对 |Xin|²、|Xout|²、conj(Xin)*Xout 做跨窗平均；
//!   H = Sxy/Sxx，相干性 coh = |Sxy|²/(Sxx*Syy)。丢掉 DC bin，频率 = k*fs/W（k=1..W/2）。
//!   六组实测：bare_ac=ActInput->GyroRaw（use_attitude 时 ActInput->Att，再乘 s=kD*fs*(1-z^-1)），
//!   rate_ctrl=RateTgt->GyroRaw（或 Att*s），att_ctrl=AttTgt->Att，pilot_ctrl=PilotInput->Att
//!   （Yaw 为 PilotInput->Rate），drb=PilotInput->(Att-PilotInput)，sys_bl=ActInput->(Targ-ActInput)。
//! - 预测（calculate_predicted_TF）：在 sample_rate 下按 PID_rate=SCHED_LOOP_RATE 构造
//!   Rate PID（E/D 一阶低通）、NEF 误差陷波、FF/D_FF、FLTT 与 NTF 目标滤波、INS 谐波陷波×2 + 双二阶
//!   陀螺低通（GyroSampleRate）；闭环 = FLTT*(PID+FF)*H_acft / (1 + INS*PID*H_acft)；
//!   姿态环 = Ang_P=angleP/s（FW 为 1/TCONST）的 (AngP+1)*Ret_rate/(1+AngP*Ret_rate)（带/不带前馈），
//!   输入整形 = 输入 TC 低通 × 姿态闭环，扰动抑制 = -1/(1+AngP*Ret_rate)，稳定性/系统回差见 predict。
//!
//! ## 输入参数（params，均可省略）
//!
//! - axis: "Roll" | "Pitch" | "Yaw"（大小写不敏感）。缺省取 sid_run 对应 SIDS.Ax 映射（1/4/7/10/20/23→Roll，
//!   2/5/8/11/21/24→Pitch，3/6/9/12/22/25→Yaw）；无 SIDS 时 Roll。
//! - sid_run: 0 起的 SysID 运行序号（SIDD 间隔 >0.5 s 分段；SIDS.TR 用于截断到 tstart+TR+1 s）。默认 0。
//! - time_start_s / time_end_s: 分析时间窗（秒，日志时间轴）；缺省取该 run 的起止（与上游页面一致）。
//! - window_size: FFT 窗口点数，2 的幂，64..=16384，默认 1024；50% 重叠。
//! - use_attitude: bool，默认 false；true 时用 Att 提高相干性并对 H_acft/H_rate 乘微分 s（上游同款）。
//! - use_ang: bool 可选；默认有 ANG 字段用 ANG，否则 ATT。
//! - params: 对象，覆盖日志 PARM / 表单值（键为上游参数名，如 ATC_RAT_RLL_P、INS_HNTCH_ENABLE、
//!   FILT1_NOTCH_FREQ、GyroSampleRate、SCHED_LOOP_RATE、Throttle、RPM1、ESC_RPM、NUM_MOTORS 等；
//!   未知键返回 BadParams）。数值必须是有限数字。
//! - candidates: 可选数组 [{name?, params:{...}}]（最多 6 个）；每个候选在 baseline（已套用 params）上
//!   再覆盖并重算预测。省略时自动生成 4 个候选项：P-20%、P+20%、D-20%、D+25%（当前轴 Rate P/D）。
//! - auto_candidates: bool，默认 true；false 时省略 candidates 只返回 baseline。
//!
//! ## 输出 data schema（schema=1, kind="analytic_tune"）
//!
//! - vehicle: "ArduCopter" | "ArduPlane_VTOL" | "ArduPlane_FW"；axis: "Roll"|"Pitch"|"Yaw"；sid_axis；sid_run。
//! - time_window: {start_s, end_s, samples, rate_samples, duration_s}；fft: {window_size, overlap,
//!   window_spacing, num_windows, sample_rate_hz, freq_step_hz, num_bins, max_points, thinned}。
//! - freq_hz: [Hz]，长度 num_bins（W/2）；大于 2000 点时与其他曲线用同一索引抽稀（保留首尾）。
//! - measured: {bare_ac, rate_ctrl, att_ctrl, pilot_ctrl, drb, sys_bl}，每个 {mag_db, phase_deg}。
//!   mag_db = 10*log10(re²+im²)（=20log10|H|）；phase_deg = atan2(im,re)°，[-180,180] 卷绕。非有限值→null。
//! - coherence: 同名六组 [0..1]（或 null）。
//! - predicted: {rate_ctrl, att_ctrl_ff, att_ctrl_nff, pilot_ctrl, drb, att_stab, rate_stab, sys_stab}，
//!   每个 {mag_db, phase_deg}，与 freq_hz 同长对齐（已修正上游尾点 bug）。
//! - open_loop: {rate_ctrl, att_ctrl} 开环 L=INS*PID*H_acft 与 L=AngP*Ret_rate 的 Bode（诊断/裕度用）。
//! - metrics: metric_band_hz=[0.5,30]；rate_loop/att_loop 各有 open_loop 与 closed_loop：
//!   open_loop={crossover_hz, phase_margin_deg, phase_crossover_hz, gain_margin_db, low_freq_gain_db}；
//!   closed_loop={low_freq_gain_db, bandwidth_hz, peak_gain_db, peak_freq_hz}；
//!   disturbance_rejection={low_freq_gain_db, peak_gain_db, peak_freq_hz}；
//!   coherence={band_hz:[0.5,20], threshold:0.5, bare_ac:{mean,low_bins,bins}, rate_ctrl:{...}, att_ctrl:{...}}；
//!   fit={band_hz:[0.5,20], min_coherence:0.5, rate_ctrl:{rms_error_db,bins}, att_ctrl:{...}}。
//!   带宽 = 闭环幅值相对频带内最低频值下降 3 dB 的首个频率（log-f 线性插值）；PM/GM 只在 0.5–30 Hz 内找
//!   向下穿越 0 dB / -180°；GM=-|L|dB；无穿越→null。fit 为实测 vs 预测 RMS dB 差（仅 0.5–20 Hz 且
//!   相干性≥0.5 的 bin）。这些指标是 RGCS 扩展，不是 WebTools 原始输出。
//! - params: {overrides, effective:{全部生效参数名→值}, changed:[{name,from,to}], resolved:{pid_rate_hz,
//!   gyro_sample_rate_hz, aspeed, eas2tas}}。
//! - candidates: [{name, overrides, changed:[{name,from,to}], metrics:{rate_loop, att_loop,
//!   disturbance_rejection}, predicted:{rate_ctrl, att_ctrl_ff, drb}}]（baseline 永远第一个）。
//! - recommendation: {candidate, reason, advisory:true}（RGCS 启发式，不是 WebTools 输出）。
//! - warnings: [中文提示]（缺数据/参数默认值/长度截断/低相干/裕度为负/非有限值等）。
//!
//! ## 明确未实现 / 已知差异
//!
//! - 不输出 .param 导出（上游 Save Parameters）；可用 params.effective 重建。
//! - 不移植 Plotly 绘图、时间历程图（FlightData）；由前端直接用曲线/数据绘制。
//! - 无真实 SysID 飞行日志可对标：data/logs 的 6 个真实 .bin 均无 SIDD/SIDP 记录（只有 FMT 定义；例如
//!   apm-copter.bin 的 SIDD 消息计数为 0）。黄金用「合成的合法 DataFlash 日志」在真实 WebTools 页面
//!   （Edge headless+CDP）上跑出：Copter 4 case 见 tests/fixtures/analytic_tune/golden.json +
//!   synthetic_sysid.bin；固定翼 FW 1 case 见 golden_fw.json + synthetic_sysid_fw.bin（SIDP FMT 为
//!   合成定义，字段名严格按上游 load_fw_time_history_data 读取）。生成/参考脚本见
//!   tests/fixtures/analytic_tune/reference/。真实日志仅用于验证缺 SIDD 时的清晰报错。
//!
//! ## 黄金参考与测试
//!
//! crates/logtools/tests/analytic_tune_golden.rs 共 10 个测试；5 个真实 WebTools 黄金 case：
//! mag_db 最大差 1.06e-3 dB（pitch window=2048 的 FFT 舍入），phase 最大差 1.06e-3°，指标最大差 4.9e-7；
//! 另有 SID run 默认轴/时间、真实日志缺 SIDD 报错、非法参数、取消、显式/自动候选、参数覆盖推导、
//! 确定性/有界性与启发式建议测试。指标带 0.5–30 Hz（带宽/峰值/裕度）与 0.5–20 Hz（相干性/fit）。
//! - 上游 set_sid_axis 只支持 Roll/Pitch/Yaw；其它 SID 轴（13..19 等）在未显式指定 axis 时返回 BadParams。
//! - 取消：FFT 窗口循环与候选循环里调用 ctl.checkpoint()。

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::{Ctl, ToolError};

const PI: f64 = std::f64::consts::PI;
const U2R: f64 = 0.01745;
const MAX_POINTS: usize = 2000;
const DEFAULT_WINDOW: usize = 1024;
const METRIC_LO: f64 = 0.5;
const METRIC_HI: f64 = 30.0;
const COH_LO: f64 = 0.5;
const COH_HI: f64 = 20.0;

fn bad(msg: impl Into<String>) -> ToolError {
    ToolError::BadParams(msg.into())
}

// ---------------------------------------------------------------------------------------------
// complex numbers & vectors
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
struct Cf {
    re: f64,
    im: f64,
}

impl Cf {
    fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }
    fn one() -> Self {
        Self { re: 1.0, im: 0.0 }
    }
    fn add(self, o: Self) -> Self {
        Self::new(self.re + o.re, self.im + o.im)
    }
    fn sub(self, o: Self) -> Self {
        Self::new(self.re - o.re, self.im - o.im)
    }
    fn mul(self, o: Self) -> Self {
        Self::new(
            self.re * o.re - self.im * o.im,
            self.re * o.im + self.im * o.re,
        )
    }
    fn div(self, o: Self) -> Self {
        let den = 1.0 / (o.re * o.re + o.im * o.im);
        Cf::new(
            (self.re * o.re + self.im * o.im) * den,
            (self.im * o.re - self.re * o.im) * den,
        )
    }
    fn conj(self) -> Self {
        Self::new(self.re, -self.im)
    }
}

fn vmul(a: &[Cf], b: &[Cf]) -> Vec<Cf> {
    let n = a.len().min(b.len());
    (0..n).map(|i| a[i].mul(b[i])).collect()
}
fn vadd(a: &[Cf], b: &[Cf]) -> Vec<Cf> {
    let n = a.len().min(b.len());
    (0..n).map(|i| a[i].add(b[i])).collect()
}
fn vdiv(a: &[Cf], b: &[Cf]) -> Vec<Cf> {
    let n = a.len().min(b.len());
    (0..n).map(|i| a[i].div(b[i])).collect()
}
fn vadd_scalar(a: &[Cf], s: f64) -> Vec<Cf> {
    a.iter().map(|c| c.add(Cf::new(s, 0.0))).collect()
}

// ---------------------------------------------------------------------------------------------
// filters (ported from AnalyticTune.js)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct BiquadCoef {
    b0: f64,
    b1: f64,
    b2: f64,
    a0: f64,
    a1: f64,
    a2: f64,
}

#[derive(Clone, Debug)]
enum Filter {
    Identity,
    Lpf1P {
        fs: f64,
        alpha: f64,
    },
    Pid {
        fs: f64,
        kp: f64,
        ki: f64,
        kd: f64,
        fe: Option<f64>,
        fd: Option<f64>,
    },
    AngP {
        fs: f64,
        kp: f64,
    },
    FeedForward {
        fs: f64,
        kff: f64,
        kff_d: f64,
    },
    Biquad {
        fs: f64,
        c: BiquadCoef,
    },
    HarmonicNotch {
        fs: f64,
        notches: Vec<BiquadCoef>,
    },
}

fn lpf_alpha(fs: f64, cutoff: f64) -> Option<f64> {
    if cutoff <= 0.0 || !fs.is_finite() || fs <= 0.0 {
        return None;
    }
    let rc = 1.0 / (2.0 * PI * cutoff);
    let dt = 1.0 / fs;
    Some(dt / (dt + rc))
}

fn lpf1p(fs: f64, cutoff: f64) -> Filter {
    match lpf_alpha(fs, cutoff) {
        Some(alpha) => Filter::Lpf1P { fs, alpha },
        None => Filter::Identity,
    }
}

fn pid_filter(fs: f64, kp: f64, ki: f64, kd: f64, flte: f64, fltd: f64) -> Filter {
    Filter::Pid {
        fs,
        kp,
        ki,
        kd,
        fe: lpf_alpha(fs, flte),
        fd: lpf_alpha(fs, fltd),
    }
}

fn ang_p_filter(fs: f64, kp: f64) -> Filter {
    Filter::AngP { fs, kp }
}

fn ff_filter(fs: f64, kff: f64, kff_d: f64) -> Filter {
    Filter::FeedForward { fs, kff, kff_d }
}

fn biquad_filter(fs: f64, cutoff: f64) -> Filter {
    if cutoff <= 0.0 {
        return Filter::Identity;
    }
    let fr = fs / cutoff;
    let ohm = (PI / fr).tan();
    let c = 1.0 + 2.0 * (PI / 4.0).cos() * ohm + ohm * ohm;
    let b0 = ohm * ohm / c;
    let b1 = 2.0 * b0;
    let b2 = b0;
    let a1 = 2.0 * (ohm * ohm - 1.0) / c;
    let a2 = (1.0 - 2.0 * (PI / 4.0).cos() * ohm + ohm * ohm) / c;
    Filter::Biquad {
        fs,
        c: BiquadCoef {
            b0,
            b1,
            b2,
            a0: 1.0,
            a1,
            a2,
        },
    }
}

/// NotchFilterusingQ (center frequency / Q / attenuation dB).
fn notch_q(fs: f64, center: f64, q: f64, att_db: f64) -> Option<BiquadCoef> {
    if !(center > 0.0 && center < 0.5 * fs && q > 0.0) {
        return None;
    }
    let a = 10.0f64.powf(-att_db / 40.0);
    let omega = 2.0 * PI * center / fs;
    let alpha = omega.sin() / (2.0 * q);
    let b0 = 1.0 + alpha * (a * a);
    let b1 = -2.0 * omega.cos();
    let b2 = 1.0 - alpha * (a * a);
    let a0 = 1.0 + alpha;
    Some(BiquadCoef {
        b0,
        b1,
        b2,
        a0,
        a1: b1,
        a2: 1.0 - alpha,
    })
}

/// NotchFilter (center frequency / bandwidth Hz / attenuation dB).
fn notch_bw(fs: f64, center: f64, bw: f64, att_db: f64) -> Option<BiquadCoef> {
    if !(center > 0.5 * bw && center < 0.5 * fs) {
        return None;
    }
    let a = 10.0f64.powf(-att_db / 40.0);
    let octaves = (center / (center - bw / 2.0)).log2() * 2.0;
    let q = (2.0f64.powf(octaves)).sqrt() / (2.0f64.powf(octaves) - 1.0);
    if !(center > 0.0 && center < 0.5 * fs && q > 0.0) {
        return None;
    }
    let omega = 2.0 * PI * center / fs;
    let alpha = omega.sin() / (2.0 * q);
    let b0 = 1.0 + alpha * (a * a);
    let b1 = -2.0 * omega.cos();
    let b2 = 1.0 - alpha * (a * a);
    let a0 = 1.0 + alpha;
    Some(BiquadCoef {
        b0,
        b1,
        b2,
        a0,
        a1: b1,
        a2: 1.0 - alpha,
    })
}

fn form_get(form: &BTreeMap<String, f64>, name: &str) -> f64 {
    form.get(name).copied().unwrap_or(0.0)
}

/// Port of HarmonicNotchFilter (AnalyticTune.js). mode 4 (ESC telemetry dynamic RPM) is not handled
/// upstream either: it falls through and uses the configured fixed frequency.
#[allow(clippy::too_many_arguments)]
fn harmonic_notch(
    fs: f64,
    enable: f64,
    mode: f64,
    freq_in: f64,
    bw: f64,
    att: f64,
    ref_val: f64,
    fm_rat: f64,
    hmncs: f64,
    opts: f64,
    form: &BTreeMap<String, f64>,
) -> Filter {
    if enable <= 0.0 {
        return Filter::HarmonicNotch {
            fs,
            notches: Vec::new(),
        };
    }
    let opts_i = opts as i64;
    let hm = hmncs as i64;
    let mut composite: i64 = 1;
    if opts_i & 1 != 0 {
        composite = 2;
    } else if opts_i & 16 != 0 {
        composite = 3;
    }
    let mut chained: f64 = 1.0;
    let mut freq = freq_in;
    let mode_i = mode as i64;
    match mode_i {
        1 => {
            let throttle = form_get(form, "Throttle").max(0.0);
            let ratio = throttle / ref_val;
            let ratio = if ratio < 0.0 { 0.0 } else { ratio.sqrt() };
            freq *= fm_rat.max(ratio);
        }
        2 => {
            let rpm = form_get(form, "RPM1");
            freq = (rpm / 60.0).max(freq) * ref_val;
        }
        5 => {
            let rpm = form_get(form, "RPM2");
            freq = (rpm / 60.0).max(freq) * ref_val;
        }
        3 => {
            if opts_i & 2 != 0 {
                chained = form_get(form, "NUM_MOTORS");
            }
            let rpm = form_get(form, "ESC_RPM");
            freq = (rpm / 60.0).max(freq) * ref_val;
        }
        _ => {}
    }
    let mut notches: Vec<BiquadCoef> = Vec::new();
    let nyquist_limit = fs * 0.48;
    for n in 0..8 {
        if hm & (1i64 << n) == 0 {
            continue;
        }
        let fmul = (n + 1) as f64;
        let mut notch_center = freq * fmul;
        let bandwidth_hz = bw * fmul;
        let mut c = 0usize;
        while (c as f64) < chained && c < 64 {
            let bandwidth_limit = bandwidth_hz * 0.52;
            let notch_spread = bandwidth_hz / (32.0 * notch_center);
            notch_center = notch_center.max(bandwidth_limit).min(nyquist_limit);
            let bw_part = bandwidth_hz / (composite as f64);
            if composite != 2 && notch_center < nyquist_limit {
                if let Some(coef) = notch_bw(fs, notch_center, bw_part, att) {
                    notches.push(coef);
                }
            }
            if composite > 1 {
                let c1 = notch_center * (1.0 - notch_spread);
                if c1 < nyquist_limit {
                    if let Some(coef) = notch_bw(fs, c1, bw_part, att) {
                        notches.push(coef);
                    }
                }
                let c2 = notch_center * (1.0 + notch_spread);
                if c2 < nyquist_limit {
                    if let Some(coef) = notch_bw(fs, c2, bw_part, att) {
                        notches.push(coef);
                    }
                }
            }
            c += 1;
        }
    }
    Filter::HarmonicNotch { fs, notches }
}

#[allow(clippy::needless_range_loop)]
fn biquad_h(c: &BiquadCoef, z1: &[Cf], z2: &[Cf]) -> Vec<Cf> {
    let n = z1.len().min(z2.len());
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let z1i = z1[i];
        let z2i = z2[i];
        let num = Cf::new(c.b0, 0.0)
            .add(z1i.mul(Cf::new(c.b1, 0.0)))
            .add(z2i.mul(Cf::new(c.b2, 0.0)));
        let den = Cf::new(c.a0, 0.0)
            .add(z1i.mul(Cf::new(c.a1, 0.0)))
            .add(z2i.mul(Cf::new(c.a2, 0.0)));
        out.push(num.div(den));
    }
    out
}

impl Filter {
    fn fs(&self) -> f64 {
        match self {
            Filter::Identity => 0.0,
            Filter::Lpf1P { fs, .. } => *fs,
            Filter::Pid { fs, .. } => *fs,
            Filter::AngP { fs, .. } => *fs,
            Filter::FeedForward { fs, .. } => *fs,
            Filter::Biquad { fs, .. } => *fs,
            Filter::HarmonicNotch { fs, .. } => *fs,
        }
    }

    #[allow(clippy::needless_range_loop)]
    fn transfer(&self, z: &[Cf], z1: &[Cf], z2: &[Cf]) -> Vec<Cf> {
        let n = z.len().min(z1.len()).min(z2.len());
        match self {
            Filter::Identity => vec![Cf::one(); n],
            Filter::Lpf1P { alpha, .. } => {
                let a = *alpha;
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    let den = Cf::one().add(z1[i].mul(Cf::new(a - 1.0, 0.0)));
                    out.push(Cf::new(a, 0.0).div(den));
                }
                out
            }
            Filter::Pid {
                fs,
                kp,
                ki,
                kd,
                fe,
                fd,
            } => {
                let mut out = Vec::with_capacity(n);
                let ki_s = ki / fs;
                let kd_s = kd * fs;
                for i in 0..n {
                    let lp = |a: f64| -> Cf {
                        let den = Cf::one().add(z1[i].mul(Cf::new(a - 1.0, 0.0)));
                        Cf::new(a, 0.0).div(den)
                    };
                    let e_trans = match fe {
                        Some(a) => lp(*a),
                        None => Cf::one(),
                    };
                    let df = match fd {
                        Some(a) => lp(*a),
                        None => Cf::one(),
                    };
                    let d_trans = e_trans.mul(df);
                    let z_less_one = Cf::new(z[i].re - 1.0, z[i].im);
                    let i_comp = z[i].div(z_less_one).mul(e_trans);
                    let one_less_z1 = Cf::one().sub(z1[i]);
                    let d_comp = one_less_z1.mul(d_trans);
                    let p = e_trans.mul(Cf::new(*kp, 0.0));
                    let it = i_comp.mul(Cf::new(ki_s, 0.0));
                    let dt = d_comp.mul(Cf::new(kd_s, 0.0));
                    out.push(p.add(it).add(dt));
                }
                out
            }
            Filter::AngP { fs, kp } => {
                let ki_s = kp / fs;
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    let z_less_one = Cf::new(z[i].re - 1.0, z[i].im);
                    out.push(z[i].div(z_less_one).mul(Cf::new(ki_s, 0.0)));
                }
                out
            }
            Filter::FeedForward { fs, kff, kff_d } => {
                let kd_s = kff_d * fs;
                let mut out = Vec::with_capacity(n);
                for i in 0..n {
                    let one_less_z1 = Cf::one().sub(z1[i]);
                    out.push(one_less_z1.mul(Cf::new(kd_s, 0.0)).add(Cf::new(*kff, 0.0)));
                }
                out
            }
            Filter::Biquad { c, .. } => biquad_h(c, z1, z2),
            Filter::HarmonicNotch { notches, .. } => {
                let mut out = vec![Cf::one(); n];
                for c in notches {
                    let h = biquad_h(c, z1, z2);
                    for i in 0..n {
                        out[i] = out[i].mul(h[i]);
                    }
                }
                out
            }
        }
    }
}

fn eval_filters(filters: &[Filter], freq: &[f64]) -> Vec<Cf> {
    if filters.is_empty() || freq.is_empty() {
        return Vec::new();
    }
    let fs = filters
        .iter()
        .map(|f| f.fs())
        .find(|&x| x.is_finite() && x > 0.0)
        .unwrap_or(0.0);
    if fs == 0.0 {
        // group of identity filters only (e.g. FW input TC disabled => cutoff 0)
        return vec![Cf::one(); freq.len()];
    }
    let mut z = Vec::with_capacity(freq.len());
    let mut z1 = Vec::with_capacity(freq.len());
    let mut z2 = Vec::with_capacity(freq.len());
    let scale = 2.0 * PI / fs;
    for &f in freq {
        let ang = f * scale;
        let zz = Cf::new(ang.cos(), ang.sin());
        let zz1 = zz.conj();
        let zz2 = zz1.mul(zz1);
        z.push(zz);
        z1.push(zz1);
        z2.push(zz2);
    }
    let mut total = vec![Cf::one(); freq.len()];
    for flt in filters {
        let h = flt.transfer(&z, &z1, &z2);
        for i in 0..total.len().min(h.len()) {
            total[i] = total[i].mul(h[i]);
        }
    }
    total
}

// ---------------------------------------------------------------------------------------------
// vehicle / axis / parameter defaults
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Vehicle {
    Copter,
    PlaneVtol,
    PlaneFw,
}
impl Vehicle {
    fn as_str(self) -> &'static str {
        match self {
            Vehicle::Copter => "ArduCopter",
            Vehicle::PlaneVtol => "ArduPlane_VTOL",
            Vehicle::PlaneFw => "ArduPlane_FW",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Roll,
    Pitch,
    Yaw,
}
impl Axis {
    fn as_str(self) -> &'static str {
        match self {
            Axis::Roll => "Roll",
            Axis::Pitch => "Pitch",
            Axis::Yaw => "Yaw",
        }
    }
    fn parse(s: &str) -> Option<Axis> {
        match s.trim().to_ascii_lowercase().as_str() {
            "roll" | "rll" | "r" => Some(Axis::Roll),
            "pitch" | "pit" | "p" => Some(Axis::Pitch),
            "yaw" | "y" => Some(Axis::Yaw),
            _ => None,
        }
    }
    fn from_sid_axis(a: f64) -> Option<Axis> {
        if a.fract() != 0.0 {
            return None;
        }
        match a as i64 {
            1 | 4 | 7 | 10 | 20 | 23 => Some(Axis::Roll),
            2 | 5 | 8 | 11 | 21 | 24 => Some(Axis::Pitch),
            3 | 6 | 9 | 12 | 22 | 25 => Some(Axis::Yaw),
            _ => None,
        }
    }
}

/// Same mapping as get_axis_prefix() in AnalyticTune.js.
fn axis_prefix(a: Axis, v: Vehicle) -> &'static str {
    match a {
        Axis::Roll => "RLL",
        Axis::Pitch => {
            if v == Vehicle::PlaneFw {
                "PTCH"
            } else {
                "PIT"
            }
        }
        Axis::Yaw => "YAW",
    }
}

fn rate_prefix(a: Axis, v: Vehicle) -> String {
    let ax = axis_prefix(a, v);
    match v {
        Vehicle::Copter => format!("ATC_RAT_{ax}_"),
        Vehicle::PlaneVtol => format!("Q_A_RAT_{ax}_"),
        Vehicle::PlaneFw => format!("{ax}_RATE_"),
    }
}
fn angle_prefix(a: Axis, v: Vehicle) -> String {
    let ax = axis_prefix(a, v);
    match v {
        Vehicle::Copter => format!("ATC_ANG_{ax}_"),
        Vehicle::PlaneVtol => format!("Q_A_ANG_{ax}_"),
        Vehicle::PlaneFw => format!("{ax}2SRV_"),
    }
}
fn atc_prefix(v: Vehicle) -> &'static str {
    match v {
        Vehicle::Copter => "ATC_",
        Vehicle::PlaneVtol => "Q_A_",
        Vehicle::PlaneFw => "",
    }
}
fn plt_prefix(v: Vehicle) -> &'static str {
    match v {
        Vehicle::Copter => "PILOT_",
        Vehicle::PlaneVtol => "Q_PLT_",
        Vehicle::PlaneFw => "",
    }
}

const RATE_SUFFIXES: [&str; 10] = [
    "P", "I", "D", "FF", "D_FF", "FLTT", "FLTE", "FLTD", "NTF", "NEF",
];

fn rate_default(suffix: &str) -> f64 {
    match suffix {
        "P" | "I" => 0.288,
        "D" => 0.0117,
        "FF" | "D_FF" => 0.0,
        "FLTT" => 1.77,
        "FLTE" => 0.0,
        "FLTD" => 20.0,
        _ => 0.0,
    }
}

fn defaults_map() -> BTreeMap<String, f64> {
    let mut m: BTreeMap<String, f64> = BTreeMap::new();
    {
        let mut put = |k: String, v: f64| {
            m.insert(k, v);
        };
        let rate_prefixes = [
            "ATC_RAT_RLL_",
            "ATC_RAT_PIT_",
            "ATC_RAT_YAW_",
            "Q_A_RAT_RLL_",
            "Q_A_RAT_PIT_",
            "Q_A_RAT_YAW_",
            "RLL_RATE_",
            "PTCH_RATE_",
            "YAW_RATE_",
        ];
        for p in rate_prefixes {
            for s in RATE_SUFFIXES {
                put(format!("{p}{s}"), rate_default(s));
            }
        }
        for k in [
            "ATC_ANG_RLL_P",
            "ATC_ANG_PIT_P",
            "ATC_ANG_YAW_P",
            "Q_A_ANG_RLL_P",
            "Q_A_ANG_PIT_P",
            "Q_A_ANG_YAW_P",
        ] {
            put(k.to_string(), 4.5);
        }
        put("RLL2SRV_TCONST".to_string(), 0.25);
        put("PTCH2SRV_TCONST".to_string(), 0.5);
        put("YAW2SRV_TCONST".to_string(), 0.5);
        for (k, v) in [
            ("ATC_INPUT_TC", 0.15),
            ("PILOT_Y_RATE_TC", 0.0),
            ("Q_A_INPUT_TC", 0.15),
            ("Q_PLT_Y_RATE_TC", 0.0),
            ("INS_GYRO_FILTER", 20.0),
            ("INS_GYRO_RATE", 0.0),
            ("GyroSampleRate", 2000.0),
            ("SCHED_LOOP_RATE", 400.0),
            ("FSTRATE_ENABLE", 0.0),
            ("FSTRATE_DIV", 1.0),
            ("Throttle", 0.3),
            ("NUM_MOTORS", 1.0),
            ("ESC_RPM", 2500.0),
            ("RPM1", 2500.0),
            ("RPM2", 2500.0),
            ("INS_HNTCH_ENABLE", 1.0),
            ("INS_HNTCH_MODE", 1.0),
            ("INS_HNTCH_FREQ", 150.0),
            ("INS_HNTCH_BW", 75.0),
            ("INS_HNTCH_ATT", 40.0),
            ("INS_HNTCH_REF", 0.29),
            ("INS_HNTCH_FM_RAT", 0.0),
            ("INS_HNTCH_HMNCS", 3.0),
            ("INS_HNTCH_OPTS", 0.0),
            ("INS_HNTC2_ENABLE", 0.0),
            ("INS_HNTC2_MODE", 0.0),
            ("INS_HNTC2_FREQ", 0.0),
            ("INS_HNTC2_BW", 0.0),
            ("INS_HNTC2_ATT", 0.0),
            ("INS_HNTC2_REF", 0.0),
            ("INS_HNTC2_FM_RAT", 0.0),
            ("INS_HNTC2_HMNCS", 0.0),
            ("INS_HNTC2_OPTS", 0.0),
        ] {
            put(k.to_string(), v);
        }
        for n in 1..=8 {
            put(format!("FILT{n}_TYPE"), 0.0);
            put(format!("FILT{n}_NOTCH_FREQ"), 0.0);
            put(format!("FILT{n}_NOTCH_Q"), 0.0);
            put(format!("FILT{n}_NOTCH_ATT"), 0.0);
        }
    }
    m
}

fn log_value(log: &logparse::LogFile, name: &str) -> Option<f64> {
    log.params.iter().find(|(n, _)| n == name).map(|(_, v)| *v)
}

fn validate_form(form: &BTreeMap<String, f64>) -> Result<(), ToolError> {
    for (k, v) in form {
        if !v.is_finite() {
            return Err(bad(i18n::tr!("be.lt_tune.err.param_not_finite", "k" => k)));
        }
        if (k.ends_with("NTF") || k.ends_with("NEF")) && (v.fract() != 0.0 || *v < 0.0 || *v > 8.0)
        {
            return Err(bad(i18n::tr!(
                "be.lt_tune.err.harmonic_notch_index",
                "k" => k,
                "v" => v
            )));
        }
    }
    let nm = form_get(form, "NUM_MOTORS");
    if nm.fract() != 0.0 || nm < 1.0 || nm > 16.0 {
        return Err(bad(i18n::tr!("be.lt_tune.err.num_motors", "nm" => nm)));
    }
    let loop_rate = form_get(form, "SCHED_LOOP_RATE");
    if loop_rate.is_nan() || loop_rate <= 0.0 || loop_rate > 100_000.0 {
        return Err(bad(i18n::tr!(
            "be.lt_tune.err.sched_loop_rate",
            "loop_rate" => loop_rate
        )));
    }
    let gyro_rate = form_get(form, "GyroSampleRate");
    if gyro_rate.is_nan() || gyro_rate <= 0.0 || gyro_rate > 200_000.0 {
        return Err(bad(i18n::tr!(
            "be.lt_tune.err.gyro_sample_rate",
            "gyro_rate" => gyro_rate
        )));
    }
    Ok(())
}

/// Build (baseline_form, effective_form) for the given vehicle/axis/overrides.
/// baseline_form = HTML defaults <- log PARM <- log-derived GyroSampleRate/SCHED_LOOP_RATE.
/// effective_form = baseline_form <- overrides (plus derived updates for overridden rate params).
#[allow(clippy::type_complexity)]
fn build_form(
    log: &logparse::LogFile,
    overrides: &BTreeMap<String, f64>,
) -> Result<(BTreeMap<String, f64>, BTreeMap<String, f64>), ToolError> {
    let defaults = defaults_map();
    for (k, v) in overrides {
        if !defaults.contains_key(k) {
            return Err(bad(i18n::tr!(
                "be.lt_tune.err.unknown_form_param",
                "k" => k
            )));
        }
        if !v.is_finite() {
            return Err(bad(i18n::tr!(
                "be.lt_tune.err.param_must_be_finite_number",
                "k" => k
            )));
        }
    }
    let mut form = defaults;
    let keys: Vec<String> = form.keys().cloned().collect();
    for k in keys {
        if let Some(v) = log_value(log, &k) {
            if v.is_finite() {
                form.insert(k, v);
            }
        }
    }
    // --- derived form values, exactly like load_log() in AnalyticTune.js ---
    let gyro_rate_param = log_value(log, "INS_GYRO_RATE");
    let gyro_rate_eff = gyro_rate_param.unwrap_or(0.0);
    match gyro_rate_param {
        None => {
            form.insert("GyroSampleRate".to_string(), 1000.0);
        }
        Some(v) => {
            if v != 0.0 {
                if v.fract() != 0.0 || v < 0.0 || v > 12.0 {
                    return Err(ToolError::Internal(i18n::tr!(
                        "be.lt_tune.err.log_ins_gyro_rate_invalid",
                        "v" => v
                    )));
                }
                let g = 2.0f64.powi(v as i32) * 1000.0;
                form.insert("GyroSampleRate".to_string(), g);
            }
        }
    }
    let log_loop = log_value(log, "SCHED_LOOP_RATE");
    if let Some(lr) = log_loop {
        if lr > 0.0 {
            let fs_e = log_value(log, "FSTRATE_ENABLE").unwrap_or(0.0);
            let fs_d = log_value(log, "FSTRATE_DIV").unwrap_or(0.0);
            if fs_e > 0.0 && fs_d > 0.0 {
                let g = 2.0f64.powi(gyro_rate_eff as i32) * 1000.0;
                form.insert("SCHED_LOOP_RATE".to_string(), g / fs_d);
            } else {
                form.insert("SCHED_LOOP_RATE".to_string(), lr);
            }
        }
    }
    let baseline = form.clone();

    // --- apply user overrides ---
    for (k, v) in overrides {
        form.insert(k.clone(), *v);
    }
    if overrides.contains_key("INS_GYRO_RATE") && !overrides.contains_key("GyroSampleRate") {
        let gr = form_get(&form, "INS_GYRO_RATE");
        if gr != 0.0 {
            if gr.fract() != 0.0 || gr < 0.0 || gr > 12.0 {
                return Err(bad(i18n::tr!(
                    "be.lt_tune.err.ins_gyro_rate_range",
                    "gr" => gr
                )));
            }
            form.insert(
                "GyroSampleRate".to_string(),
                2.0f64.powi(gr as i32) * 1000.0,
            );
        }
    }
    if !overrides.contains_key("SCHED_LOOP_RATE")
        && (overrides.contains_key("INS_GYRO_RATE")
            || overrides.contains_key("FSTRATE_ENABLE")
            || overrides.contains_key("FSTRATE_DIV"))
        && log_loop.map(|x| x > 0.0).unwrap_or(false)
    {
        let fs_e = form_get(&form, "FSTRATE_ENABLE");
        let fs_d = form_get(&form, "FSTRATE_DIV");
        if fs_e > 0.0 && fs_d > 0.0 {
            let gr = form_get(&form, "INS_GYRO_RATE");
            if gr.fract() == 0.0 && (0.0..=12.0).contains(&gr) {
                form.insert(
                    "SCHED_LOOP_RATE".to_string(),
                    2.0f64.powi(gr as i32) * 1000.0 / fs_d,
                );
            }
        }
    }
    validate_form(&form)?;
    Ok((baseline, form))
}

// ---------------------------------------------------------------------------------------------
// FFT helpers
// ---------------------------------------------------------------------------------------------

fn fft_in_place(a: &mut [Cf]) {
    let n = a.len();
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
        let wlen = Cf::new(ang.cos(), ang.sin());
        let mut i = 0usize;
        while i < n {
            let mut w = Cf::one();
            for k in 0..len / 2 {
                let u = a[i + k];
                let v = a[i + k + len / 2].mul(w);
                a[i + k] = u.add(v);
                a[i + k + len / 2] = u.sub(v);
                w = w.mul(wlen);
            }
            i += len;
        }
        len <<= 1;
    }
}

fn hanning(len: usize) -> Vec<f64> {
    if len <= 1 {
        return vec![1.0; len];
    }
    let scale = 2.0 * PI / ((len - 1) as f64);
    (0..len)
        .map(|i| 0.5 - 0.5 * (scale * i as f64).cos())
        .collect()
}

struct FftSetup {
    window_size: usize,
    spacing: usize,
    num_windows: usize,
    win: Vec<f64>,
    scale: Vec<f64>,
}

impl FftSetup {
    fn new(n_samples: usize, window_size: usize) -> Option<Self> {
        if window_size == 0 || n_samples < window_size {
            return None;
        }
        let spacing = (window_size as f64 * 0.5).round() as usize;
        let num_windows = (n_samples - window_size) / spacing + 1;
        let half = window_size / 2;
        let mut scale = vec![2.0 / window_size as f64; half + 1];
        scale[0] = 1.0 / window_size as f64;
        scale[half] = 1.0 / window_size as f64;
        Some(Self {
            window_size,
            spacing,
            num_windows,
            win: hanning(window_size),
            scale,
        })
    }

    /// FFT of every window; returns num_windows x (W/2+1) scaled complex bins (same as run_fft in fft.js).
    fn transform(&self, series: &[f64], ctl: &Ctl<'_>) -> Result<Vec<Vec<Cf>>, ToolError> {
        let w = self.window_size;
        let half = w / 2;
        let mut out = Vec::with_capacity(self.num_windows);
        let mut buf = vec![Cf::default(); w];
        for wi in 0..self.num_windows {
            ctl.checkpoint()?;
            let start = wi * self.spacing;
            for i in 0..w {
                buf[i] = Cf::new(series[start + i] * self.win[i], 0.0);
            }
            fft_in_place(&mut buf);
            let mut bins = Vec::with_capacity(half + 1);
            for j in 0..=half {
                bins.push(Cf::new(
                    buf[j].re * self.scale[j],
                    buf[j].im * self.scale[j],
                ));
            }
            out.push(bins);
        }
        Ok(out)
    }
}

/// H1 estimate + coherence from window FFTs (calculate_freq_resp_from_FFT).
fn freq_resp_from_fft(inp: &[Vec<Cf>], outp: &[Vec<Cf>]) -> (Vec<Cf>, Vec<f64>) {
    let nbins = inp.first().map(|v| v.len()).unwrap_or(0);
    let nwin = inp.len().min(outp.len());
    let mut h = Vec::with_capacity(nbins);
    let mut coh = Vec::with_capacity(nbins);
    for k in 0..nbins {
        let mut sum_in = 0.0f64;
        let mut sum_out = 0.0f64;
        let mut sre = 0.0f64;
        let mut sim = 0.0f64;
        for wi in 0..nwin {
            let a = inp[wi][k];
            let b = outp[wi][k];
            sum_in += a.re * a.re + a.im * a.im;
            sum_out += b.re * b.re + b.im * b.im;
            sre += a.re * b.re + a.im * b.im;
            sim += a.re * b.im - a.im * b.re;
        }
        // H = (sre + i sim) / sum_in -- same arithmetic as upstream complex_div on (sum_in, 0)
        let inv = 1.0 / (sum_in * sum_in);
        let hre = (sre * sum_in + sim * 0.0) * inv;
        let him = (sim * sum_in - sre * 0.0) * inv;
        h.push(Cf::new(hre, him));
        let num = sre * sre + sim * sim;
        coh.push(num / (sum_in * sum_out));
    }
    (h, coh)
}

// ---------------------------------------------------------------------------------------------
// data loading
// ---------------------------------------------------------------------------------------------

fn nearest_index(times: &[f64], target: f64) -> usize {
    let mut best = 0usize;
    let mut best_d = f64::INFINITY;
    for (i, &t) in times.iter().enumerate() {
        let d = (t - target).abs();
        if d < best_d {
            best_d = d;
            best = i;
        }
    }
    best
}

fn series_values(log: &logparse::LogFile, msg: &str, field: &str) -> Option<Vec<(f64, f64)>> {
    let s = log.series(msg, field);
    if s.is_empty() {
        return None;
    }
    Some(s.into_iter().map(|(t, v)| (t as f64, v)).collect())
}

/// Slice a series by time using upstream nearestIndex semantics: nearest(start) .. nearest(end) exclusive.
fn slice_series(
    log: &logparse::LogFile,
    msg: &str,
    field: &str,
    t0_us: f64,
    t1_us: f64,
    label: &str,
) -> Result<Vec<f64>, ToolError> {
    let s = series_values(log, msg, field).ok_or_else(|| {
        bad(i18n::tr!(
            "be.lt_tune.err.missing_series",
            "msg" => msg,
            "field" => field,
            "label" => label
        ))
    })?;
    let times: Vec<f64> = s.iter().map(|(t, _)| *t).collect();
    let i1 = nearest_index(&times, t0_us);
    let i2 = nearest_index(&times, t1_us);
    if i2 <= i1 {
        return Err(bad(i18n::tr!(
            "be.lt_tune.err.insufficient_series_samples",
            "msg" => msg,
            "field" => field,
            "i1" => i1,
            "i2" => i2
        )));
    }
    Ok(s[i1..i2].iter().map(|(_, v)| *v).collect())
}

/// Count & duration of a message sliced by time (for sample-rate calculation).
fn slice_time_meta(
    log: &logparse::LogFile,
    msg: &str,
    t0_us: f64,
    t1_us: f64,
) -> Result<(usize, f64), ToolError> {
    let s = series_values(log, msg, "TimeUS").ok_or_else(|| {
        bad(i18n::tr!(
            "be.lt_tune.err.missing_timeus",
            "msg" => msg
        ))
    })?;
    let times: Vec<f64> = s.iter().map(|(t, _)| *t).collect();
    let i1 = nearest_index(&times, t0_us);
    let i2 = nearest_index(&times, t1_us);
    if i2 <= i1 + 1 {
        return Err(bad(i18n::tr!(
            "be.lt_tune.err.too_few_rate_samples",
            "msg" => msg,
            "count" => i2.saturating_sub(i1)
        )));
    }
    let n = i2 - i1;
    let trecord = (times[i2 - 1] - times[i1]) / 1e6;
    if trecord.is_nan() || trecord <= 0.0 {
        return Err(bad(i18n::tr!(
            "be.lt_tune.err.invalid_timestamp_span",
            "msg" => msg,
            "trecord" => trecord
        )));
    }
    Ok((n, trecord))
}

fn mean(v: &[f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let s: f64 = v.iter().sum();
    Some(s / v.len() as f64)
}

struct SeriesInputs {
    pilot_input: Vec<f64>,
    act_input: Vec<f64>,
    gyro_raw: Vec<f64>,
    rate_tgt: Vec<f64>,
    rate: Vec<f64>,
    att_tgt: Vec<f64>,
    att: Vec<f64>,
    drb_resp: Vec<f64>,
    sysbl_out: Vec<f64>,
}

struct Loaded {
    series: SeriesInputs,
    sample_rate: f64,
    n_used: usize,
    rate_samples: usize,
    duration_s: f64,
    aspeed: f64,
    eas2tas: f64,
    att_message: &'static str,
    warnings: Vec<String>,
}

#[allow(clippy::type_complexity)]
fn load_series(
    log: &logparse::LogFile,
    vehicle: Vehicle,
    axis: Axis,
    use_ang: Option<bool>,
    t0_us: f64,
    t1_us: f64,
) -> Result<Loaded, ToolError> {
    let mut warnings: Vec<String> = Vec::new();
    let att_name: &'static str;
    let mut aspeed = 1.0f64;
    let mut eas2tas = 1.0f64;
    let (rate_samples, duration_s, sample_rate, n_used);
    let s: SeriesInputs;

    if vehicle == Vehicle::PlaneFw {
        // fixed wing: SIDP is the input/attitude source, SIDD the gyro source (upstream load_fw_time_history_data)
        let (a_field, r_target_field, r_field, at_field, a_true_field, g_field): (
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
        ) = match axis {
            Axis::Roll => ("Aile", "rdes", "Gx", "DRll", "Rll", "Gx"),
            Axis::Pitch => ("Elev", "pdes", "Gy", "DPit", "Pit", "Gy"),
            Axis::Yaw => ("Rudd", "Rudd", "Gz", "Rudd", "Rudd", "Gz"),
        };
        let mut act = slice_series(log, "SIDP", a_field, t0_us, t1_us, "ActInput")?;
        let mut rtgt = slice_series(log, "SIDP", r_target_field, t0_us, t1_us, "RateTgt")?;
        let mut rate = slice_series(log, "SIDD", r_field, t0_us, t1_us, "Rate")?;
        let mut atgt = slice_series(log, "SIDP", at_field, t0_us, t1_us, "AttTgt")?;
        let mut att = slice_series(log, "SIDP", a_true_field, t0_us, t1_us, "Att")?;
        let mut gyro = slice_series(log, "SIDD", g_field, t0_us, t1_us, "GyroRaw")?;
        let mut pilot = slice_series(log, "SIDD", "Targ", t0_us, t1_us, "PilotInput")?;
        let asp = slice_series(log, "SIDP", "aspd", t0_us, t1_us, "aspd").ok();
        let e2t = slice_series(log, "SIDP", "eastas", t0_us, t1_us, "eastas").ok();
        match (asp, e2t) {
            (Some(asp), Some(e2t)) => {
                aspeed = mean(&asp).unwrap_or(1.0);
                eas2tas = mean(&e2t).unwrap_or(1.0);
                if !aspeed.is_finite() || aspeed <= 0.0 {
                    return Err(bad(i18n::tr!(
                        "be.lt_tune.err.sidp_aspd_invalid",
                        "aspeed" => aspeed
                    )));
                }
                if !eas2tas.is_finite() || eas2tas <= 0.0 {
                    return Err(bad(i18n::tr!(
                        "be.lt_tune.err.sidp_eastas_invalid",
                        "eas2tas" => eas2tas
                    )));
                }
            }
            _ => {
                return Err(bad(i18n::tr!("be.lt_tune.err.fw_missing_aspd_eastas")));
            }
        }
        for v in [
            &mut act, &mut rtgt, &mut rate, &mut atgt, &mut att, &mut gyro, &mut pilot,
        ] {
            for x in v.iter_mut() {
                *x *= U2R;
            }
        }
        let (n_meta, trec) = slice_time_meta(log, "SIDD", t0_us, t1_us)?;
        rate_samples = n_meta;
        duration_s = trec;
        sample_rate = n_meta as f64 / trec;
        let lens = [
            pilot.len(),
            act.len(),
            gyro.len(),
            rtgt.len(),
            rate.len(),
            atgt.len(),
            att.len(),
        ];
        let nmin = lens.iter().copied().min().unwrap_or(0);
        if nmin == 0 {
            return Err(bad(i18n::tr!("be.lt_tune.err.empty_time_window")));
        }
        if lens.iter().any(|&l| l != nmin) {
            warnings.push(i18n::tr!(
                "be.lt_tune.warn.sample_count_mismatch",
                "lens" => format!("{lens:?}"),
                "nmin" => nmin
            ));
        }
        n_used = nmin;
        let drb_resp: Vec<f64> = (0..nmin).map(|i| att[i] - pilot[i]).collect();
        let sysbl_out: Vec<f64> = (0..nmin).map(|i| pilot[i] * (1.0 / U2R) - act[i]).collect();
        s = SeriesInputs {
            pilot_input: pilot[..nmin].to_vec(),
            act_input: act[..nmin].to_vec(),
            gyro_raw: gyro[..nmin].to_vec(),
            rate_tgt: rtgt[..nmin].to_vec(),
            rate: rate[..nmin].to_vec(),
            att_tgt: atgt[..nmin].to_vec(),
            att: att[..nmin].to_vec(),
            drb_resp,
            sysbl_out,
        };
        att_name = "SIDP";
    } else {
        // Copter / Plane VTOL: RATE + SIDD + ANG/ATT
        let (act_field, rtgt_field, rate_field, atgt_field, att_field, gyro_field): (
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
        ) = match axis {
            Axis::Roll => ("ROut", "RDes", "R", "DesRoll", "Roll", "Gx"),
            Axis::Pitch => ("POut", "PDes", "P", "DesPitch", "Pitch", "Gy"),
            Axis::Yaw => ("YOut", "YDes", "Y", "DesYaw", "Yaw", "Gz"),
        };
        let ang_ok = ["Roll", "DesRoll", "Pitch", "DesPitch", "Yaw", "DesYaw"]
            .iter()
            .all(|f| series_values(log, "ANG", f).is_some());
        let att_ok = ["Roll", "DesRoll", "Pitch", "DesPitch", "Yaw", "DesYaw"]
            .iter()
            .all(|f| series_values(log, "ATT", f).is_some());
        let chosen = match use_ang {
            Some(true) => {
                if !ang_ok {
                    return Err(bad(i18n::tr!("be.lt_tune.err.use_ang_true_missing_ang")));
                }
                "ANG"
            }
            Some(false) => {
                if !att_ok {
                    return Err(bad(i18n::tr!("be.lt_tune.err.use_ang_false_missing_att")));
                }
                "ATT"
            }
            None => {
                if ang_ok {
                    "ANG"
                } else if att_ok {
                    "ATT"
                } else {
                    return Err(bad(i18n::tr!("be.lt_tune.err.missing_ang_att")));
                }
            }
        };
        att_name = if chosen == "ANG" { "ANG" } else { "ATT" };
        let mut pilot = slice_series(log, "SIDD", "Targ", t0_us, t1_us, "PilotInput")?;
        let mut gyro = slice_series(log, "SIDD", gyro_field, t0_us, t1_us, "GyroRaw")?;
        let act = slice_series(log, "RATE", act_field, t0_us, t1_us, "ActInput")?;
        let mut rtgt = slice_series(log, "RATE", rtgt_field, t0_us, t1_us, "RateTgt")?;
        let mut rate = slice_series(log, "RATE", rate_field, t0_us, t1_us, "Rate")?;
        let mut atgt = slice_series(log, chosen, atgt_field, t0_us, t1_us, "AttTgt")?;
        let mut att = slice_series(log, chosen, att_field, t0_us, t1_us, "Att")?;
        for v in [
            &mut pilot, &mut gyro, &mut rtgt, &mut rate, &mut atgt, &mut att,
        ] {
            for x in v.iter_mut() {
                *x *= U2R;
            }
        }
        let (n_meta, trec) = slice_time_meta(log, "RATE", t0_us, t1_us)?;
        rate_samples = n_meta;
        duration_s = trec;
        sample_rate = n_meta as f64 / trec;
        let lens = [
            pilot.len(),
            act.len(),
            gyro.len(),
            rtgt.len(),
            rate.len(),
            atgt.len(),
            att.len(),
        ];
        let nmin = lens.iter().copied().min().unwrap_or(0);
        if nmin == 0 {
            return Err(bad(i18n::tr!("be.lt_tune.err.empty_time_window")));
        }
        if lens.iter().any(|&l| l != nmin) {
            warnings.push(i18n::tr!(
                "be.lt_tune.warn.sample_count_mismatch",
                "lens" => format!("{lens:?}"),
                "nmin" => nmin
            ));
        }
        n_used = nmin;
        let drb_resp: Vec<f64> = (0..nmin).map(|i| att[i] - pilot[i]).collect();
        let sysbl_out: Vec<f64> = (0..nmin).map(|i| pilot[i] * (1.0 / U2R) - act[i]).collect();
        s = SeriesInputs {
            pilot_input: pilot[..nmin].to_vec(),
            act_input: act[..nmin].to_vec(),
            gyro_raw: gyro[..nmin].to_vec(),
            rate_tgt: rtgt[..nmin].to_vec(),
            rate: rate[..nmin].to_vec(),
            att_tgt: atgt[..nmin].to_vec(),
            att: att[..nmin].to_vec(),
            drb_resp,
            sysbl_out,
        };
    }
    Ok(Loaded {
        series: s,
        sample_rate,
        n_used,
        rate_samples,
        duration_s,
        aspeed,
        eas2tas,
        att_message: att_name,
        warnings,
    })
}

// ---------------------------------------------------------------------------------------------
// predicted transfer functions
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct Predicted {
    rate_ctrl: Vec<Cf>,
    att_ctrl_ff: Vec<Cf>,
    att_ctrl_nff: Vec<Cf>,
    pilot_ctrl: Vec<Cf>,
    drb: Vec<Cf>,
    att_stab: Vec<Cf>,
    rate_stab: Vec<Cf>,
    sys_stab: Vec<Cf>,
    open_rate: Vec<Cf>,
    open_att: Vec<Cf>,
}

fn pred_freq(sample_rate: f64, window_size: usize) -> Vec<f64> {
    let step = sample_rate / window_size as f64;
    let l = window_size / 2;
    let mut out = Vec::with_capacity(l);
    let mut val = step;
    for _ in 0..l {
        out.push(val);
        val += step;
    }
    out
}

fn z1_of(freq: &[f64], fs: f64) -> Vec<Cf> {
    let scale = 2.0 * PI / fs;
    freq.iter()
        .map(|f| Cf::new((f * scale).cos(), -(f * scale).sin()))
        .collect()
}
fn z2_of(freq: &[f64], fs: f64) -> Vec<Cf> {
    z1_of(freq, fs).iter().map(|c| c.mul(*c)).collect()
}

#[allow(clippy::too_many_arguments)]
fn calculate_predicted(
    h_acft: &[Cf],
    sample_rate: f64,
    window_size: usize,
    vehicle: Vehicle,
    axis: Axis,
    form: &BTreeMap<String, f64>,
    aspeed: f64,
    eas2tas: f64,
    warnings: &mut Vec<String>,
    ctl: &Ctl<'_>,
) -> Result<Predicted, ToolError> {
    let l = h_acft.len();
    let freq = pred_freq(sample_rate, window_size);
    let pid_rate = form_get(form, "SCHED_LOOP_RATE");
    let rp = rate_prefix(axis, vehicle);
    let ap = angle_prefix(axis, vehicle);
    let atc = atc_prefix(vehicle);
    let plt = plt_prefix(vehicle);

    // --- rate PID (+ optional NEF error notch) ---
    let pid = pid_filter(
        pid_rate,
        form_get(form, &format!("{rp}P")) * aspeed * aspeed,
        form_get(form, &format!("{rp}I")) * aspeed * aspeed,
        form_get(form, &format!("{rp}D")) * aspeed * aspeed,
        form_get(form, &format!("{rp}FLTE")),
        form_get(form, &format!("{rp}FLTD")),
    );
    let pid_h = eval_filters(&[pid], &freq);
    let nef_num = form_get(form, &format!("{rp}NEF"));
    let mut nef_freq = 0.0;
    if nef_num > 0.0 {
        nef_freq = form_get(form, &format!("FILT{}_NOTCH_FREQ", nef_num as i64));
    }
    let pid_tot: Vec<Cf> = if nef_num > 0.0 && nef_freq > 0.0 {
        match notch_q(
            pid_rate,
            nef_freq,
            form_get(form, &format!("FILT{}_NOTCH_Q", nef_num as i64)),
            form_get(form, &format!("FILT{}_NOTCH_ATT", nef_num as i64)),
        ) {
            Some(c) => {
                let nef_h = biquad_h(&c, &z1_of(&freq, pid_rate), &z2_of(&freq, pid_rate));
                vmul(&nef_h, &pid_h)
            }
            None => pid_h.clone(),
        }
    } else {
        pid_h.clone()
    };

    // --- feedforward ---
    let ff = ff_filter(
        pid_rate,
        form_get(form, &format!("{rp}FF")) * aspeed / eas2tas,
        form_get(form, &format!("{rp}D_FF")) * aspeed / eas2tas,
    );
    let ff_h = eval_filters(&[ff], &freq);
    let ffpid_h = vadd(&pid_tot, &ff_h);

    // --- target filter: FLTT + optional NTF ---
    let fltt_h = eval_filters(
        &[lpf1p(pid_rate, form_get(form, &format!("{rp}FLTT")))],
        &freq,
    );
    let ntf_num = form_get(form, &format!("{rp}NTF"));
    let mut ntf_freq = 0.0;
    if ntf_num > 0.0 {
        ntf_freq = form_get(form, &format!("FILT{}_NOTCH_FREQ", ntf_num as i64));
    }
    let tgt_filt_h: Vec<Cf> = if ntf_num > 0.0 && ntf_freq > 0.0 {
        match notch_q(
            pid_rate,
            ntf_freq,
            form_get(form, &format!("FILT{}_NOTCH_Q", ntf_num as i64)),
            form_get(form, &format!("FILT{}_NOTCH_ATT", ntf_num as i64)),
        ) {
            Some(c) => {
                let nh = biquad_h(&c, &z1_of(&freq, pid_rate), &z2_of(&freq, pid_rate));
                vmul(&nh, &fltt_h)
            }
            None => fltt_h.clone(),
        }
    } else {
        fltt_h.clone()
    };

    // --- INS gyro filters (GyroSampleRate domain) ---
    let fast = form_get(form, "GyroSampleRate");
    let gyro_filter = form_get(form, "INS_GYRO_FILTER");
    if gyro_filter > 0.0 && gyro_filter >= fast * 0.5 {
        warnings.push(i18n::tr!(
            "be.lt_tune.warn.gyro_filter_above_nyquist",
            "gyro_filter" => gyro_filter,
            "nyquist" => format!("{:.0}", fast * 0.5)
        ));
    }
    let gyro_filters = vec![
        harmonic_notch(
            fast,
            form_get(form, "INS_HNTCH_ENABLE"),
            form_get(form, "INS_HNTCH_MODE"),
            form_get(form, "INS_HNTCH_FREQ"),
            form_get(form, "INS_HNTCH_BW"),
            form_get(form, "INS_HNTCH_ATT"),
            form_get(form, "INS_HNTCH_REF"),
            form_get(form, "INS_HNTCH_FM_RAT"),
            form_get(form, "INS_HNTCH_HMNCS"),
            form_get(form, "INS_HNTCH_OPTS"),
            form,
        ),
        harmonic_notch(
            fast,
            form_get(form, "INS_HNTC2_ENABLE"),
            form_get(form, "INS_HNTC2_MODE"),
            form_get(form, "INS_HNTC2_FREQ"),
            form_get(form, "INS_HNTC2_BW"),
            form_get(form, "INS_HNTC2_ATT"),
            form_get(form, "INS_HNTC2_REF"),
            form_get(form, "INS_HNTC2_FM_RAT"),
            form_get(form, "INS_HNTC2_HMNCS"),
            form_get(form, "INS_HNTC2_OPTS"),
            form,
        ),
        biquad_filter(fast, gyro_filter),
    ];
    ctl.checkpoint()?;
    let ins_h = eval_filters(&gyro_filters, &freq);

    // --- closed loop (calculate_predicted_TF) ---
    let pid_acft = vmul(h_acft, &pid_tot);
    let ins_pid_acft = vmul(&pid_acft, &ins_h);
    let ffpid_acft = vmul(h_acft, &ffpid_h);
    let fltt_ffpid_acft = vmul(&ffpid_acft, &tgt_filt_h);
    let denom = vadd_scalar(&ins_pid_acft, 1.0);
    let ret_rate = vdiv(&fltt_ffpid_acft, &denom);

    // --- attitude loop ---
    let ang_param = if vehicle == Vehicle::PlaneFw {
        1.0 / form_get(form, &format!("{ap}TCONST"))
    } else {
        form_get(form, &format!("{ap}P"))
    };
    let angp_h = eval_filters(&[ang_p_filter(pid_rate, ang_param)], &freq);
    let rate_angp = vmul(&ret_rate, &angp_h);
    let rate_angp_plus_one = vadd_scalar(&rate_angp, 1.0);
    let angp_plus_one = vadd_scalar(&angp_h, 1.0);
    let ret_att_ff = vdiv(&vmul(&angp_plus_one, &ret_rate), &rate_angp_plus_one);
    let ret_att_nff = vdiv(&vmul(&angp_h, &ret_rate), &rate_angp_plus_one);

    // --- pilot input shaping LPF ---
    let tc_freq = if vehicle != Vehicle::PlaneFw {
        if axis == Axis::Yaw {
            1.0 / (form_get(form, &format!("{plt}Y_RATE_TC")) * 2.0 * PI)
        } else {
            1.0 / (form_get(form, &format!("{atc}INPUT_TC")) * 2.0 * PI)
        }
    } else {
        0.0
    };
    let tc_h = eval_filters(&[lpf1p(pid_rate, tc_freq)], &freq);
    let ret_pilot = vmul(&tc_h, &ret_att_ff);

    // --- disturbance rejection / stability ---
    let minus_one = vec![Cf::new(-1.0, 0.0); rate_angp.len()];
    let ret_drb = vdiv(&minus_one, &rate_angp_plus_one);
    let ret_att_bl = rate_angp.clone();
    let ret_rate_bl = ins_pid_acft.clone();
    let bl_temp1 = vmul(&angp_h, &fltt_ffpid_acft);
    let bl_temp2 = vmul(&ins_h, &pid_acft);
    let ret_sys_bl = vadd(&bl_temp1, &bl_temp2);

    // keep all arrays exactly length L (upstream trailing overrun is a bug we do not copy)
    let clip = |mut v: Vec<Cf>| -> Vec<Cf> {
        v.truncate(l);
        v
    };
    Ok(Predicted {
        rate_ctrl: clip(ret_rate),
        att_ctrl_ff: clip(ret_att_ff),
        att_ctrl_nff: clip(ret_att_nff),
        pilot_ctrl: clip(ret_pilot),
        drb: clip(ret_drb),
        att_stab: clip(ret_att_bl),
        rate_stab: clip(ret_rate_bl),
        sys_stab: clip(ret_sys_bl),
        open_rate: clip(ins_pid_acft),
        open_att: clip(rate_angp),
    })
}

// ---------------------------------------------------------------------------------------------
// measured response computation
// ---------------------------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn compute_measured(
    loaded: &Loaded,
    window_size: usize,
    use_attitude: bool,
    axis: Axis,
    form: &BTreeMap<String, f64>,
    ctl: &mut Ctl<'_>,
) -> Result<(Measured, Vec<Cf>, Vec<f64>), ToolError> {
    let s = &loaded.series;
    let setup = FftSetup::new(loaded.n_used, window_size).ok_or_else(|| {
        bad(i18n::tr!(
            "be.lt_tune.err.not_enough_samples_for_fft",
            "n" => loaded.n_used,
            "window_size" => window_size
        ))
    })?;
    ctl.report(&i18n::tr!("be.lt_tune.report.fft_estimate"), 35.0);
    let f_pilot = setup.transform(&s.pilot_input, ctl)?;
    let f_act = setup.transform(&s.act_input, ctl)?;
    let f_gyro = setup.transform(&s.gyro_raw, ctl)?;
    let f_rtgt = setup.transform(&s.rate_tgt, ctl)?;
    let f_rate = setup.transform(&s.rate, ctl)?;
    let f_atgt = setup.transform(&s.att_tgt, ctl)?;
    let f_att = setup.transform(&s.att, ctl)?;
    let f_drb_resp = setup.transform(&s.drb_resp, ctl)?;
    let f_sysbl_out = setup.transform(&s.sysbl_out, ctl)?;

    let half = window_size / 2;
    let d = 1.0 / loaded.sample_rate;
    let mut freq = Vec::with_capacity(half);
    for k in 1..=half {
        freq.push(k as f64 / (window_size as f64 * d));
    }
    let shift = |v: &[Cf]| -> Vec<Cf> {
        let mut out = Vec::with_capacity(half);
        for k in 1..=half {
            out.push(v.get(k).copied().unwrap_or(Cf::new(f64::NAN, f64::NAN)));
        }
        out
    };
    let shift_c = |v: &[f64]| -> Vec<f64> {
        let mut out = Vec::with_capacity(half);
        for k in 1..=half {
            out.push(v.get(k).copied().unwrap_or(f64::NAN));
        }
        out
    };

    let (h_pilot, c_pilot) = if axis == Axis::Yaw {
        freq_resp_from_fft(&f_pilot, &f_rate)
    } else {
        freq_resp_from_fft(&f_pilot, &f_att)
    };
    let (h_acft_raw, c_acft_raw) = if use_attitude {
        freq_resp_from_fft(&f_act, &f_att)
    } else {
        freq_resp_from_fft(&f_act, &f_gyro)
    };
    let (h_rate_raw, c_rate_raw) = if use_attitude {
        freq_resp_from_fft(&f_rtgt, &f_att)
    } else {
        freq_resp_from_fft(&f_rtgt, &f_gyro)
    };
    let (h_att, c_att) = freq_resp_from_fft(&f_atgt, &f_att);
    let (h_drb, c_drb) = freq_resp_from_fft(&f_pilot, &f_drb_resp);
    let (h_sysbl, c_sysbl) = freq_resp_from_fft(&f_act, &f_sysbl_out);

    let mut h_acft = shift(&h_acft_raw);
    let mut h_rate = shift(&h_rate_raw);
    if use_attitude {
        let pfreq = pred_freq(loaded.sample_rate, window_size);
        let pid_rate = form_get(form, "SCHED_LOOP_RATE");
        let der_h = eval_filters(&[pid_filter(pid_rate, 0.0, 0.0, 1.0, 0.0, 0.0)], &pfreq);
        h_acft = vmul(&h_acft, &der_h);
        h_rate = vmul(&h_rate, &der_h);
    }
    let m = Measured {
        bare_ac: h_acft.clone(),
        rate_ctrl: h_rate,
        att_ctrl: shift(&h_att),
        pilot_ctrl: shift(&h_pilot),
        drb: shift(&h_drb),
        sys_bl: shift(&h_sysbl),
        coh_bare_ac: shift_c(&c_acft_raw),
        coh_rate_ctrl: shift_c(&c_rate_raw),
        coh_att_ctrl: shift_c(&c_att),
        coh_pilot_ctrl: shift_c(&c_pilot),
        coh_drb: shift_c(&c_drb),
        coh_sys_bl: shift_c(&c_sysbl),
    };
    Ok((m, h_acft, freq))
}

#[derive(Clone, Debug, Default)]
struct Measured {
    bare_ac: Vec<Cf>,
    rate_ctrl: Vec<Cf>,
    att_ctrl: Vec<Cf>,
    pilot_ctrl: Vec<Cf>,
    drb: Vec<Cf>,
    sys_bl: Vec<Cf>,
    coh_bare_ac: Vec<f64>,
    coh_rate_ctrl: Vec<f64>,
    coh_att_ctrl: Vec<f64>,
    coh_pilot_ctrl: Vec<f64>,
    coh_drb: Vec<f64>,
    coh_sys_bl: Vec<f64>,
}

// ---------------------------------------------------------------------------------------------
// metrics (RGCS extension; mirrors analytic_tune_metrics.mjs)
// ---------------------------------------------------------------------------------------------

fn mag_db(c: Cf) -> f64 {
    let p = c.re * c.re + c.im * c.im;
    10.0 * p.log10()
}
fn phase_deg(c: Cf) -> f64 {
    c.im.atan2(c.re) * 180.0 / PI
}

fn opt_num(v: Option<f64>) -> Value {
    match v {
        Some(x) if x.is_finite() => json!(x),
        _ => Value::Null,
    }
}

fn low_freq_gain(mag: &[f64], freq: &[f64], lo: f64, hi: f64) -> Option<f64> {
    for i in 0..mag.len().min(freq.len()) {
        if freq[i] >= lo && freq[i] <= hi && mag[i].is_finite() {
            return Some(mag[i]);
        }
    }
    None
}

fn peak_metrics(mag: &[f64], freq: &[f64], lo: f64, hi: f64) -> (Option<f64>, Option<f64>) {
    let mut peak = f64::NEG_INFINITY;
    let mut pf: Option<f64> = None;
    for i in 0..mag.len().min(freq.len()) {
        if freq[i] >= lo && freq[i] <= hi && mag[i].is_finite() && mag[i] > peak {
            peak = mag[i];
            pf = Some(freq[i]);
        }
    }
    if peak.is_finite() {
        (Some(peak), pf)
    } else {
        (None, None)
    }
}

fn bandwidth_hz(mag: &[f64], freq: &[f64], lo: f64, hi: f64) -> Option<f64> {
    let mut reference: Option<f64> = None;
    let mut prev: Option<usize> = None;
    for i in 0..mag.len().min(freq.len()) {
        if freq[i] < lo || freq[i] > hi || !mag[i].is_finite() {
            continue;
        }
        match reference {
            None => {
                reference = Some(mag[i]);
                prev = Some(i);
            }
            Some(r) => {
                if mag[i] <= r - 3.0 {
                    if let Some(p) = prev {
                        if mag[p] <= r - 3.0 {
                            return None;
                        }
                        let t = (r - 3.0 - mag[p]) / (mag[i] - mag[p]);
                        return Some(freq[p] * (freq[i] / freq[p]).powf(t));
                    }
                    return None;
                }
                prev = Some(i);
            }
        }
    }
    None
}

fn closed_metrics(mag: &[f64], freq: &[f64], lo: f64, hi: f64) -> Value {
    let (pk, pf) = peak_metrics(mag, freq, lo, hi);
    json!({
        "low_freq_gain_db": opt_num(low_freq_gain(mag, freq, lo, hi)),
        "bandwidth_hz": opt_num(bandwidth_hz(mag, freq, lo, hi)),
        "peak_gain_db": opt_num(pk),
        "peak_freq_hz": opt_num(pf),
    })
}

fn unwrap_phase(ph: &[f64]) -> Vec<f64> {
    let mut out = Vec::with_capacity(ph.len());
    let mut prev: Option<f64> = None;
    let mut acc = 0.0f64;
    for &p in ph {
        if !p.is_finite() {
            out.push(f64::NAN);
            continue;
        }
        match prev {
            None => acc = p,
            Some(pp) => {
                let mut d = p - pp;
                while d > 180.0 {
                    d -= 360.0;
                }
                while d < -180.0 {
                    d += 360.0;
                }
                acc += d;
            }
        }
        prev = Some(p);
        out.push(acc);
    }
    out
}

fn norm_pm(mut pm: f64) -> f64 {
    while pm > 180.0 {
        pm -= 360.0;
    }
    while pm <= -180.0 {
        pm += 360.0;
    }
    pm
}

fn margin_metrics(open: &[Cf], freq: &[f64], lo: f64, hi: f64) -> Value {
    let n = open.len().min(freq.len());
    let mags: Vec<f64> = (0..n).map(|i| mag_db(open[i])).collect();
    let phs: Vec<f64> = (0..n).map(|i| phase_deg(open[i])).collect();
    let mut v = 0usize;
    while v < n && mags[v].is_finite() && phs[v].is_finite() {
        v += 1;
    }
    let low = low_freq_gain(&mags[..v], &freq[..v], lo, hi);
    let mut crossover: Option<f64> = None;
    let mut pm: Option<f64> = None;
    let mut pcross: Option<f64> = None;
    let mut gm: Option<f64> = None;
    if v >= 2 {
        let u = unwrap_phase(&phs[..v]);
        let mut first: Option<usize> = None;
        let mut last: usize = 0;
        for (i, &f) in freq.iter().enumerate().take(v) {
            if f >= lo && f <= hi {
                if first.is_none() {
                    first = Some(i);
                }
                last = i;
            }
        }
        if let Some(f0) = first {
            if last > f0 {
                for i in (f0 + 1)..=last {
                    if mags[i - 1] >= 0.0 && mags[i] < 0.0 {
                        let t = (0.0 - mags[i - 1]) / (mags[i] - mags[i - 1]);
                        let f = freq[i - 1] * (freq[i] / freq[i - 1]).powf(t);
                        let pc = u[i - 1] + t * (u[i] - u[i - 1]);
                        crossover = Some(f);
                        pm = Some(norm_pm(180.0 + pc));
                        break;
                    }
                }
                for i in (f0 + 1)..=last {
                    if u[i - 1] > -180.0 && u[i] <= -180.0 {
                        let t = (-180.0 - u[i - 1]) / (u[i] - u[i - 1]);
                        let f = freq[i - 1] * (freq[i] / freq[i - 1]).powf(t);
                        let mc = mags[i - 1] + t * (mags[i] - mags[i - 1]);
                        pcross = Some(f);
                        gm = Some(-mc);
                        break;
                    }
                }
            }
        }
    }
    json!({
        "crossover_hz": opt_num(crossover),
        "phase_margin_deg": opt_num(pm),
        "phase_crossover_hz": opt_num(pcross),
        "gain_margin_db": opt_num(gm),
        "low_freq_gain_db": opt_num(low),
    })
}

fn coherence_stats(coh: &[f64], freq: &[f64], lo: f64, hi: f64, thr: f64) -> Value {
    let mut sum = 0.0;
    let mut n = 0usize;
    let mut low = 0usize;
    let mut total = 0usize;
    for i in 0..coh.len().min(freq.len()) {
        if freq[i] < lo || freq[i] > hi {
            continue;
        }
        total += 1;
        if coh[i].is_finite() {
            sum += coh[i];
            n += 1;
            if coh[i] < thr {
                low += 1;
            }
        }
    }
    json!({
        "mean": if n > 0 { opt_num(Some(sum / n as f64)) } else { Value::Null },
        "low_bins": low,
        "bins": total,
    })
}

fn fit_stats(
    meas: &[Cf],
    pred: &[Cf],
    freq: &[f64],
    coh: &[f64],
    lo: f64,
    hi: f64,
    min_coh: f64,
) -> Value {
    let mut s = 0.0;
    let mut n = 0usize;
    for i in 0..freq.len().min(meas.len()).min(pred.len()).min(coh.len()) {
        if freq[i] < lo || freq[i] > hi {
            continue;
        }
        let m = mag_db(meas[i]);
        let p = mag_db(pred[i]);
        if !m.is_finite() || !p.is_finite() || !coh[i].is_finite() || coh[i] < min_coh {
            continue;
        }
        let d = m - p;
        s += d * d;
        n += 1;
    }
    json!({
        "rms_error_db": if n > 0 { opt_num(Some((s / n as f64).sqrt())) } else { Value::Null },
        "bins": n,
    })
}

#[derive(Clone, Debug, Default)]
struct Summary {
    gm: Option<f64>,
    pm: Option<f64>,
    bandwidth: Option<f64>,
    peak: Option<f64>,
}

fn compute_metrics(m: &Measured, p: &Predicted, freq: &[f64]) -> (Value, Summary) {
    let rate_open = margin_metrics(&p.open_rate, freq, METRIC_LO, METRIC_HI);
    let att_open = margin_metrics(&p.open_att, freq, METRIC_LO, METRIC_HI);
    let rate_mag: Vec<f64> = p.rate_ctrl.iter().map(|c| mag_db(*c)).collect();
    let att_mag: Vec<f64> = p.att_ctrl_ff.iter().map(|c| mag_db(*c)).collect();
    let drb_mag: Vec<f64> = p.drb.iter().map(|c| mag_db(*c)).collect();
    let rate_closed = closed_metrics(&rate_mag, freq, METRIC_LO, METRIC_HI);
    let att_closed = closed_metrics(&att_mag, freq, METRIC_LO, METRIC_HI);
    let drb_closed = closed_metrics(&drb_mag, freq, METRIC_LO, METRIC_HI);
    let coh = json!({
        "band_hz": [COH_LO, COH_HI],
        "threshold": 0.5,
        "bare_ac": coherence_stats(&m.coh_bare_ac, freq, COH_LO, COH_HI, 0.5),
        "rate_ctrl": coherence_stats(&m.coh_rate_ctrl, freq, COH_LO, COH_HI, 0.5),
        "att_ctrl": coherence_stats(&m.coh_att_ctrl, freq, COH_LO, COH_HI, 0.5),
    });
    let fit = json!({
        "band_hz": [COH_LO, COH_HI],
        "min_coherence": 0.5,
        "rate_ctrl": fit_stats(&m.rate_ctrl, &p.rate_ctrl, freq, &m.coh_rate_ctrl, COH_LO, COH_HI, 0.5),
        "att_ctrl": fit_stats(&m.att_ctrl, &p.att_ctrl_ff, freq, &m.coh_att_ctrl, COH_LO, COH_HI, 0.5),
    });
    let summary = Summary {
        gm: rate_open.get("gain_margin_db").and_then(|v| v.as_f64()),
        pm: rate_open.get("phase_margin_deg").and_then(|v| v.as_f64()),
        bandwidth: rate_closed.get("bandwidth_hz").and_then(|v| v.as_f64()),
        peak: rate_closed.get("peak_gain_db").and_then(|v| v.as_f64()),
    };
    let metrics = json!({
        "metric_band_hz": [METRIC_LO, METRIC_HI],
        "rate_loop": { "open_loop": rate_open, "closed_loop": rate_closed },
        "att_loop": { "open_loop": att_open, "closed_loop": att_closed },
        "disturbance_rejection": {
            "low_freq_gain_db": drb_closed.get("low_freq_gain_db").cloned().unwrap_or(Value::Null),
            "peak_gain_db": drb_closed.get("peak_gain_db").cloned().unwrap_or(Value::Null),
            "peak_freq_hz": drb_closed.get("peak_freq_hz").cloned().unwrap_or(Value::Null),
        },
        "coherence": coh,
        "fit": fit,
    });
    (metrics, summary)
}

// ---------------------------------------------------------------------------------------------
// JSON serialisation helpers
// ---------------------------------------------------------------------------------------------

fn thin_indices(len: usize) -> Vec<usize> {
    if len <= MAX_POINTS {
        return (0..len).collect();
    }
    let mut out = Vec::with_capacity(MAX_POINTS);
    let last = len - 1;
    for i in 0..MAX_POINTS {
        let idx = ((i as f64) * (last as f64) / ((MAX_POINTS - 1) as f64)).round() as usize;
        let idx = idx.min(last);
        if out.last().copied() != Some(idx) {
            out.push(idx);
        }
    }
    out
}

fn thin_f64(v: &[f64]) -> Vec<f64> {
    thin_indices(v.len()).into_iter().map(|i| v[i]).collect()
}

fn num_or_null(x: f64) -> Value {
    if x.is_finite() { json!(x) } else { Value::Null }
}

/// Bode curve as {mag_db, phase_deg}; counts non-finite points into nonfinite.
fn curve_json(h: &[Cf], thin: bool, nonfinite: &mut usize) -> Value {
    let idx: Vec<usize> = if thin {
        thin_indices(h.len())
    } else {
        (0..h.len()).collect()
    };
    let mut mags = Vec::with_capacity(idx.len());
    let mut phs = Vec::with_capacity(idx.len());
    for &i in &idx {
        let m = mag_db(h[i]);
        let p = phase_deg(h[i]);
        if !m.is_finite() || !p.is_finite() {
            *nonfinite += 1;
        }
        mags.push(num_or_null(m));
        phs.push(num_or_null(p));
    }
    json!({ "mag_db": mags, "phase_deg": phs })
}

fn coh_json(v: &[f64], nonfinite: &mut usize) -> Value {
    let idx = thin_indices(v.len());
    let mut out = Vec::with_capacity(idx.len());
    for &i in &idx {
        if !v[i].is_finite() {
            *nonfinite += 1;
        }
        out.push(num_or_null(v[i]));
    }
    Value::Array(out)
}

fn overrides_to_json(m: &BTreeMap<String, f64>) -> Value {
    let mut obj = Map::new();
    for (k, v) in m {
        obj.insert(k.clone(), json!(v));
    }
    Value::Object(obj)
}

fn changed_json(baseline: &BTreeMap<String, f64>, target: &BTreeMap<String, f64>) -> Value {
    let mut out = Vec::new();
    for (k, v) in target {
        if let Some(b) = baseline.get(k) {
            if (b - v).abs() > 0.0 {
                out.push(json!({"name": k, "from": b, "to": v}));
            }
        } else {
            out.push(json!({"name": k, "from": Value::Null, "to": v}));
        }
    }
    Value::Array(out)
}

fn form_to_json(form: &BTreeMap<String, f64>) -> Value {
    let mut obj = Map::new();
    for (k, v) in form {
        obj.insert(k.clone(), json!(v));
    }
    Value::Object(obj)
}

fn get_num(params: &Value, key: &str) -> Result<Option<f64>, ToolError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64() {
            Some(x) if x.is_finite() => Ok(Some(x)),
            _ => Err(bad(i18n::tr!(
                "be.lt_tune.err.param_must_be_finite_number",
                "k" => key
            ))),
        },
    }
}

fn parse_overrides(
    v: &Value,
    label: &str,
    defaults: &BTreeMap<String, f64>,
) -> Result<BTreeMap<String, f64>, ToolError> {
    let Some(obj) = v.as_object() else {
        return Err(bad(i18n::tr!(
            "be.lt_tune.err.overrides_not_object",
            "label" => label
        )));
    };
    let mut out = BTreeMap::new();
    for (k, val) in obj {
        let x = val.as_f64().filter(|x| x.is_finite()).ok_or_else(|| {
            bad(i18n::tr!(
                "be.lt_tune.err.override_not_finite",
                "label" => label,
                "k" => k
            ))
        })?;
        if !defaults.contains_key(k) {
            return Err(bad(i18n::tr!(
                "be.lt_tune.err.overrides_unknown_param",
                "label" => label,
                "k" => k
            )));
        }
        out.insert(k.clone(), x);
    }
    Ok(out)
}

struct CandidateSpec {
    name: String,
    overrides: BTreeMap<String, f64>,
}

fn fmt_opt(v: Option<f64>, digits: usize, unit: &str) -> String {
    match v {
        Some(x) if x.is_finite() => format!("{:.*}{}", digits, x, unit),
        _ => "—".to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// main entry
// ---------------------------------------------------------------------------------------------

pub fn run(log: &logparse::LogFile, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    if !params.is_object() && !params.is_null() {
        return Err(bad(i18n::tr!("be.lt_tune.err.params_not_object")));
    }
    ctl.report(&i18n::tr!("be.lt_tune.report.validate_params"), 1.0);
    ctl.checkpoint()?;

    // ---- parse scalar params ----
    let axis_opt = match params.get("axis") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(Axis::parse(s).ok_or_else(|| {
            bad(i18n::tr!(
                "be.lt_tune.err.axis_invalid_value",
                "s" => format!("{s:?}")
            ))
        })?),
        Some(_) => return Err(bad(i18n::tr!("be.lt_tune.err.axis_not_string"))),
    };
    let sid_run = match get_num(params, "sid_run")? {
        None => 0usize,
        Some(x) => {
            if x.fract() != 0.0 || x < 0.0 || x > 1000.0 {
                return Err(bad(i18n::tr!(
                    "be.lt_tune.err.sid_run_invalid",
                    "x" => x
                )));
            }
            x as usize
        }
    };
    let t_start_opt = get_num(params, "time_start_s")?;
    let t_end_opt = get_num(params, "time_end_s")?;
    let window_size = match get_num(params, "window_size")? {
        None => DEFAULT_WINDOW,
        Some(x) => {
            if x.fract() != 0.0 || x < 64.0 || x > 16384.0 {
                return Err(bad(i18n::tr!(
                    "be.lt_tune.err.window_size_range",
                    "x" => x
                )));
            }
            let w = x as usize;
            if !w.is_power_of_two() {
                return Err(bad(i18n::tr!(
                    "be.lt_tune.err.window_size_power_of_two",
                    "w" => w
                )));
            }
            w
        }
    };
    let use_attitude = match params.get("use_attitude") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad(i18n::tr!("be.lt_tune.err.use_attitude_not_bool"))),
    };
    let use_ang = match params.get("use_ang") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err(bad(i18n::tr!("be.lt_tune.err.use_ang_not_bool"))),
    };
    let auto_candidates = match params.get("auto_candidates") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad(i18n::tr!("be.lt_tune.err.auto_candidates_not_bool"))),
    };
    for key in ["params", "candidates"] {
        match params.get(key) {
            None | Some(Value::Null) | Some(Value::Object(_)) | Some(Value::Array(_)) => {}
            Some(_) => {
                return Err(bad(i18n::tr!(
                    "be.lt_tune.err.param_wrong_type",
                    "key" => key
                )));
            }
        }
    }

    // ---- SIDD runs (needed for defaults) ----
    let sidd_times_s: Vec<f64> = log
        .series("SIDD", "TimeUS")
        .into_iter()
        .map(|(t, _)| t as f64 / 1e6)
        .collect();
    if sidd_times_s.is_empty() {
        return Err(bad(i18n::tr!("be.lt_tune.err.no_sidd_data")));
    }
    let sids_axes: Vec<f64> = log
        .series("SIDS", "Ax")
        .into_iter()
        .map(|(_, v)| v)
        .collect();
    let sids_tlen: Vec<f64> = log
        .series("SIDS", "TR")
        .into_iter()
        .map(|(_, v)| v)
        .collect();
    let mut runs: Vec<(f64, f64, Option<f64>)> = Vec::new();
    {
        let n = sidd_times_s.len();
        let mut j = 0usize;
        let mut tstart = sidd_times_s[0];
        for k in 1..n {
            if sidd_times_s[k] - sidd_times_s[k - 1] > 0.5 {
                let mut tend = sidd_times_s[k - 1];
                if let Some(tl) = sids_tlen.get(j) {
                    if tend - tstart > tl + 1.0 {
                        tend = tstart + tl + 1.0;
                    }
                }
                runs.push((tstart, tend, sids_axes.get(j).copied()));
                j += 1;
                tstart = sidd_times_s[k];
            }
        }
        let mut tend = sidd_times_s[n - 1];
        if let Some(tl) = sids_tlen.get(j) {
            if tend - tstart > tl + 1.0 {
                tend = tstart + tl + 1.0;
            }
        }
        runs.push((tstart, tend, sids_axes.get(j).copied()));
    }
    if sid_run >= runs.len() {
        return Err(bad(i18n::tr!(
            "be.lt_tune.err.sid_run_out_of_range",
            "sid_run" => sid_run,
            "count" => runs.len(),
            "max" => runs.len().saturating_sub(1)
        )));
    }
    let (run_start, run_end, run_sid_axis) = runs[sid_run];

    // ---- vehicle detection (upstream: first MSG starting with ArduPlane/ArduCopter) ----
    let vehicle = {
        let mut v: Option<Vehicle> = None;
        for e in &log.text {
            let first = e.text.split_whitespace().next().unwrap_or("");
            if first == "ArduPlane" {
                let fw = match runs.first().and_then(|r| r.2) {
                    Some(a) => a > 19.0,
                    None => log.count_of("SIDP") > 0 && log.count_of("SIDD") == 0,
                };
                v = Some(if fw {
                    Vehicle::PlaneFw
                } else {
                    Vehicle::PlaneVtol
                });
                break;
            }
            if first == "ArduCopter" {
                v = Some(Vehicle::Copter);
                break;
            }
        }
        v.unwrap_or_else(|| {
            if log.count_of("SIDP") > 0 && log.count_of("SIDD") == 0 {
                Vehicle::PlaneFw
            } else {
                Vehicle::Copter
            }
        })
    };

    // ---- axis ----
    let axis = match axis_opt {
        Some(a) => a,
        None => match run_sid_axis {
            Some(sa) => Axis::from_sid_axis(sa).ok_or_else(|| {
                bad(i18n::tr!(
                    "be.lt_tune.err.sids_axis_unsupported",
                    "sa" => sa
                ))
            })?,
            None => Axis::Roll,
        },
    };

    // ---- time window ----
    let first_s = sidd_times_s[0];
    let last_s = sidd_times_s[sidd_times_s.len() - 1];
    let start_s = t_start_opt.unwrap_or(run_start);
    let end_s = t_end_opt.unwrap_or(run_end);
    if start_s < 0.0 || end_s < 0.0 {
        return Err(bad(i18n::tr!("be.lt_tune.err.negative_time_window")));
    }
    if end_s <= start_s {
        return Err(bad(i18n::tr!(
            "be.lt_tune.err.time_end_before_start_detail",
            "start_s" => start_s,
            "end_s" => end_s
        )));
    }
    let eps = 1e-6;
    if start_s < first_s - eps || end_s > last_s + eps {
        return Err(bad(i18n::tr!(
            "be.lt_tune.err.time_window_out_of_sidd_range",
            "start_s" => start_s,
            "end_s" => end_s,
            "first_s" => format!("{first_s:.4}"),
            "last_s" => format!("{last_s:.4}")
        )));
    }
    let t0_us = start_s * 1e6;
    let t1_us = end_s * 1e6;

    // ---- overrides & forms ----
    let defaults = defaults_map();
    let top_overrides = match params.get("params") {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(v) => parse_overrides(v, "params", &defaults)?,
    };
    let (baseline_form, effective_form) = build_form(log, &top_overrides)?;
    let mut warnings: Vec<String> = Vec::new();

    ctl.report(&i18n::tr!("be.lt_tune.report.extract_sysid"), 8.0);
    ctl.checkpoint()?;
    let loaded = load_series(log, vehicle, axis, use_ang, t0_us, t1_us)?;
    warnings.extend(loaded.warnings.iter().cloned());

    // ---- FFT / measured responses ----
    ctl.report(&i18n::tr!("be.lt_tune.report.fft_estimate"), 25.0);
    let (measured, h_acft, freq) = compute_measured(
        &loaded,
        window_size,
        use_attitude,
        axis,
        &effective_form,
        ctl,
    )?;
    let num_bins = freq.len();
    if num_bins == 0 {
        return Err(bad(i18n::tr!("be.lt_tune.err.zero_freq_bins")));
    }

    // ---- baseline prediction & metrics ----
    ctl.report(&i18n::tr!("be.lt_tune.report.closed_loop_prediction"), 55.0);
    let predicted = calculate_predicted(
        &h_acft,
        loaded.sample_rate,
        window_size,
        vehicle,
        axis,
        &effective_form,
        loaded.aspeed,
        loaded.eas2tas,
        &mut warnings,
        ctl,
    )?;
    let (metrics, base_summary) = compute_metrics(&measured, &predicted, &freq);

    // ---- candidate specs ----
    let mut specs: Vec<CandidateSpec> = Vec::new();
    let explicit_candidates = match params.get("candidates") {
        None | Some(Value::Null) => None,
        Some(Value::Array(arr)) => Some(arr.clone()),
        Some(_) => return Err(bad(i18n::tr!("be.lt_tune.err.candidates_not_array"))),
    };
    if let Some(arr) = explicit_candidates {
        if arr.len() > 6 {
            return Err(bad(i18n::tr!(
                "be.lt_tune.err.too_many_candidates",
                "count" => arr.len()
            )));
        }
        let mut names: Vec<String> = vec!["baseline".to_string()];
        for (i, c) in arr.iter().enumerate() {
            let obj = c
                .as_object()
                .ok_or_else(|| bad(i18n::tr!("be.lt_tune.err.candidate_not_object", "i" => i)))?;
            let name = match obj.get("name") {
                None | Some(Value::Null) => format!("candidate-{}", i + 1),
                Some(Value::String(s)) => {
                    let s = s.trim().to_string();
                    if s.is_empty() {
                        return Err(bad(i18n::tr!(
                            "be.lt_tune.err.candidate_name_empty",
                            "i" => i
                        )));
                    }
                    s
                }
                Some(_) => {
                    return Err(bad(i18n::tr!(
                        "be.lt_tune.err.candidate_name_not_string",
                        "i" => i
                    )));
                }
            };
            if names.contains(&name) {
                return Err(bad(i18n::tr!(
                    "be.lt_tune.err.duplicate_candidate_name",
                    "name" => name
                )));
            }
            names.push(name.clone());
            let overrides = match obj.get("params") {
                None | Some(Value::Null) => BTreeMap::new(),
                Some(v) => parse_overrides(v, &format!("candidates[{i}].params"), &defaults)?,
            };
            specs.push(CandidateSpec { name, overrides });
        }
    } else if auto_candidates {
        let rp = rate_prefix(axis, vehicle);
        let p_name = format!("{rp}P");
        let d_name = format!("{rp}D");
        let p0 = form_get(&effective_form, &p_name);
        let d0 = form_get(&effective_form, &d_name);
        let mk = |name: &str, key: &str, val: f64| -> CandidateSpec {
            let mut ov = BTreeMap::new();
            ov.insert(key.to_string(), val);
            CandidateSpec {
                name: name.to_string(),
                overrides: ov,
            }
        };
        specs.push(mk("P-20%", &p_name, p0 * 0.8));
        specs.push(mk("P+20%", &p_name, p0 * 1.2));
        specs.push(mk("D-20%", &d_name, d0 * 0.8));
        specs.push(mk("D+25%", &d_name, d0 * 1.25));
    }

    // ---- evaluate candidates ----
    ctl.report(&i18n::tr!("be.lt_tune.report.candidates_metrics"), 75.0);
    let mut candidate_entries: Vec<Value> = Vec::new();
    let mut summaries: Vec<(String, Summary)> =
        vec![("baseline".to_string(), base_summary.clone())];
    let sub_metrics = |m: &Value| -> Value {
        json!({
            "rate_loop": m.get("rate_loop").cloned().unwrap_or(Value::Null),
            "att_loop": m.get("att_loop").cloned().unwrap_or(Value::Null),
            "disturbance_rejection": m.get("disturbance_rejection").cloned().unwrap_or(Value::Null),
        })
    };
    {
        let mut nonfinite = 0usize;
        let curves = json!({
            "rate_ctrl": curve_json(&predicted.rate_ctrl, true, &mut nonfinite),
            "att_ctrl_ff": curve_json(&predicted.att_ctrl_ff, true, &mut nonfinite),
            "drb": curve_json(&predicted.drb, true, &mut nonfinite),
        });
        candidate_entries.push(json!({
            "name": "baseline",
            "overrides": {},
            "changed": [],
            "metrics": sub_metrics(&metrics),
            "predicted": curves,
        }));
    }
    for spec in &specs {
        ctl.checkpoint()?;
        let mut merged = top_overrides.clone();
        for (k, v) in &spec.overrides {
            merged.insert(k.clone(), *v);
        }
        let (_, cand_form) = build_form(log, &merged)?;
        let cand_pred = calculate_predicted(
            &h_acft,
            loaded.sample_rate,
            window_size,
            vehicle,
            axis,
            &cand_form,
            loaded.aspeed,
            loaded.eas2tas,
            &mut warnings,
            ctl,
        )?;
        let (cand_metrics, cand_summary) = compute_metrics(&measured, &cand_pred, &freq);
        let mut nonfinite = 0usize;
        let curves = json!({
            "rate_ctrl": curve_json(&cand_pred.rate_ctrl, true, &mut nonfinite),
            "att_ctrl_ff": curve_json(&cand_pred.att_ctrl_ff, true, &mut nonfinite),
            "drb": curve_json(&cand_pred.drb, true, &mut nonfinite),
        });
        candidate_entries.push(json!({
            "name": spec.name,
            "overrides": overrides_to_json(&spec.overrides),
            "changed": changed_json(&effective_form, &cand_form),
            "metrics": sub_metrics(&cand_metrics),
            "predicted": curves,
        }));
        summaries.push((spec.name.clone(), cand_summary));
    }

    // ---- recommendation (advisory heuristic) ----
    let eligible = |s: &Summary| -> bool {
        s.gm.map(|g| g >= 6.0).unwrap_or(false)
            && s.pm.map(|p| p >= 35.0).unwrap_or(true)
            && s.peak.map(|p| p <= 6.0).unwrap_or(false)
            && s.bandwidth.is_some()
    };
    let base_elig = eligible(&base_summary);
    let mut pick = "baseline".to_string();
    let coh_rate_mean = metrics
        .pointer("/coherence/rate_ctrl/mean")
        .and_then(|v| v.as_f64());
    let low_coherence = coh_rate_mean.map(|c| c < 0.6).unwrap_or(true);
    let any_elig = summaries.iter().any(|(_, s)| eligible(s));
    let reason = if any_elig && low_coherence {
        i18n::tr!(
            "be.lt_tune.recommendation.low_coherence",
            "coherence" => fmt_opt(coh_rate_mean, 2, "")
        )
    } else if any_elig {
        if base_elig {
            let mut best = &summaries[0];
            for row in &summaries[1..] {
                if eligible(&row.1) {
                    if let (Some(bw), Some(bbw)) = (row.1.bandwidth, best.1.bandwidth) {
                        if bw > bbw + 1e-9 {
                            best = row;
                        }
                    }
                }
            }
            pick = best.0.clone();
        } else {
            let mut best = &summaries[0];
            let mut best_gm = f64::NEG_INFINITY;
            for row in &summaries {
                if eligible(&row.1) {
                    if let Some(g) = row.1.gm {
                        if g > best_gm {
                            best_gm = g;
                            best = row;
                        }
                    }
                }
            }
            pick = best.0.clone();
        }
        let chosen = summaries
            .iter()
            .find(|(n, _)| *n == pick)
            .map(|(_, s)| s.clone())
            .unwrap_or_default();
        let b = &base_summary;
        i18n::tr!(
            "be.lt_tune.recommendation.pick",
            "pick" => pick,
            "gm" => fmt_opt(chosen.gm, 1, " dB"),
            "pm" => fmt_opt(chosen.pm, 1, "°"),
            "bandwidth" => fmt_opt(chosen.bandwidth, 2, " Hz"),
            "peak" => fmt_opt(chosen.peak, 1, " dB"),
            "base_gm" => fmt_opt(b.gm, 1, " dB"),
            "base_pm" => fmt_opt(b.pm, 1, "°"),
            "base_bandwidth" => fmt_opt(b.bandwidth, 2, " Hz"),
            "base_peak" => fmt_opt(b.peak, 1, " dB"),
        )
    } else {
        i18n::tr!(
            "be.lt_tune.recommendation.none_eligible",
            "gm" => fmt_opt(base_summary.gm, 1, " dB"),
            "pm" => fmt_opt(base_summary.pm, 1, "°"),
            "bandwidth" => fmt_opt(base_summary.bandwidth, 2, " Hz"),
            "peak" => fmt_opt(base_summary.peak, 1, " dB"),
        )
    };

    // ---- warnings from metrics ----
    {
        let rate_gm = metrics
            .pointer("/rate_loop/open_loop/gain_margin_db")
            .and_then(|v| v.as_f64());
        let rate_pm = metrics
            .pointer("/rate_loop/open_loop/phase_margin_deg")
            .and_then(|v| v.as_f64());
        let rate_pc = metrics
            .pointer("/rate_loop/open_loop/phase_crossover_hz")
            .and_then(|v| v.as_f64());
        match rate_gm {
            Some(g) if g < 0.0 => warnings.push(i18n::tr!(
                "be.lt_tune.warn.predicted_rate_gm_negative",
                "hz" => format!("{:.2}", rate_pc.unwrap_or(f64::NAN)),
                "gm" => format!("{g:.1}")
            )),
            Some(g) if g < 6.0 => warnings.push(i18n::tr!(
                "be.lt_tune.warn.predicted_rate_gm_low",
                "gm" => format!("{g:.1}"),
                "hz" => format!("{:.2}", rate_pc.unwrap_or(f64::NAN))
            )),
            _ => {}
        }
        if rate_pm.is_none() {
            warnings.push(i18n::tr!(
                "be.lt_tune.warn.rate_pm_unavailable",
                "lo" => METRIC_LO,
                "hi" => METRIC_HI
            ));
        } else if let Some(pm) = rate_pm {
            let gc = metrics
                .pointer("/rate_loop/open_loop/crossover_hz")
                .and_then(|v| v.as_f64());
            if pm < 35.0 {
                warnings.push(i18n::tr!(
                    "be.lt_tune.warn.predicted_rate_pm_low",
                    "pm" => format!("{pm:.1}"),
                    "hz" => format!("{:.2}", gc.unwrap_or(f64::NAN))
                ));
            }
        }
        let coh_rate = metrics
            .pointer("/coherence/rate_ctrl/mean")
            .and_then(|v| v.as_f64());
        if let Some(c) = coh_rate {
            if c < 0.6 {
                warnings.push(i18n::tr!(
                    "be.lt_tune.warn.rate_coherence_low",
                    "c" => format!("{c:.2}")
                ));
            }
        }
        let coh_att = metrics
            .pointer("/coherence/att_ctrl/mean")
            .and_then(|v| v.as_f64());
        if let Some(c) = coh_att {
            if c < 0.5 {
                warnings.push(i18n::tr!(
                    "be.lt_tune.warn.att_coherence_low",
                    "c" => format!("{c:.2}")
                ));
            }
        }
        let fit_rate = metrics
            .pointer("/fit/rate_ctrl/rms_error_db")
            .and_then(|v| v.as_f64());
        if let Some(r) = fit_rate {
            if r > 3.0 {
                warnings.push(i18n::tr!(
                    "be.lt_tune.warn.rate_fit_rms_high",
                    "r" => format!("{r:.1}")
                ));
            }
        }
        let nwin = (loaded.n_used.saturating_sub(window_size)) / (window_size / 2).max(1) + 1;
        if loaded.n_used >= window_size && nwin < 4 {
            warnings.push(i18n::tr!(
                "be.lt_tune.warn.few_fft_windows",
                "nwin" => nwin
            ));
        }
        if axis == Axis::Yaw && vehicle != Vehicle::PlaneFw {
            warnings.push(i18n::tr!("be.lt_tune.warn.yaw_pilot_ctrl_reference_only"));
        }
    }

    // ---- assemble top-level curves & warnings for non-finite values ----
    ctl.report(&i18n::tr!("be.lt_tune.report.assemble_output"), 92.0);
    let mut nonfinite = 0usize;
    let fft_nwin = (loaded.n_used - window_size) / (window_size / 2) + 1;
    let thinned = num_bins > MAX_POINTS;
    let freq_out: Vec<Value> = if thinned {
        thin_f64(&freq).into_iter().map(num_or_null).collect()
    } else {
        freq.iter().map(|&x| num_or_null(x)).collect()
    };
    let measured_obj = json!({
        "bare_ac": curve_json(&measured.bare_ac, true, &mut nonfinite),
        "rate_ctrl": curve_json(&measured.rate_ctrl, true, &mut nonfinite),
        "att_ctrl": curve_json(&measured.att_ctrl, true, &mut nonfinite),
        "pilot_ctrl": curve_json(&measured.pilot_ctrl, true, &mut nonfinite),
        "drb": curve_json(&measured.drb, true, &mut nonfinite),
        "sys_bl": curve_json(&measured.sys_bl, true, &mut nonfinite),
    });
    let coherence_obj = json!({
        "bare_ac": coh_json(&measured.coh_bare_ac, &mut nonfinite),
        "rate_ctrl": coh_json(&measured.coh_rate_ctrl, &mut nonfinite),
        "att_ctrl": coh_json(&measured.coh_att_ctrl, &mut nonfinite),
        "pilot_ctrl": coh_json(&measured.coh_pilot_ctrl, &mut nonfinite),
        "drb": coh_json(&measured.coh_drb, &mut nonfinite),
        "sys_bl": coh_json(&measured.coh_sys_bl, &mut nonfinite),
    });
    let predicted_obj = json!({
        "rate_ctrl": curve_json(&predicted.rate_ctrl, true, &mut nonfinite),
        "att_ctrl_ff": curve_json(&predicted.att_ctrl_ff, true, &mut nonfinite),
        "att_ctrl_nff": curve_json(&predicted.att_ctrl_nff, true, &mut nonfinite),
        "pilot_ctrl": curve_json(&predicted.pilot_ctrl, true, &mut nonfinite),
        "drb": curve_json(&predicted.drb, true, &mut nonfinite),
        "att_stab": curve_json(&predicted.att_stab, true, &mut nonfinite),
        "rate_stab": curve_json(&predicted.rate_stab, true, &mut nonfinite),
        "sys_stab": curve_json(&predicted.sys_stab, true, &mut nonfinite),
    });
    let open_loop_obj = json!({
        "rate_ctrl": curve_json(&predicted.open_rate, true, &mut nonfinite),
        "att_ctrl": curve_json(&predicted.open_att, true, &mut nonfinite),
    });
    if nonfinite > 0 {
        warnings.push(i18n::tr!(
            "be.lt_tune.warn.nonfinite_bins",
            "nonfinite" => nonfinite
        ));
    }
    warnings.dedup();

    let runs_json: Vec<Value> = runs
        .iter()
        .enumerate()
        .map(|(i, (a, b, ax))| {
            json!({
                "run": i,
                "axis": ax.map(|a| if a.fract() == 0.0 { json!(a as i64) } else { json!(a) }).unwrap_or(Value::Null),
                "axis_name": ax.and_then(Axis::from_sid_axis).map(|x| x.as_str()),
                "start_s": a,
                "end_s": b,
            })
        })
        .collect();

    let sid_axis_json = match run_sid_axis {
        Some(a) if a.fract() == 0.0 => json!(a as i64),
        Some(a) => json!(a),
        None => Value::Null,
    };
    let result = json!({
        "schema": 1,
        "kind": "analytic_tune",
        "vehicle": vehicle.as_str(),
        "axis": axis.as_str(),
        "sid_axis": sid_axis_json,
        "sid_run": sid_run,
        "use_attitude": use_attitude,
        "attitude_message": loaded.att_message,
        "time_window": {
            "start_s": start_s,
            "end_s": end_s,
            "samples": loaded.n_used,
            "rate_samples": loaded.rate_samples,
            "duration_s": loaded.duration_s,
        },
        "fft": {
            "window_size": window_size,
            "overlap": 0.5,
            "window_spacing": window_size / 2,
            "num_windows": fft_nwin,
            "sample_rate_hz": loaded.sample_rate,
            "freq_step_hz": loaded.sample_rate / window_size as f64,
            "num_bins": num_bins,
            "max_points": MAX_POINTS,
            "thinned": thinned,
        },
        "sids": { "run": sid_run, "runs": runs_json },
        "freq_hz": freq_out,
        "measured": measured_obj,
        "coherence": coherence_obj,
        "predicted": predicted_obj,
        "open_loop": open_loop_obj,
        "metrics": metrics,
        "params": {
            "overrides": overrides_to_json(&top_overrides),
            "effective": form_to_json(&effective_form),
            "changed": changed_json(&baseline_form, &effective_form),
            "resolved": {
                "pid_rate_hz": form_get(&effective_form, "SCHED_LOOP_RATE"),
                "gyro_sample_rate_hz": form_get(&effective_form, "GyroSampleRate"),
                "aspeed": loaded.aspeed,
                "eas2tas": loaded.eas2tas,
            },
        },
        "candidates": candidate_entries,
        "recommendation": {
            "candidate": pick,
            "reason": reason,
            "advisory": true,
        },
        "warnings": warnings,
    });
    ctl.report(&i18n::tr!("be.lt_tune.report.done"), 100.0);
    Ok(result)
}
