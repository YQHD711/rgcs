//! MAGFit — 从 ArduPilot DataFlash `.bin` 做「飞行中罗盘校准」（offsets / scale / iron / motor + 方向检查）。
//!
//! ## 对标来源与许可
//!
//! - 上游：ArduPilot WebTools `MAGFit/magfit.js`、`MAGFit/quaternion.js`、`MAGFit/wmm.js`、`MAGFit/index.html`、
//!   `MAGFit/params.json`（GPL-3.0；GitHub `ArduPilot/WebTools`，commit
//!   `6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49`，本地参考 `G:\RGCS\.tmp\webtools-upstream\MAGFit`）。
//!   WMM 表来自 `wmm.js`（其自身来自 pymavlink `mavextra.py` 内嵌的 NOAA WMM 系数表；美国政府作品/公有领域）。
//! - 本文件与 `magfit/` 下同目录模块是 **Rust 重写**：只移植数学/算法与参数语义，不复制上游页面、JS 运行时或 UI 资源；
//!   本 crate 许可 GPL-3.0-or-later，与上游 GPL-3.0 兼容。
//! - 修改说明（相对上游）：
//!   1. 拟合用 Householder QR 最小二乘（与上游 `ml-matrix` 的非方阵 QR 求解同构）；无列主元、含秩亏保护；
//!   2. 补全 `motor=throttle` 选项（上游 6a1e594 只实现 BAT.Curr 电流；`COMPASS_MOTCT=1` 的油门补偿为 RGCS 扩展，见下）；
//!   3. `param_text` 只写「相对当前参数会改变」的项（含 offsets 拟合时把 DIA/ODI/SCALE 重置为 1/0/1，因为该拟合的数学模型
//!      以单位铁磁矩阵为前提）；这与上游 `.param`（固定写全 13 项 + COMPASS_MOTCT）在最终有效参数上等价，但文本更短；
//!   4. 方向检查的候选列表/最佳/次佳/cost ratio/fix 行为与上游一致（含 26/27 无四元数、38/41 跳过的上游特性）；
//!      另外把候选、`confident`、`suggested` 等结构化返回；
//!   5. 日志缺少位置/参数/姿态源时降级并写 `warnings`（上游弹 alert / 留 NaN）；缺字段不 panic；
//!   6. 额外给出窗口内 `max_error`、未加权 `residual_rms`、`plot`（抽稀曲线）等；`mean_error` 与上游口径完全相同。
//!
//! ## 算法要点（与上游逐步对齐）
//!
//! 1. **原始磁场反算**（上游 `load`）：每条 MAG 记录先减去日志自带的 `MOX/MOY/MOZ`（电机补偿），再用日志中当前
//!    `COMPASS_DIA*/ODI*` 的逆矩阵、`COMPASS_SCALE*` 的倒数、以及 `OfsX/OfsY/OfsZ` 还原到未校准的传感器系；若该罗盘
//!    `COMPASS_EXTERNAL!=0` 且 `COMPASS_ORIENT*` 是上游四元数表支持的编号，则再按 orientation 的逆旋转回传感器原始坐标。
//! 2. **期望地球磁场**（`wmm.rs`）：取 `lat/lon`（默认：ORGN 实例 0 末点 → POS 末点 → `AHRS_ORIGIN_LAT/LON` → GPS 实例 0 末点；
//!    显式 `lat/lon` 优先）；WMM 10° 表双线性插值得到 declination/inclination/intensity；
//!    `Q.from_euler(0, -inclination, declination)` 旋转 `[intensity*1000, 0, 0]` 得地球系向量（mGauss）。
//! 3. **姿态→机体系**（`rotation.rs`）：姿态源 AHR2（DCM）/ NKQ 实例 0（EKF2）/ XKQ 的 `EK3_PRIMARY` 实例（EKF3），
//!    默认按 `AHRS_EKF_TYPE` 自动选择（与上游一致；唯一可用源时直接选它）。对每个 MAG 时刻对四元数做 slerp，
//!    取逆旋转地球场向量得机体系期望场 `e`。
//! 4. **姿态加权**（`calculate_bins`/`get_weights`）：把每个期望场单位向量投到 80 点 Fibonacci 球面格的最近格；
//!    权重 = 平均格点数 / 该格点数（平均权重≈1），`coverage = 占用格数 / 80`。与上游一致：**分格用全序列**，权重用所选窗口切片。
//! 5. **线性最小二乘**（`fit`）：对每个罗盘、每种电机源（无 / BAT.Curr 电流 / 可选油门）、每种自由度（offsets、offsets+scale、
//!    offsets+iron）解 `min ||W^{1/2}(Ax-B)||^2`：
//!    - offsets：3 列，`A=[I]`，`B=(e-r)`；带电机时追加 3 列 `t*I`（6 列）；
//!    - offsets+scale：4 列，`A=[I, r]`，`B=e`；解出 `s` 后 offsets 还原为 `x[0..3]/s`；
//!    - offsets+iron：9 列，`A=[I, r 的对称 3×3 展开]`，`B=e`；`I` 对称矩阵的 6 个独立元按 3 个对角列 + 3 个 off-diagonal 列；
//!      解出后 `offsets = x[0..3] · I^{-1}`，`scale = mean(diag(I))`，`I /= scale`；带电机时再追加 3 列 `t*I`（12 列）。
//!
//!    范围校验与上游一致：offsets ∈ (-1500,1500)、diagonals ∈ (0.8,1.2)、off_diagonals ∈ (-0.2,0.2)、scale ∈ (0.8,1.2)；
//!    任一越界 / 秩亏 → `valid=false`（不给均值）。
//! 6. **误差**：对拟合后的磁场 `apply_params(raw)` 与期望场逐点求向量差的模；
//!    `mean_error = sqrt( Σ_j w_j·err_j² / n )`（与上游 `mean_error` 完全同口径，mGauss）；
//!    另给未加权 `residual_rms = sqrt(Σ err²/n)`、`max_error = max err`。
//! 7. **方向检查**（`check_orientation`）：仅对「外部罗盘且当前 orientation 可解析」的罗盘做；遍历 ROTATION 0..43（跳过 38/41；
//!    `orientation_fix=fix90` 只取直角旋转，`fix45` 含 45°；26/27 因上游无四元数而跳过）；每个候选用其四元数旋转 raw 后，
//!    用窗口加权误差（先减去期望场均值与旋转后 raw 均值之差）评分；按误差升序取 best/second，`cost_ratio = second/best`，
//!    `confident = cost_ratio > 2`（上游「best 误差不到次佳一半才可信」）。`check` 模式只报告；`fix90/fix45` 在可信且当前不正确时
//!    采用 best 并把它写进各 fit 的 orientation 参数；`internal` 罗盘不检查（上游一致）。
//! 8. **电机源**：`current` = BAT 实例 0 的 `Curr`（A），剔除全 NaN/全 0 的情况（上游一致）；`throttle`（RGCS 扩展）优先取
//!    `CTUN.ThO`（若绝对值最大值 > 1.5 则视作 0..100 百分数并 /100 归一到 0..1），否则取 `RCOU.C3` 同样归一；
//!    插值到 MAG 时刻（线性）。`COMPASS_MOTCT`：0=关闭（无电机拟合），1=油门，2=电流。
//!
//! ## 输入参数（params，均可省略；未知键忽略）
//!
//! | 键 | 类型 | 默认 | 说明 |
//! |---|---|---|---|
//! | `time_start_s` | number≥0 | 全部罗盘最早样本 | 分析窗口起（秒，日志 TimeUS/1e6） |
//! | `time_end_s` | number | 全部罗盘最晚样本 | 分析窗口止；必须 > start；窗口取样包含边界外最近一个样本（严格复刻上游 `find_start_index`/`find_end_index` 的切片） |
//! | `lat` / `lon` | number | 从日志提取 | 必须成对给；lat ∈ [-90, 90)，lon ∈ [-180, 180)（WMM 表范围） |
//! | `fits` | string[] | `["offsets","scale","iron"]` | 要输出的拟合自由度子集；输出始终按此顺序 |
//! | `motor` | `"auto"`/`"none"`/`"current"`/`"throttle"` | `"auto"` | auto=仅有 BAT.Curr 时加电流拟合（对齐上游默认）；显式 current/throttle 在数据缺失时报 `BadParams` |
//! | `attitude` | `"auto"`/`"dcm"`/`"ekf2"`/`"ekf3"` | `"auto"` | 可接受别名 `ahr2`/`nkq`/`xkq`；auto 按 `AHRS_EKF_TYPE`（0→DCM、2→NKQ、3→XKQ 主实例），选不中则回退首个可用源并 warning |
//! | `orientation_fix` | `"check"`/`"fix90"`/`"fix45"` | `"check"` | check 只报告；fix* 在可信且当前方向不对时采用 best 并写入 orientation 参数 |
//!
//! 非法值（类型不对、NaN/Inf、窗口为空/无样本、经纬度越界、未知 `fits`/`motor`/`attitude`/`orientation_fix`）→ `ToolError::BadParams`；
//! 日志无 MAG 数据/无姿态源/缺关键字段 → `ToolError::Internal`（带清晰中文原因，不 panic）。
//!
//! ## 输出 schema（`schema=1`；字段单位：磁场 mGauss，角度 deg，时间 s）
//!
//! ```text
//! {
//!   "schema": 1, "kind": "magfit",
//!   "time": { "start_s", "end_s", "sample_start_s", "sample_end_s" },   // 请求窗口 + 实际落入窗口的首/末样本时刻
//!   "location": { "lat", "lon", "source": "params|ORGN|POS|AHRS_ORIGIN|GPS" },
//!   "earth_field": { "declination_deg", "inclination_deg", "intensity_gauss", "vector_mgauss": [x,y,z] },
//!   "attitude": { "source": "dcm|ekf2|ekf3", "message": "AHR2|NKQ|XKQ", "instance": u32|null,
//!                 "label": "DCM|EKF 2 IMU 1|EKF 3 IMU 1", "ekf_type": number|null,
//!                 "available": [{ "source", "label" }], "sample_count" },
//!   "compass_motct": number|null,          // 日志里当前 COMPASS_MOTCT（缺省 0）
//!   "compasses": [ {
//!       "index": 0|1|2, "label": "Compass 1", "present": bool, "rotate": bool,
//!       "current_params": { "COMPASS_OFS_X": number|null, ... 15 项当前值（含 USE/EXTERNAL/ORIENT） },
//!       "device_id": number|null,
//!       "sample_count": n, "sample_start_s", "sample_end_s", "coverage": 0..1,
//!       "original": { "mean_error": number|null },   // 现有校准的加权 RMS（与上游 orig.mean_error 同口径）
//!       "orientation": { ... },  // 见下
//!       "fits": [ { "name": "offsets"|"scale"|"iron", "label": "Offsets", "motor": null|"current"|"throttle",
//!                   "motor_source": null|"Battery 1 current"|"Throttle (CTUN.ThO)", "fit_type": 0|1|2,
//!                   "valid": bool, "values": { 参数名: 数值, ... },   // 仅「相对当前参数会改变」的项
//!                   "fitted": { "offsets":[x,y,z], "scale"?, "diagonals"?, "off_diagonals"?, "motor"? } | null,
//!                   "mean_error": number|null, "max_error": number|null, "residual_rms": number|null, "points": n,
//!                   "plot": { "error_mgauss": [...], "field_length_mgauss": [...] } | null,
//!                   "reason": "..." (仅 invalid), "param_text": "NAME,VALUE\n..." }, ... ],
//!       "plot": { "time_s": [...], "expected_mgauss": {x,y,z}, "measured_orig_mgauss": {x,y,z},
//!                 "error_orig_mgauss": [...], "expected_field_length_mgauss": number } | null,
//!       "warnings": [ ... ]
//!     }, { "index": 1, "present": false, ... }, ... ]  // 恒 3 项
//!   "warnings": [ "Compass N: ..." | 全局 ... ],
//!   "param_selection": [ { "compass": 0, "fit": "offsets", "motor": null } ],
//!   "param_text": "NAME,VALUE\n..." | null   // 默认选择（各罗盘第一个有效无电机拟合；见下）合并后的 .param 文本
//! }
//! ```
//!
//! - **`values` / `param_text`**：`values` 只包含把该拟合「完整目标校准」写到参数上时相对当前值会改变的参数；
//!   `param_text` 是它们的 `NAME,VALUE` 行（顺序：OFS X/Y/Z → DIA → ODI → MOT → SCALE → ORIENT → 最后 COMPASS_MOTCT）。
//!   目标校准：offsets 拟合 = 拟合 offsets + DIA=1/ODI=0/SCALE=1；scale 拟合 = 拟合 offsets+scale + DIA=1/ODI=0；
//!   iron 拟合 = 拟合 offsets+scale+DIA+ODI；含电机拟合再写 MOT_X/Y/Z 与 `COMPASS_MOTCT`（2=电流、1=油门）；无电机拟合若
//!   当前 MOT 非 0 或 MOTCT≠0 则写 0 清除。orientation 仅在方向被 fix（fix90/fix45）改变时写入。数值按 f32 round-trip 取 7–9 位
//!   有效数字（同上游 `param_to_string`）；`values` 中保留 f64 全精度。
//! - **`fitted`**：拟合得到的数值数组（全精度，mGauss / 无量纲）；invalid 时为 `null`，`values={}`, `param_text=""`。
//! - **`plot`**：所选窗口内曲线，统一按 `compass.plot.time_s` 下标对齐、每序列 ≤2000 点（等距抽稀并保留末点）；
//!   `error_*` = 逐点向量误差模（mGauss）；`field_length_*` = 拟合后磁场模（mGauss）；`expected_field_length_mgauss` = WMM 期望场模。
//! - **`orientation`**：
//!   `{ checked, applicable, reason?, current, current_name, current_label, chosen, chosen_name, chosen_label,
//!      fix_applied, mode, correct, confident, cost_ratio, best, best_name, best_label, best_error,
//!      second_best, second_best_name, second_best_label, second_error, suggested, candidates:[{rotation,name,label,error}] }`。
//!   `current`=日志 `COMPASS_ORIENT*`；`best/second_best`=候选按加权误差升序的前二（`-1`/null 表示不适用）；
//!   `cost_ratio = second_error/best_error`（非有限时 null，`confident` 仍为 true）；`correct = best==current`；
//!   `confident = cost_ratio > 2`；`suggested` 仅在 confident 且不正确时给 best 编号，否则 null；`chosen`=实际用于拟合的方向；
//!   `candidates` 为全部候选（升序）；internal/不可解析方向的罗盘 `checked=false, candidates=[]`，其余字段为 null/当前值。
//! - **顶层 `param_text`**：按 WebTools 默认选择逻辑：每个 present 罗盘取第一个 valid 的无电机拟合（offsets→scale→iron）；
//!   若某罗盘没有 valid 无电机拟合，则尝试所有罗盘都有的同一种电机拟合（current 优先，再 throttle）；都不行则 `param_text=null`
//!   并写 warning。`param_selection` 记录选择。
//!
//! ## 与上游的已知差异 / 未实现
//!
//! - **只支持 MAG 实例 0/1/2**（上游同样只循环 0..3）；更多实例忽略。
//! - 日志中 MAG 参数被飞行中修改时：使用最终快照（`log.params` 末值；上游 `get_param_value` 也取末值，仅在 console 提示）。
//! - 油门电机补偿（`motor="throttle"`）是 RGCS 扩展，上游 6a1e594 无参考输出；其归一化约定见算法要点 8。
//! - 位置提取：严格按上游顺序，但 ORGN 仅在它有实例字段且实例 0 存在时才用（上游 JS 解析器要求 `instances`）；
//!   另加 GPS 实例 0 末点作为最后兜底（上游没有；仅当 ORGN/POS/AHRS_ORIGIN 都没有时触发并写 warning）。
//! - 未移植：Plotly 交互图、yaw-change 曲线、`Open In`、`Save Parameters` 的 confirm 弹窗、参数元数据/器件名解码（`params.json`/DecodeDevID）、
//!   飞行数据图。`plot` 只给拟合误差/场强曲线；`yaw` 相关量未输出。
//! - 上游 `.param` 固定写全 13 项 + COMPASS_MOTCT；RGCS `param_text` 只写差异项（最终有效参数一致；见 golden 测试的「应用后参数等价」断言）。
//! - 上游对缺省参数会传播 `undefined`→NaN；RGCS 用 ArduPilot 默认值降级并写 warning（OFS=0、DIA=1、ODI=0、SCALE=1、MOT=0、ORIENT=0、EXTERNAL=0）。

mod linalg;
mod rotation;
mod wmm;
mod wmm_tables;

use std::cmp::Ordering;

use logparse::{FileKind, LogFile, Message};
use serde_json::{Map, Value, json};

use crate::{Ctl, ToolError};
use linalg::{inverse3, least_squares};
use rotation::{Quat, right_angle_rotation, rotation_label, rotation_name, slerp};
use wmm::expected_earth_field;

const NUM_BINS: usize = 80;
const OFFSETS_RANGE: (f64, f64) = (-1500.0, 1500.0);
const DIAGONALS_RANGE: (f64, f64) = (0.8, 1.2);
const OFF_DIAGONALS_RANGE: (f64, f64) = (-0.2, 0.2);
const SCALE_RANGE: (f64, f64) = (0.8, 1.2);
const MAX_SCALE_FACTOR: f64 = 1.5;
const MAX_PLOT_POINTS: usize = 2000;
const MIN_FIT_SAMPLES: usize = 3;

// ---------------------------------------------------------------------------
// 参数解析
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FitKind {
    Offsets,
    Scale,
    Iron,
}

impl FitKind {
    fn key(self) -> &'static str {
        match self {
            Self::Offsets => "offsets",
            Self::Scale => "scale",
            Self::Iron => "iron",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Offsets => "Offsets",
            Self::Scale => "Offsets and scale",
            Self::Iron => "Offsets and iron",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "offsets" => Some(Self::Offsets),
            "scale" => Some(Self::Scale),
            "iron" => Some(Self::Iron),
            _ => None,
        }
    }
}

const ALL_FITS: [FitKind; 3] = [FitKind::Offsets, FitKind::Scale, FitKind::Iron];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MotorMode {
    Auto,
    None,
    Current,
    Throttle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MotorKind {
    Current,
    Throttle,
}

impl MotorKind {
    fn key(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Throttle => "throttle",
        }
    }

    fn motct(self) -> f64 {
        match self {
            Self::Current => 2.0,
            Self::Throttle => 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttitudeChoice {
    Auto,
    Dcm,
    Ekf2,
    Ekf3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OrientMode {
    Check,
    Fix90,
    Fix45,
}

impl OrientMode {
    fn key(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Fix90 => "fix90",
            Self::Fix45 => "fix45",
        }
    }
}

#[derive(Debug, Clone)]
struct Options {
    time_start_s: Option<f64>,
    time_end_s: Option<f64>,
    lat: Option<f64>,
    lon: Option<f64>,
    fits: Vec<FitKind>,
    motor: MotorMode,
    attitude: AttitudeChoice,
    orientation_fix: OrientMode,
}

fn number_param(map: &Map<String, Value>, key: &str) -> Result<Option<f64>, ToolError> {
    match map.get(key) {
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

fn string_param<'a>(map: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, ToolError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.key_must_be_string",
            "key" => key
        ))),
    }
}

fn enum_param<T>(
    map: &Map<String, Value>,
    key: &str,
    allowed: &[&'static str],
    parse: impl Fn(&str) -> Option<T>,
) -> Result<Option<T>, ToolError> {
    let Some(raw) = string_param(map, key)? else {
        return Ok(None);
    };
    let lower = raw.to_ascii_lowercase();
    match parse(&lower) {
        Some(v) => Ok(Some(v)),
        None => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.enum_invalid",
            "key" => key,
            "raw" => format!("{raw:?}"),
            "allowed" => allowed.join(" / ")
        ))),
    }
}

impl Options {
    fn parse(params: &Value) -> Result<Self, ToolError> {
        let empty = Map::new();
        let map = match params {
            Value::Null => &empty,
            Value::Object(m) => m,
            _ => {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.params_not_object"
                )));
            }
        };
        let time_start_s = number_param(map, "time_start_s")?;
        let time_end_s = number_param(map, "time_end_s")?;
        if let Some(t) = time_start_s {
            if t < 0.0 {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.time_start_negative"
                )));
            }
        }
        if let (Some(a), Some(b)) = (time_start_s, time_end_s) {
            if b <= a {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.time_end_must_exceed_start"
                )));
            }
        }
        let lat = number_param(map, "lat")?;
        let lon = number_param(map, "lon")?;
        match (lat, lon) {
            (Some(_), None) | (None, Some(_)) => {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.lat_lon_both_required"
                )));
            }
            (Some(la), Some(lo)) => {
                if !(-90.0..90.0).contains(&la) {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_tune.err.lat_out_of_wmm_range",
                        "la" => la
                    )));
                }
                if !(-180.0..180.0).contains(&lo) {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_tune.err.lon_out_of_wmm_range",
                        "lo" => lo
                    )));
                }
            }
            _ => {}
        }
        // fits
        let fits = match map.get("fits") {
            None | Some(Value::Null) => ALL_FITS.to_vec(),
            Some(Value::Array(items)) => {
                if items.is_empty() {
                    return Err(ToolError::BadParams(i18n::tr!("be.lt_tune.err.fits_empty")));
                }
                let mut wanted = [false; 3];
                for item in items {
                    let Some(s) = item.as_str() else {
                        return Err(ToolError::BadParams(i18n::tr!(
                            "be.lt_tune.err.fits_items_must_be_strings"
                        )));
                    };
                    let Some(kind) = FitKind::parse(s) else {
                        return Err(ToolError::BadParams(i18n::tr!(
                            "be.lt_tune.err.fits_unknown_item",
                            "s" => format!("{s:?}")
                        )));
                    };
                    wanted[match kind {
                        FitKind::Offsets => 0,
                        FitKind::Scale => 1,
                        FitKind::Iron => 2,
                    }] = true;
                }
                ALL_FITS
                    .iter()
                    .copied()
                    .enumerate()
                    .filter(|(i, _)| wanted[*i])
                    .map(|(_, k)| k)
                    .collect()
            }
            Some(_) => {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_tune.err.fits_not_string_array"
                )));
            }
        };
        let motor = enum_param(
            map,
            "motor",
            &["auto", "none", "current", "throttle"],
            |s| match s {
                "auto" => Some(MotorMode::Auto),
                "none" => Some(MotorMode::None),
                "current" => Some(MotorMode::Current),
                "throttle" => Some(MotorMode::Throttle),
                _ => None,
            },
        )?
        .unwrap_or(MotorMode::Auto);
        let attitude = enum_param(
            map,
            "attitude",
            &["auto", "dcm", "ekf2", "ekf3"],
            |s| match s {
                "auto" => Some(AttitudeChoice::Auto),
                "dcm" | "ahr2" => Some(AttitudeChoice::Dcm),
                "ekf2" | "nkq" => Some(AttitudeChoice::Ekf2),
                "ekf3" | "xkq" => Some(AttitudeChoice::Ekf3),
                _ => None,
            },
        )?
        .unwrap_or(AttitudeChoice::Auto);
        let orientation_fix = enum_param(
            map,
            "orientation_fix",
            &["check", "fix90", "fix45"],
            |s| match s {
                "check" => Some(OrientMode::Check),
                "fix90" => Some(OrientMode::Fix90),
                "fix45" => Some(OrientMode::Fix45),
                _ => None,
            },
        )?
        .unwrap_or(OrientMode::Check);
        Ok(Self {
            time_start_s,
            time_end_s,
            lat,
            lon,
            fits,
            motor,
            attitude,
            orientation_fix,
        })
    }
}

// ---------------------------------------------------------------------------
// 罗盘参数名（与 Param_Helpers.js::get_compass_param_names 一致）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct CompassNames {
    offsets: [String; 3],
    diagonals: [String; 3],
    off_diagonals: [String; 3],
    motor: [String; 3],
    scale: String,
    orientation: String,
    external: String,
    use_: String,
    device_id: String,
}

fn vec3_names(prefix: &str) -> [String; 3] {
    [
        format!("{prefix}X"),
        format!("{prefix}Y"),
        format!("{prefix}Z"),
    ]
}

/// `index` 为 1..=3（Compass 1 无后缀；2/3 在基名后加数字）。
fn compass_names(index: usize) -> CompassNames {
    let sfx = if index == 1 {
        String::new()
    } else {
        index.to_string()
    };
    CompassNames {
        offsets: vec3_names(&format!("COMPASS_OFS{sfx}_")),
        diagonals: vec3_names(&format!("COMPASS_DIA{sfx}_")),
        off_diagonals: vec3_names(&format!("COMPASS_ODI{sfx}_")),
        motor: vec3_names(&format!("COMPASS_MOT{sfx}_")),
        scale: format!("COMPASS_SCALE{sfx}"),
        orientation: format!("COMPASS_ORIENT{sfx}"),
        external: if index == 1 {
            "COMPASS_EXTERNAL".to_string()
        } else {
            format!("COMPASS_EXTERN{index}")
        },
        use_: format!("COMPASS_USE{sfx}"),
        device_id: format!("COMPASS_DEV_ID{sfx}"),
    }
}

fn get_param(log: &LogFile, name: &str) -> Option<f64> {
    log.params
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| *v)
        .filter(|v| v.is_finite())
}

#[derive(Debug, Clone)]
struct CurrentCal {
    offsets: [Option<f64>; 3],
    diagonals: [Option<f64>; 3],
    off_diagonals: [Option<f64>; 3],
    motor: [Option<f64>; 3],
    scale: Option<f64>,
    orientation: Option<f64>,
    external: Option<f64>,
    use_: Option<f64>,
    device_id: Option<f64>,
}

impl CurrentCal {
    fn load(
        log: &LogFile,
        names: &CompassNames,
        compass_no: usize,
        warnings: &mut Vec<String>,
    ) -> Self {
        fn opt(
            log: &LogFile,
            name: &str,
            default: Option<f64>,
            compass_no: usize,
            warnings: &mut Vec<String>,
        ) -> Option<f64> {
            let v = get_param(log, name);
            if v.is_none() {
                warnings.push(i18n::tr!(
                    "be.lt_tune.warn.compass_missing_param",
                    "compass_no" => compass_no,
                    "name" => name,
                    "default" => default
                        .map(|d| d.to_string())
                        .unwrap_or_else(|| "null".to_string())
                ));
            }
            v
        }
        let mut o = [None; 3];
        let mut d = [None; 3];
        let mut od = [None; 3];
        let mut m = [None; 3];
        for k in 0..3 {
            o[k] = opt(log, &names.offsets[k], Some(0.0), compass_no, warnings);
            d[k] = opt(log, &names.diagonals[k], Some(1.0), compass_no, warnings);
            od[k] = opt(
                log,
                &names.off_diagonals[k],
                Some(0.0),
                compass_no,
                warnings,
            );
            m[k] = opt(log, &names.motor[k], Some(0.0), compass_no, warnings);
        }
        Self {
            offsets: o,
            diagonals: d,
            off_diagonals: od,
            motor: m,
            scale: opt(log, &names.scale, Some(1.0), compass_no, warnings),
            orientation: opt(log, &names.orientation, Some(0.0), compass_no, warnings),
            external: opt(log, &names.external, Some(0.0), compass_no, warnings),
            use_: opt(log, &names.use_, Some(1.0), compass_no, warnings),
            device_id: get_param(log, &names.device_id),
        }
    }

    fn eff_diagonals(&self) -> [f64; 3] {
        [
            self.diagonals[0].unwrap_or(1.0),
            self.diagonals[1].unwrap_or(1.0),
            self.diagonals[2].unwrap_or(1.0),
        ]
    }
    fn eff_off_diagonals(&self) -> [f64; 3] {
        [
            self.off_diagonals[0].unwrap_or(0.0),
            self.off_diagonals[1].unwrap_or(0.0),
            self.off_diagonals[2].unwrap_or(0.0),
        ]
    }
    fn eff_scale(&self) -> f64 {
        self.scale.unwrap_or(1.0)
    }
    fn eff_orientation(&self) -> u32 {
        self.orientation.unwrap_or(0.0).round().max(0.0) as u32
    }
    fn eff_external(&self) -> f64 {
        self.external.unwrap_or(0.0)
    }

    fn current_params_json(&self, names: &CompassNames) -> Value {
        let mut m = Map::new();
        let mut put = |k: &str, v: Option<f64>| {
            m.insert(
                k.to_string(),
                match v {
                    Some(x) if x.is_finite() => json!(x),
                    _ => Value::Null,
                },
            );
        };
        for k in 0..3 {
            put(&names.offsets[k], self.offsets[k]);
        }
        for k in 0..3 {
            put(&names.diagonals[k], self.diagonals[k]);
        }
        for k in 0..3 {
            put(&names.off_diagonals[k], self.off_diagonals[k]);
        }
        for k in 0..3 {
            put(&names.motor[k], self.motor[k]);
        }
        put(&names.scale, self.scale);
        put(&names.orientation, self.orientation);
        put(&names.use_, self.use_);
        put(&names.external, self.external);
        Value::Object(m)
    }
}

fn scale_valid(scale: f64) -> bool {
    scale.is_finite() && (1.0 / MAX_SCALE_FACTOR..=MAX_SCALE_FACTOR).contains(&scale)
}

fn all_zero(a: &[f64; 3]) -> bool {
    a.iter().all(|v| *v == 0.0)
}

// ---------------------------------------------------------------------------
// 日志字段读取
// ---------------------------------------------------------------------------

/// 消息的实例字段名：按 `I` → `Inst` → `Instance` → `C` → `Core` 查找（大小写不敏感）。
/// 上游 JS 解析器靠 FMTU/UNIT 的 `instance` 单位识别；`logparse` 不解析 UNIT/FMTU，
/// 这里用 ArduPilot 实际字段约定识别（MAG.I、BAT.Inst、XKQ.C、NKQ.I/C）。
fn instance_field_name(log: &LogFile, msg: &str) -> Option<String> {
    let fmt = log.format_by_name(msg)?;
    // ORGN 的实例字段是 `Type`（0=Home 等）；上游 JS 解析器按 UNIT/FMTU 的 instance 单位识别，
    // 实测参考页面取的是 Type==0 子集的末点（apm-copter: lat=30.2937645），不是最后一条 ORGN。
    if msg.eq_ignore_ascii_case("ORGN")
        && fmt
            .fields
            .iter()
            .any(|f| f.name.eq_ignore_ascii_case("Type"))
    {
        return Some("Type".to_string());
    }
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

fn msg_type_id(log: &LogFile, msg: &str) -> Option<u16> {
    log.format_by_name(msg).map(|f| f.type_id)
}

fn instance_ids(log: &LogFile, msg: &str) -> Vec<u32> {
    let Some(type_id) = msg_type_id(log, msg) else {
        return Vec::new();
    };
    let Some(field) = instance_field_name(log, msg) else {
        let count = log.messages.iter().filter(|m| m.type_id == type_id).count();
        return if count > 0 { vec![0] } else { Vec::new() };
    };
    let mut set = std::collections::BTreeSet::new();
    for m in &log.messages {
        if m.type_id != type_id {
            continue;
        }
        if let Some(v) = log.field(m, &field).and_then(|v| v.as_f64()) {
            if v.is_finite() {
                set.insert(v.round() as i64);
            }
        }
    }
    set.into_iter()
        .filter(|i| *i >= 0)
        .map(|i| i as u32)
        .collect()
}

fn message_matches_instance(
    log: &LogFile,
    m: &Message,
    inst_field: Option<&str>,
    inst: Option<u32>,
) -> bool {
    match (inst_field, inst) {
        (_, None) => true,
        (None, Some(i)) => i == 0,
        (Some(f), Some(i)) => log
            .field(m, f)
            .and_then(|v| v.as_f64())
            .map(|v| v.is_finite() && v.round() as i64 == i as i64)
            .unwrap_or(false),
    }
}

/// 读取一条消息的若干字段（按实例过滤）：返回时间（秒）与各字段列。
///
/// `fields`: `(字段名, 是否必需)`；字段在 FMT 中不存在时：必需 → 整体返回 `None`，可选 → 填 0。
/// 行内任一必需字段非有限 → 跳过该行（其余列保持对齐）。
fn read_series(
    log: &LogFile,
    msg: &str,
    fields: &[(&str, bool)],
    inst: Option<u32>,
) -> Option<Series> {
    let fmt = log.format_by_name(msg)?;
    let mut actual: Vec<Option<String>> = Vec::with_capacity(fields.len());
    for (name, required) in fields {
        let found = fmt
            .fields
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(name))
            .map(|f| f.name.clone());
        if found.is_none() && *required {
            return None;
        }
        actual.push(found);
    }
    let inst_field = instance_field_name(log, msg);
    let mut time: Vec<f64> = Vec::new();
    let mut cols: Vec<Vec<f64>> = vec![Vec::new(); fields.len()];
    for m in &log.messages {
        if m.type_id != fmt.type_id {
            continue;
        }
        if !message_matches_instance(log, m, inst_field.as_deref(), inst) {
            continue;
        }
        let mut row: Vec<f64> = Vec::with_capacity(fields.len());
        let mut ok = true;
        for ((_, required), found) in fields.iter().zip(actual.iter()) {
            match found {
                Some(fname) => match log.field(m, fname).and_then(|v| v.as_f64()) {
                    Some(v) if v.is_finite() => row.push(v),
                    _ => {
                        if *required {
                            ok = false;
                            break;
                        }
                        row.push(0.0);
                    }
                },
                None => row.push(0.0),
            }
        }
        if !ok {
            continue;
        }
        time.push(m.time_us as f64 / 1e6);
        for (k, v) in row.into_iter().enumerate() {
            cols[k].push(v);
        }
    }
    if time.is_empty() {
        None
    } else {
        Some(Series { time, cols })
    }
}

#[derive(Debug, Clone)]
struct Series {
    time: Vec<f64>,
    cols: Vec<Vec<f64>>,
}

// ---------------------------------------------------------------------------
// 纯数学辅助
// ---------------------------------------------------------------------------

fn linear_interp(values: &[f64], index: &[f64], query: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0f64; query.len()];
    if values.is_empty() || index.is_empty() || values.len() != index.len() {
        return out;
    }
    let last = index.len() - 1;
    let mut p = 0usize;
    for (i, &q) in query.iter().enumerate() {
        if q <= index[0] {
            out[i] = values[0];
            continue;
        }
        if q >= index[last] {
            out[i] = values[last];
            continue;
        }
        while p < last {
            if q < index[p + 1] {
                let dt = index[p + 1] - index[p];
                let ratio = if dt > 0.0 { (q - index[p]) / dt } else { 0.0 };
                out[i] = values[p] + (values[p + 1] - values[p]) * ratio;
                break;
            }
            p += 1;
        }
        if p >= last && q < index[last] {
            out[i] = values[last];
        }
    }
    out
}

/// 与上游 `linear_interp` 相同的边界/分段语义（状态指针只前进，查询时刻升序）。
#[cfg(test)]
fn linear_interp_reference(values: &[f64], index: &[f64], query: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; query.len()];
    let last = index.len() - 1;
    let mut p = 0usize;
    for (i, &q) in query.iter().enumerate() {
        if q <= index[0] {
            out[i] = values[0];
            continue;
        }
        if q >= index[last] {
            out[i] = values[last];
            continue;
        }
        while p < last {
            if q < index[p + 1] {
                let ratio = (q - index[p]) / (index[p + 1] - index[p]);
                out[i] = values[p] + (values[p + 1] - values[p]) * ratio;
                break;
            }
            p += 1;
        }
    }
    out
}

/// 与上游 `find_start_index` 相同：返回最后一个 `time[j] < start_time` 的下标（没有则 0）。
fn find_start_index(time: &[f64], start_time: f64) -> usize {
    let mut s = 0usize;
    for (j, &t) in time.iter().enumerate() {
        if t < start_time {
            s = j;
        }
    }
    s
}

/// 与上游 `find_end_index(time) + 1` 相同：返回窗口的**排他**末端下标。
///
/// 上游循环 `j < len-1`、`time[j] <= end` 时 `end_index = j+1`，再 `+1`：
/// 因此包含 end 之后紧邻的第一个样本（若存在）；`end >= 末点` 时到 `len`。
fn find_end_index_plus_one(time: &[f64], end_time: f64) -> usize {
    let len = time.len();
    if len <= 1 {
        return len;
    }
    let mut e = 0usize;
    for (j, &t) in time.iter().enumerate().take(len - 1) {
        if t <= end_time {
            e = j + 1;
        }
    }
    (e + 1).min(len)
}

fn calc_error(expected: &[Vec<f64>; 3], actual: &[Vec<f64>; 3]) -> Vec<f64> {
    let len = expected[0].len();
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let dx = expected[0][i] - actual[0][i];
        let dy = expected[1][i] - actual[1][i];
        let dz = expected[2][i] - actual[2][i];
        out.push((dx * dx + dy * dy + dz * dz).sqrt());
    }
    out
}

/// Fibonacci 球面格（与上游 `calculate_bins` 完全相同的 80 点构造）。
fn fibonacci_bins() -> [[f64; 3]; NUM_BINS] {
    let mut bins = [[0.0f64; 3]; NUM_BINS];
    for (i, b) in bins.iter_mut().enumerate() {
        let k = i as f64 + 0.5;
        let phi = (1.0 - 2.0 * k / NUM_BINS as f64).acos();
        let theta = std::f64::consts::PI * (1.0 + 5.0f64.sqrt()) * k;
        b[0] = theta.cos() * phi.sin();
        b[1] = theta.sin() * phi.sin();
        b[2] = phi.cos();
    }
    bins
}

/// 对**全序列**期望场分格（上游 `calculate_bins`：分格不随窗口重算）。
fn assign_bins(expected: &[Vec<f64>; 3], ctl: &Ctl<'_>) -> Result<Vec<usize>, ToolError> {
    let bins = fibonacci_bins();
    let len = expected[0].len();
    let mut out = Vec::with_capacity(len);
    for j in 0..len {
        if j % 256 == 0 {
            ctl.checkpoint()?;
        }
        let mut x = expected[0][j];
        let mut y = expected[1][j];
        let mut z = expected[2][j];
        let length = (x * x + y * y + z * z).sqrt();
        if !length.is_finite() || length <= 0.0 {
            out.push(0);
            continue;
        }
        x /= length;
        y /= length;
        z /= length;
        let mut min_dist = f64::INFINITY;
        let mut best = 0usize;
        for (k, b) in bins.iter().enumerate() {
            let d = (x - b[0]).powi(2) + (y - b[1]).powi(2) + (z - b[2]).powi(2);
            if d < min_dist {
                min_dist = d;
                best = k;
            }
        }
        out.push(best);
    }
    Ok(out)
}

/// 窗口权重 + coverage（上游 `get_weights`）。`start..end` 必须非空。
fn window_weights(bins: &[usize], start: usize, end: usize) -> (Vec<f64>, f64) {
    let n = end.saturating_sub(start);
    let mut count = [0usize; NUM_BINS];
    let mut unique = 0usize;
    for j in 0..n {
        let b = bins[start + j];
        if count[b] == 0 {
            unique += 1;
        }
        count[b] += 1;
    }
    if n == 0 || unique == 0 {
        return (vec![0.0; n], 0.0);
    }
    let mean_bin_size = n as f64 / unique as f64;
    let coverage = unique as f64 / NUM_BINS as f64;
    let weights = (0..n)
        .map(|j| mean_bin_size / count[bins[start + j]] as f64)
        .collect();
    (weights, coverage)
}

fn downsample_indices(n: usize, max_points: usize) -> Vec<usize> {
    if n <= max_points {
        return (0..n).collect();
    }
    let stride = n.div_ceil(max_points);
    let mut out: Vec<usize> = (0..n).step_by(stride).collect();
    if out.len() > max_points {
        out.truncate(max_points);
    }
    if out.last() != Some(&(n - 1)) {
        if out.len() < max_points {
            out.push(n - 1);
        } else if let Some(last) = out.last_mut() {
            *last = n - 1;
        }
    }
    out
}

/// 与上游 `param_to_string` 相同：按 f32 取 7→8→9 位有效数字，取第一个 f32 round-trip 的十进制值。
fn param_to_string(value: f64) -> String {
    let f = value as f32;
    if !f.is_finite() {
        return "0".to_string();
    }
    if f == 0.0 {
        return "0".to_string();
    }
    for figures in 7..=9 {
        let s = format!("{:.*e}", figures - 1, f as f64);
        if let Ok(parsed) = s.parse::<f64>() {
            if (parsed as f32) == f {
                return format!("{parsed}");
            }
        }
    }
    format!("{f}")
}

fn in_open(v: f64, r: (f64, f64)) -> bool {
    v.is_finite() && v > r.0 && v < r.1
}

// ---------------------------------------------------------------------------
// 位置 / 姿态源 / 电机源
// ---------------------------------------------------------------------------

fn last_latlon(log: &LogFile, msg: &str, inst: Option<u32>) -> Option<(f64, f64)> {
    let s = read_series(log, msg, &[("Lat", true), ("Lng", true)], inst)?;
    let last = s.time.len() - 1;
    // `logparse` 已把 'L'（LatLon1e7）字段换算成度；上游 JS 解析器给的是原始 1e-7 度整数，才需要再乘 1e-7。
    let lat = s.cols[0][last];
    let lon = s.cols[1][last];
    if lat.is_finite() && lon.is_finite() {
        Some((lat, lon))
    } else {
        None
    }
}

/// 位置来源顺序（与上游 `extractLatLon` 一致，末尾多一个 GPS 兜底）：
/// ORGN 末点（有实例字段时取实例 0）→ POS 末点 →
/// `AHRS_ORIGIN_LAT/LON`（非零）→ GPS 实例 0 末点（RGCS 扩展）→ None。
fn extract_location(log: &LogFile) -> Option<(f64, f64, &'static str)> {
    // 参考页面在 apm-copter.bin / sample.bin 上实际取的是 ORGN 末点（上游 JS 解析器把 ORGN 视作实例 0）；
    // 若 ORGN 带实例字段则只取实例 0。
    let orgn_inst = if instance_field_name(log, "ORGN").is_some() {
        Some(0)
    } else {
        None
    };
    if let Some((lat, lon)) = last_latlon(log, "ORGN", orgn_inst) {
        return Some((lat, lon, "ORGN"));
    }
    if let Some((lat, lon)) = last_latlon(log, "POS", None) {
        return Some((lat, lon, "POS"));
    }
    if let (Some(la), Some(lo)) = (
        get_param(log, "AHRS_ORIGIN_LAT"),
        get_param(log, "AHRS_ORIGIN_LON"),
    ) {
        if la != 0.0 || lo != 0.0 {
            return Some((la, lo, "AHRS_ORIGIN"));
        }
    }
    if let Some((lat, lon)) = last_latlon(log, "GPS", Some(0)) {
        return Some((lat, lon, "GPS"));
    }
    None
}

fn resolve_location(
    log: &LogFile,
    opts: &Options,
    warnings: &mut Vec<String>,
) -> Result<(f64, f64, &'static str), ToolError> {
    if let (Some(lat), Some(lon)) = (opts.lat, opts.lon) {
        return Ok((lat, lon, "params"));
    }
    let Some((lat, lon, source)) = extract_location(log) else {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.location_not_found"
        )));
    };
    if !(-90.0..90.0).contains(&lat) || !(-180.0..180.0).contains(&lon) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.log_location_out_of_wmm_range",
            "lat" => lat,
            "lon" => lon
        )));
    }
    if source == "GPS" {
        warnings.push(i18n::tr!("be.lt_tune.warn.location_gps_fallback"));
    }
    Ok((lat, lon, source))
}

#[derive(Debug, Clone)]
struct AttSeries {
    source: &'static str,
    message: &'static str,
    instance: Option<u32>,
    label: String,
    time: Vec<f64>,
    q: Vec<Quat>,
}

fn att_series(
    log: &LogFile,
    source: &'static str,
    message: &'static str,
    instance: Option<u32>,
    label: String,
) -> Option<AttSeries> {
    let s = read_series(
        log,
        message,
        &[("Q1", true), ("Q2", true), ("Q3", true), ("Q4", true)],
        instance,
    )?;
    let q: Vec<Quat> = (0..s.time.len())
        .map(|i| Quat::new(s.cols[0][i], s.cols[1][i], s.cols[2][i], s.cols[3][i]))
        .collect();
    Some(AttSeries {
        source,
        message,
        instance,
        label,
        time: s.time,
        q,
    })
}

fn build_att_sources(log: &LogFile, warnings: &mut Vec<String>) -> Vec<AttSeries> {
    let mut out = Vec::new();
    if log.format_by_name("AHR2").is_some() {
        match att_series(log, "dcm", "AHR2", None, "DCM".to_string()) {
            Some(a) => out.push(a),
            None => warnings.push(i18n::tr!("be.lt_tune.warn.ahr2_missing_q")),
        }
    }
    let nkq_ids = instance_ids(log, "NKQ");
    if nkq_ids.contains(&0) {
        match att_series(log, "ekf2", "NKQ", Some(0), "EKF 2 IMU 1".to_string()) {
            Some(a) => out.push(a),
            None => warnings.push(i18n::tr!("be.lt_tune.warn.nkq_missing_q")),
        }
    }
    let xkq_ids = instance_ids(log, "XKQ");
    if !xkq_ids.is_empty() {
        let raw_primary = get_param(log, "EK3_PRIMARY").unwrap_or(0.0);
        let primary = if raw_primary.is_finite() && raw_primary >= 0.0 {
            raw_primary.round() as u32
        } else {
            0
        };
        if xkq_ids.contains(&primary) {
            match att_series(
                log,
                "ekf3",
                "XKQ",
                Some(primary),
                format!("EKF 3 IMU {}", primary + 1),
            ) {
                Some(a) => out.push(a),
                None => warnings.push(i18n::tr!(
                    "be.lt_tune.warn.xkq_missing_q",
                    "primary" => primary
                )),
            }
        } else {
            warnings.push(i18n::tr!(
                "be.lt_tune.warn.xkq_primary_instance_missing",
                "primary" => primary,
                "ids" => format!("{xkq_ids:?}")
            ));
        }
    }
    out
}

fn select_attitude(
    sources: &[AttSeries],
    choice: AttitudeChoice,
    log: &LogFile,
    warnings: &mut Vec<String>,
) -> Result<usize, ToolError> {
    if sources.is_empty() {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.no_attitude_source"
        )));
    }
    let names: Vec<String> = sources
        .iter()
        .map(|s| {
            i18n::tr!(
                "be.lt_tune.fmt.attitude_source_label",
                "source" => s.source,
                "message" => s.message,
                "label" => s.label
            )
        })
        .collect();
    let find = |key: &str| sources.iter().position(|s| s.source == key);
    match choice {
        AttitudeChoice::Auto => {
            let ekf = get_param(log, "AHRS_EKF_TYPE");
            let want = match ekf.map(|v| v.round() as i64) {
                Some(0) => Some("dcm"),
                Some(2) => Some("ekf2"),
                Some(3) => Some("ekf3"),
                _ => None,
            };
            if let Some(key) = want {
                if let Some(i) = find(key) {
                    return Ok(i);
                }
            }
            warnings.push(i18n::tr!(
                "be.lt_tune.warn.attitude_fallback",
                "ekf_type" => ekf
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| i18n::tr!("be.lt_tune.common.missing")),
                "source" => sources[0].source,
                "available" => names.join(&i18n::tr!("be.lt_tune.sep.list"))
            ));
            Ok(0)
        }
        AttitudeChoice::Dcm => find("dcm").ok_or_else(|| {
            ToolError::BadParams(i18n::tr!(
                "be.lt_tune.err.no_dcm_attitude_source",
                "available" => names.join(&i18n::tr!("be.lt_tune.sep.list"))
            ))
        }),
        AttitudeChoice::Ekf2 => find("ekf2").ok_or_else(|| {
            ToolError::BadParams(i18n::tr!(
                "be.lt_tune.err.no_ekf2_attitude_source",
                "available" => names.join(&i18n::tr!("be.lt_tune.sep.list"))
            ))
        }),
        AttitudeChoice::Ekf3 => find("ekf3").ok_or_else(|| {
            ToolError::BadParams(i18n::tr!(
                "be.lt_tune.err.no_ekf3_attitude_source",
                "available" => names.join(&i18n::tr!("be.lt_tune.sep.list"))
            ))
        }),
    }
}

fn quat_at(att: &AttSeries, t: f64) -> Quat {
    let n = att.time.len();
    if n == 0 {
        return Quat::identity();
    }
    if t <= att.time[0] {
        return att.q[0];
    }
    if t >= att.time[n - 1] {
        return att.q[n - 1];
    }
    let hi = att.time.partition_point(|&x| x <= t);
    let hi = hi.clamp(1, n - 1);
    let a = hi - 1;
    let dt = att.time[hi] - att.time[a];
    if dt <= 0.0 {
        return att.q[hi];
    }
    let ratio = (t - att.time[a]) / dt;
    slerp(&att.q[a], &att.q[hi], ratio)
}

/// 机体系期望场：`q^{-1} · earth_field`（上游 `get_body_frame_ef`）。
fn expected_body_series(
    att: &AttSeries,
    earth_vector: [f64; 3],
    mag_time: &[f64],
) -> [Vec<f64>; 3] {
    let mut out = [
        Vec::with_capacity(mag_time.len()),
        Vec::with_capacity(mag_time.len()),
        Vec::with_capacity(mag_time.len()),
    ];
    for &t in mag_time {
        let q = quat_at(att, t);
        let v = q.inverted().rotate(earth_vector);
        out[0].push(v[0]);
        out[1].push(v[1]);
        out[2].push(v[2]);
    }
    out
}

#[derive(Debug, Clone)]
struct MotorSource {
    kind: MotorKind,
    source: String,
    time: Vec<f64>,
    values: Vec<f64>,
}

fn detect_current(log: &LogFile) -> Option<MotorSource> {
    let s = read_series(log, "BAT", &[("Curr", true)], Some(0))?;
    let values = s.cols[0].clone();
    if values.is_empty() || !values.iter().any(|v| v.abs() > 0.0) {
        return None;
    }
    Some(MotorSource {
        kind: MotorKind::Current,
        source: "Battery 1 current".to_string(),
        time: s.time,
        values,
    })
}

fn detect_throttle(log: &LogFile) -> Option<MotorSource> {
    let (source_label, s) = read_series(log, "CTUN", &[("ThO", true)], None)
        .map(|s| ("Throttle (CTUN.ThO)", s))
        .or_else(|| {
            read_series(log, "RCOU", &[("C3", true)], None).map(|s| ("Throttle (RCOU.C3)", s))
        })?;
    let mut values = s.cols[0].clone();
    if values.is_empty() {
        return None;
    }
    // CTUN.ThO 在不同固件/机型可能是 0..1 或 0..100；按最大值判断并归一到 0..1（RGCS 约定）。
    let max_abs = values.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    if max_abs > 1.5 {
        for v in &mut values {
            *v /= 100.0;
        }
    }
    if !values.iter().any(|v| v.abs() > 1e-6) {
        return None;
    }
    Some(MotorSource {
        kind: MotorKind::Throttle,
        source: source_label.to_string(),
        time: s.time,
        values,
    })
}

fn build_motor_sources(
    log: &LogFile,
    mode: MotorMode,
    warnings: &mut Vec<String>,
) -> Result<Vec<MotorSource>, ToolError> {
    let current = detect_current(log);
    let throttle = if mode == MotorMode::Throttle {
        detect_throttle(log)
    } else {
        None
    };
    match mode {
        MotorMode::None => Ok(Vec::new()),
        MotorMode::Auto => match current {
            Some(c) => Ok(vec![c]),
            None => {
                warnings.push(i18n::tr!("be.lt_tune.warn.auto_motor_no_current"));
                Ok(Vec::new())
            }
        },
        MotorMode::Current => match current {
            Some(c) => Ok(vec![c]),
            None => Err(ToolError::BadParams(i18n::tr!(
                "be.lt_tune.err.motor_current_no_data"
            ))),
        },
        MotorMode::Throttle => match throttle {
            Some(t) => Ok(vec![t]),
            None => Err(ToolError::BadParams(i18n::tr!(
                "be.lt_tune.err.motor_throttle_no_data"
            ))),
        },
    }
}

// ---------------------------------------------------------------------------
// 方向检查（check_orientation）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Candidate {
    rotation: u32,
    error: f64,
}

#[derive(Debug, Clone)]
struct OrientOutcome {
    applicable: bool,
    reason: Option<String>,
    current: u32,
    chosen: u32,
    fix_applied: bool,
    mode: OrientMode,
    best: Option<Candidate>,
    second: Option<Candidate>,
    correct: Option<bool>,
    confident: Option<bool>,
    cost_ratio: Option<f64>,
    suggested: Option<u32>,
    candidates: Vec<Candidate>,
}

fn not_applicable_orientation(current: u32, mode: OrientMode, reason: &str) -> OrientOutcome {
    OrientOutcome {
        applicable: false,
        reason: Some(reason.to_string()),
        current,
        chosen: current,
        fix_applied: false,
        mode,
        best: None,
        second: None,
        correct: None,
        confident: None,
        cost_ratio: None,
        suggested: None,
        candidates: Vec::new(),
    }
}

/// 方向检查 + 得到实际用于拟合的 `rot`（已按 chosen 方向旋转）。
#[allow(clippy::too_many_arguments)]
fn compute_orientation(
    raw: &[Vec<f64>; 3],
    rotate: bool,
    current: u32,
    expected: &[Vec<f64>; 3],
    start: usize,
    n: usize,
    weights: &[f64],
    mode: OrientMode,
    ctl: &Ctl<'_>,
) -> Result<(OrientOutcome, [Vec<f64>; 3]), ToolError> {
    if !rotate {
        let out = not_applicable_orientation(
            current,
            mode,
            "internal compass or unsupported COMPASS_ORIENT; upstream only checks external compasses with a known rotation",
        );
        return Ok((out, raw.clone()));
    }
    let include_45 = mode == OrientMode::Fix45;
    let mut ef_mean = [0.0f64; 3];
    for j in 0..n {
        let di = start + j;
        ef_mean[0] += expected[0][di];
        ef_mean[1] += expected[1][di];
        ef_mean[2] += expected[2][di];
    }
    let nf = n as f64;
    ef_mean[0] /= nf;
    ef_mean[1] /= nf;
    ef_mean[2] /= nf;
    let mut candidates: Vec<Candidate> = Vec::new();
    for rot in 0u32..=43 {
        if rot == 38 || rot == 41 {
            continue;
        }
        if !include_45 && !right_angle_rotation(rot) {
            continue;
        }
        let Some(q) = Quat::from_rotation(rot) else {
            continue;
        };
        ctl.checkpoint()?;
        let mut mean = [0.0f64; 3];
        for j in 0..n {
            let di = start + j;
            let v = q.rotate([raw[0][di], raw[1][di], raw[2][di]]);
            mean[0] += v[0];
            mean[1] += v[1];
            mean[2] += v[2];
        }
        mean[0] /= nf;
        mean[1] /= nf;
        mean[2] /= nf;
        let off = [
            ef_mean[0] - mean[0],
            ef_mean[1] - mean[1],
            ef_mean[2] - mean[2],
        ];
        let mut error_sum = 0.0f64;
        for (j, &wj) in weights.iter().enumerate() {
            let di = start + j;
            let v = q.rotate([raw[0][di], raw[1][di], raw[2][di]]);
            let dx = v[0] - expected[0][di] + off[0];
            let dy = v[1] - expected[1][di] + off[1];
            let dz = v[2] - expected[2][di] + off[2];
            error_sum += (dx * dx + dy * dy + dz * dz) * wj;
        }
        let error = error_sum / nf;
        if !error.is_finite() {
            continue;
        }
        candidates.push(Candidate {
            rotation: rot,
            error,
        });
    }
    candidates.sort_by(|a, b| {
        a.error
            .partial_cmp(&b.error)
            .unwrap_or(Ordering::Equal)
            .then(a.rotation.cmp(&b.rotation))
    });
    if candidates.len() < 2 {
        let out = not_applicable_orientation(current, mode, "not enough valid rotation candidates");
        return Ok((out, raw.clone()));
    }
    let best = candidates[0];
    let second = candidates[1];
    let ratio = second.error / best.error;
    let confident = if ratio.is_finite() {
        ratio > 2.0
    } else {
        second.error > 0.0
    };
    let correct = best.rotation == current;
    let mut chosen = current;
    let mut fix_applied = false;
    if confident && !correct && mode != OrientMode::Check {
        chosen = best.rotation;
        fix_applied = true;
    }
    let q_chosen = Quat::from_rotation(chosen).unwrap_or_else(Quat::identity);
    let len = raw[0].len();
    let mut rotated = [
        Vec::with_capacity(len),
        Vec::with_capacity(len),
        Vec::with_capacity(len),
    ];
    for k in 0..len {
        let v = q_chosen.rotate([raw[0][k], raw[1][k], raw[2][k]]);
        rotated[0].push(v[0]);
        rotated[1].push(v[1]);
        rotated[2].push(v[2]);
    }
    let outcome = OrientOutcome {
        applicable: true,
        reason: None,
        current,
        chosen,
        fix_applied,
        mode,
        best: Some(best),
        second: Some(second),
        correct: Some(correct),
        confident: Some(confident),
        cost_ratio: if ratio.is_finite() { Some(ratio) } else { None },
        suggested: if confident && !correct {
            Some(best.rotation)
        } else {
            None
        },
        candidates,
    };
    Ok((outcome, rotated))
}

fn orientation_json(o: &OrientOutcome) -> Value {
    let candidates: Vec<Value> = o
        .candidates
        .iter()
        .map(|c| {
            json!({
                "rotation": c.rotation,
                "name": rotation_name(c.rotation),
                "label": rotation_label(c.rotation),
                "error": c.error,
            })
        })
        .collect();
    json!({
        "checked": o.applicable,
        "applicable": o.applicable,
        "reason": o.reason,
        "mode": o.mode.key(),
        "current": o.current,
        "current_name": rotation_name(o.current),
        "current_label": rotation_label(o.current),
        "chosen": o.chosen,
        "chosen_name": rotation_name(o.chosen),
        "chosen_label": rotation_label(o.chosen),
        "fix_applied": o.fix_applied,
        "correct": o.correct,
        "confident": o.confident,
        "cost_ratio": o.cost_ratio,
        "best": o.best.map(|c| c.rotation),
        "best_name": o.best.and_then(|c| rotation_name(c.rotation)),
        "best_label": o.best.map(|c| rotation_label(c.rotation)),
        "best_error": o.best.map(|c| c.error),
        "second_best": o.second.map(|c| c.rotation),
        "second_best_name": o.second.and_then(|c| rotation_name(c.rotation)),
        "second_best_label": o.second.map(|c| rotation_label(c.rotation)),
        "second_error": o.second.map(|c| c.error),
        "suggested": o.suggested,
        "suggested_label": o.suggested.map(rotation_label),
        "candidates": candidates,
    })
}

// ---------------------------------------------------------------------------
// 拟合（offsets / offsets+scale / offsets+iron，x 可选电机补偿）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct FittedParams {
    offsets: [f64; 3],
    scale: Option<f64>,
    diagonals: Option<[f64; 3]>,
    off_diagonals: Option<[f64; 3]>,
    motor: Option<[f64; 3]>,
}

#[derive(Debug, Clone, Copy)]
struct TargetCal {
    offsets: [f64; 3],
    diagonals: [f64; 3],
    off_diagonals: [f64; 3],
    scale: f64,
    motor: [f64; 3],
    motct: f64,
    orientation: u32,
}

struct FitEval {
    error_window: Vec<f64>,
    field_length_window: Vec<f64>,
    mean_error: f64,
    max_error: f64,
    residual_rms: f64,
}

struct FitOut {
    kind: FitKind,
    motor: Option<MotorKind>,
    motor_source: Option<String>,
    valid: bool,
    fitted: Option<FittedParams>,
    values: Vec<(String, f64)>,
    param_text: String,
    mean_error: Option<f64>,
    max_error: Option<f64>,
    residual_rms: Option<f64>,
    points: usize,
    plot: Option<(Vec<f64>, Vec<f64>)>,
    reason: Option<String>,
}

fn fitted_json(f: &FittedParams) -> Value {
    let mut m = Map::new();
    m.insert("offsets".into(), json!(f.offsets));
    if let Some(v) = f.scale {
        m.insert("scale".into(), json!(v));
    }
    if let Some(v) = f.diagonals {
        m.insert("diagonals".into(), json!(v));
    }
    if let Some(v) = f.off_diagonals {
        m.insert("off_diagonals".into(), json!(v));
    }
    if let Some(v) = f.motor {
        m.insert("motor".into(), json!(v));
    }
    Value::Object(m)
}

impl FitOut {
    fn to_json(&self) -> Value {
        let base = self.kind.label();
        let label = match &self.motor_source {
            Some(src) => format!("{base} + {src}"),
            None => base.to_string(),
        };
        let mut values = Map::new();
        for (k, v) in &self.values {
            values.insert(k.clone(), json!(v));
        }
        let mut m = Map::new();
        m.insert("name".into(), json!(self.kind.key()));
        m.insert("label".into(), json!(label));
        m.insert("motor".into(), json!(self.motor.map(|k| k.key())));
        m.insert("motor_source".into(), json!(self.motor_source));
        m.insert(
            "fit_type".into(),
            json!(
                self.motor
                    .map(|k| match k {
                        MotorKind::Current => 2,
                        MotorKind::Throttle => 1,
                    })
                    .unwrap_or(0)
            ),
        );
        m.insert("valid".into(), json!(self.valid));
        m.insert("values".into(), Value::Object(values));
        m.insert(
            "fitted".into(),
            match self.fitted {
                Some(f) => fitted_json(&f),
                None => Value::Null,
            },
        );
        m.insert("mean_error".into(), json!(self.mean_error));
        m.insert("max_error".into(), json!(self.max_error));
        m.insert("residual_rms".into(), json!(self.residual_rms));
        m.insert("points".into(), json!(self.points));
        m.insert(
            "plot".into(),
            match &self.plot {
                Some((e, l)) => json!({ "error_mgauss": e, "field_length_mgauss": l }),
                None => Value::Null,
            },
        );
        if let Some(r) = &self.reason {
            m.insert("reason".into(), json!(r));
        }
        m.insert("param_text".into(), json!(self.param_text));
        Value::Object(m)
    }
}

/// 解一个自由度阶段的 `min ||W^{1/2}(Ax-B)||^2`（与上游 `fit()` 的三段 A/B 布置一致）。
fn solve_fit(
    kind: FitKind,
    fit_mot: bool,
    motor_vals: Option<&[f64]>,
    rot: &[Vec<f64>; 3],
    expected: &[Vec<f64>; 3],
    start: usize,
    weights: &[f64],
) -> Result<FittedParams, String> {
    if fit_mot && motor_vals.is_none() {
        return Err(i18n::tr!("be.lt_tune.err.missing_motor_comp_series"));
    }
    let n = weights.len();
    let rows = 3 * n;
    let sw: Vec<f64> = weights.iter().map(|w| w.sqrt()).collect();
    let fill_common = |a: &mut [f64], cols: usize, motor_col: Option<usize>| {
        for (j, &w) in sw.iter().enumerate() {
            let di = start + j;
            let r = j * 3;
            a[r * cols] = w;
            a[(r + 1) * cols + 1] = w;
            a[(r + 2) * cols + 2] = w;
            if let Some(mc) = motor_col {
                let t = motor_vals.unwrap()[di] * w;
                a[r * cols + mc] = t;
                a[(r + 1) * cols + mc + 1] = t;
                a[(r + 2) * cols + mc + 2] = t;
            }
        }
    };
    match kind {
        FitKind::Offsets => {
            let cols = if fit_mot { 6 } else { 3 };
            let mut a = vec![0.0f64; rows * cols];
            fill_common(&mut a, cols, if fit_mot { Some(3) } else { None });
            let mut b2 = vec![0.0f64; rows];
            for (j, &w) in sw.iter().enumerate() {
                let di = start + j;
                let r = j * 3;
                for k in 0..3 {
                    b2[r + k] = (expected[k][di] - rot[k][di]) * w;
                }
            }
            let x = least_squares(&a, rows, cols, &b2)
                .ok_or_else(|| i18n::tr!("be.lt_tune.err.fit_offsets_rank_deficient"))?;
            let motor = if fit_mot {
                Some([x[3], x[4], x[5]])
            } else {
                None
            };
            Ok(FittedParams {
                offsets: [x[0], x[1], x[2]],
                scale: None,
                diagonals: None,
                off_diagonals: None,
                motor,
            })
        }
        FitKind::Scale => {
            let cols = if fit_mot { 7 } else { 4 };
            let mut a = vec![0.0f64; rows * cols];
            fill_common(&mut a, cols, if fit_mot { Some(4) } else { None });
            let mut b = vec![0.0f64; rows];
            for (j, &w) in sw.iter().enumerate() {
                let di = start + j;
                let r = j * 3;
                for k in 0..3 {
                    a[(r + k) * cols + 3] = rot[k][di] * w;
                    b[r + k] = expected[k][di] * w;
                }
            }
            let x = least_squares(&a, rows, cols, &b)
                .ok_or_else(|| i18n::tr!("be.lt_tune.err.fit_scale_rank_deficient"))?;
            let scale = x[3];
            if !scale.is_finite() || scale == 0.0 {
                return Err(i18n::tr!("be.lt_tune.err.fit_scale_invalid"));
            }
            let motor = if fit_mot {
                Some([x[4], x[5], x[6]])
            } else {
                None
            };
            Ok(FittedParams {
                offsets: [x[0] / scale, x[1] / scale, x[2] / scale],
                scale: Some(scale),
                diagonals: None,
                off_diagonals: None,
                motor,
            })
        }
        FitKind::Iron => {
            let cols = if fit_mot { 12 } else { 9 };
            let mut a = vec![0.0f64; rows * cols];
            fill_common(&mut a, cols, if fit_mot { Some(9) } else { None });
            let mut b = vec![0.0f64; rows];
            for (j, &w) in sw.iter().enumerate() {
                let di = start + j;
                let r = j * 3;
                let x = rot[0][di] * w;
                let y = rot[1][di] * w;
                let z = rot[2][di] * w;
                // 对角 1/2/3（列 3/4/5）
                a[r * cols + 3] = x;
                a[(r + 1) * cols + 4] = y;
                a[(r + 2) * cols + 5] = z;
                // off-diagonal 1/2/3（列 6/7/8）：与上游 setup_iron 完全相同的行列位置
                a[r * cols + 6] = y;
                a[(r + 1) * cols + 6] = x;
                a[r * cols + 7] = z;
                a[(r + 2) * cols + 7] = x;
                a[(r + 1) * cols + 8] = z;
                a[(r + 2) * cols + 8] = y;
                for k in 0..3 {
                    b[r + k] = expected[k][di] * w;
                }
            }
            let x = least_squares(&a, rows, cols, &b)
                .ok_or_else(|| i18n::tr!("be.lt_tune.err.fit_iron_rank_deficient"))?;
            let diag = [x[3], x[4], x[5]];
            let odi = [x[6], x[7], x[8]];
            let iron = [
                [diag[0], odi[0], odi[1]],
                [odi[0], diag[1], odi[2]],
                [odi[1], odi[2], diag[2]],
            ];
            let inv =
                inverse3(iron).ok_or_else(|| i18n::tr!("be.lt_tune.err.iron_matrix_singular"))?;
            let offsets = [
                x[0] * inv[0][0] + x[1] * inv[1][0] + x[2] * inv[2][0],
                x[0] * inv[0][1] + x[1] * inv[1][1] + x[2] * inv[2][1],
                x[0] * inv[0][2] + x[1] * inv[1][2] + x[2] * inv[2][2],
            ];
            let scale = (diag[0] + diag[1] + diag[2]) / 3.0;
            if !scale.is_finite() || scale == 0.0 {
                return Err(i18n::tr!("be.lt_tune.err.iron_scale_invalid"));
            }
            let motor = if fit_mot {
                Some([x[9], x[10], x[11]])
            } else {
                None
            };
            Ok(FittedParams {
                offsets,
                scale: Some(scale),
                diagonals: Some([diag[0] / scale, diag[1] / scale, diag[2] / scale]),
                off_diagonals: Some([odi[0] / scale, odi[1] / scale, odi[2] / scale]),
                motor,
            })
        }
    }
}

fn target_for(
    kind: FitKind,
    fitted: &FittedParams,
    motor: Option<MotorKind>,
    orientation: u32,
) -> TargetCal {
    let mut t = TargetCal {
        offsets: fitted.offsets,
        diagonals: [1.0; 3],
        off_diagonals: [0.0; 3],
        scale: 1.0,
        motor: [0.0; 3],
        motct: 0.0,
        orientation,
    };
    match kind {
        FitKind::Offsets => {}
        FitKind::Scale => {
            t.scale = fitted.scale.unwrap_or(1.0);
        }
        FitKind::Iron => {
            t.scale = fitted.scale.unwrap_or(1.0);
            t.diagonals = fitted.diagonals.unwrap_or([1.0; 3]);
            t.off_diagonals = fitted.off_diagonals.unwrap_or([0.0; 3]);
        }
    }
    if let Some(mk) = motor {
        t.motor = fitted.motor.unwrap_or([0.0; 3]);
        t.motct = mk.motct();
    }
    t
}

/// 范围校验 + 逐点误差（与上游 `evaluate_fit` + `apply_params` 同序：offset → scale → iron → motor）。
fn eval_target(
    target: &TargetCal,
    fit_motor: Option<&[f64]>,
    rot: &[Vec<f64>; 3],
    expected: &[Vec<f64>; 3],
    start: usize,
    weights: &[f64],
) -> Result<FitEval, String> {
    let valid = target.offsets.iter().all(|v| in_open(*v, OFFSETS_RANGE))
        && target
            .diagonals
            .iter()
            .all(|v| in_open(*v, DIAGONALS_RANGE))
        && target
            .off_diagonals
            .iter()
            .all(|v| in_open(*v, OFF_DIAGONALS_RANGE))
        && in_open(target.scale, SCALE_RANGE);
    if !valid {
        return Err(i18n::tr!("be.lt_tune.err.fit_params_out_of_range"));
    }
    let n = weights.len();
    let [d0, d1, d2] = target.diagonals;
    let [o0, o1, o2] = target.off_diagonals;
    let [mx, my, mz] = target.motor;
    let apply_scale = scale_valid(target.scale);
    let apply_iron = !all_zero(&target.diagonals);
    let mut errs = Vec::with_capacity(n);
    let mut lens = Vec::with_capacity(n);
    for j in 0..n {
        let k = start + j;
        let mut x = rot[0][k] + target.offsets[0];
        let mut y = rot[1][k] + target.offsets[1];
        let mut z = rot[2][k] + target.offsets[2];
        if apply_scale {
            x *= target.scale;
            y *= target.scale;
            z *= target.scale;
        }
        if apply_iron {
            let cx = x * d0 + y * o0 + z * o1;
            let cy = x * o0 + y * d1 + z * o2;
            let cz = x * o1 + y * o2 + z * d2;
            x = cx;
            y = cy;
            z = cz;
        }
        if let Some(mv) = fit_motor {
            let t = mv[k];
            x += mx * t;
            y += my * t;
            z += mz * t;
        }
        let dx = x - expected[0][k];
        let dy = y - expected[1][k];
        let dz = z - expected[2][k];
        let e = (dx * dx + dy * dy + dz * dz).sqrt();
        let l = (x * x + y * y + z * z).sqrt();
        if !e.is_finite() || !l.is_finite() {
            return Err(i18n::tr!("be.lt_tune.err.fit_error_nonfinite"));
        }
        errs.push(e);
        lens.push(l);
    }
    let nf = n as f64;
    let weighted: f64 = errs
        .iter()
        .zip(weights.iter())
        .map(|(e, w)| w * e * e)
        .sum::<f64>()
        / nf;
    let mean_error = weighted.sqrt();
    let residual_rms = (errs.iter().map(|e| e * e).sum::<f64>() / nf).sqrt();
    let max_error = errs.iter().fold(0.0f64, |m, e| m.max(*e));
    if !mean_error.is_finite() || !residual_rms.is_finite() || !max_error.is_finite() {
        return Err(i18n::tr!("be.lt_tune.err.fit_error_stats_nonfinite"));
    }
    Ok(FitEval {
        error_window: errs,
        field_length_window: lens,
        mean_error,
        max_error,
        residual_rms,
    })
}

/// 目标校准相对当前参数「会改变的项」，按 param_text 的规范顺序返回（f32 比较，同参数文件精度）。
fn diff_values(
    names: &CompassNames,
    cal: &CurrentCal,
    compass_motct: f64,
    target: &TargetCal,
) -> Vec<(String, f64)> {
    let mut out: Vec<(String, f64)> = Vec::new();
    let mut num = |name: &str, tgt: f64, cur: Option<f64>, default: f64| {
        let c = cur.unwrap_or(default);
        if (tgt as f32) != (c as f32) {
            out.push((name.to_string(), tgt));
        }
    };
    for k in 0..3 {
        num(&names.offsets[k], target.offsets[k], cal.offsets[k], 0.0);
    }
    for k in 0..3 {
        num(
            &names.diagonals[k],
            target.diagonals[k],
            cal.diagonals[k],
            1.0,
        );
    }
    for k in 0..3 {
        num(
            &names.off_diagonals[k],
            target.off_diagonals[k],
            cal.off_diagonals[k],
            0.0,
        );
    }
    for k in 0..3 {
        num(&names.motor[k], target.motor[k], cal.motor[k], 0.0);
    }
    num(&names.scale, target.scale, cal.scale, 1.0);
    let cur_orient = cal.orientation.unwrap_or(0.0);
    if (cur_orient - target.orientation as f64).abs() >= 0.5 {
        out.push((names.orientation.clone(), target.orientation as f64));
    }
    if (target.motct as f32) != (compass_motct as f32) {
        out.push(("COMPASS_MOTCT".to_string(), target.motct));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn compute_fit(
    kind: FitKind,
    motor: Option<&MotorSource>,
    motor_vals: Option<&[f64]>,
    rot: &[Vec<f64>; 3],
    expected: &[Vec<f64>; 3],
    start: usize,
    weights: &[f64],
    names: &CompassNames,
    cal: &CurrentCal,
    compass_motct: f64,
    orientation: u32,
    plot_idx: &[usize],
) -> FitOut {
    let n = weights.len();
    let mut out = FitOut {
        kind,
        motor: motor.map(|m| m.kind),
        motor_source: motor.map(|m| m.source.clone()),
        valid: false,
        fitted: None,
        values: Vec::new(),
        param_text: String::new(),
        mean_error: None,
        max_error: None,
        residual_rms: None,
        points: n,
        plot: None,
        reason: None,
    };
    let fit_mot = motor.is_some();
    let fitted = match solve_fit(
        kind,
        fit_mot,
        if fit_mot { motor_vals } else { None },
        rot,
        expected,
        start,
        weights,
    ) {
        Ok(f) => f,
        Err(e) => {
            out.reason = Some(e);
            return out;
        }
    };
    let target = target_for(kind, &fitted, motor.map(|m| m.kind), orientation);
    let ev = match eval_target(
        &target,
        if fit_mot { motor_vals } else { None },
        rot,
        expected,
        start,
        weights,
    ) {
        Ok(e) => e,
        Err(e) => {
            out.reason = Some(e);
            return out;
        }
    };
    let values = diff_values(names, cal, compass_motct, &target);
    let mut param_text = String::new();
    for (k, v) in &values {
        param_text.push_str(&format!("{},{}\n", k, param_to_string(*v)));
    }
    let err_plot: Vec<f64> = plot_idx.iter().map(|&k| ev.error_window[k]).collect();
    let len_plot: Vec<f64> = plot_idx
        .iter()
        .map(|&k| ev.field_length_window[k])
        .collect();
    out.valid = true;
    out.fitted = Some(fitted);
    out.values = values;
    out.param_text = param_text;
    out.mean_error = Some(ev.mean_error);
    out.max_error = Some(ev.max_error);
    out.residual_rms = Some(ev.residual_rms);
    out.plot = Some((err_plot, len_plot));
    out
}

// ---------------------------------------------------------------------------
// 罗盘原始数据装载
// ---------------------------------------------------------------------------

struct CompassLoaded {
    names: CompassNames,
    cal: CurrentCal,
    time: Vec<f64>,
    orig: [Vec<f64>; 3],
    raw: [Vec<f64>; 3],
    rotate: bool,
    warnings: Vec<String>,
}

fn load_compass(
    log: &LogFile,
    idx0: usize,
    ctl: &Ctl<'_>,
) -> Result<Option<CompassLoaded>, ToolError> {
    let ids = instance_ids(log, "MAG");
    if !ids.contains(&(idx0 as u32)) {
        return Ok(None);
    }
    let compass_no = idx0 + 1;
    let names = compass_names(compass_no);
    let mut warnings: Vec<String> = Vec::new();
    let cal = CurrentCal::load(log, &names, compass_no, &mut warnings);
    if let Some(fmt) = log.format_by_name("MAG") {
        let missing: Vec<&str> = ["OfsX", "OfsY", "OfsZ", "MOX", "MOY", "MOZ"]
            .iter()
            .copied()
            .filter(|f| fmt.field_index(f).is_none())
            .collect();
        if !missing.is_empty() {
            warnings.push(i18n::tr!(
                "be.lt_tune.warn.mag_missing_fields",
                "fields" => missing.join("/")
            ));
        }
    }
    let fields = [
        ("MagX", true),
        ("MagY", true),
        ("MagZ", true),
        ("OfsX", false),
        ("OfsY", false),
        ("OfsZ", false),
        ("MOX", false),
        ("MOY", false),
        ("MOZ", false),
    ];
    let Some(s) = read_series(log, "MAG", &fields, Some(idx0 as u32)) else {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_tune.err.mag_missing_xyz",
            "idx0" => idx0
        )));
    };
    let n = s.time.len();
    let orig: [Vec<f64>; 3] = [s.cols[0].clone(), s.cols[1].clone(), s.cols[2].clone()];
    let dia = cal.eff_diagonals();
    let odi = cal.eff_off_diagonals();
    let scale = cal.eff_scale();
    let inv_iron: Option<[[f64; 3]; 3]> = if all_zero(&dia) {
        None
    } else {
        let m = [
            [dia[0], odi[0], odi[1]],
            [odi[0], dia[1], odi[2]],
            [odi[1], odi[2], dia[2]],
        ];
        match inverse3(m) {
            Some(inv) => Some(inv),
            None => {
                warnings.push(i18n::tr!("be.lt_tune.warn.iron_matrix_not_invertible"));
                None
            }
        }
    };
    let mut raw = [
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    ];
    for k in 0..n {
        if k % 512 == 0 {
            ctl.checkpoint()?;
        }
        let mut x = s.cols[0][k] - s.cols[6][k];
        let mut y = s.cols[1][k] - s.cols[7][k];
        let mut z = s.cols[2][k] - s.cols[8][k];
        if let Some(inv) = inv_iron {
            let cx = x * inv[0][0] + y * inv[0][1] + z * inv[0][2];
            let cy = x * inv[1][0] + y * inv[1][1] + z * inv[1][2];
            let cz = x * inv[2][0] + y * inv[2][1] + z * inv[2][2];
            x = cx;
            y = cy;
            z = cz;
        }
        if scale_valid(scale) {
            x /= scale;
            y /= scale;
            z /= scale;
        }
        x -= s.cols[3][k];
        y -= s.cols[4][k];
        z -= s.cols[5][k];
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            return Err(ToolError::Internal(i18n::tr!(
                "be.lt_tune.err.mag_raw_nonfinite",
                "idx0" => idx0,
                "k" => k
            )));
        }
        raw[0].push(x);
        raw[1].push(y);
        raw[2].push(z);
    }
    let orientation = cal.eff_orientation();
    let external = cal.eff_external();
    let rotate = external != 0.0 && Quat::from_rotation(orientation).is_some();
    if rotate {
        // 外部罗盘：把已校准量从机体系按 orientation 的逆旋转回传感器原始系（上游 load 的 rotate 反向）。
        let inv = Quat::from_rotation(orientation).unwrap().inverted();
        for k in 0..n {
            let v = inv.rotate([raw[0][k], raw[1][k], raw[2][k]]);
            raw[0][k] = v[0];
            raw[1][k] = v[1];
            raw[2][k] = v[2];
        }
    }
    Ok(Some(CompassLoaded {
        names,
        cal,
        time: s.time,
        orig,
        raw,
        rotate,
        warnings,
    }))
}

fn not_present_compass_json(index: usize) -> Value {
    json!({
        "index": index,
        "label": format!("Compass {}", index + 1),
        "present": false,
        "rotate": false,
        "current_params": {},
        "device_id": null,
        "sample_count": 0,
        "sample_start_s": null,
        "sample_end_s": null,
        "coverage": 0.0,
        "original": null,
        "orientation": {
            "checked": false, "applicable": false, "reason": "compass not present", "mode": null,
            "current": null, "current_name": null, "current_label": null,
            "chosen": null, "chosen_name": null, "chosen_label": null, "fix_applied": false,
            "correct": null, "confident": null, "cost_ratio": null,
            "best": null, "best_name": null, "best_label": null, "best_error": null,
            "second_best": null, "second_best_name": null, "second_best_label": null, "second_error": null,
            "suggested": null, "suggested_label": null, "candidates": []
        },
        "fits": [],
        "plot": null,
        "warnings": []
    })
}

#[allow(clippy::too_many_arguments)]
fn skipped_compass_json(
    index: usize,
    label: &str,
    c: &CompassLoaded,
    sample_count: usize,
    sample_start_s: Option<f64>,
    sample_end_s: Option<f64>,
    orient: &OrientOutcome,
    warnings: &[String],
) -> Value {
    json!({
        "index": index,
        "label": label,
        "present": true,
        "rotate": c.rotate,
        "current_params": c.cal.current_params_json(&c.names),
        "device_id": c.cal.device_id,
        "sample_count": sample_count,
        "sample_start_s": sample_start_s,
        "sample_end_s": sample_end_s,
        "coverage": 0.0,
        "original": null,
        "orientation": orientation_json(orient),
        "fits": [],
        "plot": null,
        "warnings": warnings
    })
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

/// 日志中最多处理的罗盘数（MAG 实例 0/1/2；与上游 `for (i=0;i<3;i++)` 一致）。
const MAX_COMPASSES: usize = 3;

pub fn run(log: &LogFile, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    if log.kind != FileKind::DataFlash {
        return Err(ToolError::NotDataFlash(log.kind.as_str().to_string()));
    }
    let opts = Options::parse(params)?;
    let mut global_warnings: Vec<String> = Vec::new();
    ctl.report(&i18n::tr!("be.lt_tune.report.read_compass_data"), 4.0);
    ctl.checkpoint()?;
    let mut loaded: Vec<Option<CompassLoaded>> = Vec::with_capacity(MAX_COMPASSES);
    for i in 0..MAX_COMPASSES {
        ctl.checkpoint()?;
        loaded.push(load_compass(log, i, ctl)?);
    }
    if loaded.iter().all(|c| c.is_none()) {
        return Err(ToolError::Internal(i18n::tr!("be.lt_tune.err.no_mag_data")));
    }
    let mut overall_start = f64::INFINITY;
    let mut overall_end = f64::NEG_INFINITY;
    for c in loaded.iter().flatten() {
        overall_start = overall_start.min(c.time[0]);
        overall_end = overall_end.max(c.time[c.time.len() - 1]);
    }
    let start_s = opts.time_start_s.unwrap_or(overall_start);
    let end_s = opts.time_end_s.unwrap_or(overall_end);
    if end_s <= start_s {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.time_end_le_start_values",
            "end_s" => end_s,
            "start_s" => start_s
        )));
    }
    if end_s <= overall_start || start_s >= overall_end {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.time_window_no_overlap",
            "start_s" => start_s,
            "end_s" => end_s,
            "overall_start" => overall_start,
            "overall_end" => overall_end
        )));
    }

    // 位置 + WMM 期望场
    let (lat, lon, loc_source) = resolve_location(log, &opts, &mut global_warnings)?;
    let ef = expected_earth_field(lat, lon).ok_or_else(|| {
        ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.latlon_out_of_wmm_range",
            "lat" => lat,
            "lon" => lon
        ))
    })?;
    ctl.report(&i18n::tr!("be.lt_tune.report.resolve_attitude_field"), 12.0);
    ctl.checkpoint()?;

    // 姿态源
    let att_sources = build_att_sources(log, &mut global_warnings);
    let att_idx = select_attitude(&att_sources, opts.attitude, log, &mut global_warnings)?;
    let att = &att_sources[att_idx];
    let ekf_type = get_param(log, "AHRS_EKF_TYPE");
    let att_json = json!({
        "source": att.source,
        "message": att.message,
        "instance": att.instance,
        "label": att.label,
        "ekf_type": ekf_type,
        "available": att_sources.iter().map(|s| json!({ "source": s.source, "label": s.label, "selected": s.source == att.source, "sample_count": s.time.len() })).collect::<Vec<_>>(),
        "sample_count": att.time.len(),
    });

    // 电机补偿源（全日志共用）
    let motor_sources = build_motor_sources(log, opts.motor, &mut global_warnings)?;
    let compass_motct = get_param(log, "COMPASS_MOTCT").unwrap_or(0.0);

    struct Computed {
        present: bool,
        items: Vec<FitOut>,
        default_idx: Option<usize>,
        warnings: Vec<String>,
        json: Value,
        sample_start: Option<f64>,
        sample_end: Option<f64>,
    }
    let mut computed: Vec<Computed> = Vec::with_capacity(MAX_COMPASSES);
    let mut any_window_ok = false;
    for (i, loaded_i) in loaded.iter().enumerate() {
        let Some(c) = loaded_i.as_ref() else {
            computed.push(Computed {
                present: false,
                items: Vec::new(),
                default_idx: None,
                warnings: Vec::new(),
                json: not_present_compass_json(i),
                sample_start: None,
                sample_end: None,
            });
            continue;
        };
        let label = format!("Compass {}", i + 1);
        let mut cwarn = c.warnings.clone();
        let time = &c.time;
        let total = time.len();
        let start_idx = find_start_index(time, start_s);
        let end_idx = find_end_index_plus_one(time, end_s).min(total);
        let sample_count = end_idx.saturating_sub(start_idx);
        let current_u32 = c.cal.eff_orientation();
        if start_idx >= total || sample_count < MIN_FIT_SAMPLES {
            cwarn.push(i18n::tr!(
                "be.lt_tune.warn.compass_insufficient_samples",
                "sample_count" => sample_count,
                "min" => MIN_FIT_SAMPLES
            ));
            let orient = not_applicable_orientation(
                current_u32,
                opts.orientation_fix,
                "insufficient samples in selected time window",
            );
            let ss = if start_idx < total {
                Some(time[start_idx])
            } else {
                None
            };
            let se = if end_idx > start_idx && end_idx <= total {
                Some(time[end_idx - 1])
            } else {
                None
            };
            let j = skipped_compass_json(i, &label, c, sample_count, ss, se, &orient, &cwarn);
            computed.push(Computed {
                present: true,
                items: Vec::new(),
                default_idx: None,
                warnings: cwarn,
                json: j,
                sample_start: ss,
                sample_end: se,
            });
            continue;
        }
        any_window_ok = true;
        ctl.report(
            &i18n::tr!(
                "be.lt_tune.report.compute_compass_expected_field",
                "compass" => i + 1
            ),
            20.0 + (i as f32) * 8.0,
        );
        ctl.checkpoint()?;
        let expected = expected_body_series(att, ef.vector, time);
        let orig_error = calc_error(&expected, &c.orig);
        let bins = assign_bins(&expected, ctl)?;
        let (weights, coverage) = window_weights(&bins, start_idx, end_idx);
        let mut orig_sum = 0.0f64;
        for j in 0..sample_count {
            let e = orig_error[start_idx + j];
            orig_sum += weights[j] * e * e;
        }
        let orig_mean = (orig_sum / sample_count as f64).sqrt();
        if !orig_mean.is_finite() {
            return Err(ToolError::Internal(i18n::tr!(
                "be.lt_tune.err.compass_current_cal_nonfinite",
                "label" => label
            )));
        }
        ctl.report(
            &i18n::tr!(
                "be.lt_tune.report.check_compass_orientation",
                "compass" => i + 1
            ),
            38.0 + (i as f32) * 8.0,
        );
        ctl.checkpoint()?;
        let (orient, rot_series) = compute_orientation(
            &c.raw,
            c.rotate,
            current_u32,
            &expected,
            start_idx,
            sample_count,
            &weights,
            opts.orientation_fix,
            ctl,
        )?;
        if orient.applicable {
            let best = orient.best.unwrap();
            let second = orient.second.unwrap();
            let ratio_txt = orient
                .cost_ratio
                .map(|r| format!("{r:.2}"))
                .unwrap_or_else(|| "∞".to_string());
            let correct = orient.correct.unwrap_or(false);
            if orient.fix_applied {
                cwarn.push(i18n::tr!(
                    "be.lt_tune.warn.orientation_fixed",
                    "current" => rotation_label(orient.current),
                    "chosen" => rotation_label(orient.chosen),
                    "best_error" => format!("{:.6}", best.error),
                    "second_error" => format!("{:.6}", second.error),
                    "ratio" => ratio_txt
                ));
            } else if orient.suggested.is_some() {
                cwarn.push(i18n::tr!(
                    "be.lt_tune.warn.orientation_maybe_wrong",
                    "current" => rotation_label(orient.current),
                    "suggested" => rotation_label(best.rotation),
                    "best_error" => format!("{:.6}", best.error),
                    "second_error" => format!("{:.6}", second.error),
                    "ratio" => ratio_txt
                ));
            } else if !correct {
                cwarn.push(i18n::tr!(
                    "be.lt_tune.warn.orientation_low_confidence",
                    "ratio" => ratio_txt,
                    "current" => rotation_label(orient.current),
                    "best" => rotation_label(best.rotation),
                    "second" => rotation_label(second.rotation)
                ));
            }
        }

        // 拟合：先无电机，再各电机源；每个源内按 offsets→scale→iron（fits 过滤后）。
        let plot_idx = downsample_indices(sample_count, MAX_PLOT_POINTS);
        let mut items: Vec<FitOut> = Vec::new();
        let jobs = opts.fits.len() * (1 + motor_sources.len());
        let mut done = 0usize;
        for kind in &opts.fits {
            ctl.checkpoint()?;
            ctl.report(
                &i18n::tr!(
                    "be.lt_tune.report.fit_compass",
                    "compass" => i + 1,
                    "kind" => kind.label()
                ),
                45.0 + (i as f32) * 15.0 + 14.0 * (done as f32) / jobs.max(1) as f32,
            );
            items.push(compute_fit(
                *kind,
                None,
                None,
                &rot_series,
                &expected,
                start_idx,
                &weights,
                &c.names,
                &c.cal,
                compass_motct,
                orient.chosen,
                &plot_idx,
            ));
            done += 1;
        }
        for ms in &motor_sources {
            let vals = linear_interp(&ms.values, &ms.time, time);
            for kind in &opts.fits {
                ctl.checkpoint()?;
                ctl.report(
                    &i18n::tr!(
                        "be.lt_tune.report.fit_compass_with_source",
                        "compass" => i + 1,
                        "kind" => kind.label(),
                        "source" => ms.source
                    ),
                    45.0 + (i as f32) * 15.0 + 14.0 * (done as f32) / jobs.max(1) as f32,
                );
                items.push(compute_fit(
                    *kind,
                    Some(ms),
                    Some(&vals),
                    &rot_series,
                    &expected,
                    start_idx,
                    &weights,
                    &c.names,
                    &c.cal,
                    compass_motct,
                    orient.chosen,
                    &plot_idx,
                ));
                done += 1;
            }
        }
        let default_idx = items.iter().position(|f| f.valid && f.motor.is_none());
        let fits_json: Vec<Value> = items.iter().map(|f| f.to_json()).collect();

        // 曲线（与 plot.time_s 下标对齐；每序列 ≤2000 点）
        let mut p_time = Vec::with_capacity(plot_idx.len());
        let mut ex = Vec::with_capacity(plot_idx.len());
        let mut ey = Vec::with_capacity(plot_idx.len());
        let mut ez = Vec::with_capacity(plot_idx.len());
        let mut mx = Vec::with_capacity(plot_idx.len());
        let mut my = Vec::with_capacity(plot_idx.len());
        let mut mz = Vec::with_capacity(plot_idx.len());
        let mut eo = Vec::with_capacity(plot_idx.len());
        for &k in &plot_idx {
            let di = start_idx + k;
            p_time.push(time[di]);
            ex.push(expected[0][di]);
            ey.push(expected[1][di]);
            ez.push(expected[2][di]);
            mx.push(c.orig[0][di]);
            my.push(c.orig[1][di]);
            mz.push(c.orig[2][di]);
            eo.push(orig_error[di]);
        }
        let plot = json!({
            "time_s": p_time,
            "expected_mgauss": { "x": ex, "y": ey, "z": ez },
            "measured_orig_mgauss": { "x": mx, "y": my, "z": mz },
            "error_orig_mgauss": eo,
            "expected_field_length_mgauss": ef.intensity_gauss * 1000.0,
        });
        let ss = time[start_idx];
        let se = time[end_idx - 1];
        let cj = json!({
            "index": i,
            "label": label,
            "present": true,
            "rotate": c.rotate,
            "current_params": c.cal.current_params_json(&c.names),
            "device_id": c.cal.device_id,
            "sample_count": sample_count,
            "sample_start_s": ss,
            "sample_end_s": se,
            "coverage": coverage,
            "original": { "mean_error": orig_mean },
            "orientation": orientation_json(&orient),
            "fits": fits_json,
            "plot": plot,
            "warnings": cwarn,
        });
        computed.push(Computed {
            present: true,
            items,
            default_idx,
            warnings: cwarn,
            json: cj,
            sample_start: Some(ss),
            sample_end: Some(se),
        });
    }
    if !any_window_ok {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_tune.err.insufficient_compass_samples",
            "start_s" => start_s,
            "end_s" => end_s,
            "min" => MIN_FIT_SAMPLES
        )));
    }

    // 顶层默认参数集：各罗盘第一个 valid 的无电机拟合；否则寻找所有罗盘共有的同一电机类型。
    let present_ci: Vec<usize> = computed
        .iter()
        .enumerate()
        .filter(|(_, c)| c.present)
        .map(|(i, _)| i)
        .collect();
    let mut selection: Vec<(usize, FitKind, Option<MotorKind>)> = Vec::new();
    let mut sel_values: Vec<Vec<(String, f64)>> = Vec::new();
    let mut complete = true;
    for &ci in &present_ci {
        let c = &computed[ci];
        if let Some(di) = c.default_idx {
            let f = &c.items[di];
            selection.push((ci, f.kind, f.motor));
            sel_values.push(f.values.clone());
        } else {
            complete = false;
            break;
        }
    }
    let mut sel_motor: Option<MotorKind> = None;
    if !complete {
        for mk in [MotorKind::Current, MotorKind::Throttle] {
            let mut sel: Vec<(usize, FitKind, Option<MotorKind>)> = Vec::new();
            let mut vals: Vec<Vec<(String, f64)>> = Vec::new();
            let mut ok = true;
            for &ci in &present_ci {
                let c = &computed[ci];
                if let Some(fi) = c.items.iter().position(|f| f.valid && f.motor == Some(mk)) {
                    sel.push((ci, c.items[fi].kind, Some(mk)));
                    vals.push(c.items[fi].values.clone());
                } else {
                    ok = false;
                    break;
                }
            }
            if ok {
                sel_motor = Some(mk);
                selection = sel;
                sel_values = vals;
                complete = true;
                break;
            }
        }
    }
    let mut param_text: Option<String> = None;
    if complete && !present_ci.is_empty() {
        let mut lines = String::new();
        for vals in &sel_values {
            for (name, val) in vals {
                if name == "COMPASS_MOTCT" {
                    continue;
                }
                lines.push_str(&format!("{},{}\n", name, param_to_string(*val)));
            }
        }
        let target_motct = sel_motor.map(|m| m.motct()).unwrap_or(0.0);
        if (target_motct as f32) != (compass_motct as f32) {
            lines.push_str(&format!(
                "COMPASS_MOTCT,{}\n",
                param_to_string(target_motct)
            ));
        }
        param_text = Some(lines);
    } else {
        global_warnings.push(i18n::tr!("be.lt_tune.warn.no_unified_param_set"));
    }
    let param_selection: Vec<Value> = selection
        .iter()
        .map(|(ci, kind, mk)| json!({ "compass": ci, "fit": kind.key(), "motor": mk.map(|m| m.key()) }))
        .collect();

    // 汇总 warnings（罗盘内已含 "Compass N:" 前缀者原样保留）
    let mut warnings: Vec<String> = global_warnings.clone();
    for (i, c) in computed.iter().enumerate() {
        for w in &c.warnings {
            if w.starts_with("Compass ") {
                warnings.push(w.clone());
            } else {
                warnings.push(format!("Compass {}: {}", i + 1, w));
            }
        }
    }
    let top_sample_start = computed
        .iter()
        .filter_map(|c| c.sample_start)
        .reduce(f64::min);
    let top_sample_end = computed
        .iter()
        .filter_map(|c| c.sample_end)
        .reduce(f64::max);
    ctl.report(&i18n::tr!("be.lt_tune.report.generate_results"), 98.0);
    ctl.checkpoint()?;
    let out = json!({
        "schema": 1,
        "kind": "magfit",
        "time": {
            "start_s": start_s,
            "end_s": end_s,
            "sample_start_s": top_sample_start,
            "sample_end_s": top_sample_end,
            "data_start_s": overall_start,
            "data_end_s": overall_end,
        },
        "location": { "lat": lat, "lon": lon, "source": loc_source },
        "earth_field": {
            "declination_deg": ef.declination_deg,
            "inclination_deg": ef.inclination_deg,
            "intensity_gauss": ef.intensity_gauss,
            "vector_mgauss": ef.vector,
        },
        "attitude": att_json,
        "compass_motct": compass_motct,
        "compasses": computed.iter().map(|c| c.json.clone()).collect::<Vec<_>>(),
        "warnings": warnings,
        "param_selection": param_selection,
        "param_text": param_text,
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::needless_range_loop)]
    use super::*;
    use logparse::{FieldKind, FieldLayout, Format};
    use std::sync::atomic::AtomicBool;

    // -----------------------------------------------------------------------
    // 纯函数单测
    // -----------------------------------------------------------------------

    #[test]
    fn param_to_string_matches_reference_param_file() {
        // 期望字符串取自真实参考输出 MAGFit.param（apm-copter.bin / sample.bin）。
        let cases: &[(f64, &str)] = &[
            (57.457035147231565, "57.457035"),
            (-91.12940436434599, "-91.1294"),
            (22.036522415888776, "22.036522"),
            (-1.2548819349743041, "-1.254882"),
            (165.80257186698498, "165.80257"),
            (149.2858787314803, "149.28587"),
            (472.91435673654354, "472.91437"),
            (-470.92062011447564, "-470.92062"),
            (1.001752495765686, "1.0017525"),
            (1.1083675622940063, "1.1083676"),
            (0.9489181043868506, "0.9489181"),
            (0.06424255863547894, "0.06424256"),
            (0.000012345, "0.000012345"),
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (6.0, "6"),
        ];
        for (v, want) in cases {
            assert_eq!(param_to_string(*v), *want, "value={v}");
        }
    }

    #[test]
    fn window_slicing_matches_upstream_find_indices() {
        let time: Vec<f64> = (0..=10).map(|i| i as f64).collect();
        // 全量：start=0 → 0；end=10 → len。
        assert_eq!(find_start_index(&time, 0.0), 0);
        assert_eq!(find_end_index_plus_one(&time, 10.0), 11);
        assert_eq!(find_end_index_plus_one(&time, 100.0), 11);
        // 上游 find_start_index：最后一个 time < start 的下标（包含起点前一个样本）。
        assert_eq!(find_start_index(&time, 3.5), 3);
        assert_eq!(find_start_index(&time, 3.0), 2);
        // 上游 find_end_index+1：包含 end 之后紧邻的第一个样本。
        assert_eq!(find_end_index_plus_one(&time, 7.2), 9); // 含下标 8
        assert_eq!(find_end_index_plus_one(&time, 7.0), 9); // 含下标 8（第一个 > 7.0 的样本）
        assert_eq!(find_end_index_plus_one(&time, 7.99), 9);
        assert_eq!(find_end_index_plus_one(&time, 8.0), 10); // 含下标 9
        // 窗口完全在起点之前 → 仍返回 1（只有 1 个样本，fit 会因样本不足跳过）。
        assert_eq!(find_end_index_plus_one(&time, -5.0), 1);
    }

    #[test]
    fn weights_and_coverage_match_upstream() {
        // 每个格点恰好 1 个样本：coverage=1，权重全 1。
        let bins: Vec<usize> = (0..NUM_BINS).collect();
        let (w, cov) = window_weights(&bins, 0, NUM_BINS);
        assert!((cov - 1.0).abs() < 1e-15);
        assert!(w.iter().all(|v| (*v - 1.0).abs() < 1e-15));
        // 全部落在同一格：coverage=1/80；权重 = 平均格点数/80 = 1。
        let bins = vec![3usize; 80];
        let (w, cov) = window_weights(&bins, 0, 80);
        assert!((cov - 1.0 / 80.0).abs() < 1e-15);
        assert!(w.iter().all(|v| (*v - 1.0).abs() < 1e-15));
        // 两格：格 0 有 60 个、格 1 有 20 个 → mean_bin_size=40；权重 40/60、40/20；平均权重=1。
        let mut bins = vec![0usize; 60];
        bins.extend(vec![1usize; 20]);
        let (w, cov) = window_weights(&bins, 0, 80);
        assert!((cov - 2.0 / 80.0).abs() < 1e-15);
        assert!((w[0] - 40.0 / 60.0).abs() < 1e-12 && (w[79] - 2.0).abs() < 1e-12);
        let mean = w.iter().sum::<f64>() / 80.0;
        assert!(
            (mean - 1.0).abs() < 1e-12,
            "average weight should be about 1: {mean}"
        );
    }

    #[test]
    fn downsample_bounded_and_keeps_both_ends() {
        for n in [1usize, 2, 10, 1999, 2000, 2001, 4001, 20_000, 123_457] {
            let idx = downsample_indices(n, MAX_PLOT_POINTS);
            assert!(idx.len() <= MAX_PLOT_POINTS, "n={n} len={}", idx.len());
            assert_eq!(idx[0], 0, "n={n}");
            assert_eq!(*idx.last().unwrap(), n - 1, "n={n}");
            assert!(
                idx.windows(2).all(|w| w[0] < w[1]),
                "n={n} is not strictly increasing"
            );
            if n <= MAX_PLOT_POINTS {
                assert_eq!(idx.len(), n);
            }
        }
    }

    #[test]
    fn linear_interp_matches_upstream_reference_semantics() {
        let values = [10.0, 20.0, 40.0, 80.0, 100.0];
        let index = [0.0, 1.0, 3.0, 4.0, 6.0];
        let query = [
            -5.0, 0.0, 0.25, 0.5, 1.0, 2.0, 3.0, 3.5, 4.0, 5.0, 6.0, 100.0,
        ];
        let ours = linear_interp(&values, &index, &query);
        let reference = linear_interp_reference(&values, &index, &query);
        for (i, (a, b)) in ours.iter().zip(reference.iter()).enumerate() {
            assert!((a - b).abs() < 1e-12, "q={} ours={a} ref={b}", query[i]);
        }
        // 具体值：0.5 → 15；2.0 → 30；3.5 → 60；5.0 → 90；边界夹紧。
        let want = [
            10.0, 10.0, 12.5, 15.0, 20.0, 30.0, 40.0, 60.0, 80.0, 90.0, 100.0, 100.0,
        ];
        for (a, b) in ours.iter().zip(want.iter()) {
            assert!((a - b).abs() < 1e-12, "ours={a} want={b}");
        }
        // 单点/空序列不 panic。
        assert_eq!(
            linear_interp(&[5.0], &[1.0], &[0.0, 1.0, 9.0]),
            vec![5.0, 5.0, 5.0]
        );
        assert_eq!(linear_interp(&[], &[], &[0.0]), vec![0.0]);
    }

    // -----------------------------------------------------------------------
    // 合成 DataFlash 日志（直接构造 LogFile；验证整条 run 链路）
    // -----------------------------------------------------------------------

    /// 合成日志使用的 WMM 期望场（lat=30.2937645, lon=104.3780558；与真实参考同一地点）。
    const SYN_LAT: f64 = 30.2937645;
    const SYN_LON: f64 = 104.3780558;
    const SYN_EF: [f64; 3] = [341.6871565734483, -15.558158484107791, 375.55758885315964];
    const N_SYN: usize = 240;

    fn mk_format(type_id: u16, name: &str, fields: &[(&str, FieldKind)]) -> Format {
        let mut off = 3u16;
        let mut layouts = Vec::with_capacity(fields.len());
        let mut columns = Vec::with_capacity(fields.len());
        for (n, k) in fields {
            layouts.push(FieldLayout {
                name: n.to_string(),
                kind: *k,
                offset: off,
            });
            off += k.size();
            columns.push(n.to_string());
        }
        Format {
            type_id,
            length: off,
            name: name.to_string(),
            format: String::new(),
            columns,
            fields: layouts,
            computed_length: off,
            unsupported: None,
            time_field: Some(0),
            time_scale: 1,
        }
    }

    fn syn_time(k: usize) -> f64 {
        10.0 + k as f64 * 0.1
    }
    fn syn_t_us(k: usize) -> u64 {
        (syn_time(k) * 1e6).round() as u64
    }
    fn syn_current(k: usize) -> f64 {
        8.0 + 6.0 * ((k * 7 % 11) as f64) / 10.0
    }

    /// 覆盖球面多方向的确定性姿态序列（roll/pitch 摆动 + yaw 连续旋转）。
    fn syn_quat(k: usize) -> Quat {
        let kf = k as f64;
        let mut q = Quat::identity();
        q.set_from_euler(
            0.85 * (kf * 0.31 + 0.2).sin(),
            0.65 * (kf * 0.17 + 0.7).sin(),
            kf * 0.19,
        );
        q
    }

    fn base_params(external: bool, orient: u32) -> Vec<(String, f64)> {
        let mut p: Vec<(String, f64)> = vec![
            ("AHRS_EKF_TYPE".into(), 3.0),
            ("EK3_PRIMARY".into(), 0.0),
            ("COMPASS_MOTCT".into(), 0.0),
            ("COMPASS_OFS_X".into(), 0.0),
            ("COMPASS_OFS_Y".into(), 0.0),
            ("COMPASS_OFS_Z".into(), 0.0),
            ("COMPASS_DIA_X".into(), 1.0),
            ("COMPASS_DIA_Y".into(), 1.0),
            ("COMPASS_DIA_Z".into(), 1.0),
            ("COMPASS_ODI_X".into(), 0.0),
            ("COMPASS_ODI_Y".into(), 0.0),
            ("COMPASS_ODI_Z".into(), 0.0),
            ("COMPASS_MOT_X".into(), 0.0),
            ("COMPASS_MOT_Y".into(), 0.0),
            ("COMPASS_MOT_Z".into(), 0.0),
            ("COMPASS_SCALE".into(), 1.0),
            ("COMPASS_ORIENT".into(), orient as f64),
            ("COMPASS_EXTERNAL".into(), if external { 1.0 } else { 0.0 }),
            ("COMPASS_USE".into(), 1.0),
            ("COMPASS_DEV_ID".into(), 1.0),
        ];
        p.sort_by(|a, b| a.0.cmp(&b.0));
        p
    }

    fn hdr(t: u16) -> Vec<u8> {
        vec![0xA3, 0x95, t as u8]
    }
    fn put_u64(r: &mut Vec<u8>, v: u64) {
        r.extend_from_slice(&v.to_le_bytes());
    }
    fn put_u8(r: &mut Vec<u8>, v: u8) {
        r.push(v);
    }
    fn put_f32(r: &mut Vec<u8>, v: f64) {
        r.extend_from_slice(&(v as f32).to_le_bytes());
    }

    /// 构造合成日志：MAG（内部或外部，orientation 可设）、XKQ 姿态、可选 BAT 电流。
    /// `mag_for(k, expected_body, current_a)` 返回要写入 MAG.MagX/Y/Z 的已校准读数（mGauss）。
    fn synthetic_log(
        mag_for: &dyn Fn(usize, [f64; 3], f64) -> [f64; 3],
        with_current: bool,
        external: bool,
        orient: u32,
    ) -> LogFile {
        let mut lf = LogFile::with_kind(FileKind::DataFlash);
        lf.upsert_format(mk_format(
            210,
            "XKQ",
            &[
                ("TimeUS", FieldKind::U64),
                ("C", FieldKind::U8),
                ("Q1", FieldKind::F32),
                ("Q2", FieldKind::F32),
                ("Q3", FieldKind::F32),
                ("Q4", FieldKind::F32),
            ],
        ));
        lf.upsert_format(mk_format(
            211,
            "MAG",
            &[
                ("TimeUS", FieldKind::U64),
                ("I", FieldKind::U8),
                ("MagX", FieldKind::F32),
                ("MagY", FieldKind::F32),
                ("MagZ", FieldKind::F32),
                ("OfsX", FieldKind::F32),
                ("OfsY", FieldKind::F32),
                ("OfsZ", FieldKind::F32),
                ("MOX", FieldKind::F32),
                ("MOY", FieldKind::F32),
                ("MOZ", FieldKind::F32),
            ],
        ));
        if with_current {
            lf.upsert_format(mk_format(
                212,
                "BAT",
                &[
                    ("TimeUS", FieldKind::U64),
                    ("Inst", FieldKind::U8),
                    ("Curr", FieldKind::F32),
                ],
            ));
        }
        for k in 0..N_SYN {
            let t_us = syn_t_us(k);
            let q = syn_quat(k);
            let expected = q.inverted().rotate(SYN_EF);
            let cur = if with_current { syn_current(k) } else { 0.0 };
            let mag = mag_for(k, expected, cur);

            let mut r = hdr(210);
            put_u64(&mut r, t_us);
            put_u8(&mut r, 0);
            put_f32(&mut r, q.q1);
            put_f32(&mut r, q.q2);
            put_f32(&mut r, q.q3);
            put_f32(&mut r, q.q4);
            lf.push_record(210, t_us, &r);

            let mut r = hdr(211);
            put_u64(&mut r, t_us);
            put_u8(&mut r, 0);
            for v in mag {
                put_f32(&mut r, v);
            }
            for _ in 0..6 {
                put_f32(&mut r, 0.0);
            } // OfsX/Y/Z, MOX/Y/Z
            lf.push_record(211, t_us, &r);

            if with_current {
                let mut r = hdr(212);
                put_u64(&mut r, t_us);
                put_u8(&mut r, 0);
                put_f32(&mut r, cur);
                lf.push_record(212, t_us, &r);
            }
        }
        lf.params = base_params(external, orient);
        lf
    }

    fn run_syn(lf: &LogFile, extra: Value) -> Result<Value, ToolError> {
        let mut params = serde_json::Map::new();
        params.insert("lat".into(), json!(SYN_LAT));
        params.insert("lon".into(), json!(SYN_LON));
        if let Some(o) = extra.as_object() {
            for (k, v) in o {
                params.insert(k.clone(), v.clone());
            }
        }
        let params = Value::Object(params);
        let cancel = AtomicBool::new(false);
        let mut cb = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut cb);
        run(lf, &params, &mut ctl)
    }

    fn fit_named<'a>(out: &'a Value, motor: Option<&str>, name: &str) -> &'a Value {
        out["compasses"][0]["fits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name && f["motor"].as_str() == motor)
            .unwrap_or_else(|| panic!("fit not found: motor={motor:?} name={name}"))
    }

    fn fit_offsets(out: &Value, motor: Option<&str>, name: &str) -> [f64; 3] {
        let f = fit_named(out, motor, name);
        assert_eq!(f["valid"], true, "fit {name} invalid: {:?}", f["reason"]);
        let o = &f["fitted"]["offsets"];
        [
            o[0].as_f64().unwrap(),
            o[1].as_f64().unwrap(),
            o[2].as_f64().unwrap(),
        ]
    }

    #[test]
    fn synthetic_offsets_recovered() {
        let truth = [12.0, -7.5, 5.25];
        let lf = synthetic_log(
            &|_, e, _| [e[0] - truth[0], e[1] - truth[1], e[2] - truth[2]],
            false,
            false,
            0,
        );
        let out = run_syn(&lf, json!({"motor": "none"})).unwrap();
        assert_eq!(out["compasses"][0]["present"], true);
        assert_eq!(out["compasses"][0]["fits"].as_array().unwrap().len(), 3);
        let o = fit_offsets(&out, None, "offsets");
        for k in 0..3 {
            assert!(
                (o[k] - truth[k]).abs() < 2e-2,
                "offsets[{k}]={} truth={}",
                o[k],
                truth[k]
            );
        }
        let f = fit_named(&out, None, "offsets");
        assert!(
            f["mean_error"].as_f64().unwrap() < 0.05,
            "mean_error={}",
            f["mean_error"]
        );
        // 目标校准写回：offsets fit 应含 OFS 及对非默认铁磁/尺度参数的重置；恒等当前参数下仅 OFS 变化。
        let vals = f["values"].as_object().unwrap();
        assert!(vals.contains_key("COMPASS_OFS_X") && vals.contains_key("COMPASS_OFS_Z"));
        assert!(
            !vals.contains_key("COMPASS_DIA_X"),
            "current DIA=1: must not be written again"
        );
        assert!(
            !vals.contains_key("COMPASS_MOTCT"),
            "current MOTCT=0: must not be written again"
        );
        let text = f["param_text"].as_str().unwrap();
        assert!(text.contains("COMPASS_OFS_X,12\n"), "{text}");
    }

    #[test]
    fn synthetic_scale_and_iron_recovered() {
        // offsets + scale：mag = e/S - off → fit 恢复 off、S。
        let off = [-4.0, 9.0, 2.0];
        let s = 1.12;
        let lf = synthetic_log(
            &|_, e, _| [e[0] / s - off[0], e[1] / s - off[1], e[2] / s - off[2]],
            false,
            false,
            0,
        );
        let out = run_syn(&lf, json!({"motor": "none", "fits": ["scale"]})).unwrap();
        assert_eq!(out["compasses"][0]["fits"].as_array().unwrap().len(), 1);
        let f = fit_named(&out, None, "scale");
        assert_eq!(f["valid"], true, "{:?}", f["reason"]);
        let o = fit_offsets(&out, None, "scale");
        for k in 0..3 {
            assert!(
                (o[k] - off[k]).abs() < 2e-2,
                "scale offsets[{k}]={} want={}",
                o[k],
                off[k]
            );
        }
        let got_s = f["fitted"]["scale"].as_f64().unwrap();
        assert!((got_s - s).abs() < 2e-3, "scale={got_s} want={s}");
        let vals = f["values"].as_object().unwrap();
        assert!(
            vals.contains_key("COMPASS_SCALE"),
            "a scale change should write COMPASS_SCALE"
        );
        assert!(
            !vals.contains_key("COMPASS_DIA_X"),
            "DIA is currently 1 and must not be written"
        );

        // offsets + iron：mag = I^{-1} e → fit 恢复 scale=mean(diag)、DIA=I/S、ODI=odi/S、offsets≈0。
        let diag = [1.05, 0.95, 1.02];
        let odi = [0.02, -0.01, 0.03];
        let iron = [
            [diag[0], odi[0], odi[1]],
            [odi[0], diag[1], odi[2]],
            [odi[1], odi[2], diag[2]],
        ];
        let inv = inverse3(iron).unwrap();
        let lf = synthetic_log(
            &|_, e, _| {
                [
                    inv[0][0] * e[0] + inv[0][1] * e[1] + inv[0][2] * e[2],
                    inv[1][0] * e[0] + inv[1][1] * e[1] + inv[1][2] * e[2],
                    inv[2][0] * e[0] + inv[2][1] * e[1] + inv[2][2] * e[2],
                ]
            },
            false,
            false,
            0,
        );
        let out = run_syn(&lf, json!({"motor": "none", "fits": ["iron"]})).unwrap();
        let f = fit_named(&out, None, "iron");
        assert_eq!(f["valid"], true, "{:?}", f["reason"]);
        let o = fit_offsets(&out, None, "iron");
        for k in 0..3 {
            assert!(o[k].abs() < 5e-2, "iron offsets[{k}]={}", o[k]);
        }
        let s_mean = (diag[0] + diag[1] + diag[2]) / 3.0;
        let got_s = f["fitted"]["scale"].as_f64().unwrap();
        assert!(
            (got_s - s_mean).abs() < 2e-3,
            "iron scale={got_s} want={s_mean}"
        );
        for k in 0..3 {
            let gd = f["fitted"]["diagonals"][k].as_f64().unwrap();
            assert!(
                (gd - diag[k] / s_mean).abs() < 2e-3,
                "DIA[{k}]={gd} want={}",
                diag[k] / s_mean
            );
            let go = f["fitted"]["off_diagonals"][k].as_f64().unwrap();
            assert!(
                (go - odi[k] / s_mean).abs() < 2e-3,
                "ODI[{k}]={go} want={}",
                odi[k] / s_mean
            );
        }
        let vals = f["values"].as_object().unwrap();
        for key in [
            "COMPASS_DIA_X",
            "COMPASS_DIA_Z",
            "COMPASS_ODI_X",
            "COMPASS_ODI_Z",
            "COMPASS_SCALE",
            "COMPASS_OFS_X",
        ] {
            assert!(
                vals.contains_key(key),
                "iron target should contain {key} (currently identity/default)"
            );
        }
        assert!(
            !vals.contains_key("COMPASS_MOT_X"),
            "no motor fit and current MOT=0: do not write MOT params"
        );
        assert!(!vals.contains_key("COMPASS_MOTCT"));
    }

    #[test]
    fn synthetic_motor_current_recovers_truth() {
        let off = [8.0, -5.0, 3.0];
        let m = [0.35, -0.20, 0.15];
        let lf = synthetic_log(
            &|_, e, t| {
                [
                    e[0] - off[0] - m[0] * t,
                    e[1] - off[1] - m[1] * t,
                    e[2] - off[2] - m[2] * t,
                ]
            },
            true,
            false,
            0,
        );
        let out = run_syn(&lf, json!({"motor": "current"})).unwrap();
        let fits = out["compasses"][0]["fits"].as_array().unwrap();
        assert_eq!(fits.len(), 6, "3 no-motor + 3 current");
        assert_eq!(out["compasses"][0]["fits"][3]["motor"], "current");
        assert_eq!(out["compasses"][0]["fits"][3]["fit_type"], 2);
        assert_eq!(
            out["compasses"][0]["fits"][3]["motor_source"],
            "Battery 1 current"
        );
        let f = fit_named(&out, Some("current"), "offsets");
        assert_eq!(f["valid"], true, "{:?}", f["reason"]);
        let o = fit_offsets(&out, Some("current"), "offsets");
        for k in 0..3 {
            assert!(
                (o[k] - off[k]).abs() < 5e-2,
                "motor offsets[{k}]={} want={}",
                o[k],
                off[k]
            );
        }
        for k in 0..3 {
            let gm = f["fitted"]["motor"][k].as_f64().unwrap();
            assert!((gm - m[k]).abs() < 5e-3, "motor[{k}]={gm} want={}", m[k]);
        }
        let vals = f["values"].as_object().unwrap();
        assert_eq!(vals["COMPASS_MOTCT"].as_f64().unwrap(), 2.0);
        assert!(vals.contains_key("COMPASS_MOT_X") && vals.contains_key("COMPASS_MOT_Z"));
        let text = f["param_text"].as_str().unwrap();
        assert!(
            text.contains("COMPASS_MOT_X,") && text.contains("COMPASS_MOTCT,2\n"),
            "{text}"
        );
        // 默认顶层选择仍优先无电机 fits（对齐 WebTools 默认 Save Parameters）。
        let sel = out["param_selection"].as_array().unwrap();
        assert_eq!(sel.len(), 1);
        assert_eq!(sel[0]["fit"], "offsets");
        assert!(sel[0]["motor"].is_null());
        assert!(
            !out["param_text"]
                .as_str()
                .unwrap()
                .contains("COMPASS_MOTCT")
        );
        // auto 模式同样产生电流拟合（与上游一致：默认只做 BAT.Curr）。
        let out_auto = run_syn(&lf, json!({"motor": "auto"})).unwrap();
        assert_eq!(
            out_auto["compasses"][0]["fits"].as_array().unwrap().len(),
            6
        );
        // 无电流日志请求 current → BadParams；请求 throttle → BadParams（无 CTUN/RCOU）。
        let lf_no = synthetic_log(&|_, e, _| e, false, false, 0);
        assert_eq!(
            run_syn(&lf_no, json!({"motor": "current"}))
                .unwrap_err()
                .code(),
            "bad_params"
        );
        assert_eq!(
            run_syn(&lf_no, json!({"motor": "throttle"}))
                .unwrap_err()
                .code(),
            "bad_params"
        );
        // 只拟合子集
        let out_sub = run_syn(&lf, json!({"motor": "current", "fits": ["iron"]})).unwrap();
        let names: Vec<&str> = out_sub["compasses"][0]["fits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["iron", "iron"]);
        assert_eq!(out_sub["compasses"][0]["fits"][0]["motor"], Value::Null);
        assert_eq!(out_sub["compasses"][0]["fits"][1]["motor"], "current");
    }

    #[test]
    fn synthetic_orientation_check_and_fix() {
        // 真实安装=Yaw270(6)，但日志当前 COMPASS_ORIENT=0：传感器原始系读数 = q6^{-1}·expected。
        let q6_inv = Quat::from_rotation(6).unwrap().inverted();
        let lf_wrong = synthetic_log(&|_, e, _| q6_inv.rotate(e), false, true, 0);
        let out = i18n::with_locale(i18n::Locale::En, || {
            run_syn(&lf_wrong, json!({"motor": "none"}))
        })
        .unwrap();
        let o = &out["compasses"][0]["orientation"];
        assert_eq!(o["checked"], true);
        assert_eq!(o["current"], 0);
        assert_eq!(
            o["best"], 6,
            "should identify the true orientation Yaw270: {o}"
        );
        assert_eq!(o["correct"], false);
        assert_eq!(o["confident"], true);
        assert_eq!(o["suggested"], 6);
        assert_eq!(o["chosen"], 0, "check mode keeps the current orientation");
        assert_eq!(o["fix_applied"], false);
        assert!(o["cost_ratio"].as_f64().unwrap() > 2.0);
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("may be wrong")),
            "should warn that orientation may be wrong: {}",
            out["warnings"]
        );
        // check 模式下方向没改：不会把 ORIENT 写进参数。
        let vals_chk = fit_named(&out, None, "offsets")["values"]
            .as_object()
            .unwrap();
        assert!(!vals_chk.contains_key("COMPASS_ORIENT"));
        assert!(
            !out["param_text"]
                .as_str()
                .unwrap()
                .contains("COMPASS_ORIENT")
        );

        // fix90：采用 best=6，raw 旋转后 offsets≈0，ORIENT 写入 values/param_text。
        let out_fix = i18n::with_locale(i18n::Locale::En, || {
            run_syn(
                &lf_wrong,
                json!({"motor": "none", "orientation_fix": "fix90"}),
            )
        })
        .unwrap();
        let o = &out_fix["compasses"][0]["orientation"];
        assert_eq!(o["best"], 6);
        assert_eq!(o["chosen"], 6);
        assert_eq!(o["fix_applied"], true);
        assert_eq!(o["correct"], false);
        assert!(
            out_fix["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("Orientation fixed"))
        );
        let f = fit_named(&out_fix, None, "offsets");
        assert_eq!(f["valid"], true, "{:?}", f["reason"]);
        let ofs = fit_offsets(&out_fix, None, "offsets");
        for k in 0..3 {
            assert!(ofs[k].abs() < 0.1, "offsets after fix [{k}]={}", ofs[k]);
        }
        assert_eq!(f["values"]["COMPASS_ORIENT"].as_f64().unwrap(), 6.0);
        assert!(
            f["param_text"]
                .as_str()
                .unwrap()
                .contains("COMPASS_ORIENT,6\n")
        );
        assert!(
            out_fix["param_text"]
                .as_str()
                .unwrap()
                .contains("COMPASS_ORIENT,6\n")
        );
        // 写入后有效方向 = 6
        assert_eq!(out_fix["compasses"][0]["orientation"]["chosen"], 6);
        assert!(
            fit_named(&out_fix, None, "offsets")["plot"]["error_mgauss"][0]
                .as_f64()
                .unwrap()
                < 0.1
        );

        // 方向已正确（当前=6，Mag=expected）：best=6、correct=true、不写 ORIENT。
        let lf_ok = synthetic_log(&|_, e, _| e, false, true, 6);
        let out_ok = run_syn(&lf_ok, json!({"motor": "none"})).unwrap();
        let o = &out_ok["compasses"][0]["orientation"];
        assert_eq!(o["best"], 6);
        assert_eq!(o["correct"], true);
        assert_eq!(o["confident"], true);
        assert!(o["suggested"].is_null());
        assert_eq!(o["chosen"], 6);
        assert!(
            out_ok["warnings"].as_array().unwrap().is_empty(),
            "no orientation warning when orientation is correct: {}",
            out_ok["warnings"]
        );
        let ofs = fit_offsets(&out_ok, None, "offsets");
        for k in 0..3 {
            assert!(
                ofs[k].abs() < 0.1,
                "correct-orientation offsets[{k}]={}",
                ofs[k]
            );
        }

        // fix45 才包含 45° 候选；fix90 不包含。真实方向 Yaw45(1)、当前 0。
        let q1_inv = Quat::from_rotation(1).unwrap().inverted();
        let lf45 = synthetic_log(&|_, e, _| q1_inv.rotate(e), false, true, 0);
        let out90 = run_syn(&lf45, json!({"motor": "none", "orientation_fix": "fix90"})).unwrap();
        let cands90: Vec<u64> = out90["compasses"][0]["orientation"]["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["rotation"].as_u64().unwrap())
            .collect();
        assert!(
            !cands90.contains(&1) && !cands90.contains(&3),
            "fix90 should not include 45 deg candidates: {cands90:?}"
        );
        assert!(
            out90["compasses"][0]["orientation"]["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| right_angle_rotation(c["rotation"].as_u64().unwrap() as u32))
        );
        assert_ne!(
            out90["compasses"][0]["orientation"]["chosen"], 1,
            "fix90 cannot fix a 45 deg mounting error"
        );
        let out45 = run_syn(&lf45, json!({"motor": "none", "orientation_fix": "fix45"})).unwrap();
        let o45 = &out45["compasses"][0]["orientation"];
        assert_eq!(o45["best"], 1, "fix45 should identify Yaw45: {o45}");
        assert_eq!(o45["chosen"], 1);
        assert_eq!(o45["fix_applied"], true);
        assert_eq!(
            fit_named(&out45, None, "offsets")["values"]["COMPASS_ORIENT"]
                .as_f64()
                .unwrap(),
            1.0
        );
    }

    #[test]
    fn synthetic_errors_and_degradation() {
        // 1) 没有 MAG：internal + 清晰中文消息。
        let mut lf = LogFile::with_kind(FileKind::DataFlash);
        lf.upsert_format(mk_format(
            210,
            "XKQ",
            &[
                ("TimeUS", FieldKind::U64),
                ("C", FieldKind::U8),
                ("Q1", FieldKind::F32),
                ("Q2", FieldKind::F32),
                ("Q3", FieldKind::F32),
                ("Q4", FieldKind::F32),
            ],
        ));
        let err = i18n::with_locale(i18n::Locale::En, || run_syn(&lf, json!({}))).unwrap_err();
        assert_eq!(err.code(), "internal");
        assert!(err.to_string().contains("no MAG data"), "{err}");
        // 2) 非 DataFlash → not_bin（直接调 run 的保护；正常经 lib::run 已先拦）。
        let tlog = LogFile::with_kind(FileKind::Tlog);
        assert_eq!(run_syn(&tlog, json!({})).unwrap_err().code(), "not_bin");
        // 3) 时间窗与数据不重叠 → bad_params。
        let lf = synthetic_log(&|_, e, _| e, false, false, 0);
        let err = i18n::with_locale(i18n::Locale::En, || {
            run_syn(&lf, json!({"time_start_s": 0.0, "time_end_s": 5.0}))
        })
        .unwrap_err();
        assert_eq!(err.code(), "bad_params");
        assert!(err.to_string().contains("does not overlap"), "{err}");
        // 4) 窗口内样本不足（<3）→ bad_params。
        let err = i18n::with_locale(i18n::Locale::En, || {
            run_syn(&lf, json!({"time_start_s": 10.0, "time_end_s": 10.05}))
        })
        .unwrap_err();
        assert_eq!(err.code(), "bad_params");
        assert!(
            err.to_string().contains("Not enough compass samples"),
            "{err}"
        );
        // 5) 缺失位置且未给 lat/lon → bad_params 提示提供经纬度。
        let mut lf_noloc = synthetic_log(&|_, e, _| e, false, false, 0);
        lf_noloc.params.retain(|(k, _)| k != "COMPASS_OFS_X"); // 只删一个无关参数，保留其余
        let cancel = AtomicBool::new(false);
        let mut cb = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut cb);
        let err = i18n::with_locale(i18n::Locale::En, || run(&lf_noloc, &json!({}), &mut ctl))
            .unwrap_err();
        assert_eq!(err.code(), "bad_params");
        assert!(err.to_string().contains("Location not found"), "{err}");
        // 6) 缺参数降级：去掉 COMPASS_DIA_X 等 → 默认值 + warning，仍可运行。
        let truth = [12.0, -7.0, 3.0];
        let mut lf_missing = synthetic_log(
            &|_, e, _| [e[0] - truth[0], e[1] - truth[1], e[2] - truth[2]],
            false,
            false,
            0,
        );
        lf_missing.params.retain(|(k, _)| {
            k != "COMPASS_DIA_X" && k != "COMPASS_ORIENT" && k != "COMPASS_ORIENT2"
        });
        let out = i18n::with_locale(i18n::Locale::En, || {
            run_syn(&lf_missing, json!({"motor": "none"}))
        })
        .unwrap();
        let warnings = out["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w.as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("missing parameter COMPASS_DIA_X")),
            "{warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("missing parameter COMPASS_ORIENT")),
            "{warnings:?}"
        );
        assert_eq!(
            out["compasses"][0]["current_params"]["COMPASS_DIA_X"],
            Value::Null
        );
        let o = fit_offsets(&out, None, "offsets");
        for k in 0..3 {
            assert!((o[k] - truth[k]).abs() < 5e-2, "offsets[{k}]={}", o[k]);
        }
        // 7) 无 AHRS_EKF_TYPE → auto 回退第一个可用姿态源并 warning。
        let mut lf_noekf = synthetic_log(&|_, e, _| e, false, false, 0);
        lf_noekf.params.retain(|(k, _)| k != "AHRS_EKF_TYPE");
        let out = run_syn(&lf_noekf, json!({"motor": "none"})).unwrap();
        assert_eq!(out["attitude"]["source"], "ekf3");
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("AHRS_EKF_TYPE"))
        );
    }

    #[test]
    fn synthetic_mag_missing_optional_fields_degrades() {
        // MAG 只有 TimeUS/I/MagX/Y/Z：缺 Ofs/MO 字段 → 按 0 处理、写 warning，offsets 仍可恢复。
        let truth = [5.0, 6.0, -7.0];
        let mut lf = LogFile::with_kind(FileKind::DataFlash);
        lf.upsert_format(mk_format(
            210,
            "XKQ",
            &[
                ("TimeUS", FieldKind::U64),
                ("C", FieldKind::U8),
                ("Q1", FieldKind::F32),
                ("Q2", FieldKind::F32),
                ("Q3", FieldKind::F32),
                ("Q4", FieldKind::F32),
            ],
        ));
        lf.upsert_format(mk_format(
            211,
            "MAG",
            &[
                ("TimeUS", FieldKind::U64),
                ("I", FieldKind::U8),
                ("MagX", FieldKind::F32),
                ("MagY", FieldKind::F32),
                ("MagZ", FieldKind::F32),
            ],
        ));
        for k in 0..N_SYN {
            let t_us = syn_t_us(k);
            let q = syn_quat(k);
            let e = q.inverted().rotate(SYN_EF);
            let mut r = hdr(210);
            put_u64(&mut r, t_us);
            put_u8(&mut r, 0);
            put_f32(&mut r, q.q1);
            put_f32(&mut r, q.q2);
            put_f32(&mut r, q.q3);
            put_f32(&mut r, q.q4);
            lf.push_record(210, t_us, &r);
            let mut r = hdr(211);
            put_u64(&mut r, t_us);
            put_u8(&mut r, 0);
            put_f32(&mut r, e[0] - truth[0]);
            put_f32(&mut r, e[1] - truth[1]);
            put_f32(&mut r, e[2] - truth[2]);
            lf.push_record(211, t_us, &r);
        }
        lf.params = base_params(false, 0);
        let out =
            i18n::with_locale(i18n::Locale::En, || run_syn(&lf, json!({"motor": "none"}))).unwrap();
        let warnings = out["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w.as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("MAG message is missing fields")),
            "{warnings:?}"
        );
        let o = fit_offsets(&out, None, "offsets");
        for k in 0..3 {
            assert!((o[k] - truth[k]).abs() < 5e-2, "offsets[{k}]={}", o[k]);
        }
    }
}
