//! 给模型的日志摘要（Brief）。
//!
//! ## 为什么要有这一层
//!
//! 一份 3.5 MB 的 DataFlash 日志是 85,330 条记录、218 条/秒。把它序列化给模型
//! 有两个不可绕过的障碍：
//!
//! 1. **token 间距 != 时间间距**。VIBE 是 10 Hz、ATT 是 50 Hz，它们在上下文里
//!    是同一串 token。模型没有任何机制知道哪两个 token 之间是 5 ms、哪两个是 5 s。
//!    这条与模型能力无关，换更大的模型也不成立。
//! 2. **成本**。全量 CSV 约 25 万 token，而这段数据的信息量通常只有几行。
//!
//! 所以序列**永远留在 Rust 里**，进上下文的是三类语义单元：
//!
//! * checks  —— 规则引擎的结论（crate::analysis 已经算好，本模块不重算判据）
//! * windows —— 核心通道的多尺度窗口统计，每个数带单位、带时段、可回溯
//! * fields  —— **所有**可映射字段的全文件统计（一行一个字段）
//!
//! ## 分工（这一层不做的事）
//!
//! * 字段语义（该用 Peak 还是 Rms、几位小数）**不在本文件**，
//!   在 telemetry::fields::FieldDef —— 与实时快照、面板共用同一份。
//! * 「日志字段叫什么」**也不在本文件**，在 crate::mapping —— 两种固件的差异全在那里。
//! * 本文件只做两件事：切窗口、把统计量压成 JSON。
//!
//! 早期版本把通道表和统计量写在这里，结果是它与字段字典各自演化：
//! 振动给了 max（单点尖刺）、油门给了 max（一瞬间）、电压给了 max（最好的一刻）。
//!
//! ## 铁律
//!
//! * 内部一律 SI，输出时换成 FieldDef.disp_unit（角度换 deg）。
//! * 所有浮点按 FieldDef.digits 定点。Debug 打印 f32 会产生
//!   0.30000001192092896 这种 12 个 token 的噪音。
//! * **不给原始采样**。要原始数据请用 LogFile::series，由调用方决定窗口。

use crate::analysis::time_span;
use crate::mapping::{self, MAPPINGS};
use crate::{Analysis, LogFile, analyze};
use serde_json::{Map, Value, json};
use telemetry::fields::{FieldDef, Stat, def_by_name};

/// 结构版本。改形状必须 +1，并同步 proto/agent.md。
pub const BRIEF_VERSION: u32 = 1;

/// 裁剪预算。超出就少给窗口，不给「截断的半个 JSON」。
#[derive(Debug, Clone, Copy)]
pub struct Budget {
    pub windows: usize,
    pub events: usize,
    pub json_bytes: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            windows: 12,
            events: 40,
            json_bytes: 12_000,
        }
    }
}

/// 进窗口表的通道。其余字段只给全文件统计。
///
/// 判据：这个通道出异常时，飞手会不会停下来看一眼？会 -> 进窗口表。
/// 一个窗口 12 列 x 12 行已经是模型逐格核对的舒适上限，再多就变成「扫一眼」。
const CORE: &[&str] = &[
    "roll",
    "pitch",
    "yaw",
    "vibe_x",
    "vibe_y",
    "vibe_z",
    "battery_voltage",
    "battery_current",
    "throttle",
    "groundspeed",
    "ekf_vel_ratio",
    "gps_sats",
];

/// 一个通道在一个窗口里的统计（全部算出来，取哪个由 stat 决定）。
#[derive(Debug, Clone)]
pub struct Chan {
    pub key: &'static str,
    pub unit: &'static str,
    pub stat: Stat,
    pub digits: u8,
    /// 窗口内采样点数。低于 MIN_SAMPLES 的窗口直接不产出 Chan。
    pub n: usize,
    pub min: f64,
    pub max: f64,
    /// 带符号的绝对值峰值（MaxAbs 用）。
    pub peak: f64,
    pub mean: f64,
    pub rms: f64,
    /// 圆周均值（Circular 用），单位与 unit 一致。
    pub circ: f64,
    /// 窗口末值减首值（Accumulate 用）。
    pub delta: f64,
    /// 与基线窗口的比值。
    pub ratio: Option<f64>,
}

impl Chan {
    /// 按字段语义取那个「该报的数」。这一处 match 就是全部语义差异的落点。
    pub fn value(&self) -> f64 {
        match self.stat {
            Stat::Peak => self.max,
            Stat::Trough => self.min,
            Stat::Rms => self.rms,
            Stat::Mean | Stat::DutyCycle => self.mean,
            Stat::MaxAbs => self.peak,
            Stat::Circular => self.circ,
            Stat::Accumulate => self.delta,
            // 不可聚合的字段不会走到这里（windowable() == false 已过滤）
            Stat::Position | Stat::Enum | Stat::Flags => self.max,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Window {
    pub t0: f64,
    pub t1: f64,
    pub phase: String,
    pub chans: Vec<Chan>,
}

#[derive(Debug, Clone)]
pub struct FileMeta {
    pub kind: &'static str,
    pub autopilot: &'static str,
    pub firmware: String,
    pub records: usize,
    /// 平均记录率（条/秒）。让模型知道这份日志有多密。
    pub rate_hz: f64,
    pub dur_s: f64,
}

#[derive(Debug, Clone)]
pub struct FlightOut {
    pub airborne_s: f64,
    pub max_alt_m: f64,
    pub max_gs_ms: f64,
    pub dist_m: f64,
}

#[derive(Debug, Clone)]
pub struct Phase {
    pub t: f64,
    pub mode: String,
}

#[derive(Debug, Clone)]
pub struct CheckOut {
    pub sev: &'static str,
    pub name: String,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct EvOut {
    pub t: f64,
    pub lv: &'static str,
    pub txt: String,
    /// 同一文本重复出现多少次。飞控重连会把同一段横幅再打一遍（实测 4 次），
    /// 不折叠就会把预算全花在重复行上。
    pub n: u32,
}

/// 全文件级的一个字段统计。
#[derive(Debug, Clone)]
pub struct FieldStat {
    pub key: &'static str,
    pub unit: &'static str,
    pub stat: Stat,
    pub digits: u8,
    pub n: usize,
    pub value: f64,
}

#[derive(Debug, Clone)]
pub struct Brief {
    pub version: u32,
    pub file: FileMeta,
    pub flight: FlightOut,
    /// 模式切换时间轴（锚点）。模型据此把 T+361 s 翻译成「LOITER 段」。
    pub phases: Vec<Phase>,
    pub checks: Vec<CheckOut>,
    pub events: Vec<EvOut>,
    /// 所有可映射字段的全文件统计。
    pub fields: Vec<FieldStat>,
    /// 核心通道的分窗口统计。
    pub windows: Vec<Window>,
    pub notes: Vec<String>,
    /// 本份日志里没有任何源的字段（固件差异），让模型知道「查不到」不等于「正常」。
    pub absent: Vec<&'static str>,
}

struct Series {
    def: FieldDef,
    pts: Vec<(f64, f64)>,
    multi_imu: bool,
}

/// 算摘要。不读第二遍文件：每个映射源各自线性扫一遍。
pub fn brief(lf: &LogFile, budget: Budget) -> Brief {
    let a: Analysis = analyze(lf);
    // 时间基准必须与 analysis 同源：自己 min() 会拿到 0（无时间字段的记录
    // time_us 为 0），于是 VIBE 的 487 s 落在 0..393 s 的窗口之外，统计静默全空。
    let (t0_us, t1_us) = time_span(lf);
    let dur = if t1_us > t0_us {
        (t1_us - t0_us) as f64 / 1e6
    } else {
        0.0
    };
    let rate = if dur > 0.0 {
        a.records as f64 / dur
    } else {
        0.0
    };

    // ---- 所有字段：按映射表取源，取第一个「消息存在且读得出」的 ----
    let mut series: Vec<Series> = Vec::new();
    let mut absent: Vec<&'static str> = Vec::new();
    for fs in MAPPINGS {
        let Some(def) = def_by_name(fs.target) else {
            continue;
        };
        if !def.stat.windowable() {
            // 坐标/枚举/位域不进数值统计，它们由 phases / events 表达
            continue;
        }
        let mut got: Option<Vec<(u64, f64)>> = None;
        for src in mapping::sources_for(lf, fs) {
            let pts = mapping::series_of(lf, *src);
            if !pts.is_empty() {
                got = Some(pts);
                break;
            }
        }
        match got {
            Some(raw) => {
                let multi_imu = is_multi_imu(lf, fs.target);
                let factor = disp_factor(&def);
                let pts = raw
                    .into_iter()
                    .map(|(t, v)| (t.saturating_sub(t0_us) as f64 / 1e6, v * factor))
                    .collect();
                series.push(Series {
                    def,
                    pts,
                    multi_imu,
                });
            }
            None => absent.push(fs.target),
        }
    }

    // ---- 全文件统计（每个字段一行）----
    let fields: Vec<FieldStat> = series
        .iter()
        .filter_map(|s| {
            let st = stat_of(s, 0.0, dur)?;
            Some(FieldStat {
                key: s.def.name,
                unit: s.def.disp_unit,
                stat: s.def.stat,
                digits: s.def.digits,
                n: st.n,
                value: pick(s.def.stat, &st),
            })
        })
        .collect();

    // ---- 阶段：模式切换 + 头尾 ----
    let mut phases: Vec<Phase> = a
        .flight
        .modes
        .iter()
        .map(|m| Phase {
            t: m.t_s,
            mode: m.name.clone(),
        })
        .collect();
    phases.sort_by(|x, y| x.t.partial_cmp(&y.t).unwrap_or(std::cmp::Ordering::Equal));

    let core: Vec<&Series> = series
        .iter()
        .filter(|s| CORE.contains(&s.def.name))
        .collect();
    let mut windows = build_windows(&core, &phases, dur, budget.windows);

    // ---- 基线比：每个通道与第一个有数据的窗口比 ----
    //
    // 基线用 mean 而不是 max：max 对单点尖刺过敏，而「待机段的油门」常常是
    // ~1e-4 量级 —— 拿它当分母会算出 274401 倍这种垃圾比值。
    let mut baseline: Vec<(&'static str, f64)> = Vec::new();
    if let Some(w0) = windows.iter().find(|w| !w.chans.is_empty()) {
        for c in &w0.chans {
            baseline.push((c.key, c.mean.abs()));
        }
    }
    for w in windows.iter_mut() {
        for c in w.chans.iter_mut() {
            if let Some((_, b)) = baseline.iter().find(|(k, _)| *k == c.key) {
                if *b > 1e-6 {
                    let r = c.mean.abs() / *b;
                    if r.is_finite() && r <= 200.0 {
                        c.ratio = Some(r);
                    }
                }
            }
        }
    }

    // ---- 事件：先折叠重复文本，再按等级排序 ----
    let mut folded: Vec<EvOut> = Vec::new();
    for e in &a.events {
        let txt: String = e.text.chars().take(120).collect();
        if let Some(slot) = folded.iter_mut().find(|x| x.lv == e.level && x.txt == txt) {
            slot.n += 1;
            continue;
        }
        folded.push(EvOut {
            t: e.t_s,
            lv: e.level,
            txt,
            n: 1,
        });
    }
    folded.sort_by_key(|e| match e.lv {
        "error" | "err" => 0,
        "warning" | "warn" => 1,
        _ => 2,
    });
    folded.truncate(budget.events);
    folded.sort_by(|x, y| x.t.partial_cmp(&y.t).unwrap_or(std::cmp::Ordering::Equal));

    let mut notes = a.notes.clone();
    if series.is_empty() {
        notes.push(i18n::tr!("be.fw_log.brief.no_numeric_series"));
    }
    if series.iter().any(|s| s.multi_imu) {
        notes.push(i18n::tr!("be.fw_log.brief.vibe_multi_imu"));
    }
    if !absent.is_empty() {
        notes.push(i18n::tr!(
            "be.fw_log.brief.missing_sources",
            "count" => absent.len()
        ));
    }
    // 采样率不够就别说能看振动：VIBE 是 10 Hz，Nyquist 5 Hz，
    // 而桨叶一阶通常 30-120 Hz。频谱在 FTN1/FTN2（AP）或 sensor_gyro_fft（PX4）里，
    // 不在 VIBE 里。
    if lf.format_by_name("VIBE").is_some() {
        notes.push(i18n::tr!("be.fw_log.brief.vibe_sample_rate"));
    }

    Brief {
        version: BRIEF_VERSION,
        file: FileMeta {
            kind: kind_name(lf),
            autopilot: a.autopilot,
            firmware: a.firmware,
            records: a.records,
            rate_hz: rate,
            dur_s: dur,
        },
        flight: FlightOut {
            airborne_s: a.flight.airborne_s,
            max_alt_m: a.flight.max_alt_m,
            max_gs_ms: a.flight.max_speed_ms,
            dist_m: a.flight.distance_m,
        },
        phases,
        checks: a
            .checks
            .iter()
            .map(|c| CheckOut {
                sev: c.level,
                name: c.name.clone(),
                detail: c.detail.clone(),
            })
            .collect(),
        events: folded,
        fields,
        windows,
        notes,
        absent,
    }
}

fn kind_name(lf: &LogFile) -> &'static str {
    match lf.kind {
        crate::FileKind::DataFlash => "DataFlash",
        crate::FileKind::Ulog => "ULog",
        crate::FileKind::Tlog => "tlog",
    }
}

/// 字典单位 -> 显示单位。角度类在字典里是弧度，给模型必须换成度。
fn disp_factor(def: &FieldDef) -> f64 {
    match (def.unit, def.disp_unit) {
        ("rad", "deg") => 57.295_779_513,
        ("rad/s", "deg/s") => 57.295_779_513,
        _ => 1.0,
    }
}

/// VIBE 一类消息里是否混了多个实例（IMU）。
fn is_multi_imu(lf: &LogFile, target: &str) -> bool {
    if !target.starts_with("vibe_") {
        return false;
    }
    lf.format_by_name("VIBE")
        .map(|f| f.field_index("IMU").is_some())
        .unwrap_or(false)
}

/// 窗口内最少采样数。低于它就不产出统计值。
///
/// 为什么必须设门槛：GPS 是 5 Hz、电流是 1 Hz。一个 2 s 窗口里电流只有 2 个点，
/// 照样能算出 max，而模型看不出来这个 max 只由 2 个采样决定 —— 那是一个假的
/// 「稳定」结论。宁可留空。
const MIN_SAMPLES: usize = 8;

struct StatOut {
    n: usize,
    min: f64,
    max: f64,
    peak: f64,
    mean: f64,
    rms: f64,
    circ: f64,
    delta: f64,
}

/// 按字段语义取那个「该报的数」。Chan::value 与全文件统计共用这一个函数，
/// 保证两边不会给出不同的定义。
fn pick(stat: Stat, st: &StatOut) -> f64 {
    match stat {
        Stat::Peak => st.max,
        Stat::Trough => st.min,
        Stat::Rms => st.rms,
        Stat::Mean | Stat::DutyCycle => st.mean,
        Stat::MaxAbs => st.peak,
        Stat::Circular => st.circ,
        Stat::Accumulate => st.delta,
        // 不可聚合的字段不会进来（windowable() == false 已过滤）
        Stat::Position | Stat::Enum | Stat::Flags => st.max,
    }
}

/// 一个时间区间内的全部统计量。返回 None 表示采样不足（含空区间）。
fn stat_of(s: &Series, t0: f64, t1: f64) -> Option<StatOut> {
    // pts 按文件顺序，多数固件单调；partition_point 要求有序，先兜一层
    if !s.pts.is_sorted_by(|a, b| a.0 <= b.0) {
        return None;
    }
    let start = s.pts.partition_point(|(t, _)| *t < t0);
    let end = s.pts.partition_point(|(t, _)| *t <= t1);
    if end <= start {
        return None;
    }
    let slice = &s.pts[start..end];
    let mut mn = f64::INFINITY;
    let mut mx = f64::NEG_INFINITY;
    let mut sum = 0.0f64;
    let mut sq = 0.0f64;
    let mut n = 0usize;
    let mut peak_abs = -1.0f64;
    let mut peak = 0.0f64;
    let mut sin_sum = 0.0f64;
    let mut cos_sum = 0.0f64;
    for (_, v) in slice {
        if !v.is_finite() {
            continue;
        }
        mn = mn.min(*v);
        mx = mx.max(*v);
        sum += *v;
        sq += v * v;
        n += 1;
        if v.abs() > peak_abs {
            peak_abs = v.abs();
            peak = *v;
        }
        let r = v.to_radians();
        sin_sum += r.sin();
        cos_sum += r.cos();
    }
    if n < MIN_SAMPLES || !mn.is_finite() || !mx.is_finite() {
        return None;
    }
    let first = slice.first().map(|(_, v)| *v).unwrap_or(0.0);
    let last = slice.last().map(|(_, v)| *v).unwrap_or(0.0);
    Some(StatOut {
        n,
        min: mn,
        max: mx,
        peak,
        mean: sum / n as f64,
        rms: (sq / n as f64).sqrt(),
        circ: sin_sum.atan2(cos_sum).to_degrees().rem_euclid(360.0),
        delta: last - first,
    })
}
/// 把时间轴切成窗口：以模式切换为天然边界，每段再按长度细分。
fn build_windows(
    series: &[&Series],
    phases: &[Phase],
    dur: f64,
    max_windows: usize,
) -> Vec<Window> {
    if dur <= 0.0 || series.is_empty() {
        return Vec::new();
    }
    let mut edges: Vec<(f64, f64, String)> = Vec::new();
    let mut prev_t = 0.0f64;
    let mut prev_name = if phases.first().map(|p| p.t).unwrap_or(0.0) > 0.0 {
        i18n::tr!("be.fw_log.brief.phase_ground_standby")
    } else {
        i18n::tr!("be.fw_log.brief.phase_start")
    };
    for p in phases {
        if p.t > prev_t && p.t < dur {
            edges.push((prev_t, p.t, prev_name.clone()));
            prev_t = p.t;
            prev_name = p.mode.clone();
        }
    }
    if dur > prev_t {
        edges.push((prev_t, dur, prev_name));
    }
    if edges.is_empty() {
        edges.push((0.0, dur, i18n::tr!("be.fw_log.brief.phase_whole")));
    }
    // 太短的段合并进前一段：飞控在模式抖动时会留下 0.1 s 的段，
    // 单独成窗口只有 1 个采样点，白占预算。
    const MIN_SEG_S: f64 = 2.0;
    let mut merged: Vec<(f64, f64, String)> = Vec::with_capacity(edges.len());
    for (a, b, name) in edges {
        match merged.last_mut() {
            Some(prev) if (b - a) < MIN_SEG_S => prev.1 = b,
            Some(prev) if (prev.1 - prev.0) < MIN_SEG_S => {
                prev.1 = b;
                prev.2 = name;
            }
            _ => merged.push((a, b, name)),
        }
    }
    let edges = merged;

    let grand: f64 = edges.iter().map(|(a, b, _)| b - a).sum::<f64>().max(1e-9);
    let mut quota: Vec<usize> = edges
        .iter()
        .map(|(a, b, _)| {
            let share = (b - a) / grand * max_windows as f64;
            (share.round() as usize).clamp(1, 3)
        })
        .collect();
    while quota.iter().sum::<usize>() > max_windows {
        let mut best: Option<(usize, usize)> = None;
        for (i, q) in quota.iter().enumerate() {
            if *q > 1 && best.map(|(_, bq)| *q > bq).unwrap_or(true) {
                best = Some((i, *q));
            }
        }
        match best {
            Some((i, _)) => quota[i] -= 1,
            None => break,
        }
    }

    let mut out = Vec::new();
    for (i, (a, b, name)) in edges.iter().enumerate() {
        let n = quota[i];
        for k in 0..n {
            let t0 = a + (b - a) * k as f64 / n as f64;
            let t1 = a + (b - a) * (k + 1) as f64 / n as f64;
            // 空窗口**保留**：时间轴出现看不见的洞，模型会以为日志连续，
            // 从而把「142 s 到 306 s 没有记录」误读成「这段飞行正常」。
            let chans: Vec<Chan> = series
                .iter()
                .filter_map(|s| {
                    let st = stat_of(s, t0, t1)?;
                    Some(Chan {
                        key: s.def.name,
                        unit: s.def.disp_unit,
                        stat: s.def.stat,
                        digits: s.def.digits,
                        n: st.n,
                        min: st.min,
                        max: st.max,
                        peak: st.peak,
                        mean: st.mean,
                        rms: st.rms,
                        circ: st.circ,
                        delta: st.delta,
                        ratio: None,
                    })
                })
                .collect();
            let phase = if chans.is_empty() {
                i18n::tr!("be.fw_log.brief.phase_no_samples", "name" => name)
            } else {
                name.clone()
            };
            out.push(Window {
                t0,
                t1,
                phase,
                chans,
            });
        }
    }
    out
}

// ---------------------------------------------------------------- 输出

/// 定点：按字典给的位数截断，去掉浮点长尾。
fn fx(v: f64, digits: u8) -> Value {
    if !v.is_finite() {
        return Value::Null;
    }
    let p = 10f64.powi(digits as i32);
    json!((v * p).round() / p)
}

impl Brief {
    /// 给模型 / 面板的 JSON。
    ///
    /// 两种形态并存，各有理由：
    /// * windows 用 cols + rows 表格（行齐平、列同质，模型解析最稳，也比对象数组省一半 token）
    /// * fields 用 [k, v, u] 三元组（一行一个字段，40 个字段也只占 ~1 KB）
    pub fn to_json(&self) -> Value {
        let mut root = Map::new();
        root.insert("v".into(), json!(self.version));
        root.insert(
            "file".into(),
            json!({
                "kind": self.file.kind,
                "ap": self.file.autopilot,
                "fw": self.file.firmware,
                "records": self.file.records,
                "rate_hz": fx(self.file.rate_hz, 0),
                "dur_s": fx(self.file.dur_s, 1),
            }),
        );
        root.insert(
            "flight".into(),
            json!({
                "airborne_s": fx(self.flight.airborne_s, 1),
                "max_alt_m": fx(self.flight.max_alt_m, 1),
                "max_gs_ms": fx(self.flight.max_gs_ms, 1),
                "dist_m": fx(self.flight.dist_m, 0),
            }),
        );
        root.insert(
            "phases".into(),
            Value::Array(
                self.phases
                    .iter()
                    .map(|p| json!({"t": fx(p.t, 1), "mode": p.mode}))
                    .collect(),
            ),
        );
        root.insert(
            "checks".into(),
            Value::Array(
                self.checks
                    .iter()
                    .map(|c| json!({"sev": c.sev, "name": c.name, "detail": c.detail}))
                    .collect(),
            ),
        );
        root.insert(
            "events".into(),
            Value::Array(
                self.events
                    .iter()
                    .map(|e| {
                        if e.n > 1 {
                            json!({"t": fx(e.t, 1), "lv": e.lv, "txt": e.txt, "n": e.n})
                        } else {
                            json!({"t": fx(e.t, 1), "lv": e.lv, "txt": e.txt})
                        }
                    })
                    .collect(),
            ),
        );

        // 全文件字段统计：[key, value, unit, stat]
        root.insert(
            "fields".into(),
            Value::Array(
                self.fields
                    .iter()
                    .map(|f| json!([f.key, fx(f.value, f.digits), f.unit, stat_tag(f.stat)]))
                    .collect(),
            ),
        );

        // 核心通道的窗口表
        let mut keys: Vec<&'static str> = Vec::new();
        for w in &self.windows {
            for c in &w.chans {
                if !keys.contains(&c.key) {
                    keys.push(c.key);
                }
            }
        }
        let mut cols: Vec<Value> = vec![json!("t0"), json!("t1"), json!("phase")];
        for k in &keys {
            cols.push(json!(k));
        }
        let mut rows: Vec<Value> = Vec::new();
        for w in &self.windows {
            let mut row: Vec<Value> = vec![fx(w.t0, 1), fx(w.t1, 1), json!(w.phase)];
            for k in &keys {
                match w.chans.iter().find(|c| c.key == *k) {
                    Some(c) => row.push(fx(c.value(), c.digits)),
                    None => row.push(Value::Null),
                }
            }
            rows.push(Value::Array(row));
        }
        root.insert("win_cols".into(), Value::Array(cols));
        root.insert("win_rows".into(), Value::Array(rows));

        // 单位表：只给窗口表里出现的通道（fields 的 unit 已在三元组里）
        root.insert(
            "win_units".into(),
            Value::Array(
                keys.iter()
                    .map(|k| {
                        let u = self
                            .windows
                            .iter()
                            .flat_map(|w| w.chans.iter())
                            .find(|c| c.key == *k)
                            .map(|c| c.unit)
                            .unwrap_or("");
                        json!({"k": k, "u": u})
                    })
                    .collect(),
            ),
        );

        root.insert("absent".into(), json!(self.absent));
        root.insert("notes".into(), json!(self.notes));
        Value::Object(root)
    }

    /// 序列化后的字节数（调用方据此收紧 Budget 重算）。
    pub fn json_len(&self) -> usize {
        serde_json::to_string(&self.to_json())
            .map(|s| s.len())
            .unwrap_or(0)
    }
}

fn stat_tag(s: Stat) -> &'static str {
    match s {
        Stat::Peak => "peak",
        Stat::Trough => "trough",
        Stat::Rms => "rms",
        Stat::Mean => "mean",
        Stat::MaxAbs => "maxabs",
        Stat::Circular => "circ",
        Stat::DutyCycle => "duty",
        Stat::Accumulate => "acc",
        Stat::Position => "pos",
        Stat::Enum => "enum",
        Stat::Flags => "flags",
    }
}
