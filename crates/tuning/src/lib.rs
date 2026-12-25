//! 四环带宽诊断与调参建议 —— **确定性计算**，不含任何模型推理。
//!
//! ## 这个 crate 的立场
//!
//! 网上流传的「解析调参」方案里，公式和参数名经常是错的（把 kp/kd 写反、
//! 引用不存在的参数、把采样率当带宽）。所以这里的每一条结论都必须
//! **自带推导**（Derivation）：公式原文 + 实际读到的参数 + 中间量 + 结果。
//!
//! 模型只负责把这些推导讲成人话；它不许自己算数，也不许给出没有
//! Suggestion::derived_from 支撑的建议。
//!
//! ## 能算的与算不出的（这条最重要）
//!
//! | 环 | 能不能从参数算带宽 | 为什么 |
//! |---|---|---|
//! | 姿态 | 能 | ATC_ANG_RLL_P / MC_ROLL_P 的单位是 1/s，数值**就是**带宽 |
//! | 速度 | 能 | PSC_VELXY_P / MPC_XY_VEL_P_ACC 单位 1/s |
//! | 位置 | 能 | PSC_POSXY_P / MPC_XY_P 单位 1/s |
//! | 角速度 | **不能** | ATC_RAT_RLL_P / MC_ROLLRATE_P 的单位是 s/rad，要换算成带宽必须知道被控对象增益 K，而 K 随电池电压、桨、机架变 |
//!
//! 所以本 crate 会明确**拒绝**给出 rate loop 的带宽估计，改为要求日志频响
//! （freq::margins）。「算不出就说算不出」比给一个假的 50 rad/s 有用。

pub mod fft;
pub mod freq;

use serde_json::{Map, Value, json};

/// 飞控家族。参数名完全不同，必须分开读。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Firmware {
    ArduPilot,
    Px4,
}

impl Firmware {
    pub fn name(self) -> &'static str {
        match self {
            Firmware::ArduPilot => "ArduPilot",
            Firmware::Px4 => "PX4",
        }
    }
}

/// 读到的增益（缺的为 None，不补零）。
#[derive(Debug, Clone, Default)]
pub struct Gains {
    pub ang_p: Option<f64>,
    pub rate_p: Option<f64>,
    pub rate_d: Option<f64>,
    pub vel_p: Option<f64>,
    pub pos_p: Option<f64>,
    /// 陀螺低通（Hz）
    pub gyro_filter_hz: Option<f64>,
    /// 角速度环 D 项低通（Hz）
    pub rate_d_filter_hz: Option<f64>,
}

fn get(params: &[(String, f64)], name: &str) -> Option<f64> {
    params
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| *v)
}

/// 按固件读参数。名字全部来自本仓库 data/apm.pdef.xml 与 data/px4-parameters.xml。
pub fn read_gains(fw: Firmware, params: &[(String, f64)]) -> Gains {
    match fw {
        Firmware::ArduPilot => Gains {
            ang_p: get(params, "ATC_ANG_RLL_P"),
            rate_p: get(params, "ATC_RAT_RLL_P"),
            rate_d: get(params, "ATC_RAT_RLL_D"),
            vel_p: get(params, "PSC_VELXY_P"),
            pos_p: get(params, "PSC_POSXY_P"),
            gyro_filter_hz: get(params, "INS_GYRO_FILTER"),
            rate_d_filter_hz: get(params, "ATC_RAT_RLL_FLTD"),
        },
        Firmware::Px4 => Gains {
            ang_p: get(params, "MC_ROLL_P"),
            rate_p: get(params, "MC_ROLLRATE_P"),
            rate_d: get(params, "MC_ROLLRATE_D"),
            vel_p: get(params, "MPC_XY_VEL_P_ACC"),
            pos_p: get(params, "MPC_XY_P"),
            gyro_filter_hz: get(params, "IMU_GYRO_CUTOFF"),
            rate_d_filter_hz: get(params, "IMU_DGYRO_CUTOFF"),
        },
    }
}

impl Gains {
    pub fn name_of(fw: Firmware, which: &str) -> &'static str {
        match (fw, which) {
            (Firmware::ArduPilot, "ang_p") => "ATC_ANG_RLL_P",
            (Firmware::ArduPilot, "rate_p") => "ATC_RAT_RLL_P",
            (Firmware::ArduPilot, "rate_d") => "ATC_RAT_RLL_D",
            (Firmware::ArduPilot, "vel_p") => "PSC_VELXY_P",
            (Firmware::ArduPilot, "pos_p") => "PSC_POSXY_P",
            (Firmware::Px4, "ang_p") => "MC_ROLL_P",
            (Firmware::Px4, "rate_p") => "MC_ROLLRATE_P",
            (Firmware::Px4, "rate_d") => "MC_ROLLRATE_D",
            (Firmware::Px4, "vel_p") => "MPC_XY_VEL_P_ACC",
            (Firmware::Px4, "pos_p") => "MPC_XY_P",
            _ => "-",
        }
    }
}

/// 一条可审计的推导。
#[derive(Debug, Clone)]
pub struct Derivation {
    /// 稳定 id，建议与告警都用它交叉引用
    pub id: &'static str,
    pub label: String,
    /// 公式原文（人话 + 符号）
    pub formula: String,
    /// 实际读到的输入
    pub inputs: Vec<(String, f64)>,
    pub value: f64,
    pub unit: &'static str,
    pub note: Option<String>,
}

/// 一条不变量检查。
#[derive(Debug, Clone)]
pub struct Invariant {
    pub id: &'static str,
    pub ok: bool,
    pub detail: String,
    /// 判据门限（便于 UI 画刻度）
    pub limit: Option<f64>,
    /// 实际值
    pub actual: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Low,
    Medium,
    High,
}

impl Risk {
    pub fn name(self) -> &'static str {
        match self {
            Risk::Low => "low",
            Risk::Medium => "medium",
            Risk::High => "high",
        }
    }
}

/// 一条调参建议。**每个数字都必须能回溯到 derived_from 里的推导**。
#[derive(Debug, Clone)]
pub struct Suggestion {
    pub param: String,
    pub current: Option<f64>,
    pub proposed: Option<f64>,
    pub unit: &'static str,
    pub derived_from: Vec<&'static str>,
    pub reason: String,
    /// 0..100。低于 50 的只应作为待验证，不该直接写。
    pub confidence: u8,
    pub risk: Risk,
}

/// 报告。
#[derive(Debug, Clone)]
pub struct Report {
    pub firmware: &'static str,
    pub gains: Gains,
    pub derivations: Vec<Derivation>,
    pub invariants: Vec<Invariant>,
    /// 裕度，以及它是**从哪个环路**估出来的（att / rate）。
    /// 不标来源会让「角速度环的裕度」被误读成「姿态环的裕度」。
    pub margins: Option<(&'static str, freq::Margins)>,
    pub suggestions: Vec<Suggestion>,
    /// 明确拒绝做的事，附原因。这不是注意事项，是输出的一部分。
    pub refused: Vec<String>,
    pub warnings: Vec<String>,
}

/// 日志里切出来的两对信号（调用方负责从日志取）。
#[derive(Debug, Clone, Default)]
pub struct LogSlices {
    /// 姿态环：设定角 vs 实际角（同一轴，角度单位）
    pub att_sp: Vec<(f64, f64)>,
    pub att_pv: Vec<(f64, f64)>,
    /// 角速度环：设定角速度 vs 实际角速度（同一轴）
    pub rate_sp: Vec<(f64, f64)>,
    pub rate_pv: Vec<(f64, f64)>,
    /// 该轴名字，写进说明（roll/pitch/yaw）
    pub axis: &'static str,
}

/// 主入口。
pub fn analyze(fw: Firmware, params: &[(String, f64)], logs: Option<&LogSlices>) -> Report {
    let gains = read_gains(fw, params);
    let mut d: Vec<Derivation> = Vec::new();
    let mut inv: Vec<Invariant> = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    // ---- 1. 三个能算的带宽 ----
    if let Some(v) = gains.ang_p {
        d.push(Derivation {
            id: "bw.attitude",
            label: i18n::tr!("be.fw_log.tuning.label_attitude_bw"),
            formula: i18n::tr!("be.fw_log.tuning.formula_attitude_bw"),
            inputs: vec![(Gains::name_of(fw, "ang_p").into(), v)],
            value: v,
            unit: "rad/s",
            note: Some(i18n::tr!("be.fw_log.tuning.note_attitude_bw_basis")),
        });
    }
    if let Some(v) = gains.vel_p {
        d.push(Derivation {
            id: "bw.velocity",
            label: i18n::tr!("be.fw_log.tuning.label_velocity_bw"),
            formula: i18n::tr!("be.fw_log.tuning.formula_velocity_bw"),
            inputs: vec![(Gains::name_of(fw, "vel_p").into(), v)],
            value: v,
            unit: "rad/s",
            note: None,
        });
    }
    if let Some(v) = gains.pos_p {
        d.push(Derivation {
            id: "bw.position",
            label: i18n::tr!("be.fw_log.tuning.label_position_bw"),
            formula: i18n::tr!("be.fw_log.tuning.formula_position_bw"),
            inputs: vec![(Gains::name_of(fw, "pos_p").into(), v)],
            value: v,
            unit: "rad/s",
            note: None,
        });
    }

    // ---- 2. rate loop 带宽：明确拒绝 ----
    refused.push(i18n::tr!(
        "be.fw_log.tuning.refused_rate_bandwidth",
        "param" => Gains::name_of(fw, "rate_p")
    ));

    // ---- 3. 延迟决定的外环带宽上限 ----
    //
    // 位置环的物理天花板不是「经验取 1」，而是 GPS + EKF 的端到端延迟：
    // 相位裕度 PM 与纯延迟 T_d 的关系是 omega * T_d <= PM（弧度）。
    let gps_delay_s = 0.25f64; // GPS 10 Hz 采样 + EKF 融合的保守估计
    let pm_target_deg = 45.0f64;
    let omega_max = pm_target_deg.to_radians() / gps_delay_s;
    d.push(Derivation {
        id: "limit.position",
        label: i18n::tr!("be.fw_log.tuning.label_position_bw_limit"),
        formula: "omega_max = PM_target / T_delay".into(),
        inputs: vec![
            (i18n::tr!("be.fw_log.tuning.input_t_delay"), gps_delay_s),
            ("PM_target".into(), pm_target_deg),
        ],
        value: omega_max,
        unit: "rad/s",
        note: Some(i18n::tr!("be.fw_log.tuning.note_position_limit")),
    });

    // ---- 4. 不变量 ----
    let bw = |id: &str| d.iter().find(|x| x.id == id).map(|x| x.value);

    if let (Some(att), Some(vel)) = (bw("bw.attitude"), bw("bw.velocity")) {
        let ratio = att / vel.max(1e-9);
        inv.push(Invariant {
            id: "ratio.att_vel",
            ok: ratio >= 3.0,
            detail: i18n::tr!(
                "be.fw_log.tuning.inv_att_vel_ratio",
                "ratio" => format!("{ratio:.1}")
            ),
            limit: Some(3.0),
            actual: Some(ratio),
        });
    }
    if let (Some(vel), Some(pos)) = (bw("bw.velocity"), bw("bw.position")) {
        let ratio = vel / pos.max(1e-9);
        inv.push(Invariant {
            id: "ratio.vel_pos",
            ok: ratio >= 3.0,
            detail: i18n::tr!(
                "be.fw_log.tuning.inv_vel_pos_ratio",
                "ratio" => format!("{ratio:.1}")
            ),
            limit: Some(3.0),
            actual: Some(ratio),
        });
    }
    if let Some(pos) = bw("bw.position") {
        inv.push(Invariant {
            id: "limit.pos_delay",
            ok: pos <= omega_max,
            detail: i18n::tr!(
                "be.fw_log.tuning.inv_pos_delay",
                "pos" => format!("{pos:.2}"),
                "max" => format!("{omega_max:.2}")
            ),
            limit: Some(omega_max),
            actual: Some(pos),
        });
    }
    // 陀螺低通必须明显高于姿态带宽，否则相位被自己滤掉
    if let (Some(f), Some(att)) = (gains.gyro_filter_hz, bw("bw.attitude")) {
        let att_hz = att / std::f64::consts::TAU;
        inv.push(Invariant {
            id: "filter.gyro",
            ok: f >= att_hz * 5.0,
            detail: i18n::tr!(
                "be.fw_log.tuning.inv_gyro_filter",
                "filter" => format!("{f:.0}"),
                "bw" => format!("{att_hz:.2}")
            ),
            limit: Some(att_hz * 5.0),
            actual: Some(f),
        });
    }

    // ---- 5. 日志频响 ----
    let mut margins = None;
    if let Some(l) = logs {
        let mut best: Option<(&'static str, freq::Margins)> = None;
        for (name, sp, pv, nperseg) in [
            ("att", &l.att_sp, &l.att_pv, 1024usize),
            ("rate", &l.rate_sp, &l.rate_pv, 512usize),
        ] {
            if sp.len() < 32 || pv.len() < 32 {
                continue;
            }
            // 采样率从数据里估，不能假设：AP 的 ATT/RATE 默认只记 3 Hz，
            // 按 50 Hz 去重采样会把插值伪影当成共振。
            if let Some(fr) = freq::estimate_auto(sp, pv, nperseg) {
                if fr.fs / 2.0 <= 2.0 {
                    warnings.push(i18n::tr!(
                        "be.fw_log.tuning.warn_low_sample_rate",
                        "name" => name,
                        "fs" => format!("{:.1}", fr.fs),
                        "nyquist" => format!("{:.1}", fr.fs / 2.0),
                        "limit" => format!("{:.1}", fr.fs / 2.0)
                    ));
                }
                // 数据充分性：段数不足时相干性没有统计意义
                if fr.segs < 8 {
                    warnings.push(i18n::tr!(
                        "be.fw_log.tuning.warn_few_segments",
                        "name" => name,
                        "segs" => fr.segs
                    ));
                    continue;
                }
                let m = freq::margins(&fr, 0.6);
                let name_tag: &'static str = if name == "rate" { "rate" } else { "att" };
                match m.coh_at_cross {
                    Some(c) if c >= 0.6 && m.plausible => best = Some((name_tag, m)),
                    Some(c) => warnings.push(i18n::tr!(
                        "be.fw_log.tuning.warn_coherence_low",
                        "name" => name,
                        "coh" => format!("{c:.2}"),
                        "phase" => format!("{:.0}", m.arg_l_deg.unwrap_or(f64::NAN))
                    )),
                    None => warnings.push(i18n::tr!(
                        "be.fw_log.tuning.warn_no_crossover",
                        "name" => name
                    )),
                }
            }
        }
        if let Some((src, m)) = &best {
            let loop_cn = if *src == "rate" {
                i18n::tr!("be.fw_log.tuning.loop_rate")
            } else {
                i18n::tr!("be.fw_log.tuning.loop_attitude")
            };
            if let Some(pm) = m.phase_margin_deg {
                inv.push(Invariant {
                    id: if *src == "rate" {
                        "margin.phase.rate"
                    } else {
                        "margin.phase.att"
                    },
                    ok: pm >= 30.0,
                    detail: i18n::tr!(
                        "be.fw_log.tuning.inv_phase_margin",
                        "loop" => loop_cn,
                        "pm" => format!("{pm:.0}"),
                        "phase" => format!("{:.0}", m.arg_l_deg.unwrap_or(f64::NAN))
                    ),
                    limit: Some(30.0),
                    actual: Some(pm),
                });
            }
            inv.push(Invariant {
                id: if *src == "rate" {
                    "margin.ms.rate"
                } else {
                    "margin.ms.att"
                },
                ok: m.ms_peak <= 2.0,
                detail: i18n::tr!(
                    "be.fw_log.tuning.inv_ms_peak",
                    "loop" => loop_cn,
                    "ms" => format!("{:.2}", m.ms_peak)
                ),
                limit: Some(2.0),
                actual: Some(m.ms_peak),
            });
        }
        if best.is_none() {
            warnings.push(i18n::tr!("be.fw_log.tuning.warn_no_phase_margin"));
        }
        margins = best;
    } else {
        warnings.push(i18n::tr!("be.fw_log.tuning.warn_no_log"));
    }

    // ---- 6. 建议（只对外环下手；rate 增益一律不动）----
    let mut sug: Vec<Suggestion> = Vec::new();

    if let Some((src, m)) = &margins {
        if let Some(pm) = m.phase_margin_deg {
            if pm < 30.0 && *src == "att" {
                if let Some(cur) = gains.ang_p {
                    let proposed = (cur * 0.7 * 100.0).round() / 100.0;
                    sug.push(Suggestion {
                        param: Gains::name_of(fw, "ang_p").into(),
                        current: Some(cur),
                        proposed: Some(proposed),
                        unit: "1/s",
                        derived_from: vec!["margin.phase", "bw.attitude", "limit.position"],
                        reason: i18n::tr!(
                            "be.fw_log.tuning.suggest_att_p_reason",
                            "pm" => format!("{pm:.0}"),
                            "proposed" => proposed
                        ),
                        confidence: if m.coh_at_cross.unwrap_or(0.0) >= 0.5 {
                            70
                        } else {
                            40
                        },
                        risk: Risk::Medium,
                    });
                }
            }
        }
        if m.ms_peak > 2.0 {
            if let Some(cur) = gains.vel_p {
                let proposed = (cur * 0.8 * 100.0).round() / 100.0;
                sug.push(Suggestion {
                    param: Gains::name_of(fw, "vel_p").into(),
                    current: Some(cur),
                    proposed: Some(proposed),
                    unit: "1/s",
                    derived_from: vec!["margin.ms", "bw.velocity"],
                    reason: i18n::tr!(
                        "be.fw_log.tuning.suggest_vel_p_reason",
                        "ms" => format!("{:.2}", m.ms_peak),
                        "proposed" => proposed
                    ),
                    confidence: 55,
                    risk: Risk::Low,
                });
            }
        }
    }

    // 阶梯不达标：只建议动外环，且明确指向「外环太快」而不是「内环太慢」，
    // 因为调高内环有炸机风险。
    if let Some(i) = inv.iter().find(|i| i.id == "ratio.vel_pos" && !i.ok) {
        if let Some(cur) = gains.pos_p {
            let proposed = (cur * 0.7 * 100.0).round() / 100.0;
            sug.push(Suggestion {
                param: Gains::name_of(fw, "pos_p").into(),
                current: Some(cur),
                proposed: Some(proposed),
                unit: "1/s",
                derived_from: vec!["ratio.vel_pos", "bw.position", "bw.velocity"],
                reason: i18n::tr!(
                    "be.fw_log.tuning.suggest_pos_p_reason",
                    "detail" => i.detail,
                    "proposed" => proposed
                ),
                confidence: 60,
                risk: Risk::Low,
            });
        }
    }

    if margins.is_none() {
        sug.push(Suggestion {
            param: "-".into(),
            current: None,
            proposed: None,
            unit: "-",
            derived_from: vec!["limit.position"],
            reason: i18n::tr!("be.fw_log.tuning.suggest_no_log_reason"),
            confidence: 90,
            risk: Risk::Low,
        });
    }

    refused.push(i18n::tr!("be.fw_log.tuning.refused_rate_pd"));

    Report {
        firmware: fw.name(),
        gains,
        derivations: d,
        invariants: inv,
        margins,
        suggestions: sug,
        refused,
        warnings,
    }
}

// ---------------------------------------------------------------- 输出

fn fx(v: f64, digits: usize) -> Value {
    if !v.is_finite() {
        return Value::Null;
    }
    let p = 10f64.powi(digits as i32);
    json!((v * p).round() / p)
}

impl Report {
    /// MCP 工具的返回体。**每个数字都带推导 id**，模型只能引用、不能重算。
    pub fn to_json(&self) -> Value {
        let mut root = Map::new();
        root.insert("fw".into(), json!(self.firmware));

        let g = &self.gains;
        root.insert(
            "gains".into(),
            json!({
                "ang_p": g.ang_p.map(|v| fx(v, 3)),
                "rate_p": g.rate_p.map(|v| fx(v, 4)),
                "rate_d": g.rate_d.map(|v| fx(v, 4)),
                "vel_p": g.vel_p.map(|v| fx(v, 3)),
                "pos_p": g.pos_p.map(|v| fx(v, 3)),
                "gyro_filter_hz": g.gyro_filter_hz.map(|v| fx(v, 1)),
            }),
        );

        root.insert(
            "derivations".into(),
            Value::Array(
                self.derivations
                    .iter()
                    .map(|d| {
                        json!({
                            "id": d.id,
                            "label": d.label,
                            "formula": d.formula,
                            "inputs": d.inputs.iter()
                                .map(|(k, v)| json!({"name": k, "value": fx(*v, 4)}))
                                .collect::<Vec<_>>(),
                            "value": fx(d.value, 4),
                            "unit": d.unit,
                            "note": d.note,
                        })
                    })
                    .collect(),
            ),
        );

        root.insert(
            "invariants".into(),
            Value::Array(
                self.invariants
                    .iter()
                    .map(|i| {
                        json!({
                            "id": i.id,
                            "ok": i.ok,
                            "detail": i.detail,
                            "limit": i.limit.map(|v| fx(v, 3)),
                            "actual": i.actual.map(|v| fx(v, 3)),
                        })
                    })
                    .collect(),
            ),
        );

        root.insert(
            "margins".into(),
            match &self.margins {
                Some((src, m)) => json!({
                    "loop": src,
                    "cross_hz": m.cross_hz.map(|v| fx(v, 3)),
                    "phase_margin_deg": m.phase_margin_deg.map(|v| fx(v, 1)),
                    "gain_cross_hz": m.gain_cross_hz.map(|v| fx(v, 3)),
                    "gain_margin_db": m.gain_margin_db.map(|v| fx(v, 1)),
                    "ms_peak": fx(m.ms_peak, 2),
                    "ms_hz": fx(m.ms_hz, 3),
                    "bandwidth_hz": m.bandwidth_hz.map(|v| fx(v, 3)),
                    "coh_at_cross": m.coh_at_cross.map(|v| fx(v, 2)),
                }),
                None => Value::Null,
            },
        );

        root.insert(
            "suggestions".into(),
            Value::Array(
                self.suggestions
                    .iter()
                    .map(|s| {
                        json!({
                            "param": s.param,
                            "current": s.current.map(|v| fx(v, 4)),
                            "proposed": s.proposed.map(|v| fx(v, 4)),
                            "unit": s.unit,
                            "why": s.reason,
                            "derived_from": s.derived_from,
                            "confidence": s.confidence,
                            "risk": s.risk.name(),
                        })
                    })
                    .collect(),
            ),
        );

        root.insert("refused".into(), json!(self.refused));
        root.insert("warnings".into(), json!(self.warnings));
        Value::Object(root)
    }
}
