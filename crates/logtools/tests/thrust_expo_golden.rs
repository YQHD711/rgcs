//! ThrustExpo 黄金回归：真实 WebTools 6a1e594 的 ThrustExpo 输出（见 fixtures/thrust_expo/golden.json）。
//!
//! 参考来源：G:/RGCS/.tmp/webtools-upstream（commit 6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49），
//! ThrustExpo/ThrustExpo.js sha256 f8fc6b1d...；在 Edge headless + CDP 中真实打开
//! ThrustExpo/index.html 运行（输入事件 input+change / 文件上传 DOM.setFileInputFiles）得到。
//! 参考脚本与原始输出在 .tmp/webtools/thrustexpo-ref/（不随分发），元数据在 golden.json 的 reference。
//!
//! 测试口径：
//! - 8 个场景：默认+Example、自定义参数（含 MIN 0.18）、固定 expo 0.65、固定 expo 0.70 + AUW 3.0、
//!   .param 上传（干净版）、手动输入 MIN=0.16、.param 上传 MIN=0.16（正确性优先差异）、CSV 粘贴表。
//! - 关键数值逐项容差：expo（1e-12）、梯度均值/标准差（1e-9）、悬停油门百分比（1e-9）、
//!   hover 分数（1e-12）、曲线抽样点（1e-9）；`.param` 文本逐字节一致；suggested 逐项一致。
//! - 已知有意差异（详见 src/thrust_expo.rs 模块头）：
//!   * param_file_min016：真实 WebTools 页面上传含 MOT_SPIN_MIN,0.16 的 .param 时，因 loadParamFile 只派发
//!     change 而 MIN 只在 input 监听中更新 params，页面计算仍用 0.15（expo 0.30 / std 0.3344 / hover 0.2955）。
//!     同一组参数用真实输入事件驱动页面（manual_min016）得到 expo 0.27 / std 0.3263 / hover 0.2945。
//!     RGCS 按正确性优先采用文件值 0.16，断言 manual_min016 的参考；页面实际值保存在
//!     case.webtools_actual_param_file 并由此测试单独断言差异存在。
//!   * 固定 expo 在 RGCS 由 expo/optimize:false 显式锁定，不随参数/表格/参数文件顺序被重新优化覆盖。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use logtools::{Ctl, thrust_expo};
use serde_json::Value;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/thrust_expo")
}

fn golden() -> Value {
    let text = fs::read_to_string(dir().join("golden.json")).expect("read golden.json");
    serde_json::from_str(&text).expect("parse golden.json")
}

fn run(params: &Value) -> Value {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    thrust_expo::run(None, params, &mut ctl).expect("thrust_expo::run failed")
}

fn input_for(case: &Value, g: &Value) -> Value {
    let mut input = case["input"].clone();
    if let Some(tref) = input.get("table_ref").and_then(|v| v.as_str()) {
        let table = g["tables"][tref]
            .as_array()
            .unwrap_or_else(|| panic!("missing tables.{tref}"));
        let obj = input.as_object_mut().expect("input must be an object");
        obj.remove("table_ref");
        obj.insert("table".into(), Value::Array(table.clone()));
    }
    input
}

fn assert_close(actual: &Value, expected: f64, tol: f64, label: &str) -> f64 {
    let x = actual
        .as_f64()
        .unwrap_or_else(|| panic!("{label}: actual value is not a number: {actual}"));
    let d = (x - expected).abs();
    assert!(
        d <= tol,
        "{label}: actual={x} expected={expected} diff={d} > {tol}"
    );
    d
}

fn assert_no_nonfinite(v: &Value, path: &str) {
    match v {
        Value::Number(n) => {
            assert!(
                n.as_f64().is_some_and(f64::is_finite),
                "non-finite number @{path}"
            );
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                assert_no_nonfinite(x, &format!("{path}[{i}]"));
            }
        }
        Value::Object(o) => {
            for (k, x) in o {
                assert_no_nonfinite(x, &format!("{path}.{k}"));
            }
        }
        _ => {}
    }
}

#[test]
fn golden_metadata_matches_module() {
    let g = golden();
    assert_eq!(g["tool"], "thrust_expo");
    assert_eq!(g["reference"]["commit"], thrust_expo::UPSTREAM_COMMIT);
    assert_eq!(g["schema"], thrust_expo::SCHEMA);
    assert_eq!(g["cases"].as_array().unwrap().len(), 8);
    // 每个 case 的输入/期望都在；预期 expo 与页面 toFixed(3) 回显一致。
    for c in g["cases"].as_array().unwrap() {
        let id = c["id"].as_str().unwrap();
        let expo = c["expected"]["fit"]["expo"].as_f64().unwrap();
        let disp = c["expected"]["fit"]["expo_display"].as_str().unwrap();
        assert_eq!(format!("{expo:.3}"), disp, "{id}: expo_display");
    }
}

#[test]
fn golden_cases_against_real_webtools() {
    let g = golden();
    let tol = &g["tolerances"];
    let tol_expo = tol["expo_abs"].as_f64().unwrap();
    let tol_mean = tol["mean_abs"].as_f64().unwrap();
    let tol_std = tol["std_abs"].as_f64().unwrap();
    let tol_curve = tol["curve_abs"].as_f64().unwrap();
    let tol_hpct = tol["hover_pct_abs"].as_f64().unwrap();
    let tol_hthr = tol["hover_thrust_abs"].as_f64().unwrap();
    let tol_param = tol["param_abs"].as_f64().unwrap();

    let mut worst = (0.0f64, String::new());
    let mut track = |d: f64, label: &str| {
        if d > worst.0 {
            worst = (d, label.to_string());
        }
    };

    for (ci, case) in g["cases"].as_array().unwrap().iter().enumerate() {
        let id = case["id"].as_str().unwrap();
        let input = input_for(case, &g);
        let data = run(&input);
        assert_no_nonfinite(&data, id);
        assert_eq!(data["schema"], 1, "{id}: schema");
        assert_eq!(data["kind"], "thrust_expo", "{id}: kind");
        assert_eq!(data["inputs"]["from_log"], false, "{id}: from_log");

        let exp = &case["expected"];
        let fit = &data["fit"];
        let efit = &exp["fit"];
        track(
            assert_close(
                &fit["expo"],
                efit["expo"].as_f64().unwrap(),
                tol_expo,
                &format!("case[{ci}] {id} fit.expo"),
            ),
            &format!("{id}:expo"),
        );
        assert_eq!(
            fit["expo_display"], efit["expo_display"],
            "{id}: fit.expo_display"
        );
        track(
            assert_close(
                &fit["mot_thst_expo"],
                efit["mot_thst_expo"].as_f64().unwrap(),
                tol_param,
                &format!("case[{ci}] {id} fit.mot_thst_expo"),
            ),
            &format!("{id}:mot_thst_expo"),
        );
        assert_eq!(fit["optimized"], efit["optimized"], "{id}: fit.optimized");
        assert_eq!(
            fit["tested_expos"], efit["tested_expos"],
            "{id}: fit.tested_expos"
        );
        track(
            assert_close(
                &fit["mean_gradient"],
                efit["mean_gradient"].as_f64().unwrap(),
                tol_mean,
                &format!("case[{ci}] {id} fit.mean_gradient"),
            ),
            &format!("{id}:mean"),
        );
        track(
            assert_close(
                &fit["std_deviation"],
                efit["std_deviation"].as_f64().unwrap(),
                tol_std,
                &format!("case[{ci}] {id} fit.std_deviation"),
            ),
            &format!("{id}:std"),
        );

        // 悬停估计。
        if exp["hover"].is_null() {
            assert!(data["hover"].is_null(), "{id}: hover should be null");
            assert!(
                data["suggested"]["MOT_THST_HOVER"].is_null(),
                "{id}: hover suggested"
            );
        } else {
            let eh = &exp["hover"];
            track(
                assert_close(
                    &data["hover"]["throttle_pct"],
                    eh["throttle_pct"].as_f64().unwrap(),
                    tol_hpct,
                    &format!("case[{ci}] {id} hover.throttle_pct"),
                ),
                &format!("{id}:hover_pct"),
            );
            track(
                assert_close(
                    &data["hover"]["required_thrust"],
                    eh["required_thrust"].as_f64().unwrap(),
                    tol_mean,
                    &format!("case[{ci}] {id} hover.required_thrust"),
                ),
                &format!("{id}:required"),
            );
            track(
                assert_close(
                    &data["hover"]["hover_thrust"],
                    eh["hover_thrust"].as_f64().unwrap(),
                    tol_hthr,
                    &format!("case[{ci}] {id} hover.hover_thrust"),
                ),
                &format!("{id}:hover_thrust"),
            );
            assert_eq!(
                data["hover"]["in_range"], eh["in_range"],
                "{id}: hover.in_range"
            );
            // 悬停点与曲线 hover_point 一致。
            assert_eq!(
                data["curves"]["hover_point"]["throttle_pct"], data["hover"]["throttle_pct"],
                "{id}: hover_point.throttle_pct"
            );
        }

        // 建议参数逐项一致（含 MOT_THST_HOVER 的 null 语义）。
        let es = exp["suggested"].as_object().unwrap();
        let asug = data["suggested"].as_object().unwrap();
        assert_eq!(asug.len(), es.len(), "{id}: suggested key count");
        for (k, ev) in es {
            let av = asug
                .get(k)
                .unwrap_or_else(|| panic!("{id}: suggested is missing {k}"));
            if ev.is_null() {
                assert!(av.is_null(), "{id}: suggested.{k} should be null");
            } else {
                track(
                    assert_close(
                        av,
                        ev.as_f64().unwrap(),
                        tol_param,
                        &format!("case[{ci}] {id} suggested.{k}"),
                    ),
                    &format!("{id}:{k}"),
                );
            }
        }

        // .param 文本逐字节一致（WebTools Save Parameters）。
        let etext = exp["export_param_text"].as_str().unwrap();
        let atext = data["export"]["param_text"].as_str().unwrap();
        assert_eq!(
            atext, etext,
            "{id}: export.param_text differs from real WebTools"
        );
        assert_eq!(
            data["export"]["param_file_name"], "ThrustExpo.param",
            "{id}: param_file_name"
        );
        let names: Vec<&str> = atext
            .split('\n')
            .map(|l| l.split(',').next().unwrap())
            .collect();
        let enames: Vec<&str> = etext
            .split('\n')
            .map(|l| l.split(',').next().unwrap())
            .collect();
        assert_eq!(names, enames, "{id}: export parameter order");

        // 曲线抽样点（与页面同一完整网格索引：0,100,...,1000；梯度 0,50,...,950,999）。
        let cs = &exp["curve_samples"];
        let indices: Vec<usize> = cs["indices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as usize)
            .collect();
        let gindices: Vec<usize> = cs["gradient_indices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as usize)
            .collect();
        let curves = &data["curves"];
        assert_eq!(curves["points"], 1001, "{id}: curves.points");
        assert_eq!(
            curves["gradient_points"], 1000,
            "{id}: curves.gradient_points"
        );
        assert_eq!(curves["decimated"], false, "{id}: curves.decimated");
        for (key, ekey) in [
            ("throttle_pct", "throttle_pct"),
            ("measured_thrust", "measured_thrust"),
            ("linearized_thrust", "linearized_thrust"),
        ] {
            let arr = curves[key].as_array().unwrap();
            let earr = cs[ekey].as_array().unwrap();
            assert_eq!(earr.len(), indices.len(), "{id}: {ekey} reference length");
            for (j, &i) in indices.iter().enumerate() {
                track(
                    assert_close(
                        &arr[i],
                        earr[j].as_f64().unwrap(),
                        tol_curve,
                        &format!("case[{ci}] {id} curves.{key}[{i}]"),
                    ),
                    &format!("{id}:{key}"),
                );
            }
        }
        for (key, ekey) in [("gradient_pct", "gradient_pct"), ("gradient", "gradient")] {
            let arr = curves[key].as_array().unwrap();
            let earr = cs[ekey].as_array().unwrap();
            assert_eq!(earr.len(), gindices.len(), "{id}: {ekey} reference length");
            for (j, &i) in gindices.iter().enumerate() {
                track(
                    assert_close(
                        &arr[i],
                        earr[j].as_f64().unwrap(),
                        tol_curve,
                        &format!("case[{ci}] {id} curves.{key}[{i}]"),
                    ),
                    &format!("{id}:{key}"),
                );
            }
        }

        // 必须出现的告警子串（当前 8 个场景均无强制告警）。
        let warnings = data["warnings"].as_array().unwrap();
        for pat in exp["warnings_contains"].as_array().unwrap() {
            let pat = pat.as_str().unwrap();
            assert!(
                warnings
                    .iter()
                    .any(|w| w.as_str().is_some_and(|s| s.contains(pat))),
                "{id}: missing warning containing {pat:?}; actual {warnings:?}"
            );
        }

        let cs = &case["expected"]["curve_samples"];
        println!(
            "case {id}: expo={} std={:.12} hover={} (page sample {} points / gradient {} points verified point by point)",
            fit["expo"],
            fit["std_deviation"].as_f64().unwrap(),
            data["hover"]["hover_thrust"],
            cs["throttle_pct"].as_array().unwrap().len(),
            cs["gradient"].as_array().unwrap().len(),
        );
    }
    println!("golden max abs diff: {:.3e} @ {}", worst.0, worst.1);
    assert!(
        worst.0 <= tol_curve.max(tol_std),
        "max diff too large: {worst:?}"
    );
}

/// 正确性优先差异留痕：WebTools 的 .param 文件上传路径忽略 MOT_SPIN_MIN（只派发 change），
/// RGCS 采用文件值 0.16，结果应等于同一组参数经真实输入事件驱动页面的 manual_min016。
#[test]
fn param_file_min016_webtools_bug_documented() {
    let g = golden();
    let cases = g["cases"].as_array().unwrap();
    let find = |id: &str| {
        cases
            .iter()
            .find(|c| c["id"] == id)
            .unwrap_or_else(|| panic!("missing case {id}"))
    };
    let c = find("param_file_min016");
    let actual = &c["webtools_actual_param_file"];
    assert_eq!(actual["page_input_MOT_SPIN_MIN"], "0.16");
    assert_eq!(actual["page_effective_MOT_SPIN_MIN"], 0.15);
    let page_expo = actual["fit_expo"].as_f64().unwrap();
    let ours_expo = c["expected"]["fit"]["expo"].as_f64().unwrap();
    assert!(
        (page_expo - ours_expo).abs() > 0.01,
        "the actual WebTools page value should differ markedly from the correct value, proving the difference exists"
    );
    assert!(
        actual["export_param_text"]
            .as_str()
            .unwrap()
            .contains("MOT_SPIN_MIN,0.15")
    );

    let data = run(&input_for(c, &g));
    assert_eq!(
        data["export"]["param_text"], c["expected"]["export_param_text"],
        "RGCS should export using the file value MOT_SPIN_MIN=0.16"
    );
    assert!(
        data["export"]["param_text"]
            .as_str()
            .unwrap()
            .contains("MOT_SPIN_MIN,0.16")
    );

    // 与 manual_min016（真实输入事件驱动页面得到的正确参考）逐项一致。
    let manual = find("manual_min016");
    let expected = &manual["expected"];
    let m = manual["input"].as_object().unwrap().clone();
    let mut mi = Value::Object(m);
    if let Some(tref) = mi.get("table_ref").and_then(|v| v.as_str()) {
        let table = g["tables"][tref].clone();
        mi.as_object_mut().unwrap().remove("table_ref");
        mi.as_object_mut().unwrap().insert("table".into(), table);
    }
    let mdata = run(&mi);
    // 页面参考与 RGCS 的梯度均值可差 1 ulp，按 golden 容差比较。
    let tol = &g["tolerances"];
    assert_close(
        &mdata["fit"]["expo"],
        expected["fit"]["expo"].as_f64().unwrap(),
        tol["expo_abs"].as_f64().unwrap(),
        "manual_min016 fit.expo",
    );
    assert_close(
        &mdata["fit"]["mean_gradient"],
        expected["fit"]["mean_gradient"].as_f64().unwrap(),
        tol["mean_abs"].as_f64().unwrap(),
        "manual_min016 fit.mean_gradient",
    );
    assert_close(
        &mdata["fit"]["std_deviation"],
        expected["fit"]["std_deviation"].as_f64().unwrap(),
        tol["std_abs"].as_f64().unwrap(),
        "manual_min016 fit.std_deviation",
    );
    assert_eq!(mdata["export"]["param_text"], expected["export_param_text"]);
    assert_eq!(
        data["fit"], mdata["fit"],
        "param_file_min016 and manual_min016 should produce the same fit"
    );
}
