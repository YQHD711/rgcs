//! scurve_tool 黄金回归：与真实 WebTools SCurveTool 页面（Edge headless + CDP）在同一输入下的
//! 1D S 曲线（SCurveLog）与 3D 目标轨迹（get_pos/get_vel/get_accel 全量 400 Hz 采样）对照。
//!
//! 参考元数据/容差：tests/fixtures/scurve_tool/manifest.json；各 case 的参考数组在
//! tests/fixtures/scurve_tool/<name>.json（由 .tmp/scurve-make-fixture.mjs 从真实页面采集结果生成）。
//! 参考算法：ArduPilot WebTools 6a1e594 的 SCurveTool；wpnav.wasm 由 ArduPilot f3836cf 的
//! AP_Math/SCurve.cpp + AC_WPNav.cpp 编译。RGCS 为 f32 逐式移植，详见 src/scurve_tool.rs 头注释。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use logtools::{Ctl, ToolError};
use serde_json::{Value, json};

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/scurve_tool")
}

fn run_tool(params: &Value) -> Value {
    let cancel = AtomicBool::new(false);
    let mut progress: Vec<(String, f32)> = Vec::new();
    let mut cb = |stage: &str, pct: f32| progress.push((stage.to_string(), pct));
    let mut ctl = Ctl::new(&cancel, &mut cb);
    let out =
        logtools::run("scurve_tool", None, params, &mut ctl).expect("scurve_tool should succeed");
    assert!(!progress.is_empty(), "should report progress");
    assert!(
        progress
            .iter()
            .all(|(_, p)| p.is_finite() && (0.0..=100.0).contains(p))
    );
    out
}

fn f(v: &Value) -> f64 {
    v.as_f64()
        .unwrap_or_else(|| panic!("expected a number, got {v}"))
}

fn arr(v: &Value) -> Vec<f64> {
    v.as_array()
        .unwrap_or_else(|| panic!("expected an array, got {v}"))
        .iter()
        .map(|x| {
            x.as_f64()
                .unwrap_or_else(|| panic!("array contains a non-numeric element {x}"))
        })
        .collect()
}

struct DiffStats {
    errors: Vec<String>,
    /// (series 名, 最大绝对偏差)
    maxima: Vec<(String, f64)>,
}

impl DiffStats {
    fn new() -> Self {
        Self {
            errors: Vec::new(),
            maxima: Vec::new(),
        }
    }

    fn series(&mut self, ctx: &str, name: &str, got: &[f64], exp: &[f64], tol: f64) {
        if got.len() != exp.len() {
            self.errors.push(format!(
                "{ctx} {name}: length mismatch got {} exp {}",
                got.len(),
                exp.len()
            ));
            return;
        }
        let mut max_d = 0.0f64;
        let mut worst = 0usize;
        for i in 0..got.len() {
            let d = (got[i] - exp[i]).abs();
            if d > max_d {
                max_d = d;
                worst = i;
            }
        }
        self.maxima.push((format!("{ctx} {name}"), max_d));
        if max_d > tol {
            self.errors.push(format!(
                "{ctx} {name}: max abs diff {max_d:.6} > tolerance {tol} (index {worst}: got {} exp {})",
                got[worst], exp[worst]
            ));
        }
    }

    fn scalar(&mut self, ctx: &str, name: &str, got: f64, exp: f64, tol: f64) {
        let d = (got - exp).abs();
        self.maxima.push((format!("{ctx} {name}"), d));
        if d > tol {
            self.errors.push(format!(
                "{ctx} {name}: got {got} exp {exp} diff {d:.6} > tolerance {tol}"
            ));
        }
    }
}

#[test]
fn golden_cases_match_real_webtools_page() {
    let dir = fixture_dir();
    let manifest: Value = serde_json::from_str(
        &fs::read_to_string(dir.join("manifest.json")).expect("manifest.json"),
    )
    .unwrap();
    let tol = &manifest["tolerances"];
    let tol_t_curve = f(&tol["curve_t_abs_s"]);
    let tol_pos = f(&tol["curve_pos_abs_m"]);
    let tol_vel = f(&tol["curve_vel_abs_mps"]);
    let tol_acc = f(&tol["curve_accel_abs_mps2"]);
    let tol_jerk = f(&tol["curve_jerk_abs_mps3"]);
    let tol_snap = f(&tol["curve_snap_abs_mps4"]);
    let tol_tt = f(&tol["traj_t_abs_s"]);
    let tol_tj = f(&tol["traj_jerk_abs_mps3"]);
    let tol_mt = f(&tol["metric_time_abs_s"]);
    let tol_md = f(&tol["metric_dist_abs_m"]);
    let tol_md_rel = f(&tol["metric_dist_rel"]);
    let tol_mp = f(&tol["metric_peak_abs"]);
    let tol_mp_rel = f(&tol["metric_peak_rel"]);
    let samples_abs = f(&tol["samples_abs"]);
    let reached_abs = f(&tol["reached_steps_abs"]);
    let dt = f(&manifest["capture"]["dt_s"]);

    let cases = manifest["cases"].as_array().expect("cases");
    assert!(cases.len() >= 5, "at least 5 real reference cases");
    let mut stats = DiffStats::new();
    let mut overall_bad = Vec::new();

    for c in cases {
        let name = c["name"].as_str().unwrap();
        let case: Value = serde_json::from_str(
            &fs::read_to_string(dir.join(c["file"].as_str().unwrap())).unwrap(),
        )
        .unwrap();
        let inputs = &case["inputs"];
        let reference = &case["reference"];
        let out = run_tool(inputs);
        assert_eq!(out["schema"], 1, "{name}: schema");
        assert_eq!(out["kind"], "scurve_tool", "{name}: kind");
        assert_eq!(out["log_used"], false, "{name}: log_used");
        assert!(out["warnings"].is_array(), "{name}: warnings");
        // 回显输入值：19 个参数 + 4 个航点（N/E/Up）
        for (k, v) in out["inputs"]["params"].as_object().unwrap() {
            let ev = f(inputs
                .get(k)
                .unwrap_or_else(|| panic!("{name}: fixture is missing input {k}")));
            assert!(
                (f(v) - ev).abs() < 1e-6,
                "{name}: inputs.params.{k} echo mismatch"
            );
        }
        assert_eq!(out["inputs"]["params"].as_object().unwrap().len(), 19);
        let wkeys = [
            ("P1", "first_wp_x", "first_wp_y", "first_wp_z"),
            ("P2", "curr_wp_x", "curr_wp_y", "curr_wp_z"),
            ("P3", "next_wp_x", "next_wp_y", "next_wp_z"),
            ("P4", "last_wp_x", "last_wp_y", "last_wp_z"),
        ];
        for (i, (nm, kx, ky, kz)) in wkeys.iter().enumerate() {
            let w = &out["inputs"]["waypoints"][i];
            assert_eq!(w["name"], *nm);
            assert!(
                (f(&w["north_m"]) - f(&inputs[*kx])).abs() < 1e-6,
                "{name}: {nm} north echo"
            );
            assert!(
                (f(&w["east_m"]) - f(&inputs[*ky])).abs() < 1e-6,
                "{name}: {nm} east echo"
            );
            assert!(
                (f(&w["up_m"]) - f(&inputs[*kz])).abs() < 1e-6,
                "{name}: {nm} up echo"
            );
        }

        let got_legs = out["legs"].as_array().expect("legs");
        let exp_legs = reference["legs"].as_array().expect("ref legs");
        assert_eq!(got_legs.len(), 3, "{name}: leg count");
        assert_eq!(exp_legs.len(), 3);

        for k in 0..3 {
            let gl = &got_legs[k];
            let el = &exp_legs[k];
            let ctx = format!("{name}/leg{}", k + 1);
            assert_eq!(gl["index"], (k + 1) as u64);

            // 采样数与时长：WebTools 采样数 = int(time_end/dt)+2，因此 time_end 必在
            // [(n-2)dt, (n-1)dt) 内；RGCS 的 duration_s 应落在同一区间且采样数一致。
            let n_exp = f(&el["samples_1d"]) as i64;
            let n_got = gl["samples_1d"].as_i64().expect("samples_1d");
            assert!(
                (n_got - n_exp).abs() <= samples_abs as i64,
                "{ctx} samples_1d got {n_got} exp {n_exp}"
            );
            let dur = f(&gl["duration_s"]);
            assert!(
                dur >= (n_got - 2) as f64 * dt - 1e-4 && dur < (n_got - 1) as f64 * dt + 1e-4,
                "{ctx} duration_s={dur} is incompatible with sample count n={n_got} (should be approx. time_end)"
            );
            stats.scalar(&ctx, "t0_s", f(&gl["t0_s"]), f(&el["t0_s"]), tol_t_curve);
            stats.scalar(
                &ctx,
                "distance_m",
                f(&gl["distance_m"]),
                f(&el["distance_m"]),
                tol_md,
            );

            // 峰值（在 RGCS 完整曲线上求；参考同样在完整曲线上求）
            for (p, t) in [
                (
                    "speed_mps",
                    tol_mp.max(tol_mp_rel * f(&el["peaks"]["speed_mps"]).abs()),
                ),
                (
                    "accel_mps2",
                    tol_mp.max(tol_mp_rel * f(&el["peaks"]["accel_mps2"]).abs()),
                ),
                (
                    "jerk_mps3",
                    tol_jerk.max(tol_mp_rel * f(&el["peaks"]["jerk_mps3"]).abs()),
                ),
                (
                    "snap_mps4",
                    tol_snap.max(tol_mp_rel * f(&el["peaks"]["snap_mps4"]).abs()),
                ),
            ] {
                stats.scalar(
                    &ctx,
                    &format!("peaks.{p}"),
                    f(&gl["peaks"][p]),
                    f(&el["peaks"][p]),
                    t,
                );
            }

            let gc = &gl["curve"];
            let ec = &el["curve"];
            let len_exp = ec["t_s"].as_array().unwrap().len();
            assert!(
                len_exp <= 2000,
                "reference curve is already decimated to <= 2000"
            );
            for (field, t) in [
                ("t_s", tol_t_curve),
                ("pos_m", tol_pos),
                ("vel_mps", tol_vel),
                ("accel_mps2", tol_acc),
                ("jerk_mps3", tol_jerk),
                ("snap_mps4", tol_snap),
            ] {
                let gv = arr(&gc[field]);
                assert!(
                    gv.len() <= 2000,
                    "{ctx} {field} should have <= 2000 points after decimation"
                );
                stats.series(&ctx, field, &gv, &arr(&ec[field]), t);
            }
            // 末点时间应落在参考末点时间附近（f32 累加漂移被保留）
            let glast = *arr(&gc["t_s"]).last().unwrap();
            let elast = *arr(&ec["t_s"]).last().unwrap();
            stats.scalar(&ctx, "last_t_s", glast, elast, tol_t_curve);
        }

        // 3D 轨迹
        let gtr = &out["trajectory"];
        let etr = &reference["trajectory"];
        let n_got3 = gtr["samples"].as_i64().unwrap();
        let n_exp3 = etr["samples"].as_i64().unwrap();
        assert!(
            (n_got3 - n_exp3).abs() <= samples_abs as i64,
            "{name} trajectory.samples got {n_got3} exp {n_exp3}"
        );
        let ctx = format!("{name}/trajectory");
        for (field, t) in [
            ("t_s", tol_tt),
            ("pos_n_m", tol_pos),
            ("pos_e_m", tol_pos),
            ("pos_up_m", tol_pos),
            ("pos_d_m", tol_pos),
            ("vel_n_mps", tol_vel),
            ("vel_e_mps", tol_vel),
            ("vel_d_mps", tol_vel),
            ("vel_mps", tol_vel),
            ("accel_n_mps2", tol_acc),
            ("accel_e_mps2", tol_acc),
            ("accel_d_mps2", tol_acc),
            ("accel_mps2", tol_acc),
            ("jerk_mps3", tol_tj),
        ] {
            let gv = arr(&gtr[field]);
            assert!(
                gv.len() <= 2000,
                "{ctx} {field} should have <= 2000 points after decimation"
            );
            stats.series(&ctx, field, &gv, &arr(&etr[field]), t);
        }
        // leg 标记：应在到达事件处切换
        let gleg: Vec<f64> = arr(&gtr["leg"]);
        let eleg: Vec<f64> = arr(&etr["leg"]);
        if gleg.len() == eleg.len() {
            let mut leg_mismatch = 0usize;
            for i in 0..gleg.len() {
                if gleg[i] != eleg[i] {
                    leg_mismatch += 1;
                }
            }
            assert_eq!(
                leg_mismatch, 0,
                "{ctx} leg marker mismatch count {leg_mismatch}"
            );
        } else {
            stats.errors.push(format!("{ctx} leg length mismatch"));
        }

        // 指标
        let gm = &out["metrics"];
        let em = &reference["metrics"];
        assert_eq!(gm["legs"], 3);
        assert_eq!(gm["legs_completed"], 3, "{name}: legs_completed");
        assert_eq!(gm["hit_time_limit"], false, "{name}: hit_time_limit");
        stats.scalar(
            &format!("{name}/metrics"),
            "total_time_s",
            f(&gm["total_time_s"]),
            f(&em["total_time_s"]),
            tol_mt,
        );
        let td_g = f(&gm["trajectory_distance_m"]);
        let td_e = f(&em["trajectory_distance_m"]);
        stats.scalar(
            &format!("{name}/metrics"),
            "trajectory_distance_m",
            td_g,
            td_e,
            tol_md.max(tol_md_rel * td_e.abs()),
        );
        for p in [
            "peak_speed_mps",
            "peak_accel_mps2",
            "peak_jerk_mps3",
            "peak_climb_mps",
            "peak_descent_mps",
            "peak_horizontal_speed_mps",
        ] {
            let gv = f(&gm[p]);
            let ev = f(&em[p]);
            stats.scalar(
                &format!("{name}/metrics"),
                p,
                gv,
                ev,
                tol_mp.max(tol_mp_rel * ev.abs()),
            );
        }
        let gr: Vec<f64> = arr(&gm["reached_steps"]);
        let er: Vec<f64> = arr(&em["reached_steps"]);
        assert_eq!(
            gr.len(),
            er.len(),
            "{name}: reached_steps length got {gr:?} exp {er:?}"
        );
        for (a, b) in gr.iter().zip(er.iter()) {
            assert!(
                (a - b).abs() <= reached_abs,
                "{name}: reached_steps got {gr:?} exp {er:?}"
            );
        }
        assert_eq!(gm["leg_switch_steps"], gm["reached_steps"]);

        // mission_distance_m = 三段航点 3D 弦长之和（理论值）
        let wp = &out["inputs"]["waypoints"];
        let mut mission = 0.0;
        for k in 0..3 {
            let a = &wp[k];
            let b = &wp[k + 1];
            let dn = f(&b["north_m"]) - f(&a["north_m"]);
            let de = f(&b["east_m"]) - f(&a["east_m"]);
            let du = f(&b["up_m"]) - f(&a["up_m"]);
            mission += (dn * dn + de * de + du * du).sqrt();
        }
        stats.scalar(
            &format!("{name}/metrics"),
            "mission_distance_m",
            f(&gm["mission_distance_m"]),
            mission,
            1e-3,
        );
        // path_time_sum_s ≈ sum(duration_s) ≈ sum(last local + drift)；只做内部一致性检查
        let sum_dur: f64 = got_legs.iter().map(|l| f(&l["duration_s"])).sum();
        stats.scalar(
            &format!("{name}/metrics"),
            "path_time_sum_s(self-consistent)",
            f(&gm["path_time_sum_s"]),
            sum_dur,
            1e-4,
        );

        overall_bad.push(name.to_string());
    }

    // 打印各序列最大偏差（--nocapture 可见），便于审阅容差余量。
    // 打印各序列最大绝对偏差（--nocapture 可见），便于审阅容差余量。
    let mut sorted = stats.maxima.clone();
    sorted.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    eprintln!("== scurve_tool golden max abs deviation Top 15 ==");
    for (k, d) in sorted.iter().take(15) {
        if *d > 0.0 {
            eprintln!("  {k}: {d:.9}");
        }
    }
    eprintln!("cases checked: {}", overall_bad.join(", "));
    assert!(
        stats.errors.is_empty(),
        "golden comparison failed ({} items):\n{}",
        stats.errors.len(),
        stats.errors.join("\n")
    );
}

#[test]
fn defaults_and_direction_sanity() {
    // 空参数 = 页面默认值；检查核心运动学量（与真实参考默认 case 的物理量一致）。
    let out = run_tool(&json!({}));
    assert_eq!(out["schema"], 1);
    let wp = out["inputs"]["waypoints"].as_array().unwrap();
    assert_eq!(wp.len(), 4);
    assert_eq!(f(&wp[0]["north_m"]), 0.0);
    assert_eq!(f(&wp[0]["up_m"]), 300.0);
    assert_eq!(f(&wp[3]["east_m"]), 250.0);
    assert_eq!(f(&out["kinematics"]["wp_speed_mps"]), 10.0);
    assert_eq!(f(&out["kinematics"]["wp_radius_m"]), 50.0);
    // ATC_RATE_*_MAX=0（禁用）→ jerk_max = WP_JERK = 1；snap = J*pi/(2*0.15)*0.5。
    assert!((f(&out["kinematics"]["jerk_max_mps3"]) - 1.0).abs() < 1e-6);
    assert!((f(&out["kinematics"]["snap_max_mps4"]) - 5.235988).abs() < 1e-5);
    assert_eq!(out["kinematics"]["att_rate_limit_jerk_mps3"], Value::Null);
    assert_eq!(out["kinematics"]["jerk_limited_by_attitude"], false);

    let legs = out["legs"].as_array().unwrap();
    // 三段 3D 弦长：|P1->P2| = 450，|P2->P3| = sqrt(128025)，|P3->P4| = sqrt(47125)。
    let dists: Vec<f64> = legs.iter().map(|l| f(&l["distance_m"])).collect();
    assert!((dists[0] - 450.0).abs() < 1e-3);
    assert!((dists[1] - 128025f64.sqrt()).abs() < 1e-3);
    assert!((dists[2] - 47125f64.sqrt()).abs() < 1e-3);

    // Leg1：沿 P1→P2 方向（水平 424.264 m、下降 150 m），下降限速 1.5 m/s → 沿轨 4.5 m/s；
    // 参考页面实测 1D 峰值速度 4.5 m/s、峰值加速度 ≈1.9766 m/s²、峰值 jerk 1.0。
    assert!((f(&legs[0]["peaks"]["speed_mps"]) - 4.5).abs() < 1e-3);
    assert!((f(&legs[0]["peaks"]["accel_mps2"]) - 1.9766).abs() < 5e-3);
    assert!((f(&legs[0]["peaks"]["jerk_mps3"]) - 1.0).abs() < 1e-3);
    // 1D 曲线末点位移 ≈ 航段长度、末速度 ≈ 0；起终点速度均为 0。
    let c0 = &legs[0]["curve"];
    let c0p = arr(&c0["pos_m"]);
    let c0v = arr(&c0["vel_mps"]);
    assert!((c0p[0] - 0.0).abs() < 1e-6);
    assert!((c0v[0] - 0.0).abs() < 1e-6);
    assert!((c0p[c0p.len() - 1] - 450.0).abs() < 0.05);
    assert!(c0v[c0v.len() - 1].abs() < 0.05);
    // 末段 3D 位置 ≈ P4（NED: 100,250,-80），速度归零。
    let tr = &out["trajectory"];
    let pn = arr(&tr["pos_n_m"]);
    let pe = arr(&tr["pos_e_m"]);
    let pu = arr(&tr["pos_up_m"]);
    let vm = arr(&tr["vel_mps"]);
    assert!((pn[pn.len() - 1] - 100.0).abs() < 0.05);
    assert!((pe[pe.len() - 1] - 250.0).abs() < 0.05);
    assert!((pu[pu.len() - 1] - 80.0).abs() < 0.05);
    assert!(vm[vm.len() - 1].abs() < 0.05);
    // 3D 轨迹起点 ≈ P1（NED: 0,0,-300）。
    assert!(pn[0].abs() < 0.1 && pe[0].abs() < 0.1 && (pu[0] - 300.0).abs() < 0.1);
    // 指标与 3D 采样自洽
    let m = &out["metrics"];
    let n = tr["samples"].as_u64().unwrap() as f64;
    assert!((f(&m["total_time_s"]) - n * 0.0025).abs() < 1e-3);
    assert_eq!(m["reached_steps"].as_array().unwrap().len(), 3);
    assert_eq!(m["legs_completed"], 3);
    assert_eq!(m["hit_time_limit"], false);
}

#[test]
fn straight_line_physics_is_kinematically_consistent() {
    // 纯水平直线、足够长：应达到 WP_SPD 巡航；加速/减速对称。
    let out = run_tool(&json!({
        "first_wp_x": 0.0, "first_wp_y": 0.0, "first_wp_z": 50.0,
        "curr_wp_x": 200.0, "curr_wp_y": 0.0, "curr_wp_z": 50.0,
        "next_wp_x": 400.0, "next_wp_y": 0.0, "next_wp_z": 50.0,
        "last_wp_x": 600.0, "last_wp_y": 0.0, "last_wp_z": 50.0,
        "WP_SPD": 10.0, "WP_ACC": 2.5, "WP_JERK": 1.0, "WP_ACC_CNR": 0.0
    }));
    let legs = out["legs"].as_array().unwrap();
    for (k, l) in legs.iter().enumerate() {
        let c = &l["curve"];
        let t = arr(&c["t_s"]);
        let p = arr(&c["pos_m"]);
        let v = arr(&c["vel_mps"]);
        let a = arr(&c["accel_mps2"]);
        let j = arr(&c["jerk_mps3"]);
        assert!(t.len() <= 2000);
        // 1D 曲线局部时间单调、位置单调不减（允许 f32 舍入的极小回退）
        for i in 1..t.len() {
            assert!(t[i] >= t[i - 1], "leg{} time is not monotonic", k + 1);
            assert!(p[i] >= p[i - 1] - 1e-4, "leg{} pos is not monotonic", k + 1);
        }
        // 峰值：巡航速度 = WP_SPD；jerk ≤ 1；Snap ≈ 5.236
        assert!((f(&l["peaks"]["speed_mps"]) - 10.0).abs() < 0.01);
        assert!(f(&l["peaks"]["jerk_mps3"]) <= 1.001);
        assert!((f(&l["peaks"]["snap_mps4"]) - 5.235988).abs() < 0.05);
        // 峰值加速度不超过沿轨加速度上限 2.5（S 曲线在 200 m 内可达到满加速）
        assert!((f(&l["peaks"]["accel_mps2"]) - 2.5).abs() < 0.01);
        // 起终点 0 速；末点位置 ≈ 200 m
        assert!(v[0].abs() < 1e-6 && a[0].abs() < 1e-6);
        assert!(v[v.len() - 1].abs() < 0.05);
        assert!((p[p.len() - 1] - 200.0).abs() < 0.05);
        // jerk 始终在 ±1（含数值毛刺）
        assert!(
            j.iter().all(|x| x.abs() <= 1.02),
            "leg{} jerk out of range",
            k + 1
        );
    }
    // 20 m 短段：达不到满加速（加速度受限）；仍应走完 20 m。
    let out2 = run_tool(&json!({
        "first_wp_x": 0.0, "first_wp_y": 0.0, "first_wp_z": 50.0,
        "curr_wp_x": 20.0, "curr_wp_y": 0.0, "curr_wp_z": 50.0,
        "next_wp_x": 40.0, "next_wp_y": 0.0, "next_wp_z": 50.0,
        "last_wp_x": 60.0, "last_wp_y": 0.0, "last_wp_z": 50.0,
        "WP_ACC": 2.5, "WP_JERK": 1.0, "WP_ACC_CNR": 0.0
    }));
    let l0 = &out2["legs"][0];
    assert!(f(&l0["peaks"]["accel_mps2"]) < 2.5);
    assert!(f(&l0["peaks"]["speed_mps"]) < 10.0);
    let p0 = arr(&l0["curve"]["pos_m"]);
    assert!((p0[p0.len() - 1] - 20.0).abs() < 0.05);
}

#[test]
fn optional_log_is_ignored_and_bad_params_are_rejected() {
    // 本工具是纯参数型：传 None 即可；非对象 params → BadParams。
    let cancel = AtomicBool::new(false);
    let mut cb = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut cb);
    let err = logtools::run("scurve_tool", None, &json!([]), &mut ctl).unwrap_err();
    assert!(
        matches!(err, ToolError::BadParams(_)),
        "non-object params should yield BadParams"
    );
    assert_eq!(err.code(), "bad_params");

    // 非法参数应给出中文 BadParams，而不是 panic。
    let bad_cases: Vec<(Value, &str)> = vec![
        (json!({"WP_SPD": 0}), "WP_SPD"),
        (json!({"WP_SPD": -1}), "WP_SPD"),
        (json!({"WP_SPD_UP": 0}), "WP_SPD_UP"),
        (json!({"WP_SPD_DN": 0}), "WP_SPD_DN"),
        (json!({"WP_ACC_Z": 0}), "WP_ACC_Z"),
        (json!({"WP_JERK": 0}), "WP_JERK"),
        (json!({"WP_ACC": -1}), "WP_ACC"),
        (json!({"WP_ACC_CNR": -1}), "WP_ACC_CNR"),
        (json!({"WP_RADIUS_M": -1}), "WP_RADIUS_M"),
        (json!({"ATC_RATE_R_MAX": -1}), "ATC_RATE_R_MAX"),
        (json!({"ATC_ACC_P_MAX": -1}), "ATC_ACC_P_MAX"),
        (json!({"ATC_INPUT_TC": -0.1}), "ATC_INPUT_TC"),
        (json!({"PSC_NE_POS_P": 0}), "PSC_NE_POS_P"),
        (json!({"WP_SPD": "abc"}), "WP_SPD"),
        (json!({"WP_SPD": "NaN"}), "WP_SPD"),
        (json!({"WP_SPD": [1]}), "WP_SPD"),
        (json!({"max_points": 1}), "max_points"),
        (json!({"max_points": 2001}), "max_points"),
        (json!({"max_points": 10.5}), "max_points"),
        (json!({"first_wp_x": 2.0e6}), "first_wp_x"),
    ];
    for (p, what) in bad_cases {
        let cancel = AtomicBool::new(false);
        let mut cb = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut cb);
        let err = i18n::with_locale(i18n::Locale::En, || {
            logtools::run("scurve_tool", None, &p, &mut ctl).unwrap_err()
        });
        assert_eq!(err.code(), "bad_params", "{what}: {err}");
        let msg = err.to_string();
        assert!(!msg.is_empty(), "{what}: error message is empty");
        assert!(
            !msg.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "{what}: English error message must not contain CJK: {msg}"
        );
    }

    // 数字字符串可接受（WebTools 表单值是字符串）；取消在长循环中生效。
    let p = json!({"WP_SPD": "12.5", "WP_ACC": "3.0", "max_points": 50});
    let out = run_tool(&p);
    assert_eq!(f(&out["inputs"]["params"]["WP_SPD"]), 12.5);
    assert!(arr(&out["legs"][0]["curve"]["t_s"]).len() <= 50);
    assert!(arr(&out["trajectory"]["t_s"]).len() <= 50);

    let cancel = AtomicBool::new(true);
    let mut cb = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut cb);
    let err = logtools::run("scurve_tool", None, &json!({}), &mut ctl).unwrap_err();
    assert_eq!(err.code(), "cancelled");
}

#[test]
fn clamps_and_fallbacks_are_reported_in_warnings() {
    // WP_SPD < 0.01 → 夹到 0.01；WP_RADIUS_M < 0.05 → 夹到 0.05；ATC_INPUT_TC < 0.1 → 按 0.1。
    let out = run_tool(&json!({
        "WP_SPD": 0.005, "WP_RADIUS_M": 0.01, "ATC_INPUT_TC": 0.02,
        "WP_ACC": 0.0, "WP_ACC_CNR": 0.0,
        "WP_SPD_UP": 1.0, "WP_SPD_DN": 1.0,
        "first_wp_x": 0.0, "first_wp_y": 0.0, "first_wp_z": 20.0,
        "curr_wp_x": 10.0, "curr_wp_y": 0.0, "curr_wp_z": 20.0,
        "next_wp_x": 20.0, "next_wp_y": 0.0, "next_wp_z": 20.0,
        "last_wp_x": 30.0, "last_wp_y": 0.0, "last_wp_z": 20.0
    }));
    let warnings: Vec<String> = out["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_string())
        .collect();
    let joined = warnings.join("\n");
    assert!(
        joined.contains("WP_SPD"),
        "should warn about WP_SPD clamping: {joined}"
    );
    assert!(
        joined.contains("WP_RADIUS_M"),
        "should warn about WP_RADIUS_M clamping: {joined}"
    );
    assert!(
        joined.contains("ATC_INPUT_TC"),
        "should warn about ATC_INPUT_TC: {joined}"
    );
    assert!(
        joined.contains("WP_ACC=0"),
        "should warn about the WP_ACC fallback: {joined}"
    );
    assert!(
        joined.contains("WP_ACC_CNR=0"),
        "should warn about the WP_ACC_CNR fallback: {joined}"
    );
    assert_eq!(f(&out["kinematics"]["wp_speed_mps"]), 0.01);
    assert_eq!(f(&out["kinematics"]["wp_radius_m"]), 0.05);
    assert_eq!(f(&out["kinematics"]["accel_max_mps2"]), 2.5);
    assert_eq!(f(&out["kinematics"]["corner_accel_mps2"]), 5.0);
    assert_eq!(out["kinematics"]["wp_acc_fallback_used"], true);
    assert_eq!(out["kinematics"]["wp_acc_cnr_fallback_used"], true);

    // 姿态限幅真正起作用：jerk 被角速率限幅约束、snap 被角加速度限幅约束。
    let out = run_tool(&json!({
        "ATC_RATE_R_MAX": 30.0, "ATC_RATE_P_MAX": 30.0,
        "ATC_ACC_R_MAX": 200.0, "ATC_ACC_P_MAX": 200.0,
        "ATC_INPUT_TC": 0.15, "WP_JERK": 10.0, "WP_ACC": 3.0, "WP_SPD": 12.0
    }));
    let kin = &out["kinematics"];
    // 30 deg/s = 0.5236 rad/s × 9.80665 = 5.1347 m/s³（< WP_JERK=10）
    assert!(
        (f(&kin["jerk_max_mps3"]) - 5.1347).abs() < 1e-3,
        "jerk={}",
        kin["jerk_max_mps3"]
    );
    assert_eq!(kin["jerk_limited_by_attitude"], true);
    assert!((f(&kin["att_rate_limit_jerk_mps3"]) - 5.1347).abs() < 1e-3);
    // 200 deg/s² = 3.49066 rad/s² × g = 34.230 m/s⁴ → snap 先为 J*pi/(2*0.15)=53.77，被 34.23 限制，
    // 再 ×0.5 = 17.115。
    assert!(
        (f(&kin["snap_max_mps4"]) - 17.115).abs() < 0.02,
        "snap={}",
        kin["snap_max_mps4"]
    );
    assert_eq!(kin["snap_limited_by_attitude"], true);
    let warnings: Vec<String> = out["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_string())
        .collect();
    let joined = warnings.join("\n");
    assert!(
        joined.contains("jerk"),
        "should warn about jerk clamping: {joined}"
    );
    assert!(
        joined.contains("snap"),
        "should warn about snap clamping: {joined}"
    );
    // 峰值不应超过生效的 jerk/snap 限幅（1D 曲线解析值；3D 差分可能在段边界略超）
    let l = &out["legs"][0];
    assert!(f(&l["peaks"]["jerk_mps3"]) <= 5.1347 + 1e-3);
    assert!(f(&l["peaks"]["snap_mps4"]) <= 17.115 + 0.05);
}

#[test]
fn max_points_and_output_shape_are_bounded() {
    // 默认 2000 点上限：默认 case 的全量 3D 采样 70063 → 抽稀为 2000 点，首位与末位保留。
    let out = run_tool(&json!({"max_points": 2000}));
    let tr = &out["trajectory"];
    assert_eq!(tr["samples"].as_u64().unwrap(), 70063);
    for field in [
        "t_s",
        "pos_n_m",
        "pos_up_m",
        "vel_mps",
        "accel_mps2",
        "jerk_mps3",
        "leg",
    ] {
        assert_eq!(
            arr(&tr[field]).len(),
            2000,
            "trajectory.{field} should decimate to 2000"
        );
    }
    let t = arr(&tr["t_s"]);
    assert!((t[0] - 0.0025).abs() < 1e-6);
    assert!((t[t.len() - 1] - 70063.0 * 0.0025).abs() < 1e-6);
    assert_eq!(tr["leg"][0], 1);
    assert_eq!(tr["leg"][1999], 3);
    // 每个 leg 的 1D 曲线也 ≤2000，且首末时间对应起点与结束。
    for l in out["legs"].as_array().unwrap() {
        for field in [
            "t_s",
            "pos_m",
            "vel_mps",
            "accel_mps2",
            "jerk_mps3",
            "snap_mps4",
        ] {
            assert_eq!(arr(&l["curve"][field]).len(), 2000);
        }
        assert!(l["samples_1d"].as_u64().unwrap() > 2000);
    }
    // 小 max_points：每个序列都 ≤ 指定值，且包含首尾。
    let out = run_tool(&json!({"max_points": 17}));
    let t = arr(&out["trajectory"]["t_s"]);
    assert_eq!(t.len(), 17);
    let p = arr(&out["trajectory"]["pos_n_m"]);
    assert!((p[0]).abs() < 0.1);
    assert!((p[16] - 100.0).abs() < 0.05);
    for l in out["legs"].as_array().unwrap() {
        assert_eq!(arr(&l["curve"]["t_s"]).len(), 17);
    }
    // 输出必须能被 JSON 序列化（无 NaN/Infinity）。
    let text = serde_json::to_string(&out).unwrap();
    assert!(!text.contains("NaN") && !text.contains("inf"));
}

#[test]
fn zero_length_legs_do_not_panic() {
    // P1==P2：第一段零长度（WebTools 也会立即判定到达）；应正常返回并给出 warning。
    let out = run_tool(&json!({
        "first_wp_x": 0.0, "first_wp_y": 0.0, "first_wp_z": 50.0,
        "curr_wp_x": 0.0, "curr_wp_y": 0.0, "curr_wp_z": 50.0,
        "next_wp_x": 50.0, "next_wp_y": 0.0, "next_wp_z": 50.0,
        "last_wp_x": 100.0, "last_wp_y": 0.0, "last_wp_z": 50.0
    }));
    assert_eq!(
        out["legs"][0]["samples_1d"], 2,
        "a zero-length leg's 1D curve has two points at t=0 and t=dt"
    );
    assert_eq!(f(&out["legs"][0]["duration_s"]), 0.0);
    assert_eq!(out["metrics"]["legs_completed"], 3);
    let warnings: Vec<String> = out["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_string())
        .collect();
    let joined = warnings.join("\n");
    assert!(
        joined.contains(&i18n::tr!("be.lt_kin.scurve.leg_zero_length", "leg" => 1)),
        "should warn about the zero-length leg: {joined}"
    );
    // 后面两段正常走完：末点 ≈ P4。
    let pn = arr(&out["trajectory"]["pos_n_m"]);
    assert!((pn[pn.len() - 1] - 100.0).abs() < 0.05);

    // 所有航点重合：不应 panic / 死循环（应在 1000 s 上限内立即到达）。
    let out = run_tool(&json!({
        "first_wp_x": 5.0, "first_wp_y": 5.0, "first_wp_z": 20.0,
        "curr_wp_x": 5.0, "curr_wp_y": 5.0, "curr_wp_z": 20.0,
        "next_wp_x": 5.0, "next_wp_y": 5.0, "next_wp_z": 20.0,
        "last_wp_x": 5.0, "last_wp_y": 5.0, "last_wp_z": 20.0
    }));
    assert_eq!(out["metrics"]["hit_time_limit"], false);
    assert_eq!(
        out["trajectory"]["samples"].as_u64().unwrap(),
        3,
        "three zero-length legs each arrive in 1 step"
    );
    let pn = arr(&out["trajectory"]["pos_n_m"]);
    assert!((pn[0] - 5.0).abs() < 1e-3);
}
