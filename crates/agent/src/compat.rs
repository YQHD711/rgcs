//! `compat.check`：EGO 限值 vs PX4 MPC_* 飞控限值的只读兼容性检查（P1.5）。
//!
//! ## 这个模块回答什么
//!
//! EGO 规划器自己的 `max_vel` / `max_acc` 与飞控实际能执行的限值不一致时，飞控会先撞到
//! 自己的限值。本模块只做**确定性的数值对比**，不写飞控、不改 EGO 配置；超限时同时给出
//! 「把 EGO 降到多少」与「把飞控哪个参数提到多少」两条路，由用户/上层决定改哪边。
//!
//! ## 关键公式
//!
//! - `g = 9.80665 m/s²`
//! - 倾角加速度上限 `tilt_accel = g · tan(MPC_TILTMAX_AIR)`（只用水平倾角；不含推力/阻力）
//! - 水平加速度有效上限 `min(MPC_ACC_HOR, tilt_accel)`，并标出 binding（实际卡住的那一项）
//!
//! ## 与 P0.1 参数状态的关系
//!
//! [`run`] 直接调用 `backend.param_state()`（P0.1 已落盘，trait 默认实现兼容 Mock/离线后端），
//! 把完整状态放进 `fc.param_state`（source/stage/received/total/last_updated/...）；
//! source 非 live（meta-only/stale）时 `warnings` 会明确提示先 `param.sync`，结果照常按已有值计算。
//! 需要由调用方注入状态（或测试）时用 [`run_with_state`]；传 `None` 表示状态未知：
//! `fc.param_state = null` 并在 warnings 里声明无法确认参数是否实时。
//!
//! 只读；不改任何状态。

use crate::{Backend, ToolResult};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use tuning::Firmware;

/// 标准重力加速度（m/s²）。
pub const G: f64 = 9.80665;

const MPC_XY_VEL_MAX: &str = "MPC_XY_VEL_MAX";
const MPC_ACC_HOR: &str = "MPC_ACC_HOR";
const MPC_TILTMAX_AIR: &str = "MPC_TILTMAX_AIR";
const MPC_Z_VEL_MAX_UP: &str = "MPC_Z_VEL_MAX_UP";
const MPC_Z_VEL_MAX_DN: &str = "MPC_Z_VEL_MAX_DN";
const MPC_ACC_UP_MAX: &str = "MPC_ACC_UP_MAX";
const MPC_ACC_DOWN_MAX: &str = "MPC_ACC_DOWN_MAX";

/// 输入里可识别的 EGO 字段（顶层、ego 对象、平铺 YAML 共用这一组键）。
const INPUT_KEYS: [&str; 6] = [
    "max_vel",
    "max_acc",
    "max_vel_z",
    "max_vel_up",
    "max_vel_dn",
    "max_acc_z",
];

/// 本工具读取的 PX4 参数（顺序固定，输出 fc.params 时全部列出，缺的为 null）。
const FC_PARAM_NAMES: [&str; 7] = [
    MPC_XY_VEL_MAX,
    MPC_ACC_HOR,
    MPC_TILTMAX_AIR,
    MPC_Z_VEL_MAX_UP,
    MPC_Z_VEL_MAX_DN,
    MPC_ACC_UP_MAX,
    MPC_ACC_DOWN_MAX,
];

// ---------------------------------------------------------------- 公共类型

/// EGO 侧输入限值。全部可选，但至少要给 `max_vel` 或 `max_acc` 之一。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EgoLimits {
    pub max_vel: Option<f64>,
    pub max_acc: Option<f64>,
    pub max_vel_z: Option<f64>,
    pub max_vel_up: Option<f64>,
    pub max_vel_dn: Option<f64>,
    pub max_acc_z: Option<f64>,
}

impl EgoLimits {
    /// 按统一键名读字段。
    pub fn get(&self, key: &str) -> Option<f64> {
        match key {
            "max_vel" => self.max_vel,
            "max_acc" => self.max_acc,
            "max_vel_z" => self.max_vel_z,
            "max_vel_up" => self.max_vel_up,
            "max_vel_dn" => self.max_vel_dn,
            "max_acc_z" => self.max_acc_z,
            _ => None,
        }
    }

    fn set(&mut self, key: &str, value: f64) {
        match key {
            "max_vel" => self.max_vel = Some(value),
            "max_acc" => self.max_acc = Some(value),
            "max_vel_z" => self.max_vel_z = Some(value),
            "max_vel_up" => self.max_vel_up = Some(value),
            "max_vel_dn" => self.max_vel_dn = Some(value),
            "max_acc_z" => self.max_acc_z = Some(value),
            _ => {}
        }
    }

    /// 是否一个已识别字段都没给。
    pub fn is_empty(&self) -> bool {
        INPUT_KEYS.iter().all(|k| self.get(k).is_none())
    }

    /// 给需要检查的字段名（按输出顺序）。
    pub fn non_null_fields(&self) -> Vec<&'static str> {
        INPUT_KEYS
            .iter()
            .copied()
            .filter(|k| self.get(k).is_some())
            .collect()
    }

    /// 对外回显的 ego 对象（未给的字段为 null）。
    pub fn to_json(&self) -> Value {
        json!({
            "max_vel": self.max_vel,
            "max_acc": self.max_acc,
            "max_vel_z": self.max_vel_z,
            "max_vel_up": self.max_vel_up,
            "max_vel_dn": self.max_vel_dn,
            "max_acc_z": self.max_acc_z,
        })
    }
}

/// 从 `backend.params()` 快照里按 PX4 参数名取到的原始值（缺的为 None，不做单位换算）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FcLimits {
    pub mpc_xy_vel_max: Option<f64>,
    pub mpc_acc_hor: Option<f64>,
    pub mpc_tiltmax_air: Option<f64>,
    pub mpc_z_vel_max_up: Option<f64>,
    pub mpc_z_vel_max_dn: Option<f64>,
    pub mpc_acc_up_max: Option<f64>,
    pub mpc_acc_down_max: Option<f64>,
}

impl FcLimits {
    fn lookup(params: &[(String, f64)], name: &str) -> Option<f64> {
        // 同名重复时取最后一条（与 HashMap collect 的 last-wins 一致）。
        params
            .iter()
            .rev()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| *v)
    }

    /// 从 `(name, value)` 快照里按参数名取 PX4 限值（大小写不敏感）。
    pub fn from_params(params: &[(String, f64)]) -> Self {
        Self {
            mpc_xy_vel_max: Self::lookup(params, MPC_XY_VEL_MAX),
            mpc_acc_hor: Self::lookup(params, MPC_ACC_HOR),
            mpc_tiltmax_air: Self::lookup(params, MPC_TILTMAX_AIR),
            mpc_z_vel_max_up: Self::lookup(params, MPC_Z_VEL_MAX_UP),
            mpc_z_vel_max_dn: Self::lookup(params, MPC_Z_VEL_MAX_DN),
            mpc_acc_up_max: Self::lookup(params, MPC_ACC_UP_MAX),
            mpc_acc_down_max: Self::lookup(params, MPC_ACC_DOWN_MAX),
        }
    }

    fn raw(&self, name: &str) -> Option<f64> {
        match name {
            MPC_XY_VEL_MAX => self.mpc_xy_vel_max,
            MPC_ACC_HOR => self.mpc_acc_hor,
            MPC_TILTMAX_AIR => self.mpc_tiltmax_air,
            MPC_Z_VEL_MAX_UP => self.mpc_z_vel_max_up,
            MPC_Z_VEL_MAX_DN => self.mpc_z_vel_max_dn,
            MPC_ACC_UP_MAX => self.mpc_acc_up_max,
            MPC_ACC_DOWN_MAX => self.mpc_acc_down_max,
            _ => None,
        }
    }

    /// 输出 `fc.params`：固定列出 7 个参数，读到的显示 6 位小数，缺失/非有限值为 null。
    pub fn params_json(&self) -> Value {
        let mut m = Map::new();
        for name in FC_PARAM_NAMES {
            m.insert(name.to_string(), num_or_null(self.raw(name)));
        }
        Value::Object(m)
    }
}

// ---------------------------------------------------------------- 入口

/// `compat.check` 入口（lead 接线直接调用：`compat::run(&*ctx.backend, args)`）。
///
/// 只读：读取 `backend.firmware()` / `backend.params()`，并调用 `backend.param_state()`
/// 取真实参数拉取状态放进 `fc.param_state`。`param_state()` 返回 null（异常后端）时
/// 按「状态未知」处理：`fc.param_state = null` 并在 warnings 声明。
pub fn run(backend: &dyn Backend, args: &Value) -> ToolResult {
    let state = backend.param_state();
    let state = if state.is_null() { None } else { Some(state) };
    run_with_state(backend, args, state.as_ref())
}

/// 带显式参数状态快照的入口（测试/需要由调用方注入状态时使用）。
///
/// `param_state` 为 `None` 时等价于「状态未知」：结果照常计算，`fc.param_state=null`，
/// 并在 `warnings` 里明确说明无法确认参数是否为完整实时值。
pub fn run_with_state(
    backend: &dyn Backend,
    args: &Value,
    param_state: Option<&Value>,
) -> ToolResult {
    match build_report(backend, args, param_state) {
        Ok(report) => ToolResult::ok(&report),
        Err(msg) => ToolResult::err(msg),
    }
}

fn build_report(
    backend: &dyn Backend,
    args: &Value,
    param_state: Option<&Value>,
) -> Result<Value, String> {
    let input = parse_input(args)?;
    let state = param_state.filter(|v| !v.is_null());
    let fw = backend.firmware();
    let params = backend.params();
    let fc = FcLimits::from_params(&params);
    if fw != Firmware::Px4 {
        return Ok(unsupported_report(&input, fw.name(), &params, &fc, state));
    }

    let mut report = evaluate(&input.ego, &params);

    let mut extra_warnings: Vec<String> = Vec::new();
    extra_warnings.extend(state_warnings(state));
    if params.is_empty() {
        extra_warnings.push(i18n::tr!("be.agent.compat.empty_params_warning"));
    }
    let mut warnings: Vec<Value> = input.warnings.iter().cloned().map(Value::String).collect();
    if let Some(arr) = report["warnings"].as_array() {
        warnings.extend(arr.iter().cloned());
    }
    warnings.extend(extra_warnings.into_iter().map(Value::String));
    report["warnings"] = Value::Array(warnings);

    report["fc"]["firmware"] = json!("PX4");
    report["fc"]["param_state"] = state.cloned().unwrap_or(Value::Null);
    report["fc"]["params"] = fc.params_json();
    report["fc"]["params_count"] = json!(params.len());
    report["ego_sources"] = json!(&input.sources);
    report["input"] = json!({
        "yaml_used": input.yaml_used,
        "path": input.path_used,
    });

    if report["verdict"] == "insufficient_data" {
        let missing: Vec<String> = report["missing_params"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        report["hint"] = json!(i18n::tr!(
            "be.agent.compat.hint_missing_params",
            "missing" => missing.join(&i18n::tr!("be.agent.compat.list_sep"))
        ));
    }
    Ok(report)
}

// ---------------------------------------------------------------- 纯计算

/// 纯函数：只根据 EGO 限值与 PX4 参数快照计算检查结果（不访问 Backend、不读文件）。
///
/// 返回的 `fc.firmware` 固定为 `"PX4"`（传入的应按 PX4 参数名提供）；`fc.param_state` 为 null，
/// 由 [`run_with_state`] 注入。`verdict` 只会是 `ok` / `exceeded` / `insufficient_data`。
pub fn evaluate(ego: &EgoLimits, fc_params: &[(String, f64)]) -> Value {
    let fc = FcLimits::from_params(fc_params);
    let mut checks: Vec<Value> = Vec::new();
    let mut recommendations: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut unassessed: Vec<String> = Vec::new();

    // ---- 水平速度：MPC_XY_VEL_MAX
    if let Some(ego_v) = ego.max_vel {
        match fc_positive(MPC_XY_VEL_MAX, fc.mpc_xy_vel_max, &mut warnings) {
            None => missing.push(MPC_XY_VEL_MAX.to_string()),
            Some(limit) => {
                let (check, rec) = scalar_check(
                    "max_vel",
                    &i18n::tr!("be.agent.compat.label_max_vel"),
                    "max_vel",
                    ego_v,
                    MPC_XY_VEL_MAX,
                    limit,
                );
                checks.push(check);
                if let Some(r) = rec {
                    recommendations.push(r);
                }
            }
        }
    }

    // ---- 水平加速度：min(MPC_ACC_HOR, g·tan(MPC_TILTMAX_AIR))
    let tilt = fc_tilt(fc.mpc_tiltmax_air, &mut warnings);
    let tilt_accel = tilt.map(|t| G * t.to_radians().tan());
    let acc_hor = fc_positive(MPC_ACC_HOR, fc.mpc_acc_hor, &mut warnings);
    if let Some(ego_a) = ego.max_acc {
        match (acc_hor, tilt, tilt_accel) {
            (None, None, _) => {
                missing.push(MPC_ACC_HOR.to_string());
                missing.push(MPC_TILTMAX_AIR.to_string());
            }
            (hor_opt, tilt_opt, tilt_acc_opt) => {
                if hor_opt.is_none() {
                    warnings.push(i18n::tr!(
                        "be.agent.compat.warn_missing_acc_hor",
                        "param" => MPC_ACC_HOR
                    ));
                }
                if tilt_acc_opt.is_none() {
                    warnings.push(i18n::tr!(
                        "be.agent.compat.warn_missing_tilt",
                        "tilt_param" => MPC_TILTMAX_AIR,
                        "acc_param" => MPC_ACC_HOR
                    ));
                }
                let (effective, binding) = match (hor_opt, tilt_acc_opt) {
                    (Some(h), Some(t)) => {
                        if t < h {
                            (t, MPC_TILTMAX_AIR)
                        } else {
                            (h, MPC_ACC_HOR)
                        }
                    }
                    (Some(h), None) => (h, MPC_ACC_HOR),
                    (None, Some(t)) => (t, MPC_TILTMAX_AIR),
                    (None, None) => unreachable!("both missing was already excluded above"),
                };
                let binding_reason = match (hor_opt, tilt_opt, tilt_acc_opt) {
                    (Some(h), Some(t), Some(ta)) if binding == MPC_TILTMAX_AIR => i18n::tr!(
                        "be.agent.compat.binding_tilt_limited",
                        "tilt" => fmt_num(round4(t)),
                        "tilt_accel" => fmt_num(round4(ta)),
                        "hor" => fmt_num(h)
                    ),
                    (Some(h), Some(t), Some(ta)) => i18n::tr!(
                        "be.agent.compat.binding_acc_hor_limited",
                        "hor" => fmt_num(h),
                        "tilt" => fmt_num(round4(t)),
                        "tilt_accel" => fmt_num(round4(ta))
                    ),
                    (Some(h), _, _) => i18n::tr!(
                        "be.agent.compat.binding_only_acc_hor",
                        "hor" => fmt_num(h)
                    ),
                    (None, Some(t), Some(ta)) => i18n::tr!(
                        "be.agent.compat.binding_only_tilt",
                        "tilt" => fmt_num(round4(t)),
                        "tilt_accel" => fmt_num(round4(ta))
                    ),
                    _ => i18n::tr!("be.agent.compat.unknown"),
                };

                let (exceeded, over_by, over_pct, margin, margin_pct) = geometry(ego_a, effective);
                let lower = floor3(effective);
                let mut check = json!({
                    "id": "max_acc",
                    "label": i18n::tr!("be.agent.compat.label_max_acc"),
                    "ego_field": "max_acc",
                    "ego_value": ego_a,
                    "unit": "m/s²",
                    "fc_limit": round4(effective),
                    "fc_effective": round4(effective),
                    "fc_acc_hor": hor_opt.map(round4),
                    "fc_tilt_accel_mps2": tilt_acc_opt.map(round4),
                    "tilt_deg": tilt_opt.map(round4),
                    "binding": binding,
                    "binding_param": binding,
                    "binding_reason": binding_reason,
                    "exceeded": exceeded,
                    "over_by": round4(over_by),
                    "over_pct": round2(over_pct),
                    "margin": round4(margin),
                    "margin_pct": round2(margin_pct),
                    "severity": if exceeded { "warn" } else { "ok" },
                });
                if exceeded {
                    // required_tilt_deg = atan(max_acc / g)；向上取整到 0.01° 保证满足。
                    let req_tilt = tilt_opt.map(|_| ceil2((ego_a / G).atan().to_degrees()));
                    let hor_short = hor_opt.is_some_and(|h| exceeds(ego_a, h));
                    let tilt_short = tilt_acc_opt.is_some_and(|t| exceeds(ego_a, t));
                    let mut raise = Map::new();
                    if hor_short {
                        raise.insert(MPC_ACC_HOR.to_string(), json!(ego_a));
                    }
                    if tilt_short && let Some(rt) = req_tilt {
                        raise.insert(MPC_TILTMAX_AIR.to_string(), json!(rt));
                    }
                    let req_tilt_txt = match (req_tilt, tilt_opt) {
                        (Some(rt), Some(t)) => i18n::tr!(
                            "be.agent.compat.req_tilt_txt",
                            "req" => fmt_num(rt),
                            "cur" => fmt_num(round4(t))
                        ),
                        _ => i18n::tr!("be.agent.compat.req_tilt_missing"),
                    };
                    let hor_txt = match hor_opt {
                        Some(h) if !hor_short => i18n::tr!(
                            "be.agent.compat.hor_txt_ok",
                            "hor" => fmt_num(h),
                            "ego" => fmt_num(ego_a)
                        ),
                        Some(h) => i18n::tr!(
                            "be.agent.compat.hor_txt_low",
                            "hor" => fmt_num(h),
                            "ego" => fmt_num(ego_a)
                        ),
                        None => i18n::tr!(
                            "be.agent.compat.hor_txt_missing",
                            "ego" => fmt_num(ego_a)
                        ),
                    };
                    let rec = i18n::tr!(
                        "be.agent.compat.rec_acc_exceeded",
                        "eg" => fmt_num(ego_a),
                        "eff" => fmt_num(round4(effective)),
                        "ob" => fmt_num(round4(over_by)),
                        "op" => fmt_num(round2(over_pct)),
                        "lower" => fmt_num(lower),
                        "binding" => binding,
                        "reason" => binding_reason,
                        "req_tilt_txt" => req_tilt_txt,
                        "hor_txt" => hor_txt,
                    );
                    check["recommendation"] = json!(rec);
                    check["required_tilt_deg"] = json!(req_tilt);
                    check["suggested"] = json!({
                        "lower_ego_to": lower,
                        "raise_fc_to": ego_a,
                        "required_tilt_deg": req_tilt,
                        "mpc_acc_hor_min": ego_a,
                        "raise_fc_params": Value::Object(raise),
                        "note": i18n::tr!("be.agent.compat.suggested_note_acc"),
                    });
                    recommendations.push(rec);
                } else {
                    let rec = i18n::tr!(
                        "be.agent.compat.rec_acc_ok",
                        "eg" => fmt_num(ego_a),
                        "eff" => fmt_num(round4(effective)),
                        "binding" => binding,
                        "reason" => binding_reason,
                        "mg" => fmt_num(round4(margin)),
                        "mp" => fmt_num(round2(margin_pct)),
                    );
                    check["recommendation"] = json!(rec);
                    check["suggested"] = Value::Null;
                }
                checks.push(check);
            }
        }
    }

    // ---- 垂直速度：max_vel_up / max_vel_dn 优先，未给则用对称的 max_vel_z
    let up_req: Option<(&'static str, f64)> = match (ego.max_vel_up, ego.max_vel_z) {
        (Some(v), _) => Some(("max_vel_up", v)),
        (None, Some(v)) => Some(("max_vel_z", v)),
        _ => None,
    };
    if let Some((field, ego_v)) = up_req {
        match fc_positive(MPC_Z_VEL_MAX_UP, fc.mpc_z_vel_max_up, &mut warnings) {
            None => missing.push(MPC_Z_VEL_MAX_UP.to_string()),
            Some(limit) => {
                let (check, rec) = scalar_check(
                    "max_vel_up",
                    &i18n::tr!("be.agent.compat.label_max_vel_up"),
                    field,
                    ego_v,
                    MPC_Z_VEL_MAX_UP,
                    limit,
                );
                checks.push(check);
                if let Some(r) = rec {
                    recommendations.push(r);
                }
            }
        }
    }
    let dn_req: Option<(&'static str, f64)> = match (ego.max_vel_dn, ego.max_vel_z) {
        (Some(v), _) => Some(("max_vel_dn", v)),
        (None, Some(v)) => Some(("max_vel_z", v)),
        _ => None,
    };
    if let Some((field, ego_v)) = dn_req {
        match fc_positive(MPC_Z_VEL_MAX_DN, fc.mpc_z_vel_max_dn, &mut warnings) {
            None => missing.push(MPC_Z_VEL_MAX_DN.to_string()),
            Some(limit) => {
                let (check, rec) = scalar_check(
                    "max_vel_dn",
                    &i18n::tr!("be.agent.compat.label_max_vel_dn"),
                    field,
                    ego_v,
                    MPC_Z_VEL_MAX_DN,
                    limit,
                );
                checks.push(check);
                if let Some(r) = rec {
                    recommendations.push(r);
                }
            }
        }
    }

    // ---- 垂直加速度：max_acc_z 对应 MPC_ACC_UP_MAX / MPC_ACC_DOWN_MAX（可选，缺则只提示未评估）
    if let Some(ego_a) = ego.max_acc_z {
        let up_limit = fc_positive(MPC_ACC_UP_MAX, fc.mpc_acc_up_max, &mut warnings);
        let dn_limit = fc_positive(MPC_ACC_DOWN_MAX, fc.mpc_acc_down_max, &mut warnings);
        if up_limit.is_none() && dn_limit.is_none() {
            warnings.push(i18n::tr!(
                "be.agent.compat.warn_acc_z_unassessed",
                "acc" => fmt_num(ego_a),
                "up_param" => MPC_ACC_UP_MAX,
                "down_param" => MPC_ACC_DOWN_MAX
            ));
            unassessed.push("max_acc_z".to_string());
        } else {
            match up_limit {
                Some(limit) => {
                    let (check, rec) = scalar_check(
                        "max_acc_z_up",
                        &i18n::tr!("be.agent.compat.label_max_acc_z_up"),
                        "max_acc_z",
                        ego_a,
                        MPC_ACC_UP_MAX,
                        limit,
                    );
                    checks.push(check);
                    if let Some(r) = rec {
                        recommendations.push(r);
                    }
                }
                None => {
                    unassessed.push("max_acc_z_up".to_string());
                    warnings.push(i18n::tr!(
                        "be.agent.compat.warn_acc_z_up_missing",
                        "up_param" => MPC_ACC_UP_MAX
                    ));
                }
            }
            match dn_limit {
                Some(limit) => {
                    let (check, rec) = scalar_check(
                        "max_acc_z_dn",
                        &i18n::tr!("be.agent.compat.label_max_acc_z_dn"),
                        "max_acc_z",
                        ego_a,
                        MPC_ACC_DOWN_MAX,
                        limit,
                    );
                    checks.push(check);
                    if let Some(r) = rec {
                        recommendations.push(r);
                    }
                }
                None => {
                    unassessed.push("max_acc_z_dn".to_string());
                    warnings.push(i18n::tr!(
                        "be.agent.compat.warn_acc_z_dn_missing",
                        "down_param" => MPC_ACC_DOWN_MAX
                    ));
                }
            }
        }
    }

    // ---- 汇总 verdict：缺必需参数优先于超限（结果不完整），其次超限，最后 ok
    let mut deduped_missing: Vec<String> = Vec::new();
    for m in missing {
        if !deduped_missing.contains(&m) {
            deduped_missing.push(m);
        }
    }
    let any_exceeded = checks
        .iter()
        .any(|c| c.get("exceeded").and_then(Value::as_bool) == Some(true));
    let verdict = if !deduped_missing.is_empty() {
        "insufficient_data"
    } else if any_exceeded {
        "exceeded"
    } else {
        "ok"
    };
    let ok = verdict == "ok";
    if verdict == "ok" {
        if unassessed.is_empty() {
            recommendations.push(i18n::tr!("be.agent.compat.rec_all_ok"));
        } else {
            recommendations.push(i18n::tr!(
                "be.agent.compat.rec_ok_some_unassessed",
                "items" => unassessed.join(&i18n::tr!("be.agent.compat.list_sep"))
            ));
        }
    }

    let fc_json = json!({
        "firmware": "PX4",
        "g": G,
        "tilt_deg": tilt.map(round4),
        "tilt_accel_mps2": tilt_accel.map(round4),
        "params": fc.params_json(),
        "params_count": fc_params.len(),
        "param_state": Value::Null,
    });

    json!({
        "ok": ok,
        "verdict": verdict,
        "ego": ego.to_json(),
        "fc": fc_json,
        "checks": checks,
        "recommendations": recommendations,
        "warnings": warnings,
        "missing_params": deduped_missing,
        "unassessed": unassessed,
        "notes": notes(),
    })
}

// ---------------------------------------------------------------- 小工具（数值/校验）

fn round_to(x: f64, decimals: i32) -> f64 {
    let m = 10f64.powi(decimals);
    let r = (x * m).round() / m;
    if r == 0.0 { 0.0 } else { r }
}

fn floor_to(x: f64, decimals: i32) -> f64 {
    let m = 10f64.powi(decimals);
    let r = (x * m).floor() / m;
    if r == 0.0 { 0.0 } else { r }
}

fn ceil_to(x: f64, decimals: i32) -> f64 {
    let m = 10f64.powi(decimals);
    let r = (x * m).ceil() / m;
    if r == 0.0 { 0.0 } else { r }
}

fn round2(x: f64) -> f64 {
    round_to(x, 2)
}

fn round4(x: f64) -> f64 {
    round_to(x, 4)
}

fn floor3(x: f64) -> f64 {
    floor_to(x, 3)
}

fn ceil2(x: f64) -> f64 {
    ceil_to(x, 2)
}

fn fmt_num(x: f64) -> String {
    let r = round_to(x, 6);
    if r == 0.0 {
        "0".to_string()
    } else {
        format!("{r}")
    }
}

fn num_or_null(v: Option<f64>) -> Value {
    match v {
        Some(x) if x.is_finite() => json!(round_to(x, 6)),
        _ => Value::Null,
    }
}

/// 相对容差：吸收 f32→f64 的表示误差（如 0.7f32 = 0.699999988），避免把「相等」误判为超限。
fn exceeds(ego: f64, limit: f64) -> bool {
    let eps = 1e-6 * limit.abs().max(1.0);
    ego > limit + eps
}

/// 返回 `(exceeded, over_by, over_pct, margin, margin_pct)`；未超限时 over_by/over_pct 为 0。
fn geometry(ego: f64, limit: f64) -> (bool, f64, f64, f64, f64) {
    let exceeded = exceeds(ego, limit);
    let raw_margin = limit - ego;
    let margin_pct = if limit > 0.0 {
        raw_margin / limit * 100.0
    } else {
        0.0
    };
    if exceeded {
        let over_by = ego - limit;
        let over_pct = if limit > 0.0 {
            over_by / limit * 100.0
        } else {
            0.0
        };
        (true, over_by, over_pct, raw_margin, margin_pct)
    } else {
        (false, 0.0, 0.0, raw_margin.max(0.0), margin_pct.max(0.0))
    }
}

fn fc_positive(name: &str, raw: Option<f64>, warnings: &mut Vec<String>) -> Option<f64> {
    match raw {
        None => None,
        Some(v) if v.is_finite() && v > 0.0 => Some(v),
        Some(v) => {
            warnings.push(i18n::tr!(
                "be.agent.compat.warn_fc_param_not_positive",
                "name" => name,
                "value" => v
            ));
            None
        }
    }
}

fn fc_tilt(raw: Option<f64>, warnings: &mut Vec<String>) -> Option<f64> {
    match raw {
        None => None,
        Some(v) if v.is_finite() && (0.0..90.0).contains(&v) => Some(v),
        Some(v) => {
            warnings.push(i18n::tr!(
                "be.agent.compat.warn_fc_tilt_invalid",
                "value" => v
            ));
            None
        }
    }
}

/// 单参数标量检查（速度或垂直加速度）：fc_effective = fc_limit = 该参数值。
fn scalar_check(
    id: &'static str,
    label: &str,
    ego_field: &'static str,
    ego_value: f64,
    fc_param: &'static str,
    limit: f64,
) -> (Value, Option<String>) {
    let unit = if id.starts_with("max_acc") {
        "m/s²"
    } else {
        "m/s"
    };
    let (exceeded, over_by, over_pct, margin, margin_pct) = geometry(ego_value, limit);
    let lower = floor3(limit);
    let mut check = json!({
        "id": id,
        "label": label,
        "ego_field": ego_field,
        "ego_value": ego_value,
        "unit": unit,
        "fc_limit": round4(limit),
        "fc_effective": round4(limit),
        "fc_param": fc_param,
        "binding": fc_param,
        "binding_param": fc_param,
        "exceeded": exceeded,
        "over_by": round4(over_by),
        "over_pct": round2(over_pct),
        "margin": round4(margin),
        "margin_pct": round2(margin_pct),
        "severity": if exceeded { "warn" } else { "ok" },
    });
    if exceeded {
        let rec = i18n::tr!(
            "be.agent.compat.rec_scalar_exceeded",
            "ego_field" => ego_field,
            "unit" => unit,
            "fc_param" => fc_param,
            "eg" => fmt_num(ego_value),
            "lim" => fmt_num(limit),
            "ob" => fmt_num(round4(over_by)),
            "op" => fmt_num(round2(over_pct)),
            "lower" => fmt_num(lower),
        );
        let mut raise = Map::new();
        raise.insert(fc_param.to_string(), json!(ego_value));
        check["recommendation"] = json!(rec);
        check["suggested"] = json!({
            "lower_ego_to": lower,
            "raise_fc_to": ego_value,
            "raise_fc_params": Value::Object(raise),
            "note": i18n::tr!("be.agent.compat.suggested_note_scalar"),
        });
        (check, Some(rec))
    } else {
        let rec = i18n::tr!(
            "be.agent.compat.rec_scalar_ok",
            "ego_field" => ego_field,
            "unit" => unit,
            "fc_param" => fc_param,
            "eg" => fmt_num(ego_value),
            "lim" => fmt_num(limit),
            "mg" => fmt_num(round4(margin)),
            "mp" => fmt_num(round2(margin_pct)),
        );
        check["recommendation"] = json!(rec);
        check["suggested"] = Value::Null;
        (check, None)
    }
}

fn notes() -> Value {
    json!([
        i18n::tr!("be.agent.compat.note_formula"),
        i18n::tr!("be.agent.compat.note_limits_semantics"),
        i18n::tr!("be.agent.compat.note_readonly"),
        i18n::tr!("be.agent.compat.note_input_priority"),
        i18n::tr!("be.agent.compat.note_rounding"),
    ])
}

// ---------------------------------------------------------------- 输入解析

struct ParsedInput {
    ego: EgoLimits,
    sources: BTreeMap<String, String>,
    warnings: Vec<String>,
    yaml_used: bool,
    path_used: Option<String>,
}

fn value_kind(v: &Value) -> String {
    match v {
        Value::Null => " null".to_string(),
        Value::Bool(_) => i18n::tr!("be.agent.compat.kind_bool"),
        Value::Number(_) => i18n::tr!("be.agent.compat.kind_number"),
        Value::String(_) => i18n::tr!("be.agent.compat.kind_string"),
        Value::Array(_) => i18n::tr!("be.agent.compat.kind_array"),
        Value::Object(_) => i18n::tr!("be.agent.compat.kind_object"),
    }
}

fn validate_positive(path: &str, v: f64) -> Result<f64, String> {
    if !v.is_finite() {
        return Err(i18n::tr!(
            "be.agent.compat.validate_finite_positive",
            "path" => path,
            "v" => v
        ));
    }
    if v <= 0.0 {
        return Err(i18n::tr!(
            "be.agent.compat.validate_positive",
            "path" => path,
            "v" => v
        ));
    }
    Ok(v)
}

fn parse_numeric_field(path: &str, v: &Value) -> Result<Option<f64>, String> {
    if v.is_null() {
        return Ok(None);
    }
    let Some(n) = v.as_f64() else {
        return Err(i18n::tr!(
            "be.agent.compat.parse_numeric_not_number",
            "path" => path,
            "kind" => value_kind(v)
        ));
    };
    validate_positive(path, n).map(Some)
}

fn strip_inline_comment(s: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut prev_ws = true;
    for (i, c) in s.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => {
                if c == '"' || c == '\'' {
                    quote = Some(c);
                } else if c == '#' && prev_ws {
                    return s[..i].trim_end();
                }
            }
        }
        prev_ws = c.is_whitespace();
    }
    s
}

fn unquote_yaml(v: &str) -> Result<&str, String> {
    if let Some(q) = v.chars().next()
        && (q == '"' || q == '\'')
    {
        if v.len() >= 2 && v.ends_with(q) {
            return Ok(&v[1..v.len() - 1]);
        }
        return Err(i18n::tr!("be.agent.compat.yaml_unclosed_quote", "v" => v));
    }
    Ok(v)
}

/// 解析平铺 YAML：只认 `key: value` 单行；返回 `(未识别的键, 识别到的键数)`。
fn parse_yaml_into(
    text: &str,
    ego: &mut EgoLimits,
    sources: &mut BTreeMap<String, String>,
    origin: &str,
) -> Result<(Vec<String>, usize), String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut unknown: Vec<String> = Vec::new();
    let mut recognized = 0usize;
    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line == "---" || line == "..." {
            continue;
        }
        if line.starts_with('-') {
            return Err(i18n::tr!(
                "be.agent.compat.yaml_line_list",
                "line_no" => line_no,
                "line" => line
            ));
        }
        if line.starts_with('{') || line.starts_with('[') {
            return Err(i18n::tr!(
                "be.agent.compat.yaml_line_flow",
                "line_no" => line_no
            ));
        }
        let Some((raw_key, raw_val)) = line.split_once(':') else {
            return Err(i18n::tr!(
                "be.agent.compat.yaml_line_no_colon",
                "line_no" => line_no,
                "line" => line
            ));
        };
        let key = raw_key
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .to_ascii_lowercase();
        if key.is_empty() {
            return Err(i18n::tr!(
                "be.agent.compat.yaml_line_no_key",
                "line_no" => line_no,
                "line" => line
            ));
        }
        let val_no_comment = strip_inline_comment(raw_val).trim();
        if val_no_comment.is_empty() {
            return Err(i18n::tr!(
                "be.agent.compat.yaml_line_no_value",
                "line_no" => line_no,
                "key" => key
            ));
        }
        if !INPUT_KEYS.contains(&key.as_str()) {
            if !unknown.contains(&key) {
                unknown.push(key);
            }
            continue;
        }
        let val_str = unquote_yaml(val_no_comment).map_err(|e| {
            i18n::tr!(
                "be.agent.compat.yaml_line_key_error",
                "line_no" => line_no,
                "key" => key,
                "e" => e
            )
        })?;
        let n: f64 = val_str.parse().map_err(|_| {
            i18n::tr!(
                "be.agent.compat.yaml_line_not_number",
                "line_no" => line_no,
                "key" => key,
                "val_str" => val_str
            )
        })?;
        let n = validate_positive(
            &i18n::tr!(
                "be.agent.compat.yaml_line_key_path",
                "line_no" => line_no,
                "key" => key
            ),
            n,
        )?;
        ego.set(&key, n);
        sources.insert(key, origin.to_string());
        recognized += 1;
    }
    Ok((unknown, recognized))
}

fn parse_input(args: &Value) -> Result<ParsedInput, String> {
    let Some(obj) = args.as_object() else {
        return Err(i18n::tr!(
            "be.agent.compat.args_not_object",
            "kind" => value_kind(args)
        ));
    };
    let mut warnings: Vec<String> = Vec::new();
    let mut yaml_unknown: Vec<String> = Vec::new();

    // 1) YAML：path 文件先解析，yaml 文本后解析并覆盖；显式字段在下面再覆盖。
    let mut yaml_ego = EgoLimits::default();
    let mut yaml_sources: BTreeMap<String, String> = BTreeMap::new();
    let mut path_used: Option<String> = None;
    let mut yaml_used = false;
    if let Some(pv) = obj.get("path")
        && !pv.is_null()
    {
        {
            let Some(ps) = pv.as_str() else {
                return Err(i18n::tr!(
                    "be.agent.compat.args_path_not_string",
                    "kind" => value_kind(pv)
                ));
            };
            if ps.trim().is_empty() {
                return Err(i18n::tr!("be.agent.compat.args_path_empty"));
            }
            let text = std::fs::read_to_string(ps).map_err(|e| {
                i18n::tr!(
                    "be.agent.compat.yaml_file_read_failed",
                    "ps" => ps,
                    "e" => e
                )
            })?;
            let (unknown, recognized) =
                parse_yaml_into(&text, &mut yaml_ego, &mut yaml_sources, "path")?;
            yaml_unknown.extend(unknown);
            if recognized > 0 {
                yaml_used = true;
            }
            path_used = Some(ps.to_string());
        }
    }
    if let Some(yv) = obj.get("yaml")
        && !yv.is_null()
    {
        {
            let Some(ys) = yv.as_str() else {
                return Err(i18n::tr!(
                    "be.agent.compat.args_yaml_not_string",
                    "kind" => value_kind(yv)
                ));
            };
            let (unknown, recognized) =
                parse_yaml_into(ys, &mut yaml_ego, &mut yaml_sources, "yaml")?;
            yaml_unknown.extend(unknown);
            if recognized > 0 {
                yaml_used = true;
            }
        }
    }

    // 2) ego 对象
    let mut ego_obj = EgoLimits::default();
    if let Some(ev) = obj.get("ego")
        && !ev.is_null()
    {
        {
            let Some(eo) = ev.as_object() else {
                return Err(i18n::tr!(
                    "be.agent.compat.args_ego_not_object",
                    "kind" => value_kind(ev)
                ));
            };
            for k in eo.keys() {
                if !INPUT_KEYS.contains(&k.as_str()) {
                    warnings.push(i18n::tr!(
                        "be.agent.compat.warn_ego_unknown_field",
                        "k" => k,
                        "keys" => INPUT_KEYS.join(&i18n::tr!("be.agent.compat.list_sep"))
                    ));
                }
            }
            for key in INPUT_KEYS {
                if let Some(v) = eo.get(key)
                    && let Some(n) = parse_numeric_field(&format!("ego.{key}"), v)?
                {
                    ego_obj.set(key, n);
                }
            }
        }
    }

    // 3) 顶层显式数字
    for k in obj.keys() {
        if !INPUT_KEYS.contains(&k.as_str()) && !matches!(k.as_str(), "ego" | "yaml" | "path") {
            warnings.push(i18n::tr!(
                "be.agent.compat.warn_unknown_arg",
                "k" => k,
                "keys" => INPUT_KEYS.join(&i18n::tr!("be.agent.compat.list_sep"))
            ));
        }
    }
    let mut top_ego = EgoLimits::default();
    for key in INPUT_KEYS {
        if let Some(v) = obj.get(key)
            && let Some(n) = parse_numeric_field(key, v)?
        {
            top_ego.set(key, n);
        }
    }

    // 4) 合并优先级：顶层数字 > ego 对象 > yaml 文本 > path 文件。显式 null 不覆盖低优先级来源。
    let mut ego = EgoLimits::default();
    let mut sources: BTreeMap<String, String> = BTreeMap::new();
    for key in INPUT_KEYS {
        if let Some(v) = yaml_ego.get(key) {
            ego.set(key, v);
            sources.insert(
                key.to_string(),
                yaml_sources
                    .get(key)
                    .cloned()
                    .unwrap_or_else(|| "yaml".to_string()),
            );
        }
        if let Some(v) = ego_obj.get(key) {
            ego.set(key, v);
            sources.insert(key.to_string(), "ego".to_string());
        }
        if let Some(v) = top_ego.get(key) {
            ego.set(key, v);
            sources.insert(key.to_string(), "args".to_string());
        }
    }

    if ego.max_vel.is_none() && ego.max_acc.is_none() {
        let got = ego.non_null_fields();
        let got_txt = if got.is_empty() {
            i18n::tr!("be.agent.compat.got_none")
        } else {
            i18n::tr!(
                "be.agent.compat.got_vertical_only",
                "fields" => got.join(&i18n::tr!("be.agent.compat.list_sep"))
            )
        };
        let unknown_txt = if yaml_unknown.is_empty() {
            String::new()
        } else {
            i18n::tr!(
                "be.agent.compat.unknown_yaml_keys_txt",
                "keys" => yaml_unknown.join(&i18n::tr!("be.agent.compat.list_sep"))
            )
        };
        return Err(i18n::tr!(
            "be.agent.compat.missing_ego_limits",
            "got_txt" => got_txt,
            "unknown_txt" => unknown_txt
        ));
    }

    Ok(ParsedInput {
        ego,
        sources,
        warnings,
        yaml_used,
        path_used,
    })
}

// ---------------------------------------------------------------- 参数状态 / 非 PX4

fn state_num(v: Option<&Value>) -> String {
    match v {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Null) | None => "?".to_string(),
        Some(other) => other.to_string(),
    }
}

fn state_warnings(state: Option<&Value>) -> Vec<String> {
    match state {
        None => vec![i18n::tr!("be.agent.compat.warn_state_unknown")],
        Some(s) => {
            let source = s.get("source").and_then(Value::as_str);
            match source {
                Some("live") => {
                    if s.get("complete").and_then(Value::as_bool) == Some(false) {
                        vec![i18n::tr!("be.agent.compat.warn_state_live_incomplete")]
                    } else {
                        Vec::new()
                    }
                }
                Some(src) => {
                    let stage = s.get("stage").and_then(Value::as_str).unwrap_or("unknown");
                    let received = state_num(s.get("received"));
                    let total = state_num(s.get("total"));
                    let last_updated = match s.get("last_updated") {
                        Some(Value::Null) | None => "null".to_string(),
                        Some(v) => v.to_string(),
                    };
                    vec![i18n::tr!(
                        "be.agent.compat.warn_state_not_live",
                        "src" => src,
                        "stage" => stage,
                        "received" => received,
                        "total" => total,
                        "last_updated" => last_updated
                    )]
                }
                None => vec![i18n::tr!("be.agent.compat.warn_state_no_source")],
            }
        }
    }
}

fn unsupported_report(
    input: &ParsedInput,
    fw_name: &str,
    params: &[(String, f64)],
    fc: &FcLimits,
    state: Option<&Value>,
) -> Value {
    let mut warnings: Vec<String> = input.warnings.clone();
    warnings.push(i18n::tr!(
        "be.agent.compat.warn_unsupported_fw",
        "fw_name" => fw_name
    ));
    if params.is_empty() {
        warnings.push(i18n::tr!("be.agent.compat.warn_unsupported_empty_params"));
    }
    warnings.extend(state_warnings(state));
    let unassessed: Vec<&'static str> = input.ego.non_null_fields();
    let hint = if params.is_empty() {
        i18n::tr!("be.agent.compat.hint_unsupported_empty")
    } else {
        i18n::tr!("be.agent.compat.hint_unsupported_other")
    };
    json!({
        "ok": false,
        "verdict": "unsupported_firmware",
        "message": i18n::tr!(
            "be.agent.compat.message_unsupported_fw",
            "fw_name" => fw_name
        ),
        "ego": input.ego.to_json(),
        "ego_sources": &input.sources,
        "fc": {
            "firmware": fw_name,
            "g": G,
            "tilt_deg": null,
            "tilt_accel_mps2": null,
            "params": fc.params_json(),
            "params_count": params.len(),
            "param_state": state.cloned().unwrap_or(Value::Null),
        },
        "checks": [],
        "recommendations": [],
        "warnings": warnings,
        "missing_params": [],
        "unassessed": unassessed,
        "notes": notes(),
        "hint": hint,
        "input": { "yaml_used": input.yaml_used, "path": input.path_used },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use tuning::Firmware;

    struct MockBackend {
        fw: Firmware,
        params: Vec<(String, f64)>,
        snapshot: Value,
    }

    impl MockBackend {
        fn px4(params: &[(&str, f64)]) -> Self {
            Self {
                fw: Firmware::Px4,
                params: params.iter().map(|(n, v)| (n.to_string(), *v)).collect(),
                snapshot: json!({"link": {"phase": "connected"}}),
            }
        }

        fn ardupilot(params: &[(&str, f64)]) -> Self {
            Self {
                fw: Firmware::ArduPilot,
                params: params.iter().map(|(n, v)| (n.to_string(), *v)).collect(),
                snapshot: json!({"link": {"phase": "connected"}}),
            }
        }
    }

    impl Backend for MockBackend {
        fn snapshot(&self) -> Value {
            self.snapshot.clone()
        }
        fn params(&self) -> Vec<(String, f64)> {
            self.params.clone()
        }
        fn firmware(&self) -> Firmware {
            self.fw
        }
        fn link_status(&self) -> Value {
            json!({"phase": "connected"})
        }
        fn submit_command(&self, _c: u16, _p: [f32; 7]) -> Result<u64, String> {
            Err("mock does not support commands".into())
        }
        fn armed(&self) -> bool {
            false
        }
        fn log_dir(&self) -> std::path::PathBuf {
            std::env::temp_dir()
        }
    }

    /// 与用户实测一致的失配场景：EGO 0.5/1.5，飞控 0.4/1.0/15°。
    fn fc_mismatch() -> MockBackend {
        MockBackend::px4(&[
            ("MPC_XY_VEL_MAX", 0.4),
            ("MPC_ACC_HOR", 1.0),
            ("MPC_TILTMAX_AIR", 15.0),
            ("MC_ROLL_P", 6.0),
        ])
    }

    fn parse(result: crate::ToolResult) -> Value {
        assert!(
            !result.is_error,
            "expected success, got an error: {}",
            result.text
        );
        serde_json::from_str(&result.text).expect("tool success output should be JSON")
    }

    fn call(backend: &MockBackend, args: Value) -> Value {
        parse(run(backend, &args))
    }

    fn check<'a>(report: &'a Value, id: &str) -> &'a Value {
        report["checks"]
            .as_array()
            .expect("checks should be an array")
            .iter()
            .find(|c| c["id"] == id)
            .unwrap_or_else(|| panic!("cannot find check {id}: {report}"))
    }

    fn approx(actual: &Value, expected: f64, tol: f64) {
        let v = actual
            .as_f64()
            .unwrap_or_else(|| panic!("expected a number, got {actual}"));
        assert!(
            (v - expected).abs() <= tol,
            "expected {expected} ± {tol}, got {v} (raw value {actual})"
        );
    }

    fn warnings_text(report: &Value) -> String {
        report["warnings"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }

    // ------------------------------------------------------------ 超限 / 余量

    #[test]
    fn max_vel_and_max_acc_exceeded_against_fc() {
        let b = fc_mismatch();
        let r = call(&b, json!({"max_vel": 0.5, "max_acc": 1.5}));
        assert_eq!(r["ok"], false);
        assert_eq!(r["verdict"], "exceeded");
        assert_eq!(r["missing_params"], json!([]));
        assert_eq!(r["checks"].as_array().unwrap().len(), 2);

        let v = check(&r, "max_vel");
        assert_eq!(v["exceeded"], true);
        assert_eq!(v["binding"], "MPC_XY_VEL_MAX");
        assert_eq!(v["binding_param"], "MPC_XY_VEL_MAX");
        approx(&v["ego_value"], 0.5, 0.0);
        approx(&v["fc_limit"], 0.4, 1e-9);
        approx(&v["fc_effective"], 0.4, 1e-9);
        approx(&v["over_by"], 0.1, 1e-9);
        approx(&v["over_pct"], 25.0, 1e-9);
        approx(&v["margin"], -0.1, 1e-9);
        approx(&v["margin_pct"], -25.0, 1e-9);
        assert_eq!(v["severity"], "warn");
        approx(&v["suggested"]["lower_ego_to"], 0.4, 1e-9);
        approx(&v["suggested"]["raise_fc_to"], 0.5, 1e-9);
        approx(
            &v["suggested"]["raise_fc_params"]["MPC_XY_VEL_MAX"],
            0.5,
            1e-9,
        );
        let rec = v["recommendation"].as_str().unwrap();
        assert!(
            rec.contains("MPC_XY_VEL_MAX")
                && rec.contains("lower_ego_to")
                && rec.contains("raise_fc_to")
        );

        let a = check(&r, "max_acc");
        assert_eq!(a["exceeded"], true);
        assert_eq!(a["binding"], "MPC_ACC_HOR");
        assert_eq!(a["binding_param"], "MPC_ACC_HOR");
        approx(&a["fc_limit"], 1.0, 1e-9);
        approx(&a["fc_effective"], 1.0, 1e-9);
        approx(&a["fc_acc_hor"], 1.0, 1e-9);
        approx(&a["fc_tilt_accel_mps2"], 2.6277, 1e-4);
        approx(&a["over_by"], 0.5, 1e-9);
        approx(&a["over_pct"], 50.0, 1e-9);
        approx(&a["margin"], -0.5, 1e-9);
        approx(&a["margin_pct"], -50.0, 1e-9);
        approx(&a["suggested"]["lower_ego_to"], 1.0, 1e-9);
        approx(&a["suggested"]["raise_fc_to"], 1.5, 1e-9);
        approx(&a["suggested"]["raise_fc_params"]["MPC_ACC_HOR"], 1.5, 1e-9);
        assert!(
            a["suggested"]["raise_fc_params"]
                .get("MPC_TILTMAX_AIR")
                .is_none(),
            "15° is enough for 1.5 m/s²; should not suggest changing MPC_TILTMAX_AIR: {a}"
        );
        approx(&a["suggested"]["mpc_acc_hor_min"], 1.5, 1e-9);
        // required_tilt_deg = atan(1.5 / 9.80665) = 8.6964°，向上取整到 0.01 → 8.70
        approx(&a["required_tilt_deg"], 8.70, 0.011);
        assert!(
            a["binding_reason"]
                .as_str()
                .unwrap()
                .contains("MPC_ACC_HOR")
        );

        assert_eq!(r["recommendations"].as_array().unwrap().len(), 2);
        assert_eq!(r["fc"]["firmware"], "PX4");
        approx(&r["fc"]["g"], G, 0.0);
        let fcp = &r["fc"]["params"];
        approx(&fcp["MPC_XY_VEL_MAX"], 0.4, 1e-9);
        approx(&fcp["MPC_ACC_HOR"], 1.0, 1e-9);
        approx(&fcp["MPC_TILTMAX_AIR"], 15.0, 1e-9);
        assert!(fcp["MPC_Z_VEL_MAX_UP"].is_null());
        assert!(fcp["MPC_ACC_UP_MAX"].is_null());
        assert!(!r["notes"].as_array().unwrap().is_empty());
    }

    #[test]
    fn tilt_is_binding_when_mpc_acc_hor_is_higher() {
        let b = MockBackend::px4(&[
            ("MPC_XY_VEL_MAX", 0.5),
            ("MPC_ACC_HOR", 3.5),
            ("MPC_TILTMAX_AIR", 15.0),
        ]);
        let r = i18n::with_locale(i18n::Locale::En, || call(&b, json!({"max_acc": 3.0})));
        assert_eq!(r["ok"], false);
        assert_eq!(r["verdict"], "exceeded");
        assert_eq!(r["checks"].as_array().unwrap().len(), 1);
        let a = check(&r, "max_acc");
        assert_eq!(a["exceeded"], true);
        assert_eq!(a["binding"], "MPC_TILTMAX_AIR");
        assert_eq!(a["binding_param"], "MPC_TILTMAX_AIR");
        approx(&a["fc_effective"], 2.6277, 1e-4);
        approx(&a["fc_limit"], 2.6277, 1e-4);
        approx(&a["fc_acc_hor"], 3.5, 1e-9);
        approx(&a["fc_tilt_accel_mps2"], 2.6277, 1e-4);
        approx(&a["over_by"], 0.3723, 1e-4);
        approx(&a["over_pct"], 14.17, 0.01);
        // atan(3.0 / 9.80665) = 17.00965° → 向上取整 0.01° 得 17.01°（规格里 ≈17.02° 是 g≈9.8 的约数）。
        approx(&a["required_tilt_deg"], 17.01, 0.011);
        approx(&a["suggested"]["required_tilt_deg"], 17.01, 0.011);
        approx(&a["suggested"]["lower_ego_to"], 2.627, 1e-9);
        approx(&a["suggested"]["raise_fc_to"], 3.0, 1e-9);
        approx(&a["suggested"]["mpc_acc_hor_min"], 3.0, 1e-9);
        let raise = &a["suggested"]["raise_fc_params"];
        approx(&raise["MPC_TILTMAX_AIR"], 17.01, 0.011);
        assert!(
            raise.get("MPC_ACC_HOR").is_none(),
            "MPC_ACC_HOR=3.5 is enough for 3.0; should not suggest changing it: {raise}"
        );
        let rec = a["recommendation"].as_str().unwrap();
        assert!(rec.contains("MPC_TILTMAX_AIR") && rec.contains("17.01"));
        assert!(rec.contains("required_tilt_deg") && rec.contains("MPC_ACC_HOR"));
        let reason = a["binding_reason"].as_str().unwrap();
        assert!(reason.contains("Tilt limit") && reason.contains("MPC_ACC_HOR"));
        // 物理校验：15° 只有 2.6277 m/s²；17.01° 已 ≥ 3.0 m/s²。
        assert!(G * 15.0f64.to_radians().tan() < 3.0);
        assert!(G * 17.01f64.to_radians().tan() >= 3.0);
        approx(&r["fc"]["tilt_accel_mps2"], 2.6277, 1e-4);
        approx(&r["fc"]["tilt_deg"], 15.0, 1e-9);
    }

    #[test]
    fn within_limits_reports_positive_margin() {
        let b = fc_mismatch();
        let r = i18n::with_locale(i18n::Locale::En, || {
            call(&b, json!({"max_vel": 0.3, "max_acc": 0.8}))
        });
        assert_eq!(r["ok"], true);
        assert_eq!(r["verdict"], "ok");
        assert_eq!(r["missing_params"], json!([]));
        let v = check(&r, "max_vel");
        assert_eq!(v["exceeded"], false);
        approx(&v["over_by"], 0.0, 0.0);
        approx(&v["over_pct"], 0.0, 0.0);
        approx(&v["margin"], 0.1, 1e-9);
        approx(&v["margin_pct"], 25.0, 1e-9);
        assert!(v["suggested"].is_null());
        assert_eq!(v["severity"], "ok");
        assert!(v["recommendation"].as_str().unwrap().contains("margin"));
        let a = check(&r, "max_acc");
        assert_eq!(a["exceeded"], false);
        approx(&a["fc_effective"], 1.0, 1e-9);
        approx(&a["margin"], 0.2, 1e-9);
        approx(&a["margin_pct"], 20.0, 1e-9);
        assert!(a["suggested"].is_null());
        assert_eq!(a["severity"], "ok");
        assert!(
            r["recommendations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|x| { x.as_str().unwrap().contains("no change needed") })
        );
    }

    #[test]
    fn equal_to_limit_is_not_exceeded_even_with_f32_noise() {
        let b = fc_mismatch();
        let r = call(&b, json!({"max_vel": 0.4, "max_acc": 1.0}));
        assert_eq!(r["verdict"], "ok");
        approx(&check(&r, "max_vel")["margin"], 0.0, 1e-9);
        approx(&check(&r, "max_acc")["margin"], 0.0, 1e-9);
        // 真机参数经 f32→f64：0.7f32 = 0.699999988，EGO 写 0.7 不能被误判为超限。
        let b2 = MockBackend::px4(&[
            ("MPC_XY_VEL_MAX", 0.7f32 as f64),
            ("MPC_ACC_HOR", 0.3f32 as f64),
            ("MPC_TILTMAX_AIR", 15.0),
        ]);
        let r2 = call(&b2, json!({"max_vel": 0.7, "max_acc": 0.3}));
        assert_eq!(
            r2["verdict"], "ok",
            "f32 representation error should not cause an exceedance: {r2}"
        );
        assert_eq!(check(&r2, "max_vel")["exceeded"], false);
        assert_eq!(check(&r2, "max_acc")["exceeded"], false);
        approx(&r2["fc"]["params"]["MPC_XY_VEL_MAX"], 0.7, 1e-9);
    }

    // ------------------------------------------------------------ 垂直方向 / 可选限值

    #[test]
    fn max_vel_z_checks_up_and_dn_separately() {
        let b = MockBackend::px4(&[
            ("MPC_XY_VEL_MAX", 0.4),
            ("MPC_ACC_HOR", 1.0),
            ("MPC_TILTMAX_AIR", 15.0),
            ("MPC_Z_VEL_MAX_UP", 1.0),
            ("MPC_Z_VEL_MAX_DN", 0.3),
        ]);
        let r = call(&b, json!({"max_vel": 0.3, "max_vel_z": 0.5}));
        assert_eq!(r["verdict"], "exceeded");
        assert_eq!(r["missing_params"], json!([]));
        assert_eq!(r["checks"].as_array().unwrap().len(), 3);
        let up = check(&r, "max_vel_up");
        assert_eq!(up["exceeded"], false);
        assert_eq!(up["ego_field"], "max_vel_z");
        assert_eq!(up["binding_param"], "MPC_Z_VEL_MAX_UP");
        approx(&up["ego_value"], 0.5, 1e-9);
        approx(&up["margin"], 0.5, 1e-9);
        approx(&up["margin_pct"], 50.0, 1e-9);
        let dn = check(&r, "max_vel_dn");
        assert_eq!(dn["exceeded"], true);
        assert_eq!(dn["ego_field"], "max_vel_z");
        assert_eq!(dn["binding"], "MPC_Z_VEL_MAX_DN");
        approx(&dn["over_by"], 0.2, 1e-9);
        approx(&dn["over_pct"], 66.67, 0.005);
        approx(&dn["suggested"]["lower_ego_to"], 0.3, 1e-9);
        approx(
            &dn["suggested"]["raise_fc_params"]["MPC_Z_VEL_MAX_DN"],
            0.5,
            1e-9,
        );
        assert!(
            r["recommendations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|x| { x.as_str().unwrap().contains("MPC_Z_VEL_MAX_DN") })
        );
        assert_eq!(check(&r, "max_vel")["exceeded"], false);
    }

    #[test]
    fn max_vel_up_dn_take_precedence_over_max_vel_z() {
        let b = MockBackend::px4(&[
            ("MPC_XY_VEL_MAX", 0.4),
            ("MPC_ACC_HOR", 1.0),
            ("MPC_TILTMAX_AIR", 15.0),
            ("MPC_Z_VEL_MAX_UP", 1.0),
            ("MPC_Z_VEL_MAX_DN", 0.3),
        ]);
        let r = call(
            &b,
            json!({"max_vel": 0.3, "max_vel_z": 0.9, "max_vel_up": 0.8, "max_vel_dn": 0.2}),
        );
        assert_eq!(r["verdict"], "ok");
        let up = check(&r, "max_vel_up");
        assert_eq!(up["ego_field"], "max_vel_up");
        approx(&up["ego_value"], 0.8, 1e-9);
        assert_eq!(up["exceeded"], false); // 若误用 max_vel_z=0.9 就会判超限
        let dn = check(&r, "max_vel_dn");
        assert_eq!(dn["ego_field"], "max_vel_dn");
        approx(&dn["ego_value"], 0.2, 1e-9);
        assert_eq!(dn["exceeded"], false);
        approx(&r["ego"]["max_vel_z"], 0.9, 1e-9);
        approx(&r["ego"]["max_vel_up"], 0.8, 1e-9);
        approx(&r["ego"]["max_vel_dn"], 0.2, 1e-9);
    }

    #[test]
    fn missing_vertical_param_is_insufficient_data() {
        let b = MockBackend::px4(&[
            ("MPC_XY_VEL_MAX", 0.4),
            ("MPC_ACC_HOR", 1.0),
            ("MPC_TILTMAX_AIR", 15.0),
            ("MPC_Z_VEL_MAX_UP", 1.0),
        ]);
        let r = call(&b, json!({"max_vel": 0.5, "max_vel_z": 0.5}));
        assert_eq!(r["ok"], false);
        assert_eq!(r["verdict"], "insufficient_data");
        assert_eq!(r["missing_params"], json!(["MPC_Z_VEL_MAX_DN"]));
        // 已有数据的检查仍照常给出：max_vel 超限、max_vel_up 未超。
        assert_eq!(check(&r, "max_vel")["exceeded"], true);
        assert_eq!(check(&r, "max_vel_up")["exceeded"], false);
        let hint = r["hint"].as_str().unwrap();
        assert!(hint.contains("MPC_Z_VEL_MAX_DN") && hint.contains("param.sync"));
        assert!(
            r["recommendations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|x| { x.as_str().unwrap().contains("MPC_XY_VEL_MAX") })
        );
    }

    #[test]
    fn missing_acc_params_is_insufficient_data_with_hint() {
        let b = MockBackend::px4(&[("MPC_XY_VEL_MAX", 0.4)]);
        let r = call(&b, json!({"max_vel": 0.5, "max_acc": 1.5}));
        assert_eq!(r["ok"], false);
        assert_eq!(r["verdict"], "insufficient_data");
        assert_eq!(
            r["missing_params"],
            json!(["MPC_ACC_HOR", "MPC_TILTMAX_AIR"])
        );
        assert_eq!(
            r["checks"].as_array().unwrap().len(),
            1,
            "a max_acc with missing parameters should not fabricate a check"
        );
        assert_eq!(check(&r, "max_vel")["exceeded"], true);
        let hint = r["hint"].as_str().unwrap();
        assert!(hint.contains("MPC_ACC_HOR") && hint.contains("MPC_TILTMAX_AIR"));
        assert!(hint.contains("param.sync"));
        assert_eq!(check(&r, "max_vel")["suggested"]["lower_ego_to"], 0.4);
    }

    #[test]
    fn acc_check_uses_whichever_param_is_present() {
        // 只有 MPC_ACC_HOR：binding=MPC_ACC_HOR，提示未计算倾角；不判 insufficient。
        let b = MockBackend::px4(&[("MPC_XY_VEL_MAX", 0.4), ("MPC_ACC_HOR", 1.0)]);
        let r = i18n::with_locale(i18n::Locale::En, || call(&b, json!({"max_acc": 1.5})));
        assert_eq!(r["verdict"], "exceeded");
        let a = check(&r, "max_acc");
        assert_eq!(a["binding"], "MPC_ACC_HOR");
        assert!(a["fc_tilt_accel_mps2"].is_null());
        assert!(a["required_tilt_deg"].is_null());
        approx(&a["fc_effective"], 1.0, 1e-9);
        approx(&a["over_pct"], 50.0, 1e-9);
        let w = warnings_text(&r);
        assert!(
            w.contains("MPC_TILTMAX_AIR") && w.contains("tilt limit was not computed"),
            "warnings={w}"
        );
        assert!(r["missing_params"].as_array().unwrap().is_empty());
        // 只有 MPC_TILTMAX_AIR：binding=MPC_TILTMAX_AIR，提示缺 MPC_ACC_HOR。
        let b2 = MockBackend::px4(&[("MPC_XY_VEL_MAX", 0.4), ("MPC_TILTMAX_AIR", 15.0)]);
        let r2 = i18n::with_locale(i18n::Locale::En, || call(&b2, json!({"max_acc": 3.0})));
        assert_eq!(r2["verdict"], "exceeded");
        let a2 = check(&r2, "max_acc");
        assert_eq!(a2["binding"], "MPC_TILTMAX_AIR");
        assert!(a2["fc_acc_hor"].is_null());
        approx(&a2["fc_effective"], 2.6277, 1e-4);
        approx(&a2["required_tilt_deg"], 17.01, 0.011);
        approx(
            &a2["suggested"]["raise_fc_params"]["MPC_TILTMAX_AIR"],
            17.01,
            0.011,
        );
        assert!(
            a2["suggested"]["raise_fc_params"]
                .get("MPC_ACC_HOR")
                .is_none()
        );
        let w2 = warnings_text(&r2);
        assert!(
            w2.contains("MPC_ACC_HOR") && w2.contains("Missing"),
            "warnings={w2}"
        );
        assert!(
            r2["missing_params"].as_array().unwrap().is_empty(),
            "missing one does not count as insufficient_data"
        );
    }

    #[test]
    fn max_acc_z_uses_up_and_down_limits() {
        let b = MockBackend::px4(&[
            ("MPC_XY_VEL_MAX", 0.4),
            ("MPC_ACC_HOR", 1.0),
            ("MPC_TILTMAX_AIR", 15.0),
            ("MPC_ACC_UP_MAX", 2.0),
            ("MPC_ACC_DOWN_MAX", 3.0),
        ]);
        let r = call(&b, json!({"max_vel": 0.3, "max_acc_z": 2.5}));
        assert_eq!(r["verdict"], "exceeded");
        assert_eq!(r["missing_params"], json!([]));
        let up = check(&r, "max_acc_z_up");
        assert_eq!(up["exceeded"], true);
        assert_eq!(up["binding"], "MPC_ACC_UP_MAX");
        approx(&up["over_by"], 0.5, 1e-9);
        approx(&up["over_pct"], 25.0, 1e-9);
        approx(
            &up["suggested"]["raise_fc_params"]["MPC_ACC_UP_MAX"],
            2.5,
            1e-9,
        );
        let dn = check(&r, "max_acc_z_dn");
        assert_eq!(dn["exceeded"], false);
        assert_eq!(dn["binding"], "MPC_ACC_DOWN_MAX");
        approx(&dn["margin"], 0.5, 1e-9);
        assert_eq!(r["unassessed"], json!([]));
    }

    #[test]
    fn max_acc_z_without_fc_limits_is_warned_not_missing() {
        let b = fc_mismatch();
        let r = i18n::with_locale(i18n::Locale::En, || {
            call(&b, json!({"max_vel": 0.3, "max_acc_z": 2.5}))
        });
        assert_eq!(r["verdict"], "ok");
        assert_eq!(r["missing_params"], json!([]));
        assert_eq!(r["unassessed"], json!(["max_acc_z"]));
        let w = warnings_text(&r);
        assert!(
            w.contains("max_acc_z") && w.contains("not evaluated") && w.contains("MPC_ACC_UP_MAX"),
            "warnings={w}"
        );
        assert_eq!(check(&r, "max_vel")["exceeded"], false);
        // 只有 UP：评估 up，dn 标未评估。
        let b2 = MockBackend::px4(&[
            ("MPC_XY_VEL_MAX", 0.4),
            ("MPC_ACC_HOR", 1.0),
            ("MPC_TILTMAX_AIR", 15.0),
            ("MPC_ACC_UP_MAX", 2.0),
        ]);
        let r2 = i18n::with_locale(i18n::Locale::En, || {
            call(&b2, json!({"max_vel": 0.3, "max_acc_z": 2.5}))
        });
        assert_eq!(r2["verdict"], "exceeded");
        assert_eq!(r2["unassessed"], json!(["max_acc_z_dn"]));
        assert_eq!(check(&r2, "max_acc_z_up")["exceeded"], true);
        assert!(warnings_text(&r2).contains("MPC_ACC_DOWN_MAX"));
    }

    // ------------------------------------------------------------ 输入解析 / 覆盖

    #[test]
    fn yaml_text_is_parsed_as_flat_keys() {
        let b = fc_mismatch();
        let yaml = r#"
# EGO limits example
max_vel: 0.5   # m/s
max_acc: "1.5" # quotes also work
some_other_key: hello
---
"#;
        let r = call(&b, json!({ "yaml": yaml }));
        approx(&r["ego"]["max_vel"], 0.5, 0.0);
        approx(&r["ego"]["max_acc"], 1.5, 0.0);
        assert!(r["ego"]["max_vel_z"].is_null());
        assert_eq!(r["ego_sources"]["max_vel"], "yaml");
        assert_eq!(r["ego_sources"]["max_acc"], "yaml");
        assert_eq!(r["input"]["yaml_used"], true);
        assert_eq!(r["input"]["path"], Value::Null);
        assert_eq!(r["verdict"], "exceeded");
        approx(&check(&r, "max_vel")["over_pct"], 25.0, 1e-9);
        approx(&check(&r, "max_acc")["over_pct"], 50.0, 1e-9);
    }

    #[test]
    fn path_file_is_parsed_and_yaml_text_overrides_it() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ego.yaml");
        std::fs::write(&p, "max_vel: 0.9\nmax_acc: 4.0\n").unwrap();
        let path_str = p.to_string_lossy().to_string();
        let b = fc_mismatch();
        let r = call(&b, json!({ "path": path_str }));
        approx(&r["ego"]["max_vel"], 0.9, 1e-9);
        approx(&r["ego"]["max_acc"], 4.0, 1e-9);
        assert_eq!(r["ego_sources"]["max_vel"], "path");
        assert_eq!(r["input"]["path"], path_str);
        assert_eq!(r["verdict"], "exceeded");
        approx(&check(&r, "max_vel")["over_pct"], 125.0, 1e-9);
        // yaml 文本覆盖 path；ego 对象再覆盖 yaml。
        let r2 = call(
            &b,
            json!({
                "path": path_str,
                "yaml": "max_vel: 0.3\nmax_acc: 2.0\n",
                "ego": {"max_vel": 0.35}
            }),
        );
        approx(&r2["ego"]["max_vel"], 0.35, 1e-9);
        approx(&r2["ego"]["max_acc"], 2.0, 1e-9);
        assert_eq!(r2["ego_sources"]["max_vel"], "ego");
        assert_eq!(r2["ego_sources"]["max_acc"], "yaml");
        assert_eq!(r2["input"]["path"], path_str);
        approx(&check(&r2, "max_vel")["over_by"], 0.0, 0.0);
        approx(&check(&r2, "max_acc")["over_pct"], 100.0, 1e-9);
    }

    #[test]
    fn explicit_numbers_override_ego_and_yaml() {
        let b = fc_mismatch();
        let r = call(
            &b,
            json!({
                "yaml": "max_vel: 0.9\nmax_acc: 9.0\n",
                "ego": {"max_vel": 0.8, "max_acc": 4.0},
                "max_vel": 0.5,
                "max_acc": 1.5
            }),
        );
        approx(&r["ego"]["max_vel"], 0.5, 0.0);
        approx(&r["ego"]["max_acc"], 1.5, 0.0);
        assert_eq!(r["ego_sources"]["max_vel"], "args");
        assert_eq!(r["ego_sources"]["max_acc"], "args");
        approx(&check(&r, "max_vel")["over_pct"], 25.0, 1e-9);
        approx(&check(&r, "max_acc")["over_pct"], 50.0, 1e-9);
        // ego 优先于 yaml；显式 null 不覆盖低优先级来源。
        let r2 = call(
            &b,
            json!({
                "yaml": "max_vel: 0.9\nmax_acc: 9.0\n",
                "ego": {"max_vel": 0.8},
                "max_acc": null
            }),
        );
        approx(&r2["ego"]["max_vel"], 0.8, 1e-9);
        approx(&r2["ego"]["max_acc"], 9.0, 1e-9);
        assert_eq!(r2["ego_sources"]["max_vel"], "ego");
        assert_eq!(r2["ego_sources"]["max_acc"], "yaml");
        assert_eq!(r2["verdict"], "exceeded");
    }

    #[test]
    fn unknown_input_fields_are_warned_and_ignored() {
        let b = fc_mismatch();
        let r = i18n::with_locale(i18n::Locale::En, || {
            call(
                &b,
                json!({"max_vel": 0.3, "max_velocity": 0.9, "ego": {"max_vel": 0.3, "max_velocity": 0.9}}),
            )
        });
        assert_eq!(r["verdict"], "ok");
        let w = warnings_text(&r);
        assert!(
            w.contains("max_velocity") && w.contains("Ignoring"),
            "warnings={w}"
        );
    }

    // ------------------------------------------------------------ 非法输入

    #[test]
    fn invalid_horizontal_inputs_return_clear_errors() {
        let b = fc_mismatch();
        let cases: Vec<(Value, &[&str])> = vec![
            (
                json!({}),
                &[
                    "at least one of max_vel or max_acc",
                    "no recognized limit fields were read",
                ],
            ),
            (json!({"max_vel": -1.0}), &["max_vel", "> 0"]),
            (json!({"max_acc": 0}), &["max_acc", "> 0"]),
            (
                json!({"max_vel": "0.5"}),
                &["max_vel", "must be a number", "string"],
            ),
            (
                json!({"max_acc": true}),
                &["max_acc", "must be a number", "boolean"],
            ),
            (
                json!({"ego": "max_vel: 0.5"}),
                &["ego", "must be an object"],
            ),
            (
                json!({"ego": {"max_vel": "fast"}}),
                &["ego.max_vel", "must be a number"],
            ),
            (
                json!({"max_vel_z": 0.5}),
                &[
                    "at least one of max_vel or max_acc",
                    "only vertical fields were read",
                    "max_vel_z",
                ],
            ),
        ];
        for (args, needles) in cases {
            let out = i18n::with_locale(i18n::Locale::En, || run(&b, &args));
            assert!(
                out.is_error,
                "arguments {args} should be an error, got: {}",
                out.text
            );
            for n in needles {
                assert!(
                    out.text.contains(n),
                    "error message should contain {n:?}, got: {}",
                    out.text
                );
            }
        }
        // 非对象 args
        let out = i18n::with_locale(i18n::Locale::En, || run(&b, &json!([1, 2])));
        assert!(out.is_error);
        assert!(out.text.contains("must be a JSON object"), "{}", out.text);
    }

    #[test]
    fn invalid_yaml_shapes_are_rejected_with_line_numbers() {
        let b = fc_mismatch();
        let cases: Vec<(&str, &[&str])> = vec![
            (
                "max_vel: 0.5\nmax_acc: abc\n",
                &["line 2", "max_acc", "not a number"],
            ),
            ("max_vel: 0.5\nmax_acc: -1\n", &["line 2", "max_acc", "> 0"]),
            (
                "ego:\n  max_vel: 0.5\n",
                &[
                    "line 1",
                    "has no value",
                    "does not support nested structures",
                ],
            ),
            ("- max_vel: 0.5\n", &["line 1", "list/nested structure"]),
            ("{max_vel: 0.5}\n", &["line 1", "JSON/flow style"]),
            ("max_vel 0.5\n", &["line 1", "missing", "key: value"]),
            (
                "max_vel: 0.5\nmax_acc: 1.5 m/s2\n",
                &["line 2", "max_acc", "not a number"],
            ),
            ("max_vel: \"0.5\n", &["line 1", "Unterminated quote"]),
        ];
        for (yaml, needles) in cases {
            let out = i18n::with_locale(i18n::Locale::En, || run(&b, &json!({"yaml": yaml})));
            assert!(
                out.is_error,
                "YAML {yaml:?} should be an error, got: {}",
                out.text
            );
            for n in needles {
                assert!(
                    out.text.contains(n),
                    "error message should contain {n:?}, got: {}",
                    out.text
                );
            }
        }
        // 只有未识别键：报缺少 max_vel/max_acc，并列出未识别的 YAML 键。
        let out = i18n::with_locale(i18n::Locale::En, || {
            run(&b, &json!({"yaml": "max_velocity: 0.5\n"}))
        });
        assert!(out.is_error);
        assert!(
            out.text.contains("max_velocity") && out.text.contains("unrecognized keys"),
            "{}",
            out.text
        );
    }

    #[test]
    fn wrong_types_missing_path_and_bad_paths_are_errors() {
        let b = fc_mismatch();
        let dir = tempfile::tempdir().unwrap();
        let missing_path = dir
            .path()
            .join("no-such-ego.yaml")
            .to_string_lossy()
            .to_string();
        let cases: Vec<(Value, &[&str])> = vec![
            (
                json!({"max_vel": 0.5, "yaml": 123}),
                &["yaml", "must be a string"],
            ),
            (
                json!({"max_vel": 0.5, "path": 123}),
                &["path", "must be a string"],
            ),
            (
                json!({"max_vel": 0.5, "path": ""}),
                &["path", "empty string"],
            ),
            (
                json!({"max_vel": 0.5, "path": missing_path}),
                &["Failed to read the YAML file", "no-such-ego.yaml"],
            ),
        ];
        for (args, needles) in cases {
            let out = i18n::with_locale(i18n::Locale::En, || run(&b, &args));
            assert!(
                out.is_error,
                "arguments {args} should be an error, got: {}",
                out.text
            );
            for n in needles {
                assert!(
                    out.text.contains(n),
                    "error message should contain {n:?}, got: {}",
                    out.text
                );
            }
        }
    }

    // ------------------------------------------------------------ 参数状态 / 固件

    #[test]
    fn run_uses_backend_param_state_and_reports_unknown_or_stale_honestly() {
        let b = fc_mismatch();
        // run() 直接取 backend.param_state()：默认实现（测试 Mock 未覆盖）把有值快照视为 live。
        let r = call(&b, json!({"max_vel": 0.5}));
        assert_eq!(r["fc"]["param_state"]["source"], "live");
        assert_eq!(r["fc"]["param_state"]["stage"], "done");
        assert_eq!(r["fc"]["param_state"]["received"], 4);
        assert_eq!(r["fc"]["param_state"]["total"], 4);
        let w = warnings_text(&r);
        assert!(
            !w.contains("source=stale") && !w.contains("param_state=null"),
            "warnings={w}"
        );
        // 状态未知（run_with_state 传 None）→ fc.param_state=null + warnings 声明未知。
        let unknown = parse(run_with_state(&b, &json!({"max_vel": 0.5}), None));
        assert!(unknown["fc"]["param_state"].is_null());
        let wu = warnings_text(&unknown);
        assert!(
            wu.contains("param_state=null") && wu.contains("param.sync"),
            "warnings={wu}"
        );
        assert_eq!(unknown["verdict"], "exceeded");
        // stale 状态 → 告警但仍按已有值计算。
        let stale = json!({
            "source": "stale", "stage": "retrying", "received": 0, "total": 0, "last_updated": null, "complete": false
        });
        let r2 = parse(run_with_state(&b, &json!({"max_vel": 0.5}), Some(&stale)));
        assert_eq!(r2["verdict"], "exceeded");
        assert_eq!(r2["fc"]["param_state"]["source"], "stale");
        assert_eq!(r2["fc"]["param_state"]["stage"], "retrying");
        let w2 = warnings_text(&r2);
        assert!(
            w2.contains("source=stale") && w2.contains("param.sync") && w2.contains("received=0/0"),
            "warnings={w2}"
        );
    }

    #[test]
    fn run_with_state_injects_live_state_without_stale_warning() {
        let b = fc_mismatch();
        let live = json!({
            "available": true, "source": "live", "stage": "done",
            "received": 7, "total": 7, "complete": true, "last_updated": 1760000000000u64
        });
        let r = parse(run_with_state(
            &b,
            &json!({"max_vel": 0.5, "max_acc": 1.5}),
            Some(&live),
        ));
        assert_eq!(r["verdict"], "exceeded");
        assert_eq!(r["fc"]["param_state"], live);
        let w = warnings_text(&r);
        assert!(
            !w.contains("source=stale")
                && !w.contains("param_state=null")
                && !w.contains("param.sync"),
            "live state should have no stale/unknown warnings: {w}"
        );
        // source=live 但 complete=false：仍提示未完成。
        let live_incomplete = json!({
            "source": "live", "stage": "fetching", "received": 3, "total": 7, "complete": false
        });
        let r2 = parse(run_with_state(
            &b,
            &json!({"max_vel": 0.5}),
            Some(&live_incomplete),
        ));
        assert!(warnings_text(&r2).contains("complete=false"));
        // meta-only：明确告警，仍保留计算。
        let meta_only = json!({
            "source": "meta-only", "stage": "idle", "received": 0, "total": 0, "last_updated": null
        });
        let r3 = parse(run_with_state(
            &b,
            &json!({"max_vel": 0.5}),
            Some(&meta_only),
        ));
        assert_eq!(r3["fc"]["param_state"]["source"], "meta-only");
        let w3 = warnings_text(&r3);
        assert!(
            w3.contains("source=meta-only") && w3.contains("param.sync"),
            "warnings={w3}"
        );
        assert_eq!(r3["verdict"], "exceeded");
    }

    #[test]
    fn non_px4_firmware_is_unsupported_without_guessing() {
        let b = MockBackend::ardupilot(&[("ATC_ANG_RLL_P", 4.5), ("PSC_VELXY_P", 2.0)]);
        let r = i18n::with_locale(i18n::Locale::En, || {
            call(&b, json!({"max_vel": 0.5, "max_acc": 1.5}))
        });
        assert_eq!(r["ok"], false);
        assert_eq!(r["verdict"], "unsupported_firmware");
        assert_eq!(r["fc"]["firmware"], "ArduPilot");
        assert_eq!(r["checks"], json!([]));
        assert_eq!(r["recommendations"], json!([]));
        assert_eq!(r["missing_params"], json!([]));
        approx(&r["ego"]["max_vel"], 0.5, 0.0);
        let w = warnings_text(&r);
        assert!(
            w.contains("ArduPilot") && w.contains("MPC_*") && w.contains("will not guess"),
            "warnings={w}"
        );
        assert!(r["hint"].as_str().unwrap().contains("supports only PX4"));
        assert_eq!(r["unassessed"], json!(["max_vel", "max_acc"]));
        // run() 也把真实 param_state 带进 unsupported 报告（ArduPilot Mock 有值 → 默认 live）。
        assert_eq!(r["fc"]["param_state"]["source"], "live");
        assert_eq!(r["fc"]["params_count"], 2);
        assert!(r["fc"]["params"]["MPC_XY_VEL_MAX"].is_null());
    }

    #[test]
    fn non_px4_with_empty_params_warns_about_firmware_fallback() {
        let b = MockBackend::ardupilot(&[]);
        let r = i18n::with_locale(i18n::Locale::En, || call(&b, json!({"max_vel": 0.5})));
        assert_eq!(r["verdict"], "unsupported_firmware");
        let w = warnings_text(&r);
        assert!(
            w.contains("falls back to ArduPilot")
                && w.contains("param.sync")
                && w.contains("may be unreliable"),
            "warnings={w}"
        );
        assert!(r["hint"].as_str().unwrap().contains("param.sync"));
        assert_eq!(r["fc"]["params_count"], 0);
    }

    // ------------------------------------------------------------ 纯函数 / 边界

    #[test]
    fn evaluate_is_pure_and_handles_empty_fc() {
        let ego = EgoLimits {
            max_vel: Some(0.5),
            ..Default::default()
        };
        let r = evaluate(&ego, &[("MPC_XY_VEL_MAX".to_string(), 0.4)]);
        assert_eq!(r["verdict"], "exceeded");
        assert_eq!(r["fc"]["firmware"], "PX4");
        assert!(r["fc"]["param_state"].is_null());
        approx(&check(&r, "max_vel")["over_pct"], 25.0, 1e-9);
        assert_eq!(r["missing_params"], json!([]));
        // 空参数：两项都缺 → insufficient_data，不编造 check。
        let ego2 = EgoLimits {
            max_vel: Some(0.5),
            max_acc: Some(1.5),
            ..Default::default()
        };
        let r2 = evaluate(&ego2, &[]);
        assert_eq!(r2["verdict"], "insufficient_data");
        assert_eq!(
            r2["missing_params"],
            json!(["MPC_XY_VEL_MAX", "MPC_ACC_HOR", "MPC_TILTMAX_AIR"])
        );
        assert!(r2["checks"].as_array().unwrap().is_empty());
        assert!(r2["fc"]["tilt_accel_mps2"].is_null());
        assert_eq!(r2["fc"]["params"]["MPC_XY_VEL_MAX"], Value::Null);
    }

    #[test]
    fn empty_params_with_px4_is_insufficient_with_param_sync_hint() {
        let b = MockBackend::px4(&[]);
        let r = i18n::with_locale(i18n::Locale::En, || {
            call(&b, json!({"max_vel": 0.5, "max_acc": 1.5}))
        });
        assert_eq!(r["ok"], false);
        assert_eq!(r["verdict"], "insufficient_data");
        assert_eq!(
            r["missing_params"],
            json!(["MPC_XY_VEL_MAX", "MPC_ACC_HOR", "MPC_TILTMAX_AIR"])
        );
        let w = warnings_text(&r);
        assert!(
            w.contains("parameter snapshot is empty") && w.contains("param.sync"),
            "warnings={w}"
        );
        assert!(r["hint"].as_str().unwrap().contains("param.sync"));
        assert!(r["checks"].as_array().unwrap().is_empty());
        assert_eq!(r["fc"]["params_count"], 0);
    }

    #[test]
    fn invalid_fc_values_are_treated_as_missing_with_warning() {
        let b = MockBackend::px4(&[
            ("MPC_XY_VEL_MAX", 0.4),
            ("MPC_ACC_HOR", -1.0),
            ("MPC_TILTMAX_AIR", 95.0),
        ]);
        let r = i18n::with_locale(i18n::Locale::En, || {
            call(&b, json!({"max_vel": 0.3, "max_acc": 1.0}))
        });
        assert_eq!(r["verdict"], "insufficient_data");
        assert_eq!(
            r["missing_params"],
            json!(["MPC_ACC_HOR", "MPC_TILTMAX_AIR"])
        );
        let w = warnings_text(&r);
        assert!(
            w.contains("MPC_ACC_HOR=-1")
                && w.contains("MPC_TILTMAX_AIR=95")
                && w.contains("treating it as missing"),
            "warnings={w}"
        );
        assert_eq!(check(&r, "max_vel")["exceeded"], false);
        // 无效原始值仍在 fc.params 里如实回显，不悄悄改成 null。
        approx(&r["fc"]["params"]["MPC_ACC_HOR"], -1.0, 1e-9);
        approx(&r["fc"]["params"]["MPC_TILTMAX_AIR"], 95.0, 1e-9);
    }

    #[test]
    fn zero_tilt_gives_zero_tilt_accel_and_tilt_binding() {
        let b = MockBackend::px4(&[("MPC_ACC_HOR", 3.0), ("MPC_TILTMAX_AIR", 0.0)]);
        let r = call(&b, json!({"max_acc": 0.5}));
        assert_eq!(r["verdict"], "exceeded");
        let a = check(&r, "max_acc");
        assert_eq!(a["binding"], "MPC_TILTMAX_AIR");
        approx(&a["fc_effective"], 0.0, 0.0);
        approx(&a["over_by"], 0.5, 1e-9);
        approx(&a["suggested"]["lower_ego_to"], 0.0, 0.0);
        assert!(a["over_pct"].as_f64().is_none() || a["over_pct"].as_f64() == Some(0.0));
    }
}
