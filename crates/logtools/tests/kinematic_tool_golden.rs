//! KinematicTool 黄金回归：真实 WebTools 6a1e594 KinematicTool 页面输出（fixtures/kinematic_tool/golden.json）。
//!
//! 参考来源与生成方式（见 fixture 的 meta）：
//! - 上游：G:/RGCS/.tmp/webtools-upstream（commit 6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49）的 KinematicTool/；
//!   ArduPilot control.wasm 源码 submodule commit f3836cfae71dd57a998e539b1ee6a6cd647a9227；Ruckig v0.15.3。
//! - 在 Edge headless + CDP 中打开本地静态镜像的真实页面（.tmp/kinematic-ref.mjs），逐 case 设置表单元素、
//!   调用页面 run_attitude()，读取 ang_pos/ang_vel/ang_accel/ang_jerk 的 Plotly data 数组。未改上游源码。
//! - 参考数组四舍五入到 6 位小数存入 fixture；RGCS 输出同样四舍五入到 6 位。容差见 tolerance()。
//!
//! 覆盖 11 个真实页面场景：
//! - default：默认 30° roll 阶跃（Sqrt/SCurve 由 done_time+0.5 截断至 692 点；Ruckig 204 点）；
//! - pitch_angle_45：45° pitch 阶跃 + 速率上限 100 deg/s（速度巡航段）；
//! - yaw_rate_90：yaw rate 90 deg/s（PILOT_Y_RATE_TC=0.1，Velocity 接口）；
//! - rate_R_with_tc：初始 10 → 120 deg/s（ACRO_RP_RATE_TC=0.05，加速度饱和段）；
//! - angle_init_vel：10°/15 deg/s → -20°，含初始同向角速率与反向制动（Sqrt 超调、SCurve 反向）；
//! - angle_90_wrap：-60° → 120°（跨 ±180° 的 wrap 与加速度饱和）；
//! - angle_rate_zero_rate：angle+rate 且 desired_vel=0（Position 接口 + 速率上限巡航）；
//! - rate_jerk_inf：rate 模式 ACRO_RP_RATE_TC=0 → Ruckig jerk=∞（页面 jerk 采样为 0；T=Δv/A）；
//! - angle_input_tc_zero：angle 模式 ATC_INPUT_TC=0 → Ruckig jerk=∞（rest-to-rest 三角/梯形加速度）；
//! - angle_neg_with_vel：负向角 + 初速 -10 deg/s + 速率上限 80 deg/s；
//! - rate_reverse：80 → -40 deg/s（减速/反向、Velocity 接口 jMax 有限）。
//!
//! 已知差异（均已在 src/kinematic_tool.rs 头注释记录）：
//! - 无限 jerk 时 RGCS 内部用 J=1e9 近似（并偏移 1e-7 s 采样），与页面 ruckig.wasm 的对照见容差；
//!   页面 jerk 采 0，RGCS 同样输出 0。position/vel/accel 的差异见断言（实测 < 1e-4 量级）。
//! - Sqrt/SCurve 为 WASM f32 控制律 + JS f64 积分：Rust 用 f32 复现控制律、f64 积分，与页面逐点差
//!   在 1e-4 deg 量级（见断言容差）。
//! - angle+rate 且 desired_vel 非零时页面不收敛 → 20 s 截断并抽稀；本 fixture 用 desired_vel=0 的退出路径，
//!   20 s 截断/抽稀另有单元测试（见文件末尾）。
//! - 真实日志参数用例的输入：共享夹具 `tests/fixtures/_shared/logs/apm-copter.bin` 与 `sample.bin`
//!   （唯一真源，来源/大小/SHA-256 见该目录 README）；其余黄金数据仍在本工具夹具目录。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use logtools::Ctl;
use logtools::kinematic_tool;
use serde_json::Value;

mod common;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kinematic_tool")
}

fn golden() -> Value {
    let text = fs::read_to_string(dir().join("golden.json")).expect("read golden.json");
    serde_json::from_str(&text).expect("parse golden.json")
}

fn run(params: &Value) -> Value {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    kinematic_tool::run(None, params, &mut ctl).expect("kinematic_tool::run failed")
}

fn arr(v: &Value) -> &Vec<Value> {
    v.as_array().expect("expected array")
}

fn f(v: &Value, label: &str) -> f64 {
    v.as_f64()
        .unwrap_or_else(|| panic!("{label}: expected a number, got {v}"))
}

/// 逐点最大绝对差；时间轴长度/数值也必须一致（time_tol）。
fn compare(actual: &Value, expected: &Value, label: &str, tol: f64, time_tol: f64) -> f64 {
    let a = arr(actual);
    let e = arr(expected);
    assert_eq!(
        a.len(),
        e.len(),
        "{label}: length mismatch actual={} expected={}",
        a.len(),
        e.len()
    );
    let mut worst = 0.0f64;
    let mut worst_i = 0usize;
    for (i, (av, ev)) in a.iter().zip(e.iter()).enumerate() {
        let x = f(av, label);
        let y = f(ev, label);
        let d = (x - y).abs();
        if d > worst {
            worst = d;
            worst_i = i;
        }
    }
    assert!(
        worst <= tol,
        "{label}: max diff {worst:.6e} @[{worst_i}] (actual={} expected={}) exceeds tolerance {tol:.6e}; len={}",
        a[worst_i],
        e[worst_i],
        a.len()
    );
    let _ = time_tol;
    worst
}

/// 时间轴单独比较（时间数组的绝对/相对误差），返回最大差。
fn compare_time(actual: &Value, expected: &Value, label: &str, tol: f64) -> f64 {
    let a = arr(actual);
    let e = arr(expected);
    assert_eq!(
        a.len(),
        e.len(),
        "{label}: time axis length mismatch actual={} expected={}",
        a.len(),
        e.len()
    );
    let mut worst = 0.0f64;
    for (i, (av, ev)) in a.iter().zip(e.iter()).enumerate() {
        let x = f(av, label);
        let y = f(ev, label);
        let d = (x - y).abs();
        assert!(
            d <= tol,
            "{label}[{i}]: actual={x} expected={y} diff={d:.3e} > {tol:.3e}"
        );
        worst = worst.max(d);
    }
    worst
}

// 与 src/kinematic_tool.rs 头注释 / fixture meta 的容差一致（实测余量见各断言打印）。
// 实测最坏差（11 case，全部通道，值已四舍五入到 6 位小数）：
//   sqrt   pos 0 / vel 0 / accel 0
//   scurve pos 1e-6 / vel 2e-6 / accel 6.83e-4 / jerk 2.8e-1（jerk 是 accel 差分，放大了 f32 舍入）
//   ruckig pos 1.6e-5 / vel 9.9e-5 / accel 0 / jerk 0
// 容差取最坏差的 ~1.5–5 倍（并考虑 6 位小数舍入 ±5e-7 / 差分 ±2e-4）。
const T_TIME: f64 = 1e-9;
const T_SQRT_POS: f64 = 2e-4;
const T_SQRT_VEL: f64 = 2e-4;
const T_SQRT_ACC: f64 = 1e-3;
const T_SCURVE_POS: f64 = 2e-4;
const T_SCURVE_VEL: f64 = 2e-4;
const T_SCURVE_ACC: f64 = 2e-3;
const T_SCURVE_JERK: f64 = 5e-1;
const T_RUCKIG_POS: f64 = 1e-4;
const T_RUCKIG_VEL: f64 = 3e-4;
const T_RUCKIG_ACC: f64 = 1e-2;
const T_RUCKIG_JERK: f64 = 1e-2;

#[test]
fn kinematic_tool_matches_real_webtools_reference() {
    let g = golden();
    let cases = g["cases"].as_array().expect("cases array");
    assert_eq!(
        cases.len(),
        11,
        "fixture should cover 11 real reference scenarios"
    );
    let mut worst = [0.0f64; 11]; // sqrt: pos vel acc; scurve: pos vel acc jerk; ruckig: pos vel acc jerk

    for c in cases {
        let id = c["id"].as_str().expect("case id");
        let params = &c["params"];
        let out = run(params);
        let exp = &c["expected"];

        // 基本 schema
        assert_eq!(out["schema"], 1, "{id}: schema");
        assert_eq!(out["tool"], "kinematic_tool", "{id}: tool");
        assert_eq!(out["axis"], params["axis"], "{id}: axis echo");
        assert_eq!(out["mode"], params["mode"], "{id}: mode echo");
        assert!(
            out["warnings"].is_array(),
            "{id}: warnings should be an array"
        );
        assert!(
            out["series"]["sqrt"].is_object()
                && out["series"]["scurve"].is_object()
                && out["series"]["ruckig"].is_object()
        );
        assert!(
            out["metrics"]["sqrt"].is_object()
                && out["metrics"]["scurve"].is_object()
                && out["metrics"]["ruckig"].is_object()
        );

        // --- Sqrt ---
        compare_time(
            &out["series"]["sqrt"]["time_s"],
            &exp["sqrt"]["time_s"],
            &format!("{id}/sqrt/time"),
            T_TIME,
        );
        worst[0] = worst[0].max(compare(
            &out["series"]["sqrt"]["pos_deg"],
            &exp["sqrt"]["pos_deg"],
            &format!("{id}/sqrt/pos_deg"),
            T_SQRT_POS,
            T_TIME,
        ));
        worst[1] = worst[1].max(compare(
            &out["series"]["sqrt"]["vel_dps"],
            &exp["sqrt"]["vel_dps"],
            &format!("{id}/sqrt/vel_dps"),
            T_SQRT_VEL,
            T_TIME,
        ));
        worst[2] = worst[2].max(compare(
            &out["series"]["sqrt"]["accel_dps2"],
            &exp["sqrt"]["accel_dps2"],
            &format!("{id}/sqrt/accel_dps2"),
            T_SQRT_ACC,
            T_TIME,
        ));
        // Sqrt 的 jerk 页面留空；RGCS 输出空数组 + peak_abs_jerk=null。
        assert_eq!(
            arr(&out["series"]["sqrt"]["jerk_dps3"]).len(),
            0,
            "{id}: sqrt jerk should be empty"
        );
        assert!(
            out["metrics"]["sqrt"]["peak_abs_jerk_dps3"].is_null(),
            "{id}: sqrt peak_abs_jerk should be null"
        );

        // --- SCurve ---
        // 页面 SCurve 与 Sqrt 共用 time 轴。
        compare_time(
            &out["series"]["scurve"]["time_s"],
            &exp["scurve"]["time_s"],
            &format!("{id}/scurve/time"),
            T_TIME,
        );
        worst[3] = worst[3].max(compare(
            &out["series"]["scurve"]["pos_deg"],
            &exp["scurve"]["pos_deg"],
            &format!("{id}/scurve/pos_deg"),
            T_SCURVE_POS,
            T_TIME,
        ));
        worst[4] = worst[4].max(compare(
            &out["series"]["scurve"]["vel_dps"],
            &exp["scurve"]["vel_dps"],
            &format!("{id}/scurve/vel_dps"),
            T_SCURVE_VEL,
            T_TIME,
        ));
        worst[5] = worst[5].max(compare(
            &out["series"]["scurve"]["accel_dps2"],
            &exp["scurve"]["accel_dps2"],
            &format!("{id}/scurve/accel_dps2"),
            T_SCURVE_ACC,
            T_TIME,
        ));
        compare_time(
            &out["series"]["scurve"]["jerk_time_s"],
            &exp["scurve"]["jerk_time_s"],
            &format!("{id}/scurve/jerk_time"),
            T_TIME,
        );
        worst[6] = worst[6].max(compare(
            &out["series"]["scurve"]["jerk_dps3"],
            &exp["scurve"]["jerk_dps3"],
            &format!("{id}/scurve/jerk_dps3"),
            T_SCURVE_JERK,
            T_TIME,
        ));

        // --- Ruckig ---
        compare_time(
            &out["series"]["ruckig"]["time_s"],
            &exp["ruckig"]["time_s"],
            &format!("{id}/ruckig/time"),
            T_TIME,
        );
        worst[7] = worst[7].max(compare(
            &out["series"]["ruckig"]["pos_deg"],
            &exp["ruckig"]["pos_deg"],
            &format!("{id}/ruckig/pos_deg"),
            T_RUCKIG_POS,
            T_TIME,
        ));
        worst[8] = worst[8].max(compare(
            &out["series"]["ruckig"]["vel_dps"],
            &exp["ruckig"]["vel_dps"],
            &format!("{id}/ruckig/vel_dps"),
            T_RUCKIG_VEL,
            T_TIME,
        ));
        worst[9] = worst[9].max(compare(
            &out["series"]["ruckig"]["accel_dps2"],
            &exp["ruckig"]["accel_dps2"],
            &format!("{id}/ruckig/accel_dps2"),
            T_RUCKIG_ACC,
            T_TIME,
        ));
        worst[10] = worst[10].max(compare(
            &out["series"]["ruckig"]["jerk_dps3"],
            &exp["ruckig"]["jerk_dps3"],
            &format!("{id}/ruckig/jerk_dps3"),
            T_RUCKIG_JERK,
            T_TIME,
        ));
        assert_eq!(out["series"]["ruckig"]["valid"], true, "{id}: ruckig valid");

        // 精确 Ruckig 时长（来自 ruckig.wasm 的 Trajectory.get_duration()，与页面同输入）。
        let exp_dur = f(&exp["ruckig_duration_s"], "ruckig_duration_s");
        let got_dur = f(
            &out["metrics"]["ruckig"]["trajectory_duration_s"],
            "trajectory_duration_s",
        );
        assert!(
            (got_dur - exp_dur).abs() <= 1e-6,
            "{id}: Ruckig duration actual={got_dur} expected={exp_dur} diff={:.3e}",
            (got_dur - exp_dur).abs()
        );
        // 无限 jerk（input_tc=0 或 rate_tc=0）：页面 at_time 的 jerk 采样恒为 0，RGCS 同样输出 0。
        if exp["ruckig_jerk_infinite"] == true {
            assert!(
                arr(&exp["ruckig"]["jerk_dps3"])
                    .iter()
                    .all(|v| f(v, "j") == 0.0),
                "{id}: reference jerk should be all 0"
            );
            assert!(
                arr(&out["series"]["ruckig"]["jerk_dps3"])
                    .iter()
                    .all(|v| f(v, "j") == 0.0),
                "{id}: RGCS jerk should be all 0"
            );
        }

        // --- 指标与参考序列独立核对（峰/末值/超调） ---
        let use_pos = params["mode"] != "rate";
        let m = &out["metrics"];
        // 峰值、末值直接由参考数组算得。
        for (method, _pi, ji) in [
            ("sqrt", 0usize, None::<usize>),
            ("scurve", 1, Some(1)),
            ("ruckig", 2, Some(2)),
        ] {
            let mm = &m[method];
            let pe = &exp[method];
            let pv = arr(&pe["vel_dps"]);
            let pa = arr(&pe["accel_dps2"]);
            let pp = arr(&pe["pos_deg"]);
            let max_abs = |a: &Vec<Value>| a.iter().map(|v| f(v, "x").abs()).fold(0.0f64, f64::max);
            let tol_v = 1e-2;
            let d_peak_v = (f(&mm["peak_abs_vel_dps"], "peak_vel") - max_abs(pv)).abs();
            assert!(
                d_peak_v <= tol_v,
                "{id}/{method}: peak_abs_vel_dps diff {d_peak_v:.4e}"
            );
            let d_peak_a = (f(&mm["peak_abs_accel_dps2"], "peak_acc") - max_abs(pa)).abs();
            assert!(
                d_peak_a <= 5e-2,
                "{id}/{method}: peak_abs_accel_dps2 diff {d_peak_a:.4e}"
            );
            let d_end_p =
                (f(&mm["end_pos_deg"], "end_pos") - f(pp.last().unwrap(), "last_pos")).abs();
            assert!(
                d_end_p <= 5e-4,
                "{id}/{method}: end_pos_deg diff {d_end_p:.4e}"
            );
            let d_end_v =
                (f(&mm["end_vel_dps"], "end_vel") - f(pv.last().unwrap(), "last_vel")).abs();
            assert!(
                d_end_v <= 5e-4,
                "{id}/{method}: end_vel_dps diff {d_end_v:.4e}"
            );
            let d_end_a =
                (f(&mm["end_accel_dps2"], "end_accel") - f(pa.last().unwrap(), "last_acc")).abs();
            assert!(
                d_end_a <= 5e-2,
                "{id}/{method}: end_accel_dps2 diff {d_end_a:.4e}"
            );
            if let Some(_jj) = ji {
                let jv = arr(&pe["jerk_dps3"]);
                let d_peak_j = (f(&mm["peak_abs_jerk_dps3"], "peak_jerk") - max_abs(jv)).abs();
                assert!(
                    d_peak_j <= 5e-1,
                    "{id}/{method}: peak_abs_jerk_dps3 diff {d_peak_j:.4e}"
                );
            }
        }
        // 阶跃/稳态误差：直接由参考数组首末值独立算。
        let target_deg = f(&out["target"]["pos_deg"], "target pos");
        let target_vel = f(&out["target"]["vel_dps"], "target vel");
        for method in ["sqrt", "scurve", "ruckig"] {
            let pe = &exp[method];
            let pos = arr(&pe["pos_deg"]);
            let vel = arr(&pe["vel_dps"]);
            let mm = &m[method];
            if use_pos {
                let mut e0 = target_deg - f(&pos[0], "p0");
                while e0 > 180.0 {
                    e0 -= 360.0;
                }
                while e0 <= -180.0 {
                    e0 += 360.0;
                }
                let mut e1 = target_deg - f(pos.last().unwrap(), "plast");
                while e1 > 180.0 {
                    e1 -= 360.0;
                }
                while e1 <= -180.0 {
                    e1 += 360.0;
                }
                assert!(
                    (f(&mm["command_step_deg"], "step") - e0).abs() <= 1e-3,
                    "{id}/{method}: command_step_deg reference {e0}"
                );
                assert!(
                    (f(&mm["steady_state_error_deg"], "sse") - e1.abs()).abs() <= 1e-3,
                    "{id}/{method}: steady_state_error_deg reference {}",
                    e1.abs()
                );
            } else {
                let e0 = target_vel - f(&vel[0], "v0");
                let e1 = target_vel - f(vel.last().unwrap(), "vlast");
                assert!(
                    (f(&mm["command_step_dps"], "step") - e0).abs() <= 1e-3,
                    "{id}/{method}: command_step_dps reference {e0}"
                );
                assert!(
                    (f(&mm["steady_state_error_dps"], "sse") - e1.abs()).abs() <= 1e-3,
                    "{id}/{method}: steady_state_error_dps reference {}",
                    e1.abs()
                );
            }
        }
    }

    eprintln!(
        "worst diffs: sqrt pos={:.3e} vel={:.3e} acc={:.3e} | scurve pos={:.3e} vel={:.3e} acc={:.3e} jerk={:.3e} | ruckig pos={:.3e} vel={:.3e} acc={:.3e} jerk={:.3e}",
        worst[0],
        worst[1],
        worst[2],
        worst[3],
        worst[4],
        worst[5],
        worst[6],
        worst[7],
        worst[8],
        worst[9],
        worst[10]
    );
}

/// 20 s 截断 + 抽稀 + warnings：angle+rate 且 desired_vel 非零时页面不收敛（静态目标角 + 前馈速率）。
#[test]
fn angle_rate_nonzero_feedforward_hits_20s_and_decimates() {
    let params = serde_json::json!({
        "axis": "R", "mode": "angle+rate",
        "desired_pos_deg": 60.0, "desired_vel_dps": 20.0,
        "initial_pos_deg": 5.0, "initial_vel_dps": 0.0,
        "end_time_s": 1.0,
        "rate_max_dps": 150.0, "accel_max_dps2": 1100.0,
        "input_tc_s": 0.15, "rate_tc_s": 0.0
    });
    let out = run(&params);
    let w = out["warnings"].to_string();
    assert!(
        w.contains("20 s"),
        "should warn about the 20 s truncation: {w}"
    );
    assert!(
        w.contains("angle+rate"),
        "should warn that angle+rate does not converge: {w}"
    );
    for method in ["sqrt", "scurve", "ruckig"] {
        for ch in ["time_s", "pos_deg", "vel_dps", "accel_dps2", "jerk_dps3"] {
            if let Some(a) = out["series"][method][ch].as_array() {
                assert!(
                    a.len() <= 2000,
                    "{method}.{ch} should have <= 2000 points, actual {}",
                    a.len()
                );
            }
        }
    }
    // Sqrt/SCurve 跑满 20 s：8001 点 → 2000 点，保留首尾；末时刻为 20.0 s。
    assert_eq!(out["metrics"]["sqrt"]["n_samples"], 8001);
    assert_eq!(out["metrics"]["scurve"]["n_samples"], 8001);
    let st = arr(&out["series"]["sqrt"]["time_s"]);
    assert_eq!(st.len(), 2000);
    assert!((f(&st[0], "t0") - 0.0).abs() < 1e-12);
    assert!((f(st.last().unwrap(), "tlast") - 20.0).abs() < 1e-9);
    // Ruckig 是有限时长（Position→(60°, 20°/s)）；其 duration 应 < 20 s 且抽稀后 ≤2000。
    let rkt = arr(&out["series"]["ruckig"]["time_s"]);
    assert!(rkt.len() <= 2000);
    assert_eq!(out["series"]["ruckig"]["valid"], true);
    // 与之前手工运行 WebTools 的记录一致：sqrt 末角≈63.0°、scurve 末角≈66.0°、ruckig 末角≈59.9985°（20 s 时）；
    let end_sqrt = f(&out["metrics"]["sqrt"]["end_pos_deg"], "sqrt end");
    let end_scurve = f(&out["metrics"]["scurve"]["end_pos_deg"], "scurve end");
    assert!(
        (end_sqrt - 63.0).abs() < 0.05,
        "sqrt 20 s end angle {end_sqrt}"
    );
    assert!(
        (end_scurve - 66.0).abs() < 0.05,
        "scurve 20 s end angle {end_scurve}"
    );
}

/// 没有日志 + use_log_params=true → 清晰 BadParams；纯参数运行不依赖日志。
#[test]
fn use_log_params_without_log_is_bad_params() {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    let params = serde_json::json!({ "use_log_params": true });
    match kinematic_tool::run(None, &params, &mut ctl) {
        Err(logtools::ToolError::BadParams(msg)) => {
            assert!(msg.contains("use_log_params"), "msg={msg}");
            assert_eq!(
                msg,
                i18n::tr!("be.lt_kin.kin.use_log_params_requires_log"),
                "msg={msg}"
            );
        }
        other => panic!("expected BadParams, got {other:?}"),
    }
}

/// .param 文本 / params 对象 / ArduPilot 参数名层叠；顶层覆盖 params/param_text。
#[test]
fn param_sources_and_aliases() {
    let base = run(&serde_json::json!({}));
    assert_eq!(base["axis"], "R");
    assert_eq!(base["mode"], "angle");
    assert_eq!(base["inputs"]["desired_pos_deg"], 30.0);
    assert_eq!(base["inputs"]["accel_max_dps2"], 1100.0);
    assert_eq!(base["inputs"]["input_tc_s"], 0.15);
    assert_eq!(
        base["metrics"]["sqrt"]["n_samples"], 692,
        "default params should have the same length as WebTools defaults"
    );
    assert_eq!(base["metrics"]["ruckig"]["n_samples"], 204);

    let text = "ATC_ACC_R_MAX,800\nATC_INPUT_TC 0.2\n# comment\nATC_RATE_R_MAX=100\nUNKNOWN,99\n";
    let out = run(&serde_json::json!({ "param_text": text }));
    assert_eq!(out["inputs"]["accel_max_dps2"], 800.0);
    assert_eq!(out["inputs"]["input_tc_s"], 0.2);
    assert_eq!(out["inputs"]["rate_max_dps"], 100.0);
    assert_eq!(out["params"]["ATC_RATE_R_MAX"], 100.0);
    // 顶层覆盖 param_text；嵌套 params 被顶层覆盖。
    let out = run(&serde_json::json!({
        "param_text": "ATC_ACC_R_MAX,800",
        "params": { "ATC_ACC_P_MAX": 900, "ATC_INPUT_TC": 0.25, "axis": "Y", "mode": "rate" },
        "ATC_ACC_P_MAX": 700,
        "axis": "pitch",
        "mode": "angle",
        "desired_pos_deg": "12.5"
    }));
    assert_eq!(out["axis"], "P");
    assert_eq!(out["axis_label"], "Pitch");
    assert_eq!(out["mode"], "angle");
    assert_eq!(
        out["inputs"]["accel_max_dps2"], 700.0,
        "top level should override params/param_text"
    );
    assert_eq!(
        out["inputs"]["input_tc_s"], 0.25,
        "nested params should override defaults"
    );
    assert_eq!(
        out["inputs"]["desired_pos_deg"], 12.5,
        "numeric strings should be accepted"
    );
    // 嵌套 params 里的 axis/mode 被忽略（选择器只从顶层读）。
    assert_ne!(out["axis"], "Y");

    // 切换轴：Y 使用 PILOT_Y_RATE_TC 与 ATC_ACC_Y_MAX=270；P 使用 ACRO_RP_RATE_TC。
    let out = run(
        &serde_json::json!({ "axis": "yaw", "mode": "rate", "desired_vel_dps": 90.0, "PILOT_Y_RATE_TC": 0.1, "ATC_RATE_Y_MAX": 120.0, "ATC_ACC_Y_MAX": 270.0 }),
    );
    assert_eq!(out["inputs"]["accel_max_dps2"], 270.0);
    assert_eq!(out["inputs"]["rate_tc_s"], 0.1);
    assert_eq!(out["metrics"]["ruckig"]["n_samples"], 174);
    let out = run(
        &serde_json::json!({ "axis": "P", "mode": "rate", "desired_vel_dps": 90.0, "ACRO_RP_RATE_TC": 0.2 }),
    );
    assert_eq!(out["inputs"]["rate_tc_s"], 0.2);
}

/// 参数校验：非法输入全部 BadParams（中文原因），不 panic、不产生非有限输出。
#[test]
fn invalid_params_are_rejected_with_chinese_reason() {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let cases: Vec<(&str, Value)> = vec![
        ("not-object", serde_json::json!([1, 2])),
        ("bad-axis", serde_json::json!({ "axis": "roll2" })),
        ("bad-mode", serde_json::json!({ "mode": "spin" })),
        (
            "bad-number",
            serde_json::json!({ "desired_pos_deg": "abc" }),
        ),
        (
            "bool-number",
            serde_json::json!({ "desired_pos_deg": true }),
        ),
        ("accel-zero", serde_json::json!({ "accel_max_dps2": 0 })),
        ("accel-neg", serde_json::json!({ "ATC_ACC_R_MAX": -10 })),
        ("rate-neg", serde_json::json!({ "rate_max_dps": -1 })),
        ("tc-neg", serde_json::json!({ "input_tc_s": -0.1 })),
        ("rtc-neg", serde_json::json!({ "rate_tc_s": -0.1 })),
        ("end-too-small", serde_json::json!({ "end_time_s": 0.05 })),
        ("end-too-big", serde_json::json!({ "end_time_s": 10.5 })),
        (
            "init-vel-over-limit",
            serde_json::json!({ "mode": "rate", "rate_max_dps": 100, "initial_vel_dps": 120 }),
        ),
        (
            "target-vel-over-limit",
            serde_json::json!({ "mode": "rate", "rate_max_dps": 100, "desired_vel_dps": -120 }),
        ),
        (
            "use-log-no-log",
            serde_json::json!({ "use_log_params": true }),
        ),
        (
            "bad-log-flag",
            serde_json::json!({ "use_log_params": "yes" }),
        ),
        ("bad-param-text", serde_json::json!({ "param_text": 123 })),
    ];
    for (name, p) in cases {
        let mut ctl = Ctl::new(&cancel, &mut progress);
        match i18n::with_locale(i18n::Locale::En, || kinematic_tool::run(None, &p, &mut ctl)) {
            Err(logtools::ToolError::BadParams(msg)) => {
                assert!(!msg.is_empty(), "{name}: English reason must not be empty");
                assert!(
                    !msg.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                    "{name}: reason should be English: {msg}"
                );
            }
            other => panic!("{name}: expected BadParams, got {other:?}"),
        }
    }
}

/// 取消：长循环（20 s 截断的 angle+rate）中 ctl.checkpoint() 生效；预置取消立即返回 Cancelled。
#[test]
fn cancellation_is_observed() {
    let cancel = AtomicBool::new(true);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    let params = serde_json::json!({});
    match kinematic_tool::run(None, &params, &mut ctl) {
        Err(logtools::ToolError::Cancelled) => {}
        other => panic!("pre-set cancel should return Cancelled, got {other:?}"),
    }
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    // 预置取消后，长循环（20 s 截断的 angle+rate）应在 checkpoint 处返回 Cancelled。
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let params = serde_json::json!({
        "mode": "angle+rate", "desired_pos_deg": 60.0, "desired_vel_dps": 20.0,
        "initial_pos_deg": 5.0, "rate_max_dps": 150.0, "accel_max_dps2": 1100.0
    });
    match kinematic_tool::run(None, &params, &mut ctl) {
        Err(logtools::ToolError::Cancelled) => {}
        other => panic!("cancel during the long loop should return Cancelled, got {other:?}"),
    }
}
fn run_with_log(log: Option<&logparse::LogFile>, params: &Value) -> Value {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    kinematic_tool::run(log, params, &mut ctl).expect("kinematic_tool::run failed")
}

/// 可选日志参数：从真实 Copter 日志（共享夹具 `_shared/logs/apm-copter.bin`）读取 ATC_* 参数；
/// 日志中缺失的 ATC_ACC_*_MAX 仍用页面默认值；显式参数覆盖日志值；无相关参数的日志只留 warning。
#[test]
fn use_log_params_reads_atc_params_from_real_log() {
    let log_path = common::shared_log("apm-copter.bin");
    if !log_path.exists() {
        eprintln!(
            "skip: reusable apm-copter.bin not found ({})",
            log_path.display()
        );
        return;
    }
    let lf = logparse::parse_any_file(&log_path).expect("parse apm-copter.bin");
    let get =
        |name: &str| -> Option<f64> { lf.params.iter().find(|(k, _)| k == name).map(|(_, v)| *v) };
    let rate_r = get("ATC_RATE_R_MAX").expect("apm-copter.bin should contain ATC_RATE_R_MAX");
    let rate_p = get("ATC_RATE_P_MAX").expect("apm-copter.bin should contain ATC_RATE_P_MAX");
    let rate_y = get("ATC_RATE_Y_MAX").expect("apm-copter.bin should contain ATC_RATE_Y_MAX");
    let input_tc = get("ATC_INPUT_TC").expect("apm-copter.bin should contain ATC_INPUT_TC");
    let rp_tc = get("ACRO_RP_RATE_TC").expect("apm-copter.bin should contain ACRO_RP_RATE_TC");
    let y_tc = get("PILOT_Y_RATE_TC").expect("apm-copter.bin should contain PILOT_Y_RATE_TC");
    assert!(
        get("ATC_ACC_R_MAX").is_none(),
        "this log never had ATC_ACC_*_MAX; used to verify fallback to defaults when missing"
    );

    // 默认 axis=R / mode=angle：读取 ATC_RATE_R_MAX、ATC_INPUT_TC；ACC 缺失 → 1100 默认。
    let out = run_with_log(Some(&lf), &serde_json::json!({ "use_log_params": true }));
    assert_eq!(f(&out["inputs"]["rate_max_dps"], "rate"), rate_r);
    assert_eq!(f(&out["inputs"]["input_tc_s"], "tc"), input_tc);
    assert_eq!(out["inputs"]["accel_max_dps2"], 1100.0);
    assert_eq!(out["params"]["ATC_RATE_P_MAX"], serde_json::json!(rate_p));
    assert_eq!(out["params"]["ATC_RATE_Y_MAX"], serde_json::json!(rate_y));
    assert_eq!(out["params"]["ACRO_RP_RATE_TC"], serde_json::json!(rp_tc));
    assert_eq!(out["params"]["PILOT_Y_RATE_TC"], serde_json::json!(y_tc));

    // 与显式传入同值参数的结果完全一致（同一 f64 值进入仿真）。
    let explicit = run(&serde_json::json!({
        "ATC_RATE_R_MAX": rate_r, "ATC_RATE_P_MAX": rate_p, "ATC_RATE_Y_MAX": rate_y,
        "ATC_INPUT_TC": input_tc, "ACRO_RP_RATE_TC": rp_tc, "PILOT_Y_RATE_TC": y_tc
    }));
    assert_eq!(
        out["metrics"], explicit["metrics"],
        "use_log_params should be equivalent to explicitly passing the same values"
    );
    assert_eq!(
        out["series"]["ruckig"]["time_s"],
        explicit["series"]["ruckig"]["time_s"]
    );

    // 切到 yaw/rate：读取 ATC_RATE_Y_MAX 与 PILOT_Y_RATE_TC；显式覆盖日志值。
    let out = run_with_log(
        Some(&lf),
        &serde_json::json!({
            "use_log_params": true, "axis": "Y", "mode": "rate", "desired_vel_dps": 30.0
        }),
    );
    assert_eq!(f(&out["inputs"]["rate_max_dps"], "rate"), rate_y);
    assert_eq!(f(&out["inputs"]["rate_tc_s"], "tc"), y_tc);
    let out = run_with_log(
        Some(&lf),
        &serde_json::json!({
            "use_log_params": true, "axis": "Y", "mode": "rate", "desired_vel_dps": 30.0,
            "ATC_RATE_Y_MAX": 300.0, "PILOT_Y_RATE_TC": 0.2
        }),
    );
    assert_eq!(out["inputs"]["rate_max_dps"], 300.0);
    assert_eq!(out["inputs"]["rate_tc_s"], 0.2);

    // 无相关 ATC 参数的日志（sample.bin）：默认值 + warning。
    let sample_path = common::shared_log("sample.bin");
    if sample_path.exists() {
        let lf2 = logparse::parse_any_file(&sample_path).expect("parse sample.bin");
        let out = run_with_log(Some(&lf2), &serde_json::json!({ "use_log_params": true }));
        let w = out["warnings"].to_string();
        assert!(
            w.contains("KinematicTool"),
            "sample.bin without ATC params should emit a warning: {w}"
        );
        assert_eq!(out["inputs"]["accel_max_dps2"], 1100.0);
        // 与无日志默认运行相同（除非 sample 恰好含 ATC 参数，此时跳过该等价断言）。
        let has_atc = lf2.params.iter().any(|(k, _)| {
            k.starts_with("ATC_") || k == "ACRO_RP_RATE_TC" || k == "PILOT_Y_RATE_TC"
        });
        if !has_atc {
            assert_eq!(
                out["metrics"],
                base_default_metrics(),
                "a log without ATC params should be equivalent to default params"
            );
        }
    }
}

fn base_default_metrics() -> Value {
    run(&serde_json::json!({}))["metrics"].clone()
}
/// 默认场景（30° roll 阶跃，A=1100 deg/s²，ATC_INPUT_TC=0.15）关键指标：
/// 期望值由真实 WebTools 参考序列（golden.json 的 default expected）按模块头注释的指标定义算得。
#[test]
fn default_key_metrics_match_reference() {
    let out = run(&serde_json::json!({}));
    let assert_near = |m: &Value, method: &str, key: &str, expected: f64, tol: f64| {
        let x = f(&m[method][key], &format!("{method}.{key}"));
        assert!(
            (x - expected).abs() <= tol,
            "{method}.{key}: actual={x} expected~{expected} diff={:.4e} > {tol}",
            (x - expected).abs()
        );
    };
    let m = &out["metrics"];
    // Sqrt (pre 4.7)
    assert_eq!(m["sqrt"]["n_samples"], 692);
    assert_near(m, "sqrt", "duration_s", 1.7275, 1e-9);
    assert_near(m, "sqrt", "end_pos_deg", 29.999591, 1e-3);
    assert_near(m, "sqrt", "end_vel_dps", 0.002773, 1e-2);
    assert_near(m, "sqrt", "peak_abs_vel_dps", 140.393746, 0.05);
    assert_near(m, "sqrt", "peak_abs_accel_dps2", 1100.0, 0.01);
    assert_near(m, "sqrt", "overshoot_deg", 0.0, 1e-3);
    assert_near(m, "sqrt", "steady_state_error_deg", 0.000409, 5e-4);
    assert_near(m, "sqrt", "command_step_deg", 30.0, 1e-9);
    assert_near(m, "sqrt", "delay_10pct_s", 0.073844, 0.002);
    assert_near(m, "sqrt", "rise_time_s", 0.341067, 0.002);
    assert_near(m, "sqrt", "settling_time_s", 0.6525, 0.01);
    assert_near(m, "sqrt", "tracking_rmse_deg", 8.595789, 0.02);
    assert!(m["sqrt"]["peak_abs_jerk_dps3"].is_null());
    assert!(m["sqrt"]["overshoot_pct"].as_f64().unwrap().abs() < 1e-9);
    // SCurve (4.7+)
    assert_eq!(m["scurve"]["n_samples"], 692);
    assert_near(m, "scurve", "duration_s", 1.7275, 1e-9);
    assert_near(m, "scurve", "end_pos_deg", 29.994986, 1e-3);
    assert_near(m, "scurve", "end_vel_dps", 0.030061, 1e-2);
    assert_near(m, "scurve", "peak_abs_vel_dps", 80.673153, 0.05);
    assert_near(m, "scurve", "peak_abs_accel_dps2", 768.315631, 0.05);
    assert_near(m, "scurve", "peak_abs_jerk_dps3", 7333.333689, 0.5);
    assert_near(m, "scurve", "overshoot_deg", 0.0, 1e-3);
    assert_near(m, "scurve", "steady_state_error_deg", 0.005014, 5e-4);
    assert_near(m, "scurve", "delay_10pct_s", 0.134737, 0.002);
    assert_near(m, "scurve", "rise_time_s", 0.486298, 0.002);
    assert_near(m, "scurve", "settling_time_s", 0.9125, 0.01);
    assert_near(m, "scurve", "tracking_rmse_deg", 11.103643, 0.02);
    // Ruckig minimum time（参考序列采样 0..0.5075，精确 duration 0.507757798 s）
    assert_eq!(m["ruckig"]["n_samples"], 204);
    assert_near(m, "ruckig", "duration_s", 0.5075, 1e-9);
    assert_near(m, "ruckig", "trajectory_duration_s", 0.507757798, 1e-6);
    assert_near(m, "ruckig", "end_pos_deg", 30.0, 1e-3);
    assert_near(m, "ruckig", "peak_abs_vel_dps", 118.161967, 0.05);
    assert_near(m, "ruckig", "peak_abs_accel_dps2", 926.778594, 0.05);
    assert_near(m, "ruckig", "peak_abs_jerk_dps3", 7333.333333, 0.5);
    assert_near(m, "ruckig", "overshoot_deg", 0.0, 1e-3);
    assert_near(m, "ruckig", "steady_state_error_deg", 0.0, 1e-3);
    assert_near(m, "ruckig", "delay_10pct_s", 0.13491, 0.002);
    assert_near(m, "ruckig", "rise_time_s", 0.237941, 0.003);
    assert_near(m, "ruckig", "settling_time_s", 0.43, 0.01);
    assert_near(m, "ruckig", "tracking_rmse_deg", 18.964317, 0.03);

    // 输入回显（页面默认值）
    assert_eq!(out["inputs"]["desired_pos_deg"], 30.0);
    assert_eq!(out["inputs"]["desired_vel_dps"], 0.0);
    assert_eq!(out["inputs"]["initial_pos_deg"], 0.0);
    assert_eq!(out["inputs"]["initial_vel_dps"], 0.0);
    assert_eq!(out["inputs"]["end_time_s"], 1.0);
    assert_eq!(out["inputs"]["rate_max_dps"], 0.0);
    assert_eq!(out["inputs"]["accel_max_dps2"], 1100.0);
    assert_eq!(out["inputs"]["input_tc_s"], 0.15);
    assert_eq!(out["inputs"]["rate_tc_s"], 0.0);
    assert_eq!(out["params"]["ATC_ACC_Y_MAX"], 270.0);
    assert_eq!(out["target"]["pos_deg"], 30.0);
    assert_eq!(out["target"]["vel_dps"], 0.0);
    // 默认场景无 warning（无 null 指标、无忽略输入）。
    assert!(
        arr(&out["warnings"]).is_empty(),
        "the default scenario should have no warnings: {}",
        out["warnings"]
    );
    // 三条 series 的标签与字段齐全
    assert_eq!(out["series"]["sqrt"]["label"], "Sqrt (pre 4.7)");
    assert_eq!(out["series"]["scurve"]["label"], "SCurve (4.7+)");
    assert_eq!(out["series"]["ruckig"]["label"], "Minimum time");
    for method in ["sqrt", "scurve", "ruckig"] {
        for key in ["time_s", "pos_deg", "vel_dps", "accel_dps2"] {
            assert!(
                !arr(&out["series"][method][key]).is_empty(),
                "series.{method}.{key} should not be empty"
            );
        }
    }
    assert!(arr(&out["series"]["scurve"]["jerk_dps3"]).len() == 691);
    assert!(arr(&out["series"]["ruckig"]["jerk_dps3"]).len() == 204);

    // --nocapture 时打印默认结果的关键指标与序列片段，便于验收记录/前端对接。
    eprintln!("default metrics = {}", out["metrics"]);
    for method in ["sqrt", "scurve", "ruckig"] {
        let s = &out["series"][method];
        let n = arr(&s["time_s"]).len();
        let tail = |k: &str| {
            let a = arr(&s[k]);
            format!(
                "[first={} last={} len={}]",
                a.first().cloned().unwrap_or(Value::Null),
                a.last().cloned().unwrap_or(Value::Null),
                a.len()
            )
        };
        eprintln!(
            "default series.{method} (n={n}): time={} pos={} vel={} accel={}",
            tail("time_s"),
            tail("pos_deg"),
            tail("vel_dps"),
            tail("accel_dps2")
        );
    }
}
