//! AirspeedFit — 飞行中空速比（ARSPD_RATIO）批量校准（原生 Rust 重写）。
//!
//! ## 对标来源（GPL-3.0-only）
//!
//! 上游 ArduPilot WebTools，固定 commit 6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49（见 docs/NATIVE-ANALYSIS.md）：
//!
//! - AirspeedFit/airspeedfit_core.js（SHA-256 d65d8f4d45016a312625f843bcb95648c1e6b056c0191dd9f317273af2e88524）：
//!   物理常数、EAS2TAS、auto_window、常风 Gauss-Newton 拟合、2 状态风 EKF+RTS 平滑器、
//!   风/尺度交替迭代的多传感器联合拟合、常数风可观测性告警。
//! - AirspeedFit/airspeedfit.js（SHA-256 2b6a270454fdf65f555528802e909c9e0523ff56c8143093b9d2888408db93d3）：
//!   日志适配（ARSP/XKF1/NKF1/XKF2/NKF2/BARO/POS/STAT/ATT/PARM）、自动时间窗与取整、
//!   温度源（ISA/BARO.GndTemp/自定义）、公共时间网格插值、前后对比 RMS、.param 导出顺序与格式。
//! - AirspeedFit/index.html：默认 q 滑块位置 -1.5 → q = 10^-1.5（core 里的 DEFAULT_Q_WIND=0.02
//!   只在调用方不传 q 时生效，页面总会传滑块值，所以本实现默认取 10^-1.5）。
//! - AirspeedFit/params.json：导出参数 ARSPD_RATIO / ARSPD2_RATIO（ARSPD_USE、ARSPD_DEVID 等仅展示）。
//! - Libraries/Array_Math.js：linear_interp（首尾夹紧、线性插值）；Libraries/Param_Helpers.js：param_to_string。
//!
//! 本文件是独立 Rust 重写，不含上游 JS/页面/资源；修改与差异见文末「已知未实现 / 差异」。
//!
//! ## 算法要点
//!
//! 1. **空速计模型**（与 ArduPilot 一致）：EAS = sqrt(Δp · ARSPD_RATIO)，TAS = EAS · EAS2TAS；
//!    EAS2TAS = sqrt(rho_SSL / rho)，rho = P / (R · T)，T = T_ground − L · RelHomeAlt（POS）。
//!    记 u = sqrt(Δp) · EAS2TAS（ratio=1 时的真空速），k = sqrt(ARSPD_RATIO)，TAS = k·u。
//! 2. **数据对齐**：以第 1 个空速计实例（实例号最小）的 ARSP 时间戳为目标网格；窗口边界照抄上游
//!    find_start_index（最后一个 time < start 的下标）与 find_end_index（最后一个 time <= end 的下标 + 1），
//!    切片为 [start, end+1)，即末点多纳入 1 个采样（上游 quirk，黄金一致）。XKF/NKF 速度、BARO 静压、
//!    POS 高度、XKF2/NKF2 风、各空速计 Δp 都按 linear_interp 插到该网格；只保留所有空速计 Δp > 0 且
//!    数值有限的样本。
//! 3. **自动时间窗**：在 STAT.isFlying==1 的飞行跨度内取第 1 个空速计 Δp 的均值，阈值 = 0.25·均值；
//!    窗口首末 = 飞行跨度内 Δp > 阈值的首末时刻；随后 TimeStart=floor(start)、TimeEnd=ceil(end)。
//!    无 STAT 时飞行跨度取空速数据起止。显式 time_start_s/time_end_s 优先（不再取整）。
//! 4. **常风拟合（每传感器，作为初值与可观测性诊断）**：最小化 Σ(|Vg − W| − k·u)²，未知 [Wn, We, k]；
//!    Gauss-Newton 20 次迭代（步长范数 < 1e-9 停），初值 W=0、k=mean(|Vg|/u)；3x3 法方程解；协方差
//!    = inv(JᵀJ)·σ²（σ² = RSS/max(n−3,1)），ratio_stderr = 2k·sqrt(cov[2][2])。地面航向圆标准差
//!    <= course_spread_warn_deg（默认 10°）、ratio_stderr/ratio >= ratio_stderr_frac_warn（默认 0.1）
//!    或 k<=0 时给出告警。
//! 5. **时变风联合拟合（最终 ratio）**：先按中位采样间隔与 target_rate_hz（默认 2 Hz）、max_samples
//!    （默认 8000）抽稀到公共网格（stride = max(round((1/目标频率)/dt), ceil(n/上限))）。然后交替迭代：
//!    (a) 固定各传感器 k，传感器平均真空速 avgTAS = mean_s(k_s·u_s)，用 2 状态风 [Wn,We] 随机游走
//!        EKF + RTS 平滑器（过程噪声 q_wind，量测噪声 r_meas，初值 x0=常风拟合均值风、P0=25·I，
//!        内层线性化 5 次，Joseph 形式协方差）平滑风轨迹；
//!    (b) 固定风轨迹，D = |Vg − W|，每个传感器闭式解 k_s = Σ D·u_s / Σ u_s²；
//!    重复至 maxdelta < tol（默认 1e-4）或 max_outer（默认 6）轮。最终 D、pred、resid、RMS、
//!    ratio_stderr = 2k·sqrt((RSS/max(n−1,1))/Σu²)、风漂移 wind_drift 与 1σ 带由最终轨迹给出。
//! 6. **温度源**：默认 ISA（T = 15 − 0.0065·field_elevation，field_elevation 取 POS.Alt 在
//!    flight_lo 时刻的插值；按页面的 toFixed(0) 取整后作为 ground_temp）。可选 baro（BARO.GndTemp
//!    在 field_time 的插值）或 custom（ground_temp_c）。不联网查询 Open-Meteo；无 METAR（Carbonix 专用）。
//! 7. **导出**：每个有效传感器输出 ratio 四舍五入到 3 位小数；.param 行 NAME,VALUE\n，VALUE 用
//!    JS Number.toString 风格（去尾零）；超出典型范围 1.0..3.0 给 warning（仍导出）。
//! 8. **曲线数据**：Expected/Before/After 曲线、残差、风轨迹 ±1σ、EKF 风叠加、RMS 条形、飞行数据
//!    曲线都在结果里按 ≤2000 点等距抽稀输出。
//!
//! ## 输入参数（params JSON 对象）
//!
//! | 参数 | 缺省 | 说明 |
//! |---|---|---|
//! | time_start_s / time_end_s | 自动窗（floor/ceil） | 分析时间窗（秒，日志时间轴）；显式给出时直接使用；两个都给时必须 end > start |
//! | ground_temp_c | 无（用温度源） | 地面气温 ℃（-80..60）；给出即视为 custom，优先于 temperature_source |
//! | temperature_source | "isa" | "isa" / "baro" / "custom"；"openmeteo"/"metar" 离线不支持 → BadParams |
//! | q_wind | 10^-1.5 ≈ 0.0316228 | 风随机游走过程噪声 (m/s)/√s，[0, 10]（页面滑块为 log10(q) ∈ [-3,0]） |
//! | velocity_source | 第一个可用源 | "EKF3 core 0" / "EKF3 core 1" / "EKF2 core 0"… 或 sources 下标（数字） |
//! | target_rate_hz | 2.0 | 联合拟合抽稀后的目标采样率（(0, 100]） |
//! | max_samples | 8000 | 联合拟合最多样本数（4..20000） |
//! | wind_iters | 5 | 风平滑器内层线性化次数（1..100） |
//! | max_outer | 6 | 风/尺度交替外层次数（1..100） |
//! | tol | 1e-4 | 外层 k 收敛阈值 |
//! | r_meas | 无 | 量测噪声 m/s；缺省 max(mean(常风残差 RMS), 0.3)（同上游） |
//! | course_spread_warn_deg | 10.0 | 航向变化告警阈值（度） |
//! | ratio_stderr_frac_warn | 0.1 | 空速比相对标准误告警阈值 |
//! | include_flight_data | true | 是否输出飞行数据曲线（空速/地速/高度/滚转） |
//!
//! 未知键忽略；null 等同缺省。非法类型/越界一律 ToolError::BadParams（中文原因）。
//! 日志缺少 ARSP/XKF1(NKF1)/BARO/POS 等必要数据 → ToolError::Internal（中文原因）。
//! 窗口内有效样本 < 4 不报错：status="insufficient_samples"、fit=null、ratio=null、param_export 为空。
//!
//! ## 结果 JSON（data）
//!
//! - schema: 1；kind: "airspeed_fit"；status: "ok" | "insufficient_samples"。
//! - time_window: {start_s, end_s（实际使用的 TimeStart/TimeEnd）, auto: bool, auto_start_s, auto_end_s
//!   （自动窗原始值，null 表示未计算/失败）, auto_mean_dp_pa（飞行跨度内 Δp 均值）, default_start_s,
//!   default_end_s（floor/ceil 后）, requested: {time_start_s, time_end_s}}。
//! - log: {start_time_s, end_time_s（空速数据起止）, flight_lo_s, flight_hi_s（STAT.isFlying 首末，可 null）,
//!   field_elevation_m, field_time_s, takeoff: {lat, lng} | null, baro_samples, pos_samples,
//!   combined: {n_keep, start_s, end_s, has_ekf_wind}}。
//! - temperature: {source: "isa"|"baro"|"custom", ground_temp_c, isa_ground_temp_c（未取整 ISA 值）,
//!   isa_display_c（toFixed(0) 后）, baro_gnd_temp_c, field_elevation_m, field_time_s,
//!   density_altitude_m, avg_eas2tas, avg_eas2tas_pct, debug: {field_elevation_m, density_altitude_m,
//!   avg_eas2tas_pct}}（后三项对应页面温度调试读数；非有限为 null）。
//! - sources: [{name, family: "XKF1"|"NKF1", core, has_ekf_wind, n_samples}]（供前端下拉）。
//! - velocity_source: {name, family, core, has_ekf_wind, n_samples}（实际使用）。
//! - sensors[]（每个有数据的 ARSP 实例，按实例号升序）：
//!   - instance, index, ratio_name（ARSPD_RATIO/ARSPD2_RATIO…）, use_name, current_ratio（PARM 末值）,
//!     use: bool|null, devid（原始参数值，未解码设备名）, health_all_one: bool, is_primary: bool,
//!     start_time_s, end_time_s, n_samples, diff_press: {min_pa, max_pa}。
//!   - ratio（联合拟合 ARSPD_RATIO）, k=sqrt(ratio), ratio_stderr（1σ）, residual_rms_ms（拟合后残差 RMS）,
//!     residual_mean_ms（拟合后残差均值）, rms_before_ms / mean_before_ms（用日志当前 ratio 的残差
//!     RMS/均值；无有效 current_ratio 时为 null）, ratio_before, delta_pct = 100·(ratio−current)/current,
//!     delta_pct_display（"+24.2" 样式，上游一位小数）, ratio_round（+ratio.toFixed(3)）,
//!     ratio_display（"2.485"）, ratio_round_value? 不使用。
//!   - seed: 常风拟合诊断 {ratio, k, ratio_stderr, wind_ne: [Wn, We], residual_rms_ms, n_samples,
//!     course_spread_deg, warnings: [中文], non_positive_ratio, weak_course_variation,
//!     ratio_weakly_determined}；不足 4 样本或非有限时为 null。
//!   - series: {u, pred, resid, pred_before, resid_before} 与 fit.time_s 等长（≤2000 点）；
//!     pred_before/resid_before 无 current_ratio 时为 null。单位 m/s。
//!   - warnings: 该传感器的可观测性告警（中文）。
//! - fit: {iterations（外层实际轮数）, n_samples（抽稀后参与拟合的样本数，未抽稀输出前）,
//!   series_points（输出数组长度）, dt_s, stride, target_rate_hz, q_wind, r_meas,
//!   wind_drift_ms, wind_mean_ne: [Wn, We], time_s[], wind_n[], wind_e[], wind_sigma_n[],
//!   wind_sigma_e[], measured_tas_ms[]（D = |Vg−W|，Expected 曲线）, ekf_wind_n[]/ekf_wind_e[]（可 null）}；
//!   insufficient_samples 时 fit=null。数组均等距抽稀到 ≤2000 点。
//! - param_export: {filename: "AirspeedFit.param", text（NAME,VALUE\n 文本；无有效 ratio 为空串）,
//!   params: {参数名: 数值}, out_of_typical_range: [参数名], warnings: [中文], available: bool}。
//! - flight_data（include_flight_data=true 时）: {airspeed: [{sensor, instance, time_s[], airspeed_ms[]}],
//!   ground_speed: {time_s[], value_ms[]}（source[0] 的 hypot(VN,VE)，同上游）, altitude:
//!   {time_s[], value_m[]}（POS.RelHomeAlt）, roll: {time_s[], value_deg[]}|null}；每条 ≤2000 点。
//! - warnings: [中文]（自动窗回退、非有限样本跳过、可观测性告警去重等）。
//!
//! ## 已知未实现 / 差异
//!
//! - **Open-Meteo 网络温度查询未实现**（不联网）：默认走页面在断网时的 ISA 回退（地面温度取 ISA@field
//!   elevation 后 toFixed(0) 的整数，与 WebTools 离线页面一致）；BARO.GndTemp 与 custom 可选。
//!   Carbonix 专用的 GCS:WX / METAR 温度源未移植；设备 ID 解码（DecodeDevID）未移植，只给 devid 原值。
//! - 与上游页面一致的 quirk：自动窗取整后 combined 切片末点多纳入 1 个采样；find_start_index 对首个
//!   sample 的边界处理；q 默认值取页面滑块 10^-1.5 而非 core 的 DEFAULT_Q_WIND=0.02。
//! - linear_interp 假设查询时间单调不减（ARSP 时间轴升序）；上游指针实现同样只对升序有效。上游对
//!   非升序会留 undefined→NaN，本实现用二分查找（升序下与上游逐点等价）。
//! - 数值保护（正确性优先）：上游可能把 NaN/Infinity 带进结果；本实现对非有限插值/静压/温度样本
//!   直接跳过并写 warnings，对非有限结果字段输出 null（不输出 NaN/Infinity），常数风拟合若出现
//!   非有限初值/解则返回 Internal。
//! - 样本不足（n_keep < 4）时页面保留旧图/显示 "not enough valid samples"；本实现返回
//!   status="insufficient_samples"、fit=null、ratio=null、param_export 空，不报错。
//! - 多传感器：按实例号升序；ARSP 无实例字段时按单实例 0 处理（上游会因缺 instances 报无数据，
//!   本实现放宽为兼容）。XKF2/NKF2 的 EKF 风仅作叠加曲线（缺失时 ekf_wind_* 为 null）。
//! - 未移植 Plotly 图形本身、Open In、设备名解码、页面交互（滑块/缩放联动）；输出为等价数据。
//! - 可观测性告警文本为中文改写（保留相同触发条件与数值），另给结构化布尔字段；黄金用例均为无告警。
//! - 黄金验收仅覆盖真实日志 data/logs/sample.bin（本机唯一带 ARSP 实例数据的日志；其余样本 ARSP
//!   无实例数据，WebTools 页面也报 "No airspeed (ARSP) data in log"）。多传感器、告警、负 ratio 等
//!   仅合成数据单测。
#![allow(clippy::needless_range_loop)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::doc_overindented_list_items)]

use std::collections::BTreeSet;

use logparse::LogFile;
use serde_json::{Map, Value, json};

use crate::{Ctl, ToolError};

// ---------------------------------------------------------------------------
// 常数（与上游 airspeedfit_core.js 一致）
// ---------------------------------------------------------------------------

const SSL_AIR_DENSITY: f64 = 1.225; // kg/m^3 海平面标准密度
const ISA_GAS_CONSTANT: f64 = 287.05; // J/(kg·K)
const ISA_LAPSE_RATE: f64 = 0.0065; // K/m
const C_TO_KELVIN: f64 = 273.15;
const ISA_SSL_TEMP_K: f64 = 288.15; // 15 ℃
const STANDARD_GRAVITY: f64 = 9.80665;

/// core 里的缺省风过程噪声；页面总会传滑块值（默认 -1.5 → 10^-1.5），所以只作为底层常数保留。
#[allow(dead_code)]
const DEFAULT_Q_WIND: f64 = 0.02;
/// 页面 q 滑块默认位置 -1.5 → q = 10^-1.5（与 JS Math.pow(10,-1.5) 同值）。
const DEFAULT_Q_WIND_UI: f64 = 0.031_622_776_601_683_79;
const RATIO_TYPICAL_RANGE: (f64, f64) = (1.0, 3.0);
const MAX_SERIES_POINTS: usize = 2000;

// ---------------------------------------------------------------------------
// 物理与数值小工具
// ---------------------------------------------------------------------------

fn isa_temperature_at_alt_c(alt_m: f64) -> f64 {
    (ISA_SSL_TEMP_K - C_TO_KELVIN) - ISA_LAPSE_RATE * alt_m
}

fn air_temperature_c(ground_temp_c: f64, rel_alt_m: f64) -> f64 {
    ground_temp_c - ISA_LAPSE_RATE * rel_alt_m
}

/// sqrt(rho_ssl / rho)，rho = P/(R·T)；对应 AP_Baro::get_EAS2TAS_simple。
fn eas2tas(static_pressure_pa: f64, temperature_c: f64) -> f64 {
    let temp_k = temperature_c + C_TO_KELVIN;
    let rho = static_pressure_pa / (ISA_GAS_CONSTANT * temp_k);
    (SSL_AIR_DENSITY / rho).sqrt()
}

fn density_altitude_m(e2t: f64) -> f64 {
    let n = STANDARD_GRAVITY / (ISA_GAS_CONSTANT * ISA_LAPSE_RATE) - 1.0;
    let rho_ratio = 1.0 / (e2t * e2t);
    (ISA_SSL_TEMP_K / ISA_LAPSE_RATE) * (1.0 - rho_ratio.powf(1.0 / n))
}

/// JS Math.floor / ceil / round 语义（参数均为非负时间/步长）。
fn js_floor(x: f64) -> f64 {
    x.floor()
}
fn js_ceil(x: f64) -> f64 {
    x.ceil()
}
fn js_round(x: f64) -> f64 {
    x.round()
}

/// JS Number(x).toFixed(0) 的常用情形：对普通有限数四舍五入（.5 远离零）。
fn js_to_fixed0(x: f64) -> f64 {
    if x >= 0.0 {
        (x + 0.5).floor()
    } else {
        -((-x + 0.5).floor())
    }
}

/// 上游 Libraries/Array_Math.js 的 linear_interp：查询 <= 首点取首值，>= 末点取末值，中间线性插值。
/// 实现改用二分查找（对单调不减的查询与上游指针逐点等价；上游对非单调查询会留下 NaN）。
fn linear_interp(values: &[f64], index: &[f64], query: &[f64]) -> Vec<f64> {
    let n = query.len();
    let mut ret = vec![f64::NAN; n];
    if index.is_empty() || values.is_empty() {
        return ret;
    }
    let last = index.len().min(values.len()) - 1;
    for (k, &q) in query.iter().enumerate() {
        if !q.is_finite() {
            ret[k] = f64::NAN;
            continue;
        }
        if q <= index[0] {
            ret[k] = values[0];
            continue;
        }
        if q >= index[last] {
            ret[k] = values[last];
            continue;
        }
        if last == 0 {
            ret[k] = values[0];
            continue;
        }
        // 找最后一个 i <= last-1 使 index[i] <= q（等价于第一个 j>=1 使 index[j] > q，i=j-1）。
        let mut a = 1usize;
        let mut b = last;
        while a < b {
            let m = a + (b - a) / 2;
            if index[m] > q {
                b = m;
            } else {
                a = m + 1;
            }
        }
        let i = a - 1;
        let denom = index[i + 1] - index[i];
        let ratio = if denom == 0.0 {
            0.0
        } else {
            (q - index[i]) / denom
        };
        ret[k] = values[i] + (values[i + 1] - values[i]) * ratio;
    }
    ret
}

/// 等距抽稀索引：从 0 开始每隔 stride 取一个，最多 max_points 个（覆盖样本尽量均匀）。
fn sample_indices(n: usize, max_points: usize) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    let stride = n.div_ceil(max_points.max(1)).max(1);
    (0..n).step_by(stride).collect()
}

fn sanitize_num(v: f64) -> Value {
    if v.is_finite() { json!(v) } else { Value::Null }
}

fn sanitize_arr(vals: &[f64]) -> Value {
    Value::Array(vals.iter().map(|v| sanitize_num(*v)).collect())
}

/// 3x3 线性方程组（部分主元高斯消元）；奇异/非有限返回 None（对应上游 ml-matrix solve 抛异常）。
fn solve3(a: [[f64; 3]; 3], b: [f64; 3]) -> Option<[f64; 3]> {
    let mut m = [[0.0f64; 4]; 3];
    for i in 0..3 {
        for j in 0..3 {
            m[i][j] = a[i][j];
        }
        m[i][3] = b[i];
    }
    for col in 0..3 {
        let mut piv = col;
        for r in (col + 1)..3 {
            if m[r][col].abs() > m[piv][col].abs() {
                piv = r;
            }
        }
        if !m[piv][col].is_finite() || m[piv][col].abs() <= 0.0 {
            return None;
        }
        if piv != col {
            m.swap(col, piv);
        }
        let d = m[col][col];
        for r in (col + 1)..3 {
            let f = m[r][col] / d;
            if f != 0.0 {
                for c in col..4 {
                    m[r][c] -= f * m[col][c];
                }
            }
        }
    }
    let mut x = [0.0f64; 3];
    for i in (0..3).rev() {
        let mut s = m[i][3];
        for j in (i + 1)..3 {
            s -= m[i][j] * x[j];
        }
        let xi = s / m[i][i];
        if !xi.is_finite() {
            return None;
        }
        x[i] = xi;
    }
    Some(x)
}

/// 3x3 求逆（Gauss-Jordan，部分主元）；奇异/非有限返回 None（对应上游 ml-matrix inverse 抛异常 → cov NaN）。
fn invert3(a: [[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let mut m = [[0.0f64; 6]; 3];
    for i in 0..3 {
        for j in 0..3 {
            m[i][j] = a[i][j];
        }
        m[i][3 + i] = 1.0;
    }
    for col in 0..3 {
        let mut piv = col;
        for r in (col + 1)..3 {
            if m[r][col].abs() > m[piv][col].abs() {
                piv = r;
            }
        }
        if !m[piv][col].is_finite() || m[piv][col].abs() <= 0.0 {
            return None;
        }
        if piv != col {
            m.swap(col, piv);
        }
        let d = m[col][col];
        for c in 0..6 {
            m[col][c] /= d;
        }
        for r in 0..3 {
            if r == col {
                continue;
            }
            let f = m[r][col];
            if f != 0.0 {
                for c in 0..6 {
                    m[r][c] -= f * m[col][c];
                }
            }
        }
    }
    let mut inv = [[0.0f64; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let v = m[i][3 + j];
            if !v.is_finite() {
                return None;
            }
            inv[i][j] = v;
        }
    }
    Some(inv)
}

// ---------------------------------------------------------------------------
// 日志读取
// ---------------------------------------------------------------------------

fn find_field(log: &LogFile, msg: &str, wanted: &str) -> Option<String> {
    let fmt = log.format_by_name(msg)?;
    fmt.fields
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case(wanted))
        .map(|f| f.name.clone())
}

/// 实例字段：I → Inst → Instance → C → Core（ArduPilot 实际约定：ARSP.I、XKF1.C、BARO.I…）。
fn instance_field(log: &LogFile, msg: &str) -> Option<String> {
    let fmt = log.format_by_name(msg)?;
    for cand in ["I", "Inst", "Instance", "C", "Core"] {
        if let Some(f) = fmt
            .fields
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(cand))
        {
            return Some(f.name.clone());
        }
    }
    None
}

fn instance_ids(log: &LogFile, msg: &str) -> Vec<u32> {
    let Some(fmt) = log.format_by_name(msg) else {
        return Vec::new();
    };
    let type_id = fmt.type_id;
    let Some(inst_name) = instance_field(log, msg) else {
        return if log.messages.iter().any(|m| m.type_id == type_id) {
            vec![0]
        } else {
            Vec::new()
        };
    };
    let mut set = BTreeSet::new();
    for m in &log.messages {
        if m.type_id != type_id {
            continue;
        }
        if let Some(v) = log.field(m, &inst_name).and_then(|v| v.as_f64()) {
            if v.is_finite() {
                let i = v.round() as i64;
                if i >= 0 {
                    set.insert(i as u32);
                }
            }
        }
    }
    set.into_iter().collect()
}

struct InstanceSeries {
    time: Vec<f64>,
    cols: Vec<Vec<f64>>,
}

/// 读取某消息（按实例过滤；inst=None 表示不过滤）的若干字段，时间换算成秒。
/// 任一必需字段缺失 → None；行内任一字段缺失/非有限 → 跳过该行（与上游把 NaN 带进拟合不同，见头注释）。
fn read_instance_series(
    log: &LogFile,
    msg: &str,
    inst: Option<u32>,
    fields: &[&str],
) -> Option<InstanceSeries> {
    let fmt = log.format_by_name(msg)?;
    let type_id = fmt.type_id;
    let inst_name = instance_field(log, msg);
    let mut names = Vec::with_capacity(fields.len());
    for f in fields {
        names.push(find_field(log, msg, f)?);
    }
    let mut time = Vec::new();
    let mut cols: Vec<Vec<f64>> = (0..fields.len()).map(|_| Vec::new()).collect();
    for m in &log.messages {
        if m.type_id != type_id {
            continue;
        }
        if let Some(want) = inst {
            match &inst_name {
                Some(n) => {
                    let v = log.field(m, n).and_then(|v| v.as_f64());
                    let hit =
                        matches!(v, Some(x) if x.is_finite() && x.round() as i64 == want as i64);
                    if !hit {
                        continue;
                    }
                }
                None => {
                    if want != 0 {
                        continue;
                    }
                }
            }
        }
        let t = m.time_us as f64 * 1e-6;
        let mut row = Vec::with_capacity(fields.len());
        let mut ok = true;
        for n in &names {
            match log.field(m, n).and_then(|v| v.as_f64()) {
                Some(x) if x.is_finite() => row.push(x),
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        time.push(t);
        for (k, v) in row.into_iter().enumerate() {
            cols[k].push(v);
        }
    }
    Some(InstanceSeries { time, cols })
}

fn param_value(log: &LogFile, name: &str) -> Option<f64> {
    log.params
        .iter()
        .rev()
        .find(|(k, _)| k == name)
        .map(|(_, v)| *v)
        .filter(|v| v.is_finite())
}

struct WindSeries {
    time: Vec<f64>,
    n: Vec<f64>,
    e: Vec<f64>,
}

struct VelSource {
    name: String,
    family: &'static str,
    core: u32,
    time: Vec<f64>,
    vn: Vec<f64>,
    ve: Vec<f64>,
    vd: Vec<f64>,
    wind: Option<WindSeries>,
}

fn read_velocity_sources(log: &LogFile) -> Vec<VelSource> {
    let mut out = Vec::new();
    for (p1, p2, label) in [("XKF1", "XKF2", "EKF3"), ("NKF1", "NKF2", "EKF2")] {
        for core in instance_ids(log, p1) {
            let Some(s) = read_instance_series(log, p1, Some(core), &["VN", "VE", "VD"]) else {
                continue;
            };
            if s.time.is_empty() {
                continue;
            }
            let wind = if log.format_by_name(p2).is_some() && instance_ids(log, p2).contains(&core)
            {
                read_instance_series(log, p2, Some(core), &["VWN", "VWE"]).and_then(|w| {
                    if w.time.is_empty() {
                        None
                    } else {
                        Some(WindSeries {
                            time: w.time,
                            n: w.cols[0].clone(),
                            e: w.cols[1].clone(),
                        })
                    }
                })
            } else {
                None
            };
            out.push(VelSource {
                name: format!("{label} core {core}"),
                family: p1,
                core,
                time: s.time,
                vn: s.cols[0].clone(),
                ve: s.cols[1].clone(),
                vd: s.cols[2].clone(),
                wind,
            });
        }
    }
    out
}

struct Sensor {
    instance: u32,
    time: Vec<f64>,
    dpress: Vec<f64>,
    airspeed: Vec<f64>,
    health: Vec<f64>,
    primary: Option<Vec<f64>>,
    ratio_name: String,
    use_name: String,
    current_ratio: Option<f64>,
    use_param: Option<f64>,
    devid: Option<f64>,
}

struct BaroData {
    time: Vec<f64>,
    press: Vec<f64>,
    gnd_temp: Option<(Vec<f64>, Vec<f64>)>,
}

struct PosData {
    time: Vec<f64>,
    rel_alt: Vec<f64>,
    alt: Vec<f64>,
    lat: Option<Vec<f64>>,
    lng: Option<Vec<f64>>,
}

struct AttData {
    time: Vec<f64>,
    roll: Vec<f64>,
}

// ---------------------------------------------------------------------------
// 自动时间窗 / 常风拟合
// ---------------------------------------------------------------------------

struct AutoWindow {
    start: f64,
    end: f64,
    mean_dp: f64,
}

fn auto_window(
    t: &[f64],
    dpress: &[f64],
    flight_lo: f64,
    flight_hi: f64,
) -> Result<AutoWindow, String> {
    let mut sum = 0.0;
    let mut n = 0usize;
    for i in 0..t.len().min(dpress.len()) {
        if t[i] < flight_lo || t[i] > flight_hi {
            continue;
        }
        sum += dpress[i];
        n += 1;
    }
    if n == 0 {
        return Err("no differential-pressure samples within the flight span".into());
    }
    let mean_dp = sum / n as f64;
    let threshold = 0.25 * mean_dp;
    let mut i0: Option<usize> = None;
    let mut i1: usize = 0;
    for i in 0..t.len().min(dpress.len()) {
        if t[i] < flight_lo || t[i] > flight_hi {
            continue;
        }
        if dpress[i] > threshold {
            if i0.is_none() {
                i0 = Some(i);
            }
            i1 = i;
        }
    }
    let Some(i0) = i0 else {
        return Err("DiffPress never exceeds a quarter of its flight mean".into());
    };
    Ok(AutoWindow {
        start: t[i0],
        end: t[i1],
        mean_dp,
    })
}

fn course_spread_deg(vn: &[f64], ve: &[f64]) -> f64 {
    let n = vn.len().min(ve.len());
    if n == 0 {
        return 0.0;
    }
    let mut sc = 0.0;
    let mut ss = 0.0;
    for i in 0..n {
        let ang = ve[i].atan2(vn[i]);
        sc += ang.cos();
        ss += ang.sin();
    }
    let mut r = (sc / n as f64).hypot(ss / n as f64);
    r = r.clamp(1e-9, 1.0);
    let circ_std = (-2.0 * r.ln()).sqrt();
    circ_std * 180.0 / std::f64::consts::PI
}

struct RefineResult {
    wn: f64,
    we: f64,
    k: f64,
    residual_rms: f64,
    cov: [[f64; 3]; 3],
}

/// Gauss-Newton：残差 r = |Vg − W| − k·u，参数 [Wn, We, k]。
fn refine(
    vn: &[f64],
    ve: &[f64],
    vd: &[f64],
    u: &[f64],
    wn: f64,
    we: f64,
    k: f64,
    iters: usize,
    tol: f64,
    ctl: &Ctl<'_>,
) -> Result<RefineResult, ToolError> {
    let n = u.len();
    let mut p = [wn, we, k];
    for _ in 0..iters {
        ctl.checkpoint()?;
        let mut jtj = [[0.0f64; 3]; 3];
        let mut jtr = [0.0f64; 3];
        for i in 0..n {
            let dn = vn[i] - p[0];
            let de = ve[i] - p[1];
            let mut d = (dn * dn + de * de + vd[i] * vd[i]).sqrt();
            if d < 1e-6 {
                d = 1e-6;
            }
            let ri = d - p[2] * u[i];
            let j = [-dn / d, -de / d, -u[i]];
            for a in 0..3 {
                jtr[a] += j[a] * ri;
                for b in 0..3 {
                    jtj[a][b] += j[a] * j[b];
                }
            }
        }
        let Some(step) = solve3(jtj, jtr) else {
            break;
        };
        p = [p[0] - step[0], p[1] - step[1], p[2] - step[2]];
        if (step[0] * step[0] + step[1] * step[1] + step[2] * step[2]).sqrt() < tol {
            break;
        }
    }
    // 最终残差与协方差
    let mut rss = 0.0;
    let mut jtj = [[0.0f64; 3]; 3];
    for i in 0..n {
        let dn = vn[i] - p[0];
        let de = ve[i] - p[1];
        let mut d = (dn * dn + de * de + vd[i] * vd[i]).sqrt();
        if d < 1e-6 {
            d = 1e-6;
        }
        let ri = d - p[2] * u[i];
        rss += ri * ri;
        let j = [-dn / d, -de / d, -u[i]];
        for a in 0..3 {
            for b in 0..3 {
                jtj[a][b] += j[a] * j[b];
            }
        }
    }
    let dof = (n as f64 - 3.0).max(1.0);
    let sigma2 = rss / dof;
    let cov = match invert3(jtj) {
        Some(inv) => {
            let mut c = [[f64::NAN; 3]; 3];
            for a in 0..3 {
                for b in 0..3 {
                    c[a][b] = inv[a][b] * sigma2;
                }
            }
            c
        }
        None => [[f64::NAN; 3]; 3],
    };
    Ok(RefineResult {
        wn: p[0],
        we: p[1],
        k: p[2],
        residual_rms: (rss / n as f64).sqrt(),
        cov,
    })
}

#[derive(Clone)]
struct CalOpts {
    course_spread_warn_deg: f64,
    ratio_stderr_frac_warn: f64,
}

#[derive(Clone)]
struct CalResult {
    ratio: f64,
    k: f64,
    ratio_stderr: f64,
    wind_ne: [f64; 2],
    residual_rms: f64,
    n_samples: usize,
    course_spread_deg: f64,
    warnings: Vec<String>,
    non_positive_ratio: bool,
    weak_course_variation: bool,
    ratio_weakly_determined: bool,
}

/// 常风批量拟合（每传感器）：Gauss-Newton 联合解风与 k=sqrt(ratio)。
fn calibrate(
    vn: &[f64],
    ve: &[f64],
    vd: &[f64],
    u: &[f64],
    opts: &CalOpts,
    ctl: &Ctl<'_>,
) -> Result<CalResult, ToolError> {
    let n = u.len();
    if n < 4 {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.const_fit_min_samples",
            "n" => n
        )));
    }
    let mut k0sum = 0.0;
    for i in 0..n {
        let vg = (vn[i] * vn[i] + ve[i] * ve[i] + vd[i] * vd[i]).sqrt();
        k0sum += vg / u[i];
    }
    let k0 = k0sum / n as f64;
    if !k0.is_finite() {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.const_fit_initial_nonfinite"
        )));
    }
    let rf = refine(vn, ve, vd, u, 0.0, 0.0, k0, 20, 1e-9, ctl)?;
    if !rf.wn.is_finite() || !rf.we.is_finite() || !rf.k.is_finite() {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.const_fit_result_nonfinite"
        )));
    }
    let wn = rf.wn;
    let we = rf.we;
    let k = rf.k;
    let m = k * k;
    let residual_rms = rf.residual_rms;

    let var_k = rf.cov[2][2];
    let ratio_stderr = if var_k.is_finite() {
        2.0 * k * var_k.sqrt()
    } else {
        f64::NAN
    };

    let mut warnings: Vec<String> = Vec::new();
    let non_positive_ratio = !k.is_finite() || k <= 0.0;
    if non_positive_ratio {
        let ms = if m.is_finite() {
            format!("{m:.3}")
        } else {
            "NaN".to_string()
        };
        warnings.push(i18n::tr!(
            "be.lt_tune.warn.airspeed_ratio_nonpositive",
            "ms" => ms
        ));
    }

    let spread = course_spread_deg(vn, ve);
    let stderr_frac = if ratio_stderr.is_finite() && m > 0.0 {
        ratio_stderr / m
    } else {
        f64::INFINITY
    };
    let weak_course_variation = spread <= opts.course_spread_warn_deg;
    if weak_course_variation {
        warnings.push(i18n::tr!(
            "be.lt_tune.warn.weak_course_variation",
            "spread" => format!("{spread:.0}")
        ));
    }
    let ratio_weakly_determined = stderr_frac >= opts.ratio_stderr_frac_warn;
    if ratio_weakly_determined {
        warnings.push(i18n::tr!(
            "be.lt_tune.warn.ratio_uncertain",
            "pct" => format!("{:.0}", 100.0 * stderr_frac)
        ));
    }

    Ok(CalResult {
        ratio: m,
        k,
        ratio_stderr,
        wind_ne: [wn, we],
        residual_rms,
        n_samples: n,
        course_spread_deg: spread,
        warnings,
        non_positive_ratio,
        weak_course_variation,
        ratio_weakly_determined,
    })
}

// ---------------------------------------------------------------------------
// 时变风平滑器（2 状态 EKF + RTS）
// ---------------------------------------------------------------------------

struct WindSmootherInput<'a> {
    dt: f64,
    vn: &'a [f64],
    ve: &'a [f64],
    vd: &'a [f64],
    u: &'a [f64],
    k: f64,
    q_wind: f64,
    r_meas: f64,
    x0: [f64; 2],
    p0: [[f64; 2]; 2],
    iters: usize,
}

struct WindSmooth {
    xs: Vec<[f64; 2]>,
    ps: Vec<[[f64; 2]; 2]>,
}

fn wind_smoother(inp: &WindSmootherInput<'_>, ctl: &Ctl<'_>) -> Result<WindSmooth, ToolError> {
    let n = inp.u.len();
    let r = inp.r_meas * inp.r_meas;
    let qd = inp.q_wind * inp.q_wind * inp.dt;
    let mut xbar = vec![inp.x0; n];
    let mut xs = xbar.clone();
    let mut ps = vec![inp.p0; n];

    for _ in 0..inp.iters {
        let mut m_f = vec![[0.0f64; 2]; n];
        let mut p_f = vec![[[0.0f64; 2]; 2]; n];
        let mut m_p = vec![[0.0f64; 2]; n];
        let mut p_p = vec![[[0.0f64; 2]; 2]; n];

        // 前向 EKF
        for t in 0..n {
            ctl.checkpoint()?;
            let (mp, pp) = if t == 0 {
                (inp.x0, inp.p0)
            } else {
                let mut pp = p_f[t - 1];
                pp[0][0] += qd;
                pp[1][1] += qd;
                (m_f[t - 1], pp)
            };
            m_p[t] = mp;
            p_p[t] = pp;

            let wb = xbar[t][0];
            let eb = xbar[t][1];
            let mut db =
                ((inp.vn[t] - wb).powi(2) + (inp.ve[t] - eb).powi(2) + inp.vd[t].powi(2)).sqrt();
            if db <= 1e-6 {
                db = 1e-6;
            }
            let h = [-(inp.vn[t] - wb) / db, -(inp.ve[t] - eb) / db];
            let hb = db - inp.k * inp.u[t];
            // 关于线性化点 xbar 的新息，量测 z=0
            let dm = [mp[0] - wb, mp[1] - eb];
            let innov = -(hb + h[0] * dm[0] + h[1] * dm[1]);
            // S = H Pp H^T + R
            let pph = [
                pp[0][0] * h[0] + pp[0][1] * h[1],
                pp[1][0] * h[0] + pp[1][1] * h[1],
            ];
            let s = h[0] * pph[0] + h[1] * pph[1] + r;
            if !(s.is_finite() && s.abs() > 0.0) {
                return Err(ToolError::Internal(i18n::tr!(
                    "be.lt_tune.err.wind_smoother_s_invalid"
                )));
            }
            let kk = [pph[0] / s, pph[1] / s];
            m_f[t] = [mp[0] + kk[0] * innov, mp[1] + kk[1] * innov];
            // Joseph 形式：A = I − K H；P_f = A Pp Aᵀ + K Kᵀ R
            let a = [
                [1.0 - kk[0] * h[0], -kk[0] * h[1]],
                [-kk[1] * h[0], 1.0 - kk[1] * h[1]],
            ];
            let ap = [
                [
                    a[0][0] * pp[0][0] + a[0][1] * pp[1][0],
                    a[0][0] * pp[0][1] + a[0][1] * pp[1][1],
                ],
                [
                    a[1][0] * pp[0][0] + a[1][1] * pp[1][0],
                    a[1][0] * pp[0][1] + a[1][1] * pp[1][1],
                ],
            ];
            let mut pft = [
                [
                    ap[0][0] * a[0][0] + ap[0][1] * a[0][1],
                    ap[0][0] * a[1][0] + ap[0][1] * a[1][1],
                ],
                [
                    ap[1][0] * a[0][0] + ap[1][1] * a[0][1],
                    ap[1][0] * a[1][0] + ap[1][1] * a[1][1],
                ],
            ];
            pft[0][0] += kk[0] * kk[0] * r;
            pft[0][1] += kk[0] * kk[1] * r;
            pft[1][0] += kk[1] * kk[0] * r;
            pft[1][1] += kk[1] * kk[1] * r;
            if !m_f[t][0].is_finite()
                || !m_f[t][1].is_finite()
                || !pft[0][0].is_finite()
                || !pft[1][1].is_finite()
                || !pft[0][1].is_finite()
                || !pft[1][0].is_finite()
            {
                return Err(ToolError::Internal(i18n::tr!(
                    "be.lt_tune.err.wind_smoother_forward_nonfinite"
                )));
            }
            p_f[t] = pft;
        }

        // RTS 后向平滑（F = I）
        xs[n - 1] = m_f[n - 1];
        ps[n - 1] = p_f[n - 1];
        for t in (0..n - 1).rev() {
            ctl.checkpoint()?;
            let pn = p_p[t + 1];
            let det = pn[0][0] * pn[1][1] - pn[0][1] * pn[1][0];
            if det.abs() < 1e-300 {
                xs[t] = m_f[t];
                ps[t] = p_f[t];
                continue;
            }
            let inv = [
                [pn[1][1] / det, -pn[0][1] / det],
                [-pn[1][0] / det, pn[0][0] / det],
            ];
            let c = [
                [
                    p_f[t][0][0] * inv[0][0] + p_f[t][0][1] * inv[1][0],
                    p_f[t][0][0] * inv[0][1] + p_f[t][0][1] * inv[1][1],
                ],
                [
                    p_f[t][1][0] * inv[0][0] + p_f[t][1][1] * inv[1][0],
                    p_f[t][1][0] * inv[0][1] + p_f[t][1][1] * inv[1][1],
                ],
            ];
            let dx = [xs[t + 1][0] - m_p[t + 1][0], xs[t + 1][1] - m_p[t + 1][1]];
            xs[t] = [
                m_f[t][0] + c[0][0] * dx[0] + c[0][1] * dx[1],
                m_f[t][1] + c[1][0] * dx[0] + c[1][1] * dx[1],
            ];
            let dp = [
                [ps[t + 1][0][0] - pn[0][0], ps[t + 1][0][1] - pn[0][1]],
                [ps[t + 1][1][0] - pn[1][0], ps[t + 1][1][1] - pn[1][1]],
            ];
            let cdp = [
                [
                    c[0][0] * dp[0][0] + c[0][1] * dp[1][0],
                    c[0][0] * dp[0][1] + c[0][1] * dp[1][1],
                ],
                [
                    c[1][0] * dp[0][0] + c[1][1] * dp[1][0],
                    c[1][0] * dp[0][1] + c[1][1] * dp[1][1],
                ],
            ];
            let mut pst = [
                [
                    cdp[0][0] * c[0][0] + cdp[0][1] * c[0][1],
                    cdp[0][0] * c[1][0] + cdp[0][1] * c[1][1],
                ],
                [
                    cdp[1][0] * c[0][0] + cdp[1][1] * c[0][1],
                    cdp[1][0] * c[1][0] + cdp[1][1] * c[1][1],
                ],
            ];
            pst[0][0] += p_f[t][0][0];
            pst[0][1] += p_f[t][0][1];
            pst[1][0] += p_f[t][1][0];
            pst[1][1] += p_f[t][1][1];
            if !xs[t][0].is_finite()
                || !xs[t][1].is_finite()
                || !pst[0][0].is_finite()
                || !pst[1][1].is_finite()
                || !pst[0][1].is_finite()
                || !pst[1][0].is_finite()
            {
                return Err(ToolError::Internal(i18n::tr!(
                    "be.lt_tune.err.wind_smoother_rts_nonfinite"
                )));
            }
            ps[t] = pst;
        }
        xbar = xs.clone();
    }
    Ok(WindSmooth { xs, ps })
}

// ---------------------------------------------------------------------------
// 联合拟合（交替：风平滑 ↔ 各传感器尺度）
// ---------------------------------------------------------------------------

struct FitParams {
    target_rate_hz: f64,
    max_samples: usize,
    wind_iters: usize,
    max_outer: usize,
    tol: f64,
    q_wind: f64,
    r_meas: Option<f64>,
}

struct SensorFit {
    k: f64,
    ratio: f64,
    ratio_stderr: f64,
    residual_rms: f64,
    u: Vec<f64>,
    pred: Vec<f64>,
    resid: Vec<f64>,
}

struct CombinedFit {
    t: Vec<f64>,
    wind_ne: Vec<[f64; 2]>,
    wind_sigma: Vec<[f64; 2]>,
    wind_drift: f64,
    wind_mean_ne: [f64; 2],
    r_meas: f64,
    iterations: usize,
    d: Vec<f64>,
    per_sensor: Vec<SensorFit>,
    n_samples: usize,
    dt_s: f64,
    stride: usize,
}

fn calibrate_combined(
    t: &[f64],
    vn: &[f64],
    ve: &[f64],
    vd: &[f64],
    u_list: &[Vec<f64>],
    seeds: &[CalResult],
    opts: &FitParams,
    ctl: &Ctl<'_>,
) -> Result<CombinedFit, ToolError> {
    let s_count = u_list.len();
    let n0 = t.len();
    if s_count == 0 || n0 == 0 {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.joint_fit_empty"
        )));
    }
    // 中位采样间隔 + 抽稀（风变化慢）
    let mut dt_full = 1.0f64;
    if n0 > 1 {
        let mut diffs: Vec<f64> = (1..n0).map(|i| t[i] - t[i - 1]).collect();
        diffs.sort_by(|a, b| a.total_cmp(b));
        dt_full = diffs[diffs.len() >> 1];
    }
    if !dt_full.is_finite() || dt_full <= 0.0 {
        dt_full = 1.0;
    }
    let mut stride = js_round((1.0 / opts.target_rate_hz) / dt_full).max(1.0) as usize;
    stride = stride.max((n0 as f64 / opts.max_samples as f64).ceil().max(1.0) as usize);
    if stride == 0 {
        stride = 1;
    }

    let mut tt = Vec::new();
    let mut gvn = Vec::new();
    let mut gve = Vec::new();
    let mut gvd = Vec::new();
    let mut us: Vec<Vec<f64>> = vec![Vec::new(); s_count];
    let mut i = 0usize;
    while i < n0 {
        tt.push(t[i]);
        gvn.push(vn[i]);
        gve.push(ve[i]);
        gvd.push(vd[i]);
        for s in 0..s_count {
            us[s].push(u_list[s][i]);
        }
        i += stride;
    }
    let n = tt.len();
    let dt = dt_full * stride as f64;

    // 量测噪声 + 风初值来自各传感器常风解
    let mut rsum = 0.0;
    let mut wn0 = 0.0;
    let mut we0 = 0.0;
    for sd in seeds {
        rsum += if sd.residual_rms.is_finite() {
            sd.residual_rms
        } else {
            1.0
        };
        wn0 += sd.wind_ne[0];
        we0 += sd.wind_ne[1];
    }
    let r_meas = opts.r_meas.unwrap_or((rsum / s_count as f64).max(0.3));
    let q_wind = opts.q_wind;
    let x0 = [wn0 / s_count as f64, we0 / s_count as f64];
    let p0 = [[25.0, 0.0], [0.0, 25.0]];

    let mut k: Vec<f64> = seeds
        .iter()
        .map(|sd| if sd.k.is_finite() { sd.k } else { 1.3 })
        .collect();
    let mut xs: Vec<[f64; 2]> = vec![x0; n];
    let mut ps: Vec<[[f64; 2]; 2]> = vec![p0; n];
    let mut iterations = 0usize;
    let mut avg_tas = vec![0.0f64; n];
    while iterations < opts.max_outer {
        iterations += 1;
        ctl.checkpoint()?;
        for i in 0..n {
            let mut s_tas = 0.0;
            for s in 0..s_count {
                s_tas += k[s] * us[s][i];
            }
            avg_tas[i] = s_tas / s_count as f64;
        }
        // 固定尺度，平滑风：把 avgTAS 当作 u、k=1 传入。
        let inp = WindSmootherInput {
            dt,
            vn: &gvn,
            ve: &gve,
            vd: &gvd,
            u: &avg_tas,
            k: 1.0,
            q_wind,
            r_meas,
            x0,
            p0,
            iters: opts.wind_iters,
        };
        let res = wind_smoother(&inp, ctl)?;
        xs = res.xs;
        ps = res.ps;
        let mut maxdelta = 0.0f64;
        for s in 0..s_count {
            let mut num = 0.0;
            let mut den = 0.0;
            for i in 0..n {
                let dn = gvn[i] - xs[i][0];
                let de = gve[i] - xs[i][1];
                let d = (dn * dn + de * de + gvd[i] * gvd[i]).sqrt();
                num += d * us[s][i];
                den += us[s][i] * us[s][i];
            }
            if !den.is_finite() || den <= 0.0 || !num.is_finite() {
                return Err(ToolError::Internal(i18n::tr!(
                    "be.lt_tune.err.joint_fit_scale_denominator_invalid",
                    "s" => s,
                    "den" => den
                )));
            }
            let knew = num / den;
            if !knew.is_finite() {
                return Err(ToolError::Internal(i18n::tr!(
                    "be.lt_tune.err.joint_fit_scale_nonfinite",
                    "s" => s
                )));
            }
            maxdelta = maxdelta.max((knew - k[s]).abs());
            k[s] = knew;
        }
        if maxdelta < opts.tol {
            break;
        }
    }
    iterations = iterations.min(opts.max_outer);

    // 风轨迹
    let wind_ne: Vec<[f64; 2]> = xs.clone();
    let wind_sigma: Vec<[f64; 2]> = ps
        .iter()
        .map(|p| [p[0][0].max(0.0).sqrt(), p[1][1].max(0.0).sqrt()])
        .collect();
    let mut mwn = 0.0;
    let mut mwe = 0.0;
    for w in &wind_ne {
        mwn += w[0];
        mwe += w[1];
    }
    mwn /= n as f64;
    mwe /= n as f64;
    let mut wind_drift = 0.0f64;
    for w in &wind_ne {
        let d = (w[0] - mwn).hypot(w[1] - mwe);
        if d > wind_drift {
            wind_drift = d;
        }
    }

    // 共享 |Vg − W|
    let mut d_vec = vec![0.0f64; n];
    for i in 0..n {
        d_vec[i] =
            ((gvn[i] - wind_ne[i][0]).powi(2) + (gve[i] - wind_ne[i][1]).powi(2) + gvd[i].powi(2))
                .sqrt();
    }

    let mut per_sensor = Vec::with_capacity(s_count);
    for s in 0..s_count {
        let mut rss = 0.0;
        let mut den = 0.0;
        let mut pred = vec![0.0f64; n];
        let mut resid = vec![0.0f64; n];
        for i in 0..n {
            pred[i] = k[s] * us[s][i];
            resid[i] = d_vec[i] - pred[i];
            rss += resid[i] * resid[i];
            den += us[s][i] * us[s][i];
        }
        let dof = (n as f64 - 1.0).max(1.0);
        let var_k = if den > 0.0 {
            (rss / dof) / den
        } else {
            f64::NAN
        };
        let ratio_stderr = if var_k.is_finite() {
            2.0 * k[s] * var_k.sqrt()
        } else {
            f64::NAN
        };
        if !k[s].is_finite() || !rss.is_finite() {
            return Err(ToolError::Internal(i18n::tr!(
                "be.lt_tune.err.joint_fit_result_nonfinite",
                "s" => s
            )));
        }
        per_sensor.push(SensorFit {
            k: k[s],
            ratio: k[s] * k[s],
            ratio_stderr,
            residual_rms: (rss / n as f64).sqrt(),
            u: us[s].clone(),
            pred,
            resid,
        });
    }

    Ok(CombinedFit {
        t: tt,
        wind_ne,
        wind_sigma,
        wind_drift,
        wind_mean_ne: [mwn, mwe],
        r_meas,
        iterations,
        d: d_vec,
        per_sensor,
        n_samples: n,
        dt_s: dt,
        stride,
    })
}

// ---------------------------------------------------------------------------
// 参数解析
// ---------------------------------------------------------------------------

fn opt_number(p: &Map<String, Value>, key: &str) -> Result<Option<f64>, ToolError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64() {
            Some(x) if x.is_finite() => Ok(Some(x)),
            _ => Err(ToolError::BadParams(i18n::tr!(
                "be.lt_tune.err.key_must_be_finite_number",
                "key" => key
            ))),
        },
    }
}

fn opt_string(p: &Map<String, Value>, key: &str) -> Result<Option<String>, ToolError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        _ => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.key_must_be_string",
            "key" => key
        ))),
    }
}

fn opt_usize(
    p: &Map<String, Value>,
    key: &str,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize, ToolError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let Some(x) = v.as_f64() else {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.key_must_be_integer",
                    "key" => key
                )));
            };
            if !x.is_finite() || x.fract() != 0.0 || x < min as f64 || x > max as f64 {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.key_int_range",
                    "key" => key,
                    "min" => min,
                    "max" => max,
                    "v" => v
                )));
            }
            Ok(x as usize)
        }
    }
}

fn opt_bool(p: &Map<String, Value>, key: &str, default: bool) -> Result<bool, ToolError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.key_must_be_bool",
            "key" => key
        ))),
    }
}

// ---------------------------------------------------------------------------
// build_combined
// ---------------------------------------------------------------------------

struct CombinedData {
    t: Vec<f64>,
    vn: Vec<f64>,
    ve: Vec<f64>,
    vd: Vec<f64>,
    u_list: Vec<Vec<f64>>,
    wind_n: Option<Vec<f64>>,
    wind_e: Option<Vec<f64>>,
    skipped_nonfinite: usize,
}

fn find_start_index(time: &[f64], start_time: f64) -> usize {
    let mut idx = 0usize;
    for (j, &t) in time.iter().enumerate() {
        if t < start_time {
            idx = j;
        }
    }
    idx
}

fn find_end_index(time: &[f64], end_time: f64) -> usize {
    let mut idx = 0usize;
    for j in 0..time.len().saturating_sub(1) {
        if time[j] <= end_time {
            idx = j + 1;
        }
    }
    idx
}

fn build_combined(
    sensors: &[Sensor],
    source: &VelSource,
    ground_temp: f64,
    baro: &BaroData,
    pos: &PosData,
    time_start: f64,
    time_end: f64,
    ctl: &Ctl<'_>,
) -> Result<CombinedData, ToolError> {
    let reference = &sensors[0];
    let start_index = find_start_index(&reference.time, time_start);
    let end_index = find_end_index(&reference.time, time_end);
    let slice_end = (end_index + 1).min(reference.time.len());
    let ct: Vec<f64> = if start_index < slice_end {
        reference.time[start_index..slice_end].to_vec()
    } else {
        Vec::new()
    };

    let vn = linear_interp(&source.vn, &source.time, &ct);
    let ve = linear_interp(&source.ve, &source.time, &ct);
    let vd = linear_interp(&source.vd, &source.time, &ct);
    let static_press = linear_interp(&baro.press, &baro.time, &ct);
    let rel_alt = linear_interp(&pos.rel_alt, &pos.time, &ct);

    let (ekf_n, ekf_e) = match &source.wind {
        Some(w) => (
            Some(linear_interp(&w.n, &w.time, &ct)),
            Some(linear_interp(&w.e, &w.time, &ct)),
        ),
        None => (None, None),
    };

    let s_count = sensors.len();
    let dp: Vec<Vec<f64>> = sensors
        .iter()
        .map(|s| linear_interp(&s.dpress, &s.time, &ct))
        .collect();

    let mut t = Vec::new();
    let mut gvn = Vec::new();
    let mut gve = Vec::new();
    let mut gvd = Vec::new();
    let mut u_list: Vec<Vec<f64>> = vec![Vec::new(); s_count];
    let mut wind_n: Option<Vec<f64>> = ekf_n.as_ref().map(|_| Vec::new());
    let mut wind_e: Option<Vec<f64>> = ekf_e.as_ref().map(|_| Vec::new());
    let mut skipped_nonfinite = 0usize;

    for i in 0..ct.len() {
        ctl.checkpoint()?;
        let temp_c = air_temperature_c(ground_temp, rel_alt[i]);
        let e2t = eas2tas(static_press[i], temp_c);
        if !e2t.is_finite()
            || !ct[i].is_finite()
            || !vn[i].is_finite()
            || !ve[i].is_finite()
            || !vd[i].is_finite()
        {
            skipped_nonfinite += 1;
            continue;
        }
        let mut ok = true;
        let mut us = vec![0.0f64; s_count];
        for s in 0..s_count {
            let d = dp[s][i];
            if !d.is_finite() || d <= 0.0 {
                ok = false;
                break;
            }
            us[s] = d.max(0.0).sqrt() * e2t;
            if !us[s].is_finite() {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }
        t.push(ct[i]);
        gvn.push(vn[i]);
        gve.push(ve[i]);
        gvd.push(vd[i]);
        for s in 0..s_count {
            u_list[s].push(us[s]);
        }
        if let (Some(wn), Some(we), Some(en), Some(ee)) = (
            wind_n.as_mut(),
            wind_e.as_mut(),
            ekf_n.as_ref(),
            ekf_e.as_ref(),
        ) {
            if en[i].is_finite() && ee[i].is_finite() {
                wn.push(en[i]);
                we.push(ee[i]);
            } else {
                // 有样本的 EKF 风非有限：整体不输出 EKF 叠加（保持数组对齐）
                wind_n = None;
                wind_e = None;
            }
        }
    }

    Ok(CombinedData {
        t,
        vn: gvn,
        ve: gve,
        vd: gvd,
        u_list,
        wind_n,
        wind_e,
        skipped_nonfinite,
    })
}

/// 上游 window_mean：窗口内均值；窗口为空时回退全序列均值。
fn window_mean(values: &[f64], times: &[f64], t0: f64, t1: f64) -> f64 {
    let mut s = 0.0;
    let mut n = 0usize;
    for i in 0..values.len().min(times.len()) {
        if times[i] < t0 || times[i] > t1 {
            continue;
        }
        s += values[i];
        n += 1;
    }
    if n == 0 {
        for &v in values {
            s += v;
        }
        n = values.len();
    }
    if n > 0 { s / n as f64 } else { f64::NAN }
}

// ---------------------------------------------------------------------------
// 导出辅助
// ---------------------------------------------------------------------------

/// r.toFixed(3) 样式（JS 保留 3 位小数）。
fn ratio_display(r: f64) -> Option<String> {
    if r.is_finite() {
        Some(format!("{r:.3}"))
    } else {
        None
    }
}

/// 把已四舍五入到 3 位的值格式化成 JS Number.toString 风格（去尾零；-0 → 0）。
fn param_number_text(rounded: f64) -> String {
    let v = if rounded == 0.0 { 0.0 } else { rounded };
    format!("{v}")
}

fn delta_pct_display(delta: f64) -> Option<String> {
    if delta.is_finite() {
        Some(format!("{delta:+.1}"))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// run
// ---------------------------------------------------------------------------

pub fn run(log: &LogFile, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    if !params.is_object() && !params.is_null() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.params_not_object"
        )));
    }
    let empty = Map::new();
    let p = params.as_object().unwrap_or(&empty);
    ctl.checkpoint()?;

    // ---- 参数校验（先全部做完，避免读日志后才发现参数错） ----
    let time_start_req = opt_number(p, "time_start_s")?;
    let time_end_req = opt_number(p, "time_end_s")?;
    if let (Some(a), Some(b)) = (time_start_req, time_end_req) {
        if b <= a {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_tune.err.time_end_le_start_detail",
                "a" => a,
                "b" => b
            )));
        }
    }
    let ground_temp_req = opt_number(p, "ground_temp_c")?;
    if let Some(g) = ground_temp_req {
        if !(-80.0..=60.0).contains(&g) {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_tune.err.ground_temp_out_of_range",
                "g" => g
            )));
        }
    }
    let temp_source_req = opt_string(p, "temperature_source")?;
    if let Some(s) = temp_source_req.as_deref() {
        match s {
            "isa" | "baro" | "custom" => {}
            "openmeteo" | "metar" => {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.temp_source_online_unsupported",
                    "s" => s
                )));
            }
            other => {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.temp_source_unsupported",
                    "other" => other
                )));
            }
        }
    }
    let q_wind = opt_number(p, "q_wind")?.unwrap_or(DEFAULT_Q_WIND_UI);
    if !(0.0..=10.0).contains(&q_wind) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.q_wind_out_of_range",
            "q_wind" => q_wind
        )));
    }
    let target_rate_hz = opt_number(p, "target_rate_hz")?.unwrap_or(2.0);
    if !(target_rate_hz > 0.0 && target_rate_hz <= 100.0) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.target_rate_out_of_range",
            "target_rate_hz" => target_rate_hz
        )));
    }
    let max_samples = opt_usize(p, "max_samples", 8000, 4, 20000)?;
    let wind_iters = opt_usize(p, "wind_iters", 5, 1, 100)?;
    let max_outer = opt_usize(p, "max_outer", 6, 1, 100)?;
    let tol = opt_number(p, "tol")?.unwrap_or(1e-4);
    if !(tol > 0.0 && tol.is_finite()) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.tol_not_positive",
            "tol" => tol
        )));
    }
    let r_meas_req = opt_number(p, "r_meas")?;
    if let Some(r) = r_meas_req {
        if !(r > 0.0 && r.is_finite()) {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_tune.err.r_meas_not_positive",
                "r" => r
            )));
        }
    }
    let course_spread_warn_deg = opt_number(p, "course_spread_warn_deg")?.unwrap_or(10.0);
    if !(course_spread_warn_deg >= 0.0 && course_spread_warn_deg.is_finite()) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.course_spread_warn_invalid",
            "course_spread_warn_deg" => course_spread_warn_deg
        )));
    }
    let ratio_stderr_frac_warn = opt_number(p, "ratio_stderr_frac_warn")?.unwrap_or(0.1);
    if !(ratio_stderr_frac_warn >= 0.0 && ratio_stderr_frac_warn.is_finite()) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.ratio_stderr_warn_invalid",
            "ratio_stderr_frac_warn" => ratio_stderr_frac_warn
        )));
    }
    let include_flight_data = opt_bool(p, "include_flight_data", true)?;

    ctl.report(&i18n::tr!("be.lt_tune.report.read_airspeed_ekf"), 5.0);

    // ---- 读取日志 ----
    let arsp_instances = instance_ids(log, "ARSP");
    if arsp_instances.is_empty() {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.no_arsp_data"
        )));
    }
    let mut sensors: Vec<Sensor> = Vec::new();
    for inst in arsp_instances {
        let Some(s) = read_instance_series(log, "ARSP", Some(inst), &["DiffPress", "Airspeed"])
        else {
            return Err(ToolError::Internal(i18n::tr!(
                "be.lt_tune.err.arsp_missing_fields",
                "inst" => inst
            )));
        };
        if s.time.is_empty() {
            continue;
        }
        let health = read_instance_series(log, "ARSP", Some(inst), &["H"])
            .map(|h| h.cols[0].clone())
            .unwrap_or_default();
        let primary =
            read_instance_series(log, "ARSP", Some(inst), &["Pri"]).map(|h| h.cols[0].clone());
        let suffix = if inst == 0 {
            String::new()
        } else {
            format!("{}", inst + 1)
        };
        let ratio_name = format!("ARSPD{suffix}_RATIO");
        let use_name = format!("ARSPD{suffix}_USE");
        let devid_name = format!("ARSPD{suffix}_DEVID");
        let current_ratio = param_value(log, &ratio_name);
        let use_param = param_value(log, &use_name);
        let devid = param_value(log, &devid_name);
        sensors.push(Sensor {
            instance: inst,
            time: s.time,
            dpress: s.cols[0].clone(),
            airspeed: s.cols[1].clone(),
            health,
            primary,
            ratio_name,
            use_name,
            current_ratio,
            use_param,
            devid,
        });
    }
    if sensors.is_empty() {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.no_usable_arsp_data"
        )));
    }
    let start_time = sensors
        .iter()
        .map(|s| *s.time.first().unwrap())
        .fold(f64::INFINITY, f64::min);
    let end_time = sensors
        .iter()
        .map(|s| *s.time.last().unwrap())
        .fold(f64::NEG_INFINITY, f64::max);

    let sources = read_velocity_sources(log);
    if sources.is_empty() {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.missing_ekf_velocity"
        )));
    }

    // 速度源选择
    let src_index = match p.get("velocity_source") {
        None | Some(Value::Null) => 0usize,
        Some(Value::Number(n)) => {
            let Some(x) = n.as_f64() else {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.velocity_source_wrong_type"
                )));
            };
            if !x.is_finite() || x.fract() != 0.0 || x < 0.0 || x as usize >= sources.len() {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.velocity_source_index_out_of_range",
                    "x" => x,
                    "available" => source_names(&sources)
                )));
            }
            x as usize
        }
        Some(Value::String(s)) => {
            let want = s.trim();
            if let Some(i) = sources.iter().position(|x| x.name == want) {
                i
            } else if let Some(i) = sources
                .iter()
                .position(|x| x.name.eq_ignore_ascii_case(want))
            {
                i
            } else {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.velocity_source_not_found",
                    "s" => format!("{s:?}"),
                    "available" => source_names(&sources)
                )));
            }
        }
        Some(_) => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_tune.err.velocity_source_wrong_type"
            )));
        }
    };
    let source = &sources[src_index];

    // BARO
    if log.format_by_name("BARO").is_none() {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.missing_baro_message"
        )));
    }
    let baro_ids = instance_ids(log, "BARO");
    let Some(baro_inst) = baro_ids.first().copied() else {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.no_baro_data"
        )));
    };
    let Some(baro_series) = read_instance_series(log, "BARO", Some(baro_inst), &["Press"]) else {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.baro_missing_press"
        )));
    };
    if baro_series.time.is_empty() {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.no_baro_data"
        )));
    }
    let baro = BaroData {
        time: baro_series.time,
        press: baro_series.cols[0].clone(),
        gnd_temp: read_instance_series(log, "BARO", Some(baro_inst), &["GndTemp"])
            .filter(|g| !g.time.is_empty())
            .map(|g| (g.time, g.cols[0].clone())),
    };

    // POS
    if log.format_by_name("POS").is_none() {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.missing_pos_message"
        )));
    }
    let has_latlon =
        find_field(log, "POS", "Lat").is_some() && find_field(log, "POS", "Lng").is_some();
    let pos_series = if has_latlon {
        read_instance_series(log, "POS", None, &["RelHomeAlt", "Alt", "Lat", "Lng"])
            .map(|s| (s, true))
    } else {
        read_instance_series(log, "POS", None, &["RelHomeAlt", "Alt"]).map(|s| (s, false))
    };
    let Some((pos_series, has_latlon)) = pos_series else {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.pos_missing_alt_fields"
        )));
    };
    if pos_series.time.is_empty() {
        return Err(ToolError::Internal(i18n::tr!("be.lt_tune.err.no_pos_data")));
    }
    let (pos_lat, pos_lng) = if has_latlon {
        (
            Some(pos_series.cols[2].clone()),
            Some(pos_series.cols[3].clone()),
        )
    } else {
        (None, None)
    };
    let pos = PosData {
        time: pos_series.time,
        rel_alt: pos_series.cols[0].clone(),
        alt: pos_series.cols[1].clone(),
        lat: pos_lat,
        lng: pos_lng,
    };

    // STAT 飞行跨度
    let (flight_lo, flight_hi) = read_flight_span(log);
    // ATT（仅飞行数据曲线用）
    let att = read_instance_series(log, "ATT", None, &["Roll"]).and_then(|a| {
        if a.time.is_empty() {
            None
        } else {
            Some(AttData {
                time: a.time,
                roll: a.cols[0].clone(),
            })
        }
    });

    // ---- 地面高程 / 温度源 ----
    let mut warnings: Vec<String> = Vec::new();
    let (field_elevation, field_time, takeoff) = if !pos.time.is_empty() {
        let ft = match flight_lo {
            Some(lo) => lo,
            None => *pos.time.last().unwrap(),
        };
        let alt = linear_interp(&pos.alt, &pos.time, &[ft])[0];
        let fe = if alt.is_finite() { Some(alt) } else { None };
        let takeoff = match (&pos.lat, &pos.lng, fe) {
            (Some(lat), Some(lng), Some(_)) => {
                let la = linear_interp(lat, &pos.time, &[ft])[0];
                let lo = linear_interp(lng, &pos.time, &[ft])[0];
                if la.is_finite() && lo.is_finite() {
                    Some((la, lo))
                } else {
                    None
                }
            }
            _ => None,
        };
        (fe, Some(ft), takeoff)
    } else {
        (None, None, None)
    };
    let isa_ground_temp = field_elevation.map(isa_temperature_at_alt_c);
    let isa_display = isa_ground_temp.map(js_to_fixed0);
    let baro_gnd_temp = match (&baro.gnd_temp, field_time) {
        (Some((gt_time, gt_vals)), Some(ft)) => {
            let v = linear_interp(gt_vals, gt_time, &[ft])[0];
            if v.is_finite() { Some(v) } else { None }
        }
        _ => None,
    };

    let (temp_source, ground_temp): (&str, f64) = if let Some(gt) = ground_temp_req {
        ("custom", gt)
    } else {
        match temp_source_req.as_deref() {
            None | Some("isa") => match isa_display {
                Some(v) => ("isa", v),
                None => ("custom", 15.0),
            },
            Some("baro") => match baro_gnd_temp {
                Some(v) => ("baro", v),
                None => {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_tune.err.baro_gnd_temp_unavailable"
                    )));
                }
            },
            Some("custom") => {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.custom_temp_requires_ground_temp"
                )));
            }
            Some(other) => {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.temp_source_unsupported",
                    "other" => other
                )));
            }
        }
    };
    if !(ground_temp.is_finite() && ground_temp > -100.0) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.invalid_ground_temp",
            "ground_temp" => ground_temp
        )));
    }

    // ---- 自动时间窗 ----
    let mut auto_start_save: Option<f64> = None;
    let mut auto_end_save: Option<f64> = None;
    let mut auto_mean_dp_save: Option<f64> = None;
    let (default_start, default_end) = {
        let flo = flight_lo.unwrap_or(start_time);
        let fhi = flight_hi.unwrap_or(end_time);
        match auto_window(&sensors[0].time, &sensors[0].dpress, flo, fhi) {
            Ok(aw) => {
                auto_start_save = Some(aw.start);
                auto_end_save = Some(aw.end);
                auto_mean_dp_save = Some(aw.mean_dp);
                (js_floor(aw.start), js_ceil(aw.end))
            }
            Err(e) => {
                warnings.push(i18n::tr!(
                    "be.lt_tune.warn.auto_window_failed",
                    "error" => e,
                    "start" => format!("{start_time:.1}"),
                    "end" => format!("{end_time:.1}")
                ));
                (start_time, end_time)
            }
        }
    };
    let time_start = time_start_req.unwrap_or(default_start);
    let time_end = time_end_req.unwrap_or(default_end);
    if time_end < time_start {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.invalid_time_window_order",
            "time_start" => time_start,
            "time_end" => time_end
        )));
    }
    let auto_used = time_start_req.is_none() || time_end_req.is_none();

    // 温度调试读数（页面 update_temp_debug）
    let mean_p = window_mean(&baro.press, &baro.time, time_start, time_end);
    let mean_rel_alt = window_mean(&pos.rel_alt, &pos.time, time_start, time_end);
    let mean_t = air_temperature_c(ground_temp, mean_rel_alt);
    let avg_e2t = eas2tas(mean_p, mean_t);
    let avg_e2t = if avg_e2t.is_finite() {
        Some(avg_e2t)
    } else {
        None
    };
    let density_alt = match (field_elevation, field_time) {
        (Some(_), Some(ft)) => {
            let p_field = linear_interp(&baro.press, &baro.time, &[ft])[0];
            let e2t = eas2tas(p_field, ground_temp);
            let da = density_altitude_m(e2t);
            if da.is_finite() { Some(da) } else { None }
        }
        _ => None,
    };

    ctl.report(&i18n::tr!("be.lt_tune.report.build_aligned_samples"), 20.0);

    let combined = build_combined(
        &sensors,
        source,
        ground_temp,
        &baro,
        &pos,
        time_start,
        time_end,
        ctl,
    )?;
    if combined.skipped_nonfinite > 0 {
        warnings.push(i18n::tr!(
            "be.lt_tune.warn.samples_skipped_nonfinite",
            "count" => combined.skipped_nonfinite
        ));
    }
    let n_keep = combined.t.len();
    let cal_opts = CalOpts {
        course_spread_warn_deg,
        ratio_stderr_frac_warn,
    };

    // ---- 常风拟合（每传感器）与联合拟合 ----
    let mut seeds: Vec<Option<CalResult>> = vec![None; sensors.len()];
    let mut fit: Option<CombinedFit> = None;
    let mut insufficient_reason: Option<String> = None;
    if n_keep < 4 {
        insufficient_reason = Some(i18n::tr!(
            "be.lt_tune.warn.insufficient_valid_samples",
            "n_keep" => n_keep
        ));
    } else {
        ctl.report(&i18n::tr!("be.lt_tune.report.constant_wind_fit"), 35.0);
        for s in 0..sensors.len() {
            ctl.checkpoint()?;
            let seed = calibrate(
                &combined.vn,
                &combined.ve,
                &combined.vd,
                &combined.u_list[s],
                &cal_opts,
                ctl,
            )?;
            seeds[s] = Some(seed);
        }
        let seed_list: Vec<CalResult> = seeds.iter().filter_map(|x| x.clone()).collect();
        let fit_params = FitParams {
            target_rate_hz,
            max_samples,
            wind_iters,
            max_outer,
            tol,
            q_wind,
            r_meas: r_meas_req,
        };
        ctl.report(&i18n::tr!("be.lt_tune.report.joint_fit_iterations"), 60.0);
        fit = Some(calibrate_combined(
            &combined.t,
            &combined.vn,
            &combined.ve,
            &combined.vd,
            &combined.u_list,
            &seed_list,
            &fit_params,
            ctl,
        )?);
        ctl.report(
            &i18n::tr!("be.lt_tune.report.assemble_results_curves"),
            90.0,
        );
    }

    // 汇总可观测性告警（去重、保持顺序）
    for sd in seeds.iter().flatten() {
        for w in &sd.warnings {
            if !warnings.contains(w) {
                warnings.push(w.clone());
            }
        }
    }
    if let Some(reason) = &insufficient_reason {
        warnings.push(reason.clone());
    }

    // ---- 组装 sensors ----
    let fit_ref = fit.as_ref();
    let idxs: Vec<usize> = match fit_ref {
        Some(f) => sample_indices(f.t.len(), MAX_SERIES_POINTS),
        None => Vec::new(),
    };
    let mut sensor_json: Vec<Value> = Vec::new();
    let mut param_lines = String::new();
    let mut param_map = Map::new();
    let mut out_of_range: Vec<String> = Vec::new();
    let mut export_warnings: Vec<String> = Vec::new();
    let mut any_valid_ratio = false;

    for (si, sensor) in sensors.iter().enumerate() {
        let seed = seeds[si].as_ref();
        let sf = fit_ref.and_then(|f| f.per_sensor.get(si));
        let ratio = sf.map(|x| x.ratio).filter(|v| v.is_finite());
        let k = sf.map(|x| x.k).filter(|v| v.is_finite());
        let ratio_stderr = sf.map(|x| x.ratio_stderr).filter(|v| v.is_finite());
        let (rms_before, mean_before, pred_before, resid_before, delta_pct) =
            match (sf, fit_ref, sensor.current_ratio) {
                (Some(sf), Some(f), Some(rb)) if rb.is_finite() && rb > 0.0 => {
                    let kb = rb.sqrt();
                    let n = f.d.len();
                    let mut pb = vec![0.0f64; n];
                    let mut res = vec![0.0f64; n];
                    let mut s2 = 0.0;
                    let mut sum = 0.0;
                    for m in 0..n {
                        pb[m] = kb * sf.u[m];
                        res[m] = f.d[m] - pb[m];
                        s2 += res[m] * res[m];
                        sum += res[m];
                    }
                    let rms = (s2 / n as f64).sqrt();
                    let mean = sum / n as f64;
                    let delta = ratio.map(|r| 100.0 * (r - rb) / rb);
                    (Some(rms), Some(mean), Some(pb), Some(res), delta)
                }
                (Some(_), _, _) => (None, None, None, None, None),
                _ => (None, None, None, None, None),
            };
        let rms_after = sf.map(|x| x.residual_rms).filter(|v| v.is_finite());
        let mean_after = sf
            .map(|x| {
                let n = x.resid.len();
                if n == 0 {
                    f64::NAN
                } else {
                    x.resid.iter().sum::<f64>() / n as f64
                }
            })
            .filter(|v| v.is_finite());

        let rd = ratio.and_then(ratio_display);
        let ratio_round = rd.as_ref().and_then(|s| s.parse::<f64>().ok());
        let rounded_norm = ratio_round.map(|v| if v == 0.0 { 0.0 } else { v });

        if let (Some(rd), Some(_ratio)) = (rd.as_ref(), ratio) {
            any_valid_ratio = true;
            let rn = rounded_norm.unwrap_or(0.0);
            param_lines.push_str(&format!(
                "{},{}\n",
                sensor.ratio_name,
                param_number_text(rn)
            ));
            param_map.insert(sensor.ratio_name.clone(), sanitize_num(rn));
            if rn < RATIO_TYPICAL_RANGE.0 || rn > RATIO_TYPICAL_RANGE.1 {
                out_of_range.push(sensor.ratio_name.clone());
                export_warnings.push(i18n::tr!(
                    "be.lt_tune.warn.ratio_out_of_typical_range",
                    "name" => sensor.ratio_name,
                    "value" => rd,
                    "min" => RATIO_TYPICAL_RANGE.0,
                    "max" => RATIO_TYPICAL_RANGE.1
                ));
            }
        }

        let health_all_one = !sensor.health.is_empty() && sensor.health.iter().all(|v| *v == 1.0);
        let is_primary = sensor
            .primary
            .as_ref()
            .and_then(|p| p.last().copied())
            .map(|v| (v.round() as i64) == sensor.instance as i64)
            .unwrap_or(false);
        let use_bool = sensor.use_param.map(|v| v != 0.0);
        let dp_min = sensor.dpress.iter().copied().fold(f64::INFINITY, f64::min);
        let dp_max = sensor
            .dpress
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);

        let seed_json = match seed {
            Some(sd) => {
                let rs = if sd.ratio_stderr.is_finite() {
                    Some(sd.ratio_stderr)
                } else {
                    None
                };
                json!({
                    "ratio": sanitize_num(sd.ratio),
                    "k": sanitize_num(sd.k),
                    "ratio_stderr": rs.map(sanitize_num).unwrap_or(Value::Null),
                    "wind_ne": [sanitize_num(sd.wind_ne[0]), sanitize_num(sd.wind_ne[1])],
                    "residual_rms_ms": sanitize_num(sd.residual_rms),
                    "n_samples": sd.n_samples,
                    "course_spread_deg": sanitize_num(sd.course_spread_deg),
                    "warnings": sd.warnings,
                    "non_positive_ratio": sd.non_positive_ratio,
                    "weak_course_variation": sd.weak_course_variation,
                    "ratio_weakly_determined": sd.ratio_weakly_determined,
                })
            }
            None => Value::Null,
        };

        let series_json = match sf {
            Some(sf) => {
                let pick = |v: &[f64]| -> Vec<f64> {
                    idxs.iter().filter_map(|&i| v.get(i).copied()).collect()
                };
                let mut obj = Map::new();
                obj.insert("u".into(), sanitize_arr(&pick(&sf.u)));
                obj.insert("pred".into(), sanitize_arr(&pick(&sf.pred)));
                obj.insert("resid".into(), sanitize_arr(&pick(&sf.resid)));
                obj.insert(
                    "pred_before".into(),
                    match &pred_before {
                        Some(v) => sanitize_arr(&pick(v)),
                        None => Value::Null,
                    },
                );
                obj.insert(
                    "resid_before".into(),
                    match &resid_before {
                        Some(v) => sanitize_arr(&pick(v)),
                        None => Value::Null,
                    },
                );
                Value::Object(obj)
            }
            None => Value::Null,
        };

        sensor_json.push(json!({
            "instance": sensor.instance,
            "index": si,
            "ratio_name": sensor.ratio_name,
            "use_name": sensor.use_name,
            "current_ratio": sensor.current_ratio.map(sanitize_num).unwrap_or(Value::Null),
            "use": use_bool,
            "devid": sensor.devid.map(sanitize_num).unwrap_or(Value::Null),
            "health_all_one": health_all_one,
            "is_primary": is_primary,
            "start_time_s": sanitize_num(sensor.time[0]),
            "end_time_s": sanitize_num(*sensor.time.last().unwrap()),
            "n_samples": sensor.time.len(),
            "diff_press": {"min_pa": sanitize_num(dp_min), "max_pa": sanitize_num(dp_max)},
            "seed": seed_json,
            "ratio": ratio.map(sanitize_num).unwrap_or(Value::Null),
            "k": k.map(sanitize_num).unwrap_or(Value::Null),
            "ratio_stderr": ratio_stderr.map(sanitize_num).unwrap_or(Value::Null),
            "residual_rms_ms": rms_after.map(sanitize_num).unwrap_or(Value::Null),
            "residual_mean_ms": mean_after.map(sanitize_num).unwrap_or(Value::Null),
            "rms_before_ms": rms_before.map(sanitize_num).unwrap_or(Value::Null),
            "mean_before_ms": mean_before.map(sanitize_num).unwrap_or(Value::Null),
            "ratio_before": sensor.current_ratio.map(sanitize_num).unwrap_or(Value::Null),
            "delta_pct": delta_pct.map(sanitize_num).unwrap_or(Value::Null),
            "delta_pct_display": delta_pct.and_then(delta_pct_display).map(Value::String).unwrap_or(Value::Null),
            "ratio_round": ratio_round.map(sanitize_num).unwrap_or(Value::Null),
            "ratio_display": rd.map(Value::String).unwrap_or(Value::Null),
            "series": series_json,
            "warnings": seed.map(|s| s.warnings.clone()).unwrap_or_default(),
        }));
    }

    let status = if any_valid_ratio && fit_ref.is_some() {
        "ok"
    } else {
        "insufficient_samples"
    };

    // ---- fit JSON ----
    let fit_json = match fit_ref {
        Some(f) => {
            let pick = |v: &[f64]| -> Vec<f64> {
                idxs.iter().filter_map(|&i| v.get(i).copied()).collect()
            };
            let wind_n: Vec<f64> = f.wind_ne.iter().map(|w| w[0]).collect();
            let wind_e: Vec<f64> = f.wind_ne.iter().map(|w| w[1]).collect();
            let sig_n: Vec<f64> = f.wind_sigma.iter().map(|w| w[0]).collect();
            let sig_e: Vec<f64> = f.wind_sigma.iter().map(|w| w[1]).collect();
            let ekf_n = combined.wind_n.as_ref().map(|v| pick(v));
            let ekf_e = combined.wind_e.as_ref().map(|v| pick(v));
            json!({
                "iterations": f.iterations,
                "n_samples": f.n_samples,
                "series_points": idxs.len(),
                "dt_s": sanitize_num(f.dt_s),
                "stride": f.stride,
                "target_rate_hz": sanitize_num(target_rate_hz),
                "q_wind": sanitize_num(q_wind),
                "r_meas": sanitize_num(f.r_meas),
                "wind_drift_ms": sanitize_num(f.wind_drift),
                "wind_mean_ne": [sanitize_num(f.wind_mean_ne[0]), sanitize_num(f.wind_mean_ne[1])],
                "time_s": sanitize_arr(&pick(&f.t)),
                "wind_n": sanitize_arr(&pick(&wind_n)),
                "wind_e": sanitize_arr(&pick(&wind_e)),
                "wind_sigma_n": sanitize_arr(&pick(&sig_n)),
                "wind_sigma_e": sanitize_arr(&pick(&sig_e)),
                "measured_tas_ms": sanitize_arr(&pick(&f.d)),
                "ekf_wind_n": ekf_n.map(|v| sanitize_arr(&v)).unwrap_or(Value::Null),
                "ekf_wind_e": ekf_e.map(|v| sanitize_arr(&v)).unwrap_or(Value::Null),
            })
        }
        None => Value::Null,
    };

    // ---- flight_data ----
    let flight_data_json = if include_flight_data {
        let airspeed: Vec<Value> = sensors
            .iter()
            .enumerate()
            .filter(|(_, s)| s.airspeed.len() == s.time.len() && !s.airspeed.is_empty())
            .map(|(si, s)| {
                let idxs = sample_indices(s.time.len(), MAX_SERIES_POINTS);
                let ts: Vec<f64> = idxs.iter().map(|&i| s.time[i]).collect();
                let vals: Vec<f64> = idxs.iter().map(|&i| s.airspeed[i]).collect();
                json!({
                    "sensor": si,
                    "instance": s.instance,
                    "name": format!("Airspeed {}", s.instance + 1),
                    "time_s": sanitize_arr(&ts),
                    "airspeed_ms": sanitize_arr(&vals),
                })
            })
            .collect();
        let first_src = &sources[0];
        let gidx = sample_indices(first_src.time.len(), MAX_SERIES_POINTS);
        let gs_t: Vec<f64> = gidx.iter().map(|&i| first_src.time[i]).collect();
        let gs_v: Vec<f64> = gidx
            .iter()
            .map(|&i| first_src.vn[i].hypot(first_src.ve[i]))
            .collect();
        let pidx = sample_indices(pos.time.len(), MAX_SERIES_POINTS);
        let alt_t: Vec<f64> = pidx.iter().map(|&i| pos.time[i]).collect();
        let alt_v: Vec<f64> = pidx.iter().map(|&i| pos.rel_alt[i]).collect();
        let roll_json = match &att {
            Some(a) => {
                let aidx = sample_indices(a.time.len(), MAX_SERIES_POINTS);
                let rt: Vec<f64> = aidx.iter().map(|&i| a.time[i]).collect();
                let rv: Vec<f64> = aidx.iter().map(|&i| a.roll[i]).collect();
                json!({"time_s": sanitize_arr(&rt), "value_deg": sanitize_arr(&rv)})
            }
            None => Value::Null,
        };
        json!({
            "airspeed": airspeed,
            "ground_speed": {"time_s": sanitize_arr(&gs_t), "value_ms": sanitize_arr(&gs_v)},
            "altitude": {"time_s": sanitize_arr(&alt_t), "value_m": sanitize_arr(&alt_v)},
            "roll": roll_json,
        })
    } else {
        Value::Null
    };

    // ---- sources / velocity source ----
    let sources_json: Vec<Value> = sources
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "family": s.family,
                "core": s.core,
                "has_ekf_wind": s.wind.is_some(),
                "n_samples": s.time.len(),
            })
        })
        .collect();

    let temperature_json = json!({
        "source": temp_source,
        "ground_temp_c": sanitize_num(ground_temp),
        "isa_ground_temp_c": isa_ground_temp.map(sanitize_num).unwrap_or(Value::Null),
        "isa_display_c": isa_display.map(sanitize_num).unwrap_or(Value::Null),
        "baro_gnd_temp_c": baro_gnd_temp.map(sanitize_num).unwrap_or(Value::Null),
        "field_elevation_m": field_elevation.map(sanitize_num).unwrap_or(Value::Null),
        "field_time_s": field_time.map(sanitize_num).unwrap_or(Value::Null),
        "density_altitude_m": density_alt.map(sanitize_num).unwrap_or(Value::Null),
        "avg_eas2tas": avg_e2t.map(sanitize_num).unwrap_or(Value::Null),
        "avg_eas2tas_pct": avg_e2t.map(|v| sanitize_num((v - 1.0) * 100.0)).unwrap_or(Value::Null),
        "debug": {
            "field_elevation_m": field_elevation.map(sanitize_num).unwrap_or(Value::Null),
            "density_altitude_m": density_alt.map(sanitize_num).unwrap_or(Value::Null),
            "avg_eas2tas_pct": avg_e2t.map(|v| sanitize_num((v - 1.0) * 100.0)).unwrap_or(Value::Null),
        },
    });

    let param_export_json = json!({
        "filename": "AirspeedFit.param",
        "text": param_lines,
        "params": Value::Object(param_map),
        "out_of_typical_range": out_of_range,
        "warnings": export_warnings,
        "available": any_valid_ratio,
    });

    let combined_json = json!({
        "n_keep": n_keep,
        "start_s": combined.t.first().map(|v| sanitize_num(*v)).unwrap_or(Value::Null),
        "end_s": combined.t.last().map(|v| sanitize_num(*v)).unwrap_or(Value::Null),
        "has_ekf_wind": combined.wind_n.is_some(),
    });

    let result = json!({
        "schema": 1,
        "kind": "airspeed_fit",
        "status": status,
        "time_window": {
            "start_s": sanitize_num(time_start),
            "end_s": sanitize_num(time_end),
            "auto": auto_used,
            "auto_start_s": auto_start_save.map(sanitize_num).unwrap_or(Value::Null),
            "auto_end_s": auto_end_save.map(sanitize_num).unwrap_or(Value::Null),
            "auto_mean_dp_pa": auto_mean_dp_save.map(sanitize_num).unwrap_or(Value::Null),
            "default_start_s": sanitize_num(default_start),
            "default_end_s": sanitize_num(default_end),
            "requested": {
                "time_start_s": time_start_req.map(sanitize_num).unwrap_or(Value::Null),
                "time_end_s": time_end_req.map(sanitize_num).unwrap_or(Value::Null),
            },
        },
        "log": {
            "start_time_s": sanitize_num(start_time),
            "end_time_s": sanitize_num(end_time),
            "flight_lo_s": flight_lo.map(sanitize_num).unwrap_or(Value::Null),
            "flight_hi_s": flight_hi.map(sanitize_num).unwrap_or(Value::Null),
            "field_elevation_m": field_elevation.map(sanitize_num).unwrap_or(Value::Null),
            "field_time_s": field_time.map(sanitize_num).unwrap_or(Value::Null),
            "takeoff": match takeoff {
                Some((la, lo)) => json!({"lat": sanitize_num(la), "lng": sanitize_num(lo)}),
                None => Value::Null,
            },
            "baro_samples": baro.time.len(),
            "pos_samples": pos.time.len(),
            "combined": combined_json,
        },
        "temperature": temperature_json,
        "sources": sources_json,
        "velocity_source": {
            "name": source.name,
            "family": source.family,
            "core": source.core,
            "has_ekf_wind": source.wind.is_some(),
            "n_samples": source.time.len(),
        },
        "sensors": sensor_json,
        "fit": fit_json,
        "param_export": param_export_json,
        "flight_data": flight_data_json,
        "warnings": warnings,
    });

    ctl.report(&i18n::tr!("be.lt_tune.report.done"), 100.0);
    Ok(result)
}

fn source_names(sources: &[VelSource]) -> String {
    sources
        .iter()
        .map(|s| s.name.as_str())
        .collect::<Vec<_>>()
        .join(&i18n::tr!("be.lt_tune.sep.list"))
}

fn read_flight_span(log: &LogFile) -> (Option<f64>, Option<f64>) {
    if log.format_by_name("STAT").is_none() {
        return (None, None);
    }
    let Some(s) = read_instance_series(log, "STAT", None, &["isFlying"]) else {
        return (None, None);
    };
    let mut lo: Option<f64> = None;
    let mut hi: Option<f64> = None;
    for i in 0..s.time.len() {
        if s.cols[0][i] == 1.0 {
            if lo.is_none() {
                lo = Some(s.time[i]);
            }
            hi = Some(s.time[i]);
        }
    }
    (lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn with_ctl<R>(f: impl FnOnce(&mut Ctl<'_>) -> R) -> R {
        let cancel = AtomicBool::new(false);
        let mut prog = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut prog);
        i18n::with_locale(i18n::Locale::En, || f(&mut ctl))
    }

    fn cal_opts() -> CalOpts {
        CalOpts {
            course_spread_warn_deg: 10.0,
            ratio_stderr_frac_warn: 0.1,
        }
    }

    fn fit_params(q: f64) -> FitParams {
        FitParams {
            target_rate_hz: 2.0,
            max_samples: 8000,
            wind_iters: 5,
            max_outer: 6,
            tol: 1e-4,
            q_wind: q,
            r_meas: None,
        }
    }

    /// 合成航迹：航向持续旋转（多圈），tas 有变化；Vg = tas·方向 + 常风；u = tas/sqrt(ratio)。
    /// 零噪声时 |Vg − W| = tas = k·u 精确成立（vd=0，风水平）。
    struct Track {
        t: Vec<f64>,
        vn: Vec<f64>,
        ve: Vec<f64>,
        vd: Vec<f64>,
        u: Vec<f64>,
    }

    fn make_track(n: usize, dt: f64, ratio: f64, wind: [f64; 2], phase: f64) -> Track {
        let k = ratio.sqrt();
        let mut tr = Track {
            t: Vec::with_capacity(n),
            vn: Vec::with_capacity(n),
            ve: Vec::with_capacity(n),
            vd: Vec::with_capacity(n),
            u: Vec::with_capacity(n),
        };
        for i in 0..n {
            let t = i as f64 * dt;
            let h = 0.45 * t + 0.6 * (0.13 * t + phase).sin();
            let tas = 14.0 + 3.0 * (0.23 * t + phase).sin() + 1.2 * (0.71 * t).cos();
            tr.t.push(t);
            tr.vn.push(tas * h.cos() + wind[0]);
            tr.ve.push(tas * h.sin() + wind[1]);
            tr.vd.push(0.0);
            tr.u.push(tas / k);
        }
        tr
    }

    #[test]
    fn physics_constants_match_reference() {
        assert!((isa_temperature_at_alt_c(0.0) - 15.0).abs() < 1e-12);
        assert!((isa_temperature_at_alt_c(1000.0) - 8.5).abs() < 1e-9);
        assert!((air_temperature_c(20.0, 1000.0) - 13.5).abs() < 1e-12);
        // 海平面 ISA：rho=1.225 → EAS2TAS=1
        let e = eas2tas(101325.0, 15.0);
        assert!((e - 1.0).abs() < 1e-5, "e={e}");
        assert!(density_altitude_m(1.0).abs() < 1e-6);
        // 高空：EAS2TAS > 1；密度高度应约等于给定高度（用 ISA 温度与标准压力）
        let alt = 3000.0;
        let p = 101325.0 * (1.0 - ISA_LAPSE_RATE * alt / 288.15).powf(5.25588);
        let t = isa_temperature_at_alt_c(alt);
        let e_hi = eas2tas(p, t);
        assert!(e_hi > 1.0);
        let da = density_altitude_m(e_hi);
        assert!((da - alt).abs() < 30.0, "da={da}");
        // 页面默认 q = 10^-1.5
        assert!((DEFAULT_Q_WIND_UI - 10f64.powf(-1.5)).abs() <= f64::EPSILON * 16.0);
        // 整平取整（页面 toFixed(0)）：12.1466 → 12；-12.6 → -13
        assert_eq!(js_to_fixed0(12.146629738339936), 12.0);
        assert_eq!(js_to_fixed0(-12.6), -13.0);
        assert_eq!(js_to_fixed0(15.0), 15.0);
    }

    #[test]
    fn linear_interp_matches_upstream_semantics() {
        let vals = [10.0, 20.0, 30.0];
        let idx = [0.0, 1.0, 2.0];
        let q = [-5.0, 0.0, 0.5, 1.0, 1.5, 2.0, 5.0];
        assert_eq!(
            linear_interp(&vals, &idx, &q),
            vec![10.0, 10.0, 15.0, 20.0, 25.0, 30.0, 30.0]
        );
        // 重复时间戳：与 JS 指针（query < index[i+1] 才停）一致，取最后一个相等的点
        let vals2 = [1.0, 2.0, 3.0, 4.0];
        let idx2 = [0.0, 1.0, 1.0, 2.0];
        assert_eq!(linear_interp(&vals2, &idx2, &[1.0, 1.5]), vec![3.0, 3.5]);
        // 单点：全夹紧
        assert_eq!(
            linear_interp(&[7.0], &[3.0], &[0.0, 3.0, 9.0]),
            vec![7.0, 7.0, 7.0]
        );
        // 非有限查询 → NaN（不 panic）
        let r = linear_interp(&vals, &idx, &[f64::NAN]);
        assert!(r[0].is_nan());
    }

    #[test]
    fn auto_window_matches_definition() {
        let t: Vec<f64> = (0..100).map(|i| i as f64).collect();
        let mut dp = vec![0.0f64; 100];
        for i in 20..=80 {
            dp[i] = 10.0;
        }
        let aw = auto_window(&t, &dp, 10.0, 90.0).unwrap();
        assert_eq!(aw.start, 20.0);
        assert_eq!(aw.end, 80.0);
        assert!((aw.mean_dp - 610.0 / 81.0).abs() < 1e-12);
        // 飞行跨度内没有样本 → Err
        assert!(auto_window(&t, &dp, 200.0, 300.0).is_err());
        // Δp 全为 0 → 没有任何样本超过阈值 → Err
        let flat = vec![0.0f64; 100];
        assert!(auto_window(&t, &flat, 0.0, 90.0).is_err());
    }

    #[test]
    fn constant_wind_fit_recovers_synthetic_ratio() {
        let tr = make_track(600, 0.2, 2.2, [-3.0, 2.0], 0.0);
        let opts = cal_opts();
        let seed = with_ctl(|ctl| calibrate(&tr.vn, &tr.ve, &tr.vd, &tr.u, &opts, ctl)).unwrap();
        assert!((seed.ratio - 2.2).abs() < 1e-7, "ratio={}", seed.ratio);
        assert!((seed.k - 2.2f64.sqrt()).abs() < 1e-7, "k={}", seed.k);
        assert!(
            (seed.wind_ne[0] + 3.0).abs() < 1e-6,
            "wn={}",
            seed.wind_ne[0]
        );
        assert!(
            (seed.wind_ne[1] - 2.0).abs() < 1e-6,
            "we={}",
            seed.wind_ne[1]
        );
        assert!(seed.residual_rms < 1e-6, "rms={}", seed.residual_rms);
        assert_eq!(seed.n_samples, 600);
        assert!(
            seed.course_spread_deg > 90.0,
            "spread={}",
            seed.course_spread_deg
        );
        assert!(seed.warnings.is_empty(), "warnings={:?}", seed.warnings);
        assert!(
            !seed.non_positive_ratio
                && !seed.weak_course_variation
                && !seed.ratio_weakly_determined
        );
        // 协方差有限 → ratio_stderr 有限且很小
        assert!(
            seed.ratio_stderr.is_finite() && seed.ratio_stderr < 1e-5,
            "stderr={}",
            seed.ratio_stderr
        );
    }

    #[test]
    fn constant_wind_fit_warns_on_straight_leg() {
        // 直线等航向：风与空速比弱可分 → 必须给出 course-spread 告警（结构化 + 文本）
        let n = 240;
        let dt = 0.5;
        let k = 2.0f64.sqrt();
        let mut vn = Vec::new();
        let mut ve = Vec::new();
        let mut vd = Vec::new();
        let mut u = Vec::new();
        for i in 0..n {
            let t = i as f64 * dt;
            let tas = 12.0 + 4.0 * (0.31 * t).sin();
            vn.push(tas * 0.3f64.cos() + 2.0);
            ve.push(tas * 0.3f64.sin() - 1.0);
            vd.push(0.0);
            u.push(tas / k);
        }
        let opts = cal_opts();
        let seed = with_ctl(|ctl| calibrate(&vn, &ve, &vd, &u, &opts, ctl)).unwrap();
        assert!(
            seed.weak_course_variation,
            "spread={}",
            seed.course_spread_deg
        );
        assert!(
            seed.course_spread_deg < 10.0,
            "spread={}",
            seed.course_spread_deg
        );
        assert!(
            !seed.warnings.is_empty(),
            "should emit an observability warning"
        );
        assert!(
            seed.warnings
                .iter()
                .any(|w| w.contains("Ground course variation is small")),
            "warnings={:?}",
            seed.warnings
        );
        // 该合成航迹速度有变化：即使航向恒定，空速比本身仍可由变速确定（是否触发弱确定告警取决于协方差）。
        assert_eq!(
            seed.ratio_weakly_determined,
            seed.warnings
                .iter()
                .any(|w| w.contains("Airspeed ratio uncertainty is large"))
        );
    }

    #[test]
    fn wind_smoother_recovers_constant_wind() {
        let tr = make_track(400, 0.25, 1.8, [2.0, -1.0], 0.3);
        let k = 1.8f64.sqrt();
        let inp = WindSmootherInput {
            dt: 0.25,
            vn: &tr.vn,
            ve: &tr.ve,
            vd: &tr.vd,
            u: &tr.u,
            k,
            q_wind: 0.01,
            r_meas: 0.3,
            x0: [0.0, 0.0],
            p0: [[25.0, 0.0], [0.0, 25.0]],
            iters: 6,
        };
        let res = with_ctl(|ctl| wind_smoother(&inp, ctl)).unwrap();
        assert_eq!(res.xs.len(), 400);
        let last = res.xs[399];
        assert!((last[0] - 2.0).abs() < 0.05, "wn={}", last[0]);
        assert!((last[1] + 1.0).abs() < 0.05, "we={}", last[1]);
        for (x, p) in res.xs.iter().zip(res.ps.iter()) {
            assert!(x[0].is_finite() && x[1].is_finite());
            assert!(p[0][0] >= 0.0 && p[1][1] >= 0.0);
        }
    }

    #[test]
    fn combined_fit_recovers_synthetic_single_sensor() {
        let tr = make_track(2000, 0.1, 1.8, [-2.0, 3.0], 0.0);
        let opts = cal_opts();
        let seed = with_ctl(|ctl| calibrate(&tr.vn, &tr.ve, &tr.vd, &tr.u, &opts, ctl)).unwrap();
        let fp = fit_params(0.03162277660168379);
        let fit = with_ctl(|ctl| {
            calibrate_combined(
                &tr.t,
                &tr.vn,
                &tr.ve,
                &tr.vd,
                std::slice::from_ref(&tr.u),
                std::slice::from_ref(&seed),
                &fp,
                ctl,
            )
        })
        .unwrap();
        assert_eq!(fit.stride, 5);
        assert_eq!(fit.n_samples, 400);
        assert!((fit.dt_s - 0.5).abs() < 1e-9);
        assert!((fit.r_meas - 0.3).abs() < 1e-9, "r_meas={}", fit.r_meas);
        assert!(
            fit.iterations >= 1 && fit.iterations <= 6,
            "iterations={}",
            fit.iterations
        );
        let ps = &fit.per_sensor[0];
        assert!((ps.ratio - 1.8).abs() < 1e-6, "ratio={}", ps.ratio);
        assert!((ps.k - 1.8f64.sqrt()).abs() < 1e-7);
        assert!(ps.residual_rms < 1e-5, "rms={}", ps.residual_rms);
        assert!(ps.ratio_stderr.is_finite() && ps.ratio_stderr < 1e-4);
        assert_eq!(ps.u.len(), 400);
        assert_eq!(fit.d.len(), 400);
        assert!(fit.wind_drift < 1e-4, "drift={}", fit.wind_drift);
        let last = fit.wind_ne[399];
        assert!((last[0] + 2.0).abs() < 1e-4 && (last[1] - 3.0).abs() < 1e-4);
        for w in &fit.wind_sigma {
            assert!(w[0].is_finite() && w[1].is_finite() && w[0] >= 0.0 && w[1] >= 0.0);
        }
    }

    #[test]
    fn combined_fit_recovers_two_sensors_sharing_wind() {
        // 同一真实航迹/风，两个空速计各自 ratio 不同：k1=sqrt(1.6), k2=sqrt(2.4)。
        let tr1 = make_track(1000, 0.1, 1.6, [1.5, -0.8], 0.0);
        let tr2 = make_track(1000, 0.1, 2.4, [1.5, -0.8], 0.0);
        // 同一航迹（零噪声）：vn/ve 一样
        assert_eq!(tr1.vn, tr2.vn);
        let opts = cal_opts();
        let (s1, s2) = with_ctl(|ctl| {
            (
                calibrate(&tr1.vn, &tr1.ve, &tr1.vd, &tr1.u, &opts, ctl).unwrap(),
                calibrate(&tr1.vn, &tr1.ve, &tr1.vd, &tr2.u, &opts, ctl).unwrap(),
            )
        });
        assert!((s1.ratio - 1.6).abs() < 1e-6);
        assert!((s2.ratio - 2.4).abs() < 1e-6);
        let fp = fit_params(0.03162277660168379);
        let fit = with_ctl(|ctl| {
            calibrate_combined(
                &tr1.t,
                &tr1.vn,
                &tr1.ve,
                &tr1.vd,
                &[tr1.u.clone(), tr2.u.clone()],
                &[s1.clone(), s2.clone()],
                &fp,
                ctl,
            )
        })
        .unwrap();
        assert_eq!(fit.n_samples, 200);
        assert_eq!(fit.per_sensor.len(), 2);
        assert!(
            (fit.per_sensor[0].ratio - 1.6).abs() < 1e-6,
            "r1={}",
            fit.per_sensor[0].ratio
        );
        assert!(
            (fit.per_sensor[1].ratio - 2.4).abs() < 1e-6,
            "r2={}",
            fit.per_sensor[1].ratio
        );
        assert!(fit.per_sensor[0].residual_rms < 1e-5);
        assert!(fit.per_sensor[1].residual_rms < 1e-5);
        // 共享风轨迹应接近真实风
        let last = fit.wind_ne[fit.wind_ne.len() - 1];
        assert!(
            (last[0] - 1.5).abs() < 1e-4 && (last[1] + 0.8).abs() < 1e-4,
            "wind={last:?}"
        );
    }

    #[test]
    fn param_export_helpers_round_like_js() {
        assert_eq!(ratio_display(2.4849112201084473).as_deref(), Some("2.485"));
        assert_eq!(ratio_display(2.52).as_deref(), Some("2.520"));
        assert_eq!(ratio_display(2.0).as_deref(), Some("2.000"));
        assert_eq!(ratio_display(f64::NAN), None);
        assert_eq!(param_number_text(2.52), "2.52");
        assert_eq!(param_number_text(2.485), "2.485");
        assert_eq!(param_number_text(0.0), "0");
        assert_eq!(param_number_text(-0.0), "0");
        assert_eq!(param_number_text(1.0), "1");
        assert_eq!(delta_pct_display(24.2457).as_deref(), Some("+24.2"));
        assert_eq!(delta_pct_display(-3.04).as_deref(), Some("-3.0"));
        assert_eq!(delta_pct_display(f64::NAN), None);
    }

    #[test]
    fn parameter_validation_helpers() {
        let v = serde_json::json!({"a": 1.5, "b": "x", "c": null, "d": 3.5});
        let m = v.as_object().unwrap();
        assert_eq!(opt_number(m, "a").unwrap(), Some(1.5));
        assert_eq!(opt_number(m, "c").unwrap(), None);
        assert_eq!(opt_number(m, "missing").unwrap(), None);
        assert!(opt_number(m, "b").is_err());
        assert_eq!(
            opt_usize(m, "d", 2, 1, 10).unwrap_err().code(),
            "bad_params"
        );
        assert_eq!(opt_usize(m, "missing", 2, 1, 10).unwrap(), 2);
        assert_eq!(opt_string(m, "b").unwrap().as_deref(), Some("x"));
        assert!(opt_string(m, "a").is_err());
        assert!(opt_bool(m, "missing", true).unwrap());
        assert!(opt_bool(m, "a", true).is_err());
    }
}
