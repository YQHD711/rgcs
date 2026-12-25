//! AirspeedFit 黄金回归：真实 WebTools AirspeedFit @ 6a1e594 的输出对照。
//!
//! 参考生成（详见 fixtures/airspeed_fit/golden.json 的 meta）：
//! - 上游 G:/RGCS/.tmp/webtools-upstream（commit 6a1e594）的 AirspeedFit/ 与 Libraries/，modules 用
//!   G:/RGCS/.tmp/webtools-mirror 补齐；参考站点 G:/RGCS/.tmp/ref-web-filterreview 是完整副本（21.9 MB）。
//! - Edge headless + CDP 真实加载 AirspeedFit/index.html，经 #fileItem 上传 sample.bin；
//!   参考运行强制 fetch 失败（Open-Meteo 不可用）→ 页面回退 ISA（ground_temp=ISA@field_elevation
//!   toFixed(0)=12），与离线 WebTools 行为一致。提取 window 里的 ASP_Data/combined/fit_result、
//!   sensor_series()、DOM（参数输入框/温度调试/告警）与 Save Parameters 捕获的 .param 文本。
//! - 输入日志：data/logs/sample.bin（3887104 B，sha256 d85c4165…03f；本机唯一有 ARSP 实例数据的
//!   真实日志；其余样本 ARSP 无实例数据，WebTools 也报 No airspeed (ARSP) data in log）。
//!   测试从唯一真源 tests/fixtures/_shared/logs/sample.bin 读取（来源/大小/SHA-256 见该目录 README）。
//! - 5 个真实参考用例：default（自动窗+ISA+默认 q）、window_custom_temp（130..220 s、15 ℃）、
//!   q_low（q=10^-2.7）、q_high（q=10^-0.5）、ekf_core1（XKF1 core 1）。
//!
//! 容差见 golden.meta.tolerance（ratio 1e-6、k 1e-7、stderr 1e-5、风速/曲线 1e-5、RMS 1e-6、
//! 航向离散 1e-4、时间 1e-9、温度 1e-9、高程 1e-6）。实测最大差见各断言；算法与上游逐点同构，
//! 差别只来自 f64 求和顺序 / 3x3 线性解（高斯消元 vs ml-matrix LU）。
//!
//! 已知有意差异（不影响这 5 个黄金用例）：
//! - Open-Meteo 不联网（参考也强制断网 → ISA）；METAR/设备名解码未移植。
//! - 非有限值保护：上游可能输出 NaN；本实现跳过非有限样本/字段写 null 并告警。
//! - 告警文本为中文改写并附结构化布尔字段；黄金用例均无告警。
//! - n_keep < 4 时返回 status="insufficient_samples"（上游保留旧结果/DOM 显示 not enough samples）。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use logtools::airspeed_fit;
use logtools::{Ctl, ToolError};
use serde_json::{Value, json};

mod common;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/airspeed_fit")
}

fn golden() -> Value {
    let text = fs::read_to_string(dir().join("golden.json")).expect("read golden.json");
    serde_json::from_str(&text).expect("parse golden.json")
}

fn load_log() -> logparse::LogFile {
    logparse::parse_file(&common::shared_log("sample.bin")).expect("parse shared sample.bin")
}

fn run_with(log: &logparse::LogFile, params: &Value) -> Result<Value, ToolError> {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    airspeed_fit::run(log, params, &mut ctl)
}

fn f(v: &Value, label: &str) -> f64 {
    v.as_f64()
        .unwrap_or_else(|| panic!("{label}: expected a number, got {v}"))
}

fn close(actual: f64, expected: f64, tol: f64, label: &str) {
    let d = (actual - expected).abs();
    assert!(
        d <= tol,
        "{label}: actual={actual} expected={expected} diff={d} > tol {tol}"
    );
}

/// 参考 DOM 输入值是字符串（如 "12" / "125"），数字或字符串都接受。
fn fs(v: &Value, label: &str) -> f64 {
    match v {
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .unwrap_or_else(|_| panic!("{label}: not a numeric string {s:?}")),
        _ => f(v, label),
    }
}

fn arr<'a>(v: &'a Value, label: &str) -> &'a Vec<Value> {
    v.as_array()
        .unwrap_or_else(|| panic!("{label}: expected an array, got {v}"))
}

fn arr_close(actual: &Value, expected: &Value, tol: f64, label: &str) {
    let a = arr(actual, label);
    let e = arr(expected, &format!("{label} (golden)"));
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
        let x = f(av, &format!("{label}[{i}]"));
        let y = f(ev, &format!("{label} golden[{i}]"));
        let d = (x - y).abs();
        if d > worst {
            worst = d;
            worst_i = i;
        }
        assert!(
            d <= tol,
            "{label}[{i}]: actual={x} expected={y} diff={d} > tol {tol}"
        );
    }
    let _ = (worst, worst_i);
}

/// 从参考页面温度调试文本里取 "Density altitude: 474 m" / "Avg EAS2TAS: +2.5%" 的数值。
fn extract_between(text: &str, prefix: &str, suffix: &str) -> Option<f64> {
    let start = text.find(prefix)? + prefix.len();
    let rest = &text[start..];
    let end = rest.find(suffix)?;
    rest[..end].trim().parse::<f64>().ok()
}

fn assert_all_finite(v: &Value, path: &str) {
    match v {
        Value::Number(n) => assert!(
            n.as_f64().map(|x| x.is_finite()).unwrap_or(false),
            "{path}: non-finite number {n}"
        ),
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                assert_all_finite(x, &format!("{path}[{i}]"));
            }
        }
        Value::Object(m) => {
            for (k, x) in m {
                assert_all_finite(x, &format!("{path}.{k}"));
            }
        }
        _ => {}
    }
}

#[test]
fn golden_airspeed_fit_matches_real_webtools() {
    let g = golden();
    let log = load_log();
    let tol = &g["meta"]["tolerance"];
    let t_ratio = f(&tol["ratio_abs"], "tol.ratio_abs");
    let t_k = f(&tol["k_abs"], "tol.k_abs");
    let t_stderr = f(&tol["ratio_stderr_abs"], "tol.ratio_stderr_abs");
    let t_wind = f(&tol["wind_abs"], "tol.wind_abs");
    let t_series = f(&tol["series_abs"], "tol.series_abs");
    let t_rms = f(&tol["rms_abs"], "tol.rms_abs");
    let t_spread = f(&tol["spread_abs"], "tol.spread_abs");
    let t_time = f(&tol["time_abs"], "tol.time_abs");
    let t_temp = f(&tol["temp_abs"], "tol.temp_abs");
    let t_elev = f(&tol["elevation_abs"], "tol.elevation_abs");
    let t_tas = f(&tol["tas_abs"], "tol.tas_abs");

    let case_names = [
        "default",
        "window_custom_temp",
        "q_low",
        "q_high",
        "ekf_core1",
    ];
    for name in case_names {
        let c = &g["cases"][name];
        let params = &c["params"];
        let e = &c["expected"];
        let r = run_with(&log, params).unwrap_or_else(|err| panic!("case {name}: {err:?}"));
        assert_all_finite(&r, &format!("case {name}"));
        assert_eq!(r["schema"], json!(1), "{name}: schema");
        assert_eq!(r["kind"], json!("airspeed_fit"), "{name}: kind");
        assert_eq!(r["status"], json!("ok"), "{name}: status");
        let p = |key: &str| -> &Value { &params[key] };
        let has_custom_temp = p("ground_temp_c").is_number();
        let expected_source = if name == "window_custom_temp" || has_custom_temp {
            "custom"
        } else {
            "isa"
        };
        assert_eq!(
            r["temperature"]["source"],
            json!(expected_source),
            "{name}: temperature.source"
        );

        // ---- 时间窗与窗口取整 ----
        let exp_ts: f64 = e["ui"]["time_start"].as_str().unwrap().parse().unwrap();
        let exp_te: f64 = e["ui"]["time_end"].as_str().unwrap().parse().unwrap();
        close(
            f(&r["time_window"]["start_s"], "start_s"),
            exp_ts,
            t_time,
            &format!("{name}: time_window.start_s"),
        );
        close(
            f(&r["time_window"]["end_s"], "end_s"),
            exp_te,
            t_time,
            &format!("{name}: time_window.end_s"),
        );
        assert_eq!(
            r["time_window"]["auto"],
            json!(name != "window_custom_temp"),
            "{name}: auto flag"
        );

        // ---- 日志/源/时间窗自动值 ----
        let el = &e["log"];
        let rl = &r["log"];
        close(
            f(&rl["start_time_s"], "log.start"),
            f(&el["start_time"], "el.start"),
            t_time,
            &format!("{name}: log.start_time_s"),
        );
        close(
            f(&rl["end_time_s"], "log.end"),
            f(&el["end_time"], "el.end"),
            t_time,
            &format!("{name}: log.end_time_s"),
        );
        close(
            f(&rl["flight_lo_s"], "log.flo"),
            f(&el["flight_lo"], "el.flo"),
            t_time,
            &format!("{name}: log.flight_lo_s"),
        );
        close(
            f(&rl["flight_hi_s"], "log.fhi"),
            f(&el["flight_hi"], "el.fhi"),
            t_time,
            &format!("{name}: log.flight_hi_s"),
        );
        close(
            f(&rl["field_elevation_m"], "log.fe"),
            f(&el["field_elevation"], "el.fe"),
            t_elev,
            &format!("{name}: log.field_elevation_m"),
        );
        close(
            f(&rl["field_time_s"], "log.ft"),
            f(&el["field_time"], "el.ft"),
            t_time,
            &format!("{name}: log.field_time_s"),
        );
        close(
            f(&rl["takeoff"]["lat"], "takeoff.lat"),
            f(&el["takeoff"]["lat"], "el.takeoff.lat"),
            1e-7,
            &format!("{name}: takeoff.lat"),
        );
        close(
            f(&rl["takeoff"]["lng"], "takeoff.lng"),
            f(&el["takeoff"]["lng"], "el.takeoff.lng"),
            1e-7,
            &format!("{name}: takeoff.lng"),
        );
        assert_eq!(rl["baro_samples"], el["baro_n"], "{name}: baro_samples");
        assert_eq!(rl["pos_samples"], el["pos_n"], "{name}: pos_samples");
        assert_eq!(
            r["sensors"].as_array().unwrap().len(),
            el["n_asp"].as_u64().unwrap() as usize,
            "{name}: sensor count"
        );
        let rs = arr(&r["sources"], "sources");
        let es = arr(&el["sources"], "el.sources");
        assert_eq!(rs.len(), es.len(), "{name}: sources len");
        for (i, (a, b)) in rs.iter().zip(es.iter()).enumerate() {
            assert_eq!(a["name"], b["name"], "{name}: source[{i}].name");
            assert_eq!(
                a["has_ekf_wind"], b["has_wind"],
                "{name}: source[{i}].has_ekf_wind"
            );
            assert_eq!(a["n_samples"], b["n"], "{name}: source[{i}].n_samples");
        }
        let chosen = es.iter().find(|s| s["checked"] == json!(true)).unwrap();
        assert_eq!(
            r["velocity_source"]["name"], chosen["name"],
            "{name}: velocity_source"
        );

        // ---- combined 摘要 ----
        let ec = &e["combined"];
        assert_eq!(
            rl["combined"]["n_keep"], ec["n_keep"],
            "{name}: combined.n_keep"
        );
        close(
            f(&rl["combined"]["start_s"], "combined.start"),
            f(&ec["t0"], "ec.t0"),
            t_time,
            &format!("{name}: combined.start_s"),
        );
        close(
            f(&rl["combined"]["end_s"], "combined.end"),
            f(&ec["t1"], "ec.t1"),
            t_time,
            &format!("{name}: combined.end_s"),
        );
        assert_eq!(
            rl["combined"]["has_ekf_wind"], ec["has_ekf_wind"],
            "{name}: combined.has_ekf_wind"
        );
        assert_eq!(
            r["fit"]["q_wind"], e["ui"]["q"],
            "{name}: fit.q_wind == reference q"
        );

        // ---- 温度 ----
        let rt = &r["temperature"];
        close(
            f(&rt["ground_temp_c"], "ground_temp_c"),
            fs(&e["ui"]["ground_temp"], "e.ui.ground_temp"),
            t_temp,
            &format!("{name}: temperature.ground_temp_c"),
        );
        close(
            f(&rt["isa_ground_temp_c"], "isa_ground_temp_c"),
            f(&el["temp_sources"]["isa"]["value"], "e.isa"),
            t_temp,
            &format!("{name}: temperature.isa_ground_temp_c"),
        );
        close(
            f(&rt["isa_display_c"], "isa_display_c"),
            f(&el["temp_sources"]["isa"]["value"], "e.isa").round(),
            t_temp,
            &format!("{name}: temperature.isa_display_c"),
        );
        close(
            f(&rt["baro_gnd_temp_c"], "baro_gnd_temp_c"),
            f(&el["temp_sources"]["baro"]["value"], "e.baro"),
            1e-3,
            &format!("{name}: temperature.baro_gnd_temp_c"),
        );
        close(
            f(&rt["field_elevation_m"], "temp.fe"),
            f(&el["field_elevation"], "e.fe"),
            t_elev,
            &format!("{name}: temperature.field_elevation_m"),
        );
        let debug_text = e["dom"]["temp_debug"].as_str().unwrap();
        let exp_fe = extract_between(debug_text, "Field elevation: ", " m").unwrap();
        let exp_da = extract_between(debug_text, "Density altitude: ", " m").unwrap();
        let exp_pct = extract_between(debug_text, "Avg EAS2TAS: ", "%").unwrap();
        close(
            f(&rt["debug"]["field_elevation_m"], "debug.fe").round(),
            exp_fe,
            0.5,
            &format!("{name}: temp debug field elevation"),
        );
        close(
            f(&rt["density_altitude_m"], "density_altitude_m").round(),
            exp_da,
            0.5,
            &format!("{name}: density altitude (rounded to m)"),
        );
        close(
            f(&rt["avg_eas2tas_pct"], "avg_eas2tas_pct"),
            exp_pct,
            0.051,
            &format!("{name}: avg EAS2TAS % (1 dp)"),
        );

        // ---- 传感器：数值 + 常风 seed + 曲线 ----
        let esen = arr(&e["sensors"], "e.sensors");
        let rsen = arr(&r["sensors"], "r.sensors");
        assert_eq!(rsen.len(), esen.len(), "{name}: sensors len");
        let fit = &e["fit"];
        let rfit = &r["fit"];
        assert_eq!(
            rfit["iterations"], fit["iterations"],
            "{name}: fit.iterations"
        );
        assert_eq!(rfit["n_samples"], fit["n_samples"], "{name}: fit.n_samples");
        close(
            f(&rfit["r_meas"], "r_meas"),
            f(&fit["r_meas"], "e.r_meas"),
            t_rms,
            &format!("{name}: fit.r_meas"),
        );
        close(
            f(&rfit["wind_drift_ms"], "wind_drift"),
            f(&fit["wind_drift"], "e.wind_drift"),
            t_wind,
            &format!("{name}: fit.wind_drift_ms"),
        );
        // 风轨迹 / sigma / D
        let exp_wn: Vec<Value> = fit["wind_ne"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w[0].clone())
            .collect();
        let exp_we: Vec<Value> = fit["wind_ne"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w[1].clone())
            .collect();
        let exp_sn: Vec<Value> = fit["wind_sigma"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w[0].clone())
            .collect();
        let exp_se: Vec<Value> = fit["wind_sigma"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w[1].clone())
            .collect();
        arr_close(
            &rfit["wind_n"],
            &Value::Array(exp_wn),
            t_wind,
            &format!("{name}: fit.wind_n"),
        );
        arr_close(
            &rfit["wind_e"],
            &Value::Array(exp_we),
            t_wind,
            &format!("{name}: fit.wind_e"),
        );
        arr_close(
            &rfit["wind_sigma_n"],
            &Value::Array(exp_sn),
            t_wind,
            &format!("{name}: fit.wind_sigma_n"),
        );
        arr_close(
            &rfit["wind_sigma_e"],
            &Value::Array(exp_se),
            t_wind,
            &format!("{name}: fit.wind_sigma_e"),
        );
        arr_close(
            &rfit["time_s"],
            &fit["t"],
            t_time,
            &format!("{name}: fit.time_s"),
        );
        arr_close(
            &rfit["measured_tas_ms"],
            &fit["D"],
            t_tas,
            &format!("{name}: fit.measured_tas_ms"),
        );

        for (si, (rsen_i, esen_i)) in rsen.iter().zip(esen.iter()).enumerate() {
            let lab = format!("{name}: sensors[{si}]");
            assert_eq!(rsen_i["instance"], esen_i["instance"], "{lab}.instance");
            assert_eq!(
                rsen_i["ratio_name"], esen_i["ratio_name"],
                "{lab}.ratio_name"
            );
            assert_eq!(rsen_i["use_name"], esen_i["use_name"], "{lab}.use_name");
            close(
                f(&rsen_i["current_ratio"], "current_ratio"),
                f(&esen_i["current_ratio"], "e.current_ratio"),
                0.0,
                &format!("{lab}.current_ratio"),
            );
            assert_eq!(
                rsen_i["use"].as_bool(),
                Some(f(&esen_i["use"], "e.use") != 0.0),
                "{lab}.use"
            );
            assert_eq!(
                rsen_i["health_all_one"], esen_i["health_all_one"],
                "{lab}.health_all_one"
            );
            assert_eq!(
                rsen_i["is_primary"].as_bool(),
                Some(
                    f(&esen_i["primary_last"], "e.primary") as i64
                        == esen_i["instance"].as_i64().unwrap()
                ),
                "{lab}.is_primary"
            );
            close(
                f(&rsen_i["start_time_s"], "start"),
                f(&esen_i["start_time"], "e.start"),
                t_time,
                &format!("{lab}.start_time_s"),
            );
            close(
                f(&rsen_i["end_time_s"], "end"),
                f(&esen_i["end_time"], "e.end"),
                t_time,
                &format!("{lab}.end_time_s"),
            );
            assert_eq!(rsen_i["n_samples"], esen_i["n"], "{lab}.n_samples");
            close(
                f(&rsen_i["diff_press"]["min_pa"], "dp.min"),
                f(&esen_i["dp_min"], "e.dp_min"),
                0.0,
                &format!("{lab}.dp_min"),
            );
            close(
                f(&rsen_i["diff_press"]["max_pa"], "dp.max"),
                f(&esen_i["dp_max"], "e.dp_max"),
                0.0,
                &format!("{lab}.dp_max"),
            );

            // 常风 seed
            let ese = &esen_i["seed"];
            let rse = &rsen_i["seed"];
            close(
                f(&rse["ratio"], "seed.ratio"),
                f(&ese["ratio"], "e.seed.ratio"),
                t_ratio,
                &format!("{lab}.seed.ratio"),
            );
            close(
                f(&rse["k"], "seed.k"),
                f(&ese["k"], "e.seed.k"),
                t_k,
                &format!("{lab}.seed.k"),
            );
            close(
                f(&rse["ratio_stderr"], "seed.stderr"),
                f(&ese["ratio_stderr"], "e.seed.stderr"),
                t_stderr,
                &format!("{lab}.seed.ratio_stderr"),
            );
            close(
                f(&rse["wind_ne"][0], "seed.wn"),
                f(&ese["wind_ne"][0], "e.seed.wn"),
                t_wind,
                &format!("{lab}.seed.wind_ne[0]"),
            );
            close(
                f(&rse["wind_ne"][1], "seed.we"),
                f(&ese["wind_ne"][1], "e.seed.we"),
                t_wind,
                &format!("{lab}.seed.wind_ne[1]"),
            );
            close(
                f(&rse["residual_rms_ms"], "seed.rms"),
                f(&ese["residual_rms"], "e.seed.rms"),
                t_rms,
                &format!("{lab}.seed.residual_rms_ms"),
            );
            assert_eq!(rse["n_samples"], ese["n_samples"], "{lab}.seed.n_samples");
            close(
                f(&rse["course_spread_deg"], "seed.spread"),
                f(&ese["course_spread_deg"], "e.seed.spread"),
                t_spread,
                &format!("{lab}.seed.course_spread_deg"),
            );
            assert_eq!(
                arr(&rse["warnings"], "seed.warnings").len(),
                0,
                "{lab}.seed.warnings should be empty (reference has none)"
            );
            assert_eq!(
                rse["non_positive_ratio"],
                json!(false),
                "{lab}.seed.non_positive_ratio"
            );
            assert_eq!(
                rse["weak_course_variation"],
                json!(false),
                "{lab}.seed.weak_course_variation"
            );
            assert_eq!(
                rse["ratio_weakly_determined"],
                json!(false),
                "{lab}.seed.ratio_weakly_determined"
            );
            assert_eq!(
                arr(&rsen_i["warnings"], "sensor.warnings").len(),
                0,
                "{lab}.warnings"
            );

            // 联合拟合结果
            let eps = &fit["per_sensor"][si];
            close(
                f(&rsen_i["ratio"], "ratio"),
                f(&eps["ratio"], "e.ratio"),
                t_ratio,
                &format!("{lab}.ratio"),
            );
            close(
                f(&rsen_i["k"], "k"),
                f(&eps["k"], "e.k"),
                t_k,
                &format!("{lab}.k"),
            );
            close(
                f(&rsen_i["ratio_stderr"], "stderr"),
                f(&eps["ratio_stderr"], "e.stderr"),
                t_stderr,
                &format!("{lab}.ratio_stderr"),
            );
            close(
                f(&rsen_i["residual_rms_ms"], "rms_after"),
                f(&eps["residual_rms"], "e.rms"),
                t_rms,
                &format!("{lab}.residual_rms_ms"),
            );
        }
        // 上面循环里 rms_after 用 residual_rms 比较；再单独比对 series 标量
        for (si, eser) in arr(&e["series"], "e.series").iter().enumerate() {
            let rsen_i = &rsen[si];
            let lab = format!("{name}: series[{si}]");
            close(
                f(&rsen_i["residual_rms_ms"], "rms_after"),
                f(&eser["rms_after"], "e.rms_after"),
                t_rms,
                &format!("{lab}.rms_after"),
            );
            close(
                f(&rsen_i["residual_mean_ms"], "mean_after"),
                f(&eser["mean_after"], "e.mean_after"),
                t_rms,
                &format!("{lab}.mean_after"),
            );
            close(
                f(&rsen_i["rms_before_ms"], "rms_before"),
                f(&eser["rms_before"], "e.rms_before"),
                t_rms,
                &format!("{lab}.rms_before"),
            );
            close(
                f(&rsen_i["mean_before_ms"], "mean_before"),
                f(&eser["mean_before"], "e.mean_before"),
                t_rms,
                &format!("{lab}.mean_before"),
            );
            close(
                f(&rsen_i["ratio_before"], "ratio_before"),
                f(&eser["ratio_before"], "e.ratio_before"),
                0.0,
                &format!("{lab}.ratio_before"),
            );
            let delta = 100.0
                * (f(&rsen_i["ratio"], "ratio") - f(&eser["ratio_before"], "e.ratio_before"))
                / f(&eser["ratio_before"], "e.ratio_before");
            close(
                f(&rsen_i["delta_pct"], "delta_pct"),
                delta,
                1e-3,
                &format!("{lab}.delta_pct"),
            );
            let eps = &fit["per_sensor"][si];
            let rs = &rsen_i["series"];
            arr_close(&rs["u"], &eps["u"], t_series, &format!("{lab}.u"));
            arr_close(&rs["pred"], &eps["pred"], t_series, &format!("{lab}.pred"));
            arr_close(
                &rs["resid"],
                &eps["resid"],
                t_series,
                &format!("{lab}.resid"),
            );
            // before 曲线：由参考 D、u 与 current_ratio 计算（完全确定，不是近似）
            let rb = f(&eser["ratio_before"], "e.ratio_before");
            let kb = rb.sqrt();
            let d_arr = arr(&fit["D"], "fit.D");
            let u_arr = arr(&eps["u"], "fit.u");
            let exp_pb: Vec<Value> = u_arr.iter().map(|u| json!(kb * f(u, "u"))).collect();
            let exp_rb: Vec<Value> = d_arr
                .iter()
                .zip(exp_pb.iter())
                .map(|(d, pb)| json!(f(d, "D") - f(pb, "pb")))
                .collect();
            arr_close(
                &rs["pred_before"],
                &Value::Array(exp_pb),
                t_series,
                &format!("{lab}.pred_before"),
            );
            arr_close(
                &rs["resid_before"],
                &Value::Array(exp_rb),
                t_series,
                &format!("{lab}.resid_before"),
            );
            // 输出数组长度 == series_points ≤ 2000，且与 fit.time_s 等长
            let n_pts = arr(&rfit["time_s"], "fit.time_s").len();
            assert!(n_pts <= 2000, "{lab}: time_s exceeds 2000 points");
            assert_eq!(
                arr(&rs["u"], "u").len(),
                n_pts,
                "{lab}: u len == time_s len"
            );
            assert_eq!(
                arr(&rs["resid"], "resid").len(),
                n_pts,
                "{lab}: resid len == time_s len"
            );
        }

        // 参数输入框/导出文本
        let exp_input = e["dom"]["ratio_inputs"][0].as_str().unwrap();
        assert_eq!(
            rsen[0]["ratio_display"],
            json!(exp_input),
            "{name}: ratio_display == reference input value"
        );
        assert_eq!(
            r["param_export"]["filename"], e["params"]["name"],
            "{name}: param filename"
        );
        assert_eq!(
            r["param_export"]["text"], e["params"]["text"],
            "{name}: .param text should be byte-identical"
        );
        assert_eq!(
            r["param_export"]["available"],
            json!(true),
            "{name}: param available"
        );
        assert_eq!(
            arr(&r["param_export"]["warnings"], "param warnings").len(),
            0,
            "{name}: export warnings"
        );
        assert_eq!(
            arr(&r["warnings"], "warnings").len(),
            0,
            "{name}: top-level warnings empty (reference none)"
        );
        // 注意：输入框显示 toFixed(3)（2.520），.param 去尾零（2.52）——与参考一致（已在上面逐字节断言）。
    }
}

#[test]
fn default_result_schema_and_series_bounds() {
    let log = load_log();
    let r = run_with(&log, &json!({})).expect("default run");
    assert_all_finite(&r, "default");
    assert_eq!(r["log"]["combined"]["n_keep"], json!(1002));
    let fit = &r["fit"];
    assert_eq!(fit["n_samples"], json!(201));
    assert_eq!(fit["stride"], json!(5));
    assert_eq!(fit["iterations"], json!(3));
    let n_pts = arr(&fit["time_s"], "fit.time_s").len();
    assert_eq!(n_pts, 201);
    assert_eq!(fit["series_points"], json!(201));
    for k in [
        "wind_n",
        "wind_e",
        "wind_sigma_n",
        "wind_sigma_e",
        "measured_tas_ms",
        "ekf_wind_n",
        "ekf_wind_e",
    ] {
        assert_eq!(arr(&fit[k], k).len(), n_pts, "fit.{k} len");
    }
    let s = &r["sensors"][0];
    for k in ["u", "pred", "resid", "pred_before", "resid_before"] {
        assert_eq!(
            arr(&s["series"][k], k).len(),
            n_pts,
            "sensor.series.{k} len"
        );
    }
    // 飞行数据曲线
    let fd = &r["flight_data"];
    assert_eq!(arr(&fd["airspeed"], "airspeed").len(), 1);
    for key in ["airspeed_ms", "time_s"] {
        assert_eq!(
            arr(&fd["airspeed"][0][key], key).len(),
            1310,
            "flight_data airspeed {key} (n<=2000 -> kept)"
        );
    }
    assert_eq!(arr(&fd["ground_speed"]["time_s"], "gs.time").len(), 1310);
    assert_eq!(arr(&fd["altitude"]["time_s"], "alt.time").len(), 1310);
    let roll_n = arr(&fd["roll"]["time_s"], "roll.time").len();
    assert!(roll_n > 0 && roll_n <= 2000, "roll series len {roll_n}");
    assert_eq!(r["sensors"][0]["ratio_display"], json!("2.485"));
    assert_eq!(r["param_export"]["text"], json!("ARSPD_RATIO,2.485\n"));
    assert_eq!(r["param_export"]["params"]["ARSPD_RATIO"], json!(2.485));
    assert_eq!(r["temperature"]["source"], json!("isa"));
    assert_eq!(r["temperature"]["ground_temp_c"], json!(12.0));
    assert_eq!(r["velocity_source"]["name"], json!("EKF3 core 0"));
}

#[test]
fn series_are_decimated_to_at_most_2000_points() {
    // 把采样率上限压到 300 → 联合拟合 n=300，输出抽稀后应 <= 2000，且各数组等长。
    let log = load_log();
    let r = run_with(&log, &json!({"max_samples": 300, "target_rate_hz": 100.0})).expect("run");
    assert_eq!(r["status"], json!("ok"));
    let fit = &r["fit"];
    let n_samples = fit["n_samples"].as_u64().unwrap() as usize;
    let n_pts = arr(&fit["time_s"], "time_s").len();
    assert_eq!(n_pts, fit["series_points"].as_u64().unwrap() as usize);
    assert!(n_pts <= 2000, "series_points {n_pts} > 2000");
    assert_eq!(n_samples, n_pts, "no decimation when n_samples<=2000");
    let s = &r["sensors"][0];
    assert_eq!(arr(&s["series"]["u"], "u").len(), n_pts);
}

#[test]
fn bad_params_are_rejected_with_localized_reasons() {
    let log = load_log();
    let cases: Vec<(Value, &str)> = vec![
        (json!({"q_wind": -0.1}), "q_wind"),
        (json!({"q_wind": 11.0}), "q_wind"),
        (json!({"q_wind": "0.03"}), "q_wind"),
        (
            json!({"time_start_s": 200, "time_end_s": 100}),
            "time_end_s",
        ),
        (json!({"time_start_s": "abc"}), "time_start_s"),
        (json!({"ground_temp_c": 100}), "ground_temp_c"),
        (json!({"ground_temp_c": -100}), "ground_temp_c"),
        (
            json!({"temperature_source": "openmeteo"}),
            "temperature_source",
        ),
        (json!({"temperature_source": "nope"}), "temperature_source"),
        (json!({"temperature_source": "custom"}), "ground_temp_c"),
        (json!({"velocity_source": "EKF9 core 0"}), "velocity_source"),
        (json!({"velocity_source": -1}), "velocity_source"),
        (json!({"max_samples": 3}), "max_samples"),
        (json!({"max_samples": 10.5}), "max_samples"),
        (json!({"max_outer": 0}), "max_outer"),
        (json!({"tol": 0.0}), "tol"),
        (json!({"r_meas": -1.0}), "r_meas"),
        (json!({"target_rate_hz": 0.0}), "target_rate_hz"),
        (json!({"include_flight_data": "yes"}), "include_flight_data"),
    ];
    for (params, needle) in cases {
        let err =
            run_with(&log, &params).expect_err(&format!("params {params} should be rejected"));
        assert_eq!(err.code(), "bad_params", "params {params}: code");
        let msg = err.to_string();
        assert!(
            msg.contains(needle),
            "params {params}: error message should mention {needle}, got: {msg}"
        );
    }
    let err = run_with(&log, &json!([1, 2, 3])).expect_err("params array should be rejected");
    assert_eq!(err.code(), "bad_params");
    let expected = i18n::tr!("be.lt_tune.err.params_not_object");
    assert!(
        err.to_string().contains(expected.as_str()),
        "params array error should mention the object requirement: {err}"
    );
}

#[test]
fn insufficient_samples_returns_clear_status_not_error() {
    let log = load_log();
    let r = i18n::with_locale(i18n::Locale::En, || {
        run_with(
            &log,
            &json!({"time_start_s": 10000.0, "time_end_s": 10001.0}),
        )
    })
    .expect("run");
    assert_eq!(r["status"], json!("insufficient_samples"));
    assert_eq!(r["fit"], Value::Null);
    assert_eq!(r["sensors"][0]["ratio"], Value::Null);
    assert_eq!(r["sensors"][0]["seed"], Value::Null);
    assert_eq!(r["sensors"][0]["series"], Value::Null);
    assert_eq!(r["param_export"]["text"], json!(""));
    assert_eq!(r["param_export"]["available"], json!(false));
    assert!(arr(&r["warnings"], "warnings").iter().any(|w| {
        w.as_str()
            .unwrap_or("")
            .contains("Not enough valid samples")
    }));
    assert_all_finite(&r, "insufficient");
}

#[test]
fn dispatch_via_logtools_run_matches_direct() {
    use std::sync::Arc;
    let log = Arc::new(load_log());
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    let a = logtools::run("airspeed_fit", Some(log), &json!({}), &mut ctl).expect("dispatch run");
    assert_eq!(a["kind"], json!("airspeed_fit"));
    assert_eq!(a["status"], json!("ok"));
    assert_eq!(a["sensors"][0]["ratio"], json!(2.4849112201084473));
    assert_eq!(a["param_export"]["text"], json!("ARSPD_RATIO,2.485\n"));
    let err = logtools::run("airspeed_fit", None, &json!({}), &mut ctl).expect_err("no log");
    assert_eq!(err.code(), "no_log");
    // 参数错误经统一入口仍是 bad_params
    let log2 = Arc::new(load_log());
    let err = logtools::run("airspeed_fit", Some(log2), &json!({"q_wind": -1}), &mut ctl)
        .expect_err("bad q");
    assert_eq!(err.code(), "bad_params");
}

#[test]
fn missing_required_messages_are_clear_internal_errors() {
    // 空 DataFlash 日志：缺 ARSP → Internal 且信息可读。
    let empty = logparse::LogFile::with_kind(logparse::FileKind::DataFlash);
    let err = run_with(&empty, &json!({})).expect_err("empty log should fail");
    assert_eq!(err.code(), "internal");
    assert!(err.to_string().contains("ARSP"), "err={err}");
}

#[test]
fn cancellation_is_honoured() {
    let log = load_log();
    let cancel = AtomicBool::new(true);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    let err = airspeed_fit::run(&log, &json!({}), &mut ctl).expect_err("cancelled run should fail");
    assert_eq!(err, ToolError::Cancelled);
    assert_eq!(err.code(), "cancelled");
}
