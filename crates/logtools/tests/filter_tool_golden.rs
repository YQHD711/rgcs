//! FilterTool 黄金回归：真实 WebTools 6a1e594 的 FilterTool 输出（见 fixtures/filter_tool/golden.json）。
//!
//! 参考来源：G:/RGCS/.tmp/webtools-upstream（commit 6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49），
//! FilterTool/filters.js sha256 e478d03b...，在 Edge headless + CDP 中真实运行页面得到；
//! 提取脚本在 .tmp/webtools/filtertool-ref/extract.mjs，元数据在 golden.json 的 reference 字段。
//!
//! 测试口径：
//! - 全曲线（golden.json 里 expected.filters / expected.pid）：滤波 step 0.5 Hz（2000 点）、
//!   PID step 0.1 Hz（2000 点），与 WebTools 页面函数在同一网格上逐点比较；
//!   容差见 golden.tolerance（幅值 0.001 dB、相位 0.01 deg；参考值本身四舍五入到 6 位小数）。
//! - key_points：来自 WebTools 未修改的 UI 路径 calculate_filter()/calculate_pid()（默认步长
//!   0.1 Hz / 0.05 Hz），按最近频点比较。
//! - 已知有意差异（详见 src/filter_tool.rs 模块头）：
//!   * WebTools 对 disabled 滤波器不初始化组件数组（图中 undefined）；RGCS 输出显式直通 0 dB/0°。
//!   * WebTools 对零增益 PID 组件（如 Yaw 的 D=0）给出 -Infinity dB；RGCS 序列化为 null 并标记
//!     nonfinite_series（golden 中 JSON 同样落成 null）。
//!   * WebTools UI 默认 10000/3999 点；RGCS 输出上限 2000 点，黄金全曲线改用页面函数在 0.5/0.1 Hz
//!     步长上求值（extract.mjs 同时用 UI 路径校验过，helper vs UI 最大差 < 5e-7）。
//! - 输入日志：共享夹具 `tests/fixtures/_shared/logs/sample.bin`（唯一真源，来源/大小/SHA-256 见该目录 README）；
//!   `log_params_source` 只读取它，`golden.json` 等黄金数据仍在本工具夹具目录。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use logtools::Ctl;
use logtools::filter_tool;
use serde_json::{Value, json};

mod common;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/filter_tool")
}

fn golden() -> Value {
    let text = fs::read_to_string(dir().join("golden.json")).expect("read golden.json");
    serde_json::from_str(&text).expect("parse golden.json")
}

fn run(params: &Value) -> Value {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    filter_tool::run(None, params, &mut ctl).expect("filter_tool::run failed")
}

fn num_array(v: &Value) -> &Vec<Value> {
    v.as_array().expect("expected array")
}

fn compare_series(actual: &Value, expected: &Value, label: &str, tol: f64) {
    let a = num_array(actual);
    let e = num_array(expected);
    assert_eq!(a.len(), e.len(), "{label}: length mismatch");
    let mut worst = 0.0f64;
    let mut worst_i = 0usize;
    for (i, (av, ev)) in a.iter().zip(e.iter()).enumerate() {
        match (av.as_f64(), ev.as_f64()) {
            (Some(x), Some(y)) => {
                let d = (x - y).abs();
                if d > worst {
                    worst = d;
                    worst_i = i;
                }
                assert!(
                    d <= tol,
                    "{label}[{i}]: actual={x} expected={y} diff={d} > {tol}"
                );
            }
            (None, None) => {}
            _ => panic!("{label}[{i}]: null mismatch actual={av} expected={ev}"),
        }
    }
    let _ = (worst, worst_i);
}

fn assert_identity(actual_filter: &Value, label: &str) {
    assert_eq!(
        actual_filter["enabled"].as_bool(),
        Some(false),
        "{label}: should be enabled=false"
    );
    for key in ["magnitude_db", "phase_deg"] {
        for (i, v) in num_array(&actual_filter[key]).iter().enumerate() {
            let x = v
                .as_f64()
                .unwrap_or_else(|| panic!("{label}.{key}[{i}] should be numeric, got {v}"));
            assert!(
                x.abs() <= 1e-12,
                "{label}.{key}[{i}] should be bypass 0, got {x}"
            );
        }
    }
}

fn assert_close(a: f64, b: f64, tol: f64, label: &str) {
    assert!(
        (a - b).abs() <= tol,
        "{label}: actual={a} expected={b} tol={tol}"
    );
}

fn nearest_index(xs: &[f64], f: f64) -> usize {
    let mut best = 0usize;
    let mut best_d = f64::INFINITY;
    for (i, &x) in xs.iter().enumerate() {
        let d = (x - f).abs();
        if d < best_d {
            best_d = d;
            best = i;
        }
    }
    best
}

fn as_f64_vec(v: &Value) -> Vec<f64> {
    num_array(v)
        .iter()
        .map(|x| x.as_f64().expect("number"))
        .collect()
}

fn check_key_point_filters(out: &Value, kp: &Value, tol_mag: f64, tol_phase: f64) {
    let freqs = as_f64_vec(&out["freq_hz"]);
    let f = kp["freq_hz"].as_f64().unwrap();
    let idx = nearest_index(&freqs, f);
    assert!(
        (freqs[idx] - f).abs() <= 2e-3,
        "filter key point {f} Hz is not on the output grid (nearest {})",
        freqs[idx]
    );
    let filters = out["filters"].as_array().unwrap();
    let sources: [(&Value, &str); 4] = [
        (&out["combined"], "combined"),
        (&filters[0], "notch1"),
        (&filters[1], "notch2"),
        (&filters[2], "gyro_lpf"),
    ];
    for (series, name) in sources {
        let exp = &kp[name];
        let actual_mag = &series["magnitude_db"][idx];
        let actual_phase = &series["phase_deg"][idx];
        if exp.is_null() {
            if name != "combined" {
                assert_identity(series, &format!("key point {f} Hz {name}"));
            } else {
                panic!("key point {f} Hz combined must not be null");
            }
            continue;
        }
        // 幅值在 Nyquist 处（2 阶低通在 z=-1 有精确零点）WebTools 为 -Infinity，JSON 落成 null；
        // RGCS 按约定转 null + nonfinite_series 标记（见模块头“已知差异”）。
        let ep = exp[1].as_f64().expect("expected phase");
        let ap = actual_phase
            .as_f64()
            .unwrap_or_else(|| panic!("key point {f} Hz {name} phase null"));
        if exp[0].is_null() {
            assert!(
                actual_mag.is_null(),
                "key point {f} Hz {name}: expected null (-Infinity dB), got {actual_mag}"
            );
        } else {
            let em = exp[0].as_f64().expect("expected mag");
            let am = actual_mag
                .as_f64()
                .unwrap_or_else(|| panic!("key point {f} Hz {name} mag null"));
            assert!(
                (am - em).abs() <= tol_mag,
                "key point {f} Hz {name} magnitude: actual={am} expected={em}"
            );
        }
        assert!(
            (ap - ep).abs() <= tol_phase,
            "key point {f} Hz {name} phase: actual={ap} expected={ep}"
        );
    }
}

fn check_key_point_pid(out: &Value, kp: &Value, tol_mag: f64, tol_phase: f64) {
    let pid = &out["pid_response"];
    let freqs = as_f64_vec(&pid["freq_hz"]);
    let f = kp["freq_hz"].as_f64().unwrap();
    let idx = nearest_index(&freqs, f);
    assert!(
        (freqs[idx] - f).abs() <= 2e-3,
        "PID key point {f} Hz is not on the output grid (nearest {})",
        freqs[idx]
    );
    let comps = &pid["components"];
    let pairs: [(&Value, &Value, &str); 5] = [
        (&pid["magnitude_db"], &pid["phase_deg"], "combined"),
        (
            &comps["gyro_filters"]["magnitude_db"],
            &comps["gyro_filters"]["phase_deg"],
            "gyro_filters",
        ),
        (
            &comps["proportional"]["magnitude_db"],
            &comps["proportional"]["phase_deg"],
            "proportional",
        ),
        (
            &comps["integral"]["magnitude_db"],
            &comps["integral"]["phase_deg"],
            "integral",
        ),
        (
            &comps["derivative"]["magnitude_db"],
            &comps["derivative"]["phase_deg"],
            "derivative",
        ),
    ];
    for (mag_arr, phase_arr, name) in pairs {
        let exp = &kp[name];
        if exp.is_null() {
            // UI 默认 ShowComponents=false，WebTools 的 calculate_pid 不计算 gyro_H，所以
            // key_points 里 post 案例的 gyro_filters 也是 null（不是“期望 null”）。post 的
            // gyro_filters 曲线由 expected.pid.gyro_filters 的全曲线断言覆盖；pre 时 RGCS 应为 null。
            if name == "gyro_filters" {
                if out["pid_response"]["filtering"].as_str() == Some("pre") {
                    assert!(
                        mag_arr.is_null(),
                        "key point {f} Hz PID gyro_filters: should be null for pre"
                    );
                }
                continue;
            }
            panic!("key point {f} Hz PID {name}: no reference data");
        }
        let em = &exp[0];
        let ep = exp[1].as_f64().expect("expected pid phase");
        let am = &mag_arr[idx];
        let ap = phase_arr[idx].as_f64().expect("actual pid phase");
        if em.is_null() {
            assert!(
                am.is_null(),
                "key point {f} Hz PID {name}: expected null (-Infinity dB), got {am}"
            );
        } else {
            let em = em.as_f64().unwrap();
            let am = am
                .as_f64()
                .unwrap_or_else(|| panic!("key point {f} Hz PID {name}: actual mag null"));
            assert!(
                (am - em).abs() <= tol_mag,
                "key point {f} Hz PID {name} magnitude: actual={am} expected={em}"
            );
        }
        assert!(
            (ap - ep).abs() <= tol_phase,
            "key point {f} Hz PID {name} phase: actual={ap} expected={ep}"
        );
    }
}

#[test]
fn golden_full_curves_and_key_points() {
    let golden = golden();
    let tol_mag = golden["tolerance"]["magnitude_db"].as_f64().unwrap();
    let tol_phase = golden["tolerance"]["phase_deg"].as_f64().unwrap();
    let cases = golden["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 5, "golden should have 5 cases");
    for case in cases {
        let id = case["id"].as_str().unwrap();
        let input = &case["input"];
        let params = if let Some(file) = input["param_text_file"].as_str() {
            let text = fs::read_to_string(dir().join(file)).expect("read param fixture");
            json!({
                "param_text": text,
                "axis": input["axis"],
                "filtering": input["filtering"],
                "freq_step_hz": 0.5,
                "pid_freq_step_hz": 0.1,
            })
        } else {
            json!({
                "params": input["params"],
                "axis": input["axis"],
                "filtering": input["filtering"],
                "freq_step_hz": 0.5,
                "pid_freq_step_hz": 0.1,
            })
        };
        let out = run(&params);
        assert_eq!(out["schema"].as_u64(), Some(1), "{id}: schema");
        assert_eq!(out["kind"].as_str(), Some("filter_tool"), "{id}: kind");
        assert_eq!(
            out["inputs"]["options"]["axis"].as_str(),
            input["axis"].as_str(),
            "{id}: axis"
        );
        assert_eq!(
            out["inputs"]["options"]["filtering"].as_str(),
            input["filtering"].as_str(),
            "{id}: filtering"
        );

        // ---- 频率网格 ----
        let freqs = as_f64_vec(&out["freq_hz"]);
        assert_eq!(
            freqs.len(),
            case["expected"]["filter_freq_len"].as_u64().unwrap() as usize,
            "{id}: filter frequency count"
        );
        assert_close(
            freqs[0],
            0.5,
            1e-12,
            &format!("{id}: first filter frequency"),
        );
        assert_close(
            *freqs.last().unwrap(),
            case["expected"]["filter_freq_last_hz"].as_f64().unwrap(),
            1e-9,
            &format!("{id}: last filter frequency"),
        );
        let pid_freqs = as_f64_vec(&out["pid_response"]["freq_hz"]);
        assert_eq!(
            pid_freqs.len(),
            case["expected"]["pid_freq_len"].as_u64().unwrap() as usize,
            "{id}: PID frequency count"
        );
        assert_close(
            pid_freqs[0],
            0.1,
            1e-12,
            &format!("{id}: first PID frequency"),
        );
        assert_close(
            *pid_freqs.last().unwrap(),
            case["expected"]["pid_freq_last_hz"].as_f64().unwrap(),
            1e-9,
            &format!("{id}: last PID frequency"),
        );

        // ---- 全曲线（仅 full 案例） ----
        if let Some(exp_filters) = case["expected"].get("filters") {
            let filters = out["filters"].as_array().unwrap();
            assert_eq!(filters.len(), 3, "{id}: filters length");
            let expect_names = [
                ("notch1", "Notch 1"),
                ("notch2", "Notch 2"),
                ("gyro_lpf", "Gyro low pass"),
            ];
            for (idx, (key, name)) in expect_names.iter().enumerate() {
                assert_eq!(
                    filters[idx]["name"].as_str(),
                    Some(*name),
                    "{id}: filter[{idx}].name"
                );
                let exp = &exp_filters[*key];
                if exp.is_null() {
                    assert_identity(&filters[idx], &format!("{id}: {key}"));
                } else {
                    assert_eq!(
                        filters[idx]["enabled"].as_bool(),
                        Some(true),
                        "{id}: {key}.enabled"
                    );
                    compare_series(
                        &filters[idx]["magnitude_db"],
                        &exp["magnitude_db"],
                        &format!("{id}: {key}.magnitude_db"),
                        tol_mag,
                    );
                    compare_series(
                        &filters[idx]["phase_deg"],
                        &exp["phase_deg"],
                        &format!("{id}: {key}.phase_deg"),
                        tol_phase,
                    );
                }
                // 每路滤波器都带同一份 freq_hz
                let ft = as_f64_vec(&filters[idx]["freq_hz"]);
                assert_eq!(ft.len(), freqs.len(), "{id}: {key}.freq_hz length");
                assert_close(ft[0], 0.5, 1e-12, &format!("{id}: {key}.freq_hz[0]"));
            }
            compare_series(
                &out["combined"]["magnitude_db"],
                &exp_filters["combined"]["magnitude_db"],
                &format!("{id}: combined.magnitude_db"),
                tol_mag,
            );
            compare_series(
                &out["combined"]["phase_deg"],
                &exp_filters["combined"]["phase_deg"],
                &format!("{id}: combined.phase_deg"),
                tol_phase,
            );

            let pid = &out["pid_response"];
            let exp_pid = &case["expected"]["pid"];
            compare_series(
                &pid["magnitude_db"],
                &exp_pid["combined"]["magnitude_db"],
                &format!("{id}: pid.magnitude_db"),
                tol_mag,
            );
            compare_series(
                &pid["phase_deg"],
                &exp_pid["combined"]["phase_deg"],
                &format!("{id}: pid.phase_deg"),
                tol_phase,
            );
            let comps = &pid["components"];
            for key in ["proportional", "integral", "derivative"] {
                compare_series(
                    &comps[key]["magnitude_db"],
                    &exp_pid[key]["magnitude_db"],
                    &format!("{id}: pid.{key}.magnitude_db"),
                    tol_mag,
                );
                compare_series(
                    &comps[key]["phase_deg"],
                    &exp_pid[key]["phase_deg"],
                    &format!("{id}: pid.{key}.phase_deg"),
                    tol_phase,
                );
            }
            match &exp_pid["gyro_filters"] {
                Value::Null => assert!(
                    comps["gyro_filters"].is_null(),
                    "{id}: gyro_filters should be null for pre"
                ),
                exp => {
                    compare_series(
                        &comps["gyro_filters"]["magnitude_db"],
                        &exp["magnitude_db"],
                        &format!("{id}: pid.gyro_filters.magnitude_db"),
                        tol_mag,
                    );
                    compare_series(
                        &comps["gyro_filters"]["phase_deg"],
                        &exp["phase_deg"],
                        &format!("{id}: pid.gyro_filters.phase_deg"),
                        tol_phase,
                    );
                }
            }
        }

        // ---- key points（所有案例，来自 WebTools UI 默认步长路径） ----
        for kp in case["key_points"]["filter"].as_array().unwrap() {
            check_key_point_filters(&out, kp, tol_mag, tol_phase);
        }
        for kp in case["key_points"]["pid"].as_array().unwrap() {
            check_key_point_pid(&out, kp, tol_mag, tol_phase);
        }

        // ---- 导出（每个非文件案例都在黄金里捕获了真实 save_parameters()/get_link() 输出） ----
        if let Some(exp) = case["expected"].get("export") {
            assert_eq!(
                out["export"]["param_text"].as_str(),
                exp["param_text"].as_str(),
                "{id}: .param export should match WebTools save_parameters() byte for byte"
            );
            let link = exp["share_url"].as_str().expect("reference share_url");
            let exp_query = link.split_once('?').expect("link has query").1;
            assert_eq!(
                out["export"]["share_query"].as_str(),
                Some(exp_query),
                "{id}: share_query should match WebTools get_link()"
            );
            let exp_native = format!("{exp_query}&axis={}", input["axis"].as_str().unwrap());
            assert_eq!(
                out["export"]["native_share_query"].as_str(),
                Some(exp_native.as_str()),
                "{id}: native_share_query"
            );
            assert_eq!(
                out["export"]["native_share_hash"].as_str(),
                Some(format!("#{exp_native}").as_str()),
                "{id}: native_share_hash"
            );
            assert_eq!(exp["param_file_name"].as_str(), Some("filter.param"));
        }

        // ---- .param 文本解析：example.param 的实际字段 ----
        if input["param_text_file"].is_string() {
            assert_eq!(
                out["inputs"]["sources"],
                json!(["param_text"]),
                "{id}: sources"
            );
            let p = &out["inputs"]["params"];
            assert_eq!(p["GyroSampleRate"].as_f64(), Some(2000.0));
            assert_eq!(p["INS_GYRO_FILTER"].as_f64(), Some(40.0));
            assert_eq!(p["INS_HNTCH_ENABLE"].as_f64(), Some(1.0));
            assert_eq!(p["INS_HNTCH_MODE"].as_f64(), Some(0.0));
            assert_eq!(p["INS_HNTCH_FREQ"].as_f64(), Some(80.0));
            assert_eq!(p["INS_HNTCH_BW"].as_f64(), Some(20.0));
            assert_eq!(p["INS_HNTCH_ATT"].as_f64(), Some(40.0));
            assert_eq!(p["INS_HNTCH_REF"].as_f64(), Some(1.0));
            assert_eq!(p["INS_HNTCH_HMNCS"].as_f64(), Some(3.0));
            // Q_A_RAT_RLL_* → ATC_RAT_RLL_* 旧前缀映射
            assert_eq!(p["ATC_RAT_RLL_P"].as_f64(), Some(0.15));
            assert_eq!(p["ATC_RAT_RLL_I"].as_f64(), Some(0.15));
            assert_eq!(p["ATC_RAT_RLL_D"].as_f64(), Some(0.004));
            assert_eq!(p["ATC_RAT_RLL_FLTD"].as_f64(), Some(25.0));
            let pidp = &out["pid_response"]["pid_params"];
            assert_eq!(pidp["P"].as_f64(), Some(0.15));
            assert_eq!(pidp["D"].as_f64(), Some(0.004));
            assert_eq!(pidp["FLTD"].as_f64(), Some(25.0));
        }
    }
}

#[test]
fn golden_param_export_and_share_link() {
    let golden = golden();
    let tol_mag = golden["tolerance"]["magnitude_db"].as_f64().unwrap();
    let tol_phase = golden["tolerance"]["phase_deg"].as_f64().unwrap();
    let cases = golden["cases"].as_array().unwrap();
    let case = cases
        .iter()
        .find(|c| c["id"] == "static_notch_hmncs3_gyro40_roll_post")
        .expect("static case");
    let input = &case["input"];
    let out = run(&json!({
        "params": input["params"],
        "axis": input["axis"],
        "filtering": input["filtering"],
        "freq_step_hz": 0.5,
        "pid_freq_step_hz": 0.1,
    }));
    let exp = &case["expected"]["export"];
    let exp_text = exp["param_text"].as_str().unwrap();
    let actual_text = out["export"]["param_text"].as_str().unwrap();
    assert_eq!(
        actual_text, exp_text,
        ".param export should match WebTools save_parameters() byte for byte"
    );
    assert_eq!(
        out["export"]["param_file_name"].as_str(),
        Some("filter.param")
    );
    let exp_link = exp["share_url"].as_str().unwrap();
    let exp_query = exp_link.split_once('?').expect("link has query").1;
    assert_eq!(
        out["export"]["share_query"].as_str(),
        Some(exp_query),
        "share_query should match WebTools get_link()"
    );
    assert_eq!(
        out["export"]["native_share_query"].as_str(),
        Some(format!("{exp_query}&axis=roll").as_str())
    );
    assert_eq!(
        out["export"]["native_share_hash"].as_str(),
        Some(format!("#{exp_query}&axis=roll").as_str())
    );

    // 1) WebTools 原生 query 回灌（无 axis）→ 与黄金曲线完全一致，且导出文本不变。
    let via_query = run(&json!({
        "query": exp_query,
        "freq_step_hz": 0.5,
        "pid_freq_step_hz": 0.1,
    }));
    assert_eq!(via_query["inputs"]["sources"], json!(["query"]));
    assert_eq!(
        via_query["inputs"]["options"]["axis"].as_str(),
        Some("roll")
    );
    assert_eq!(
        via_query["inputs"]["options"]["filtering"].as_str(),
        Some("post")
    );
    assert_eq!(
        via_query["export"]["param_text"],
        out["export"]["param_text"]
    );
    assert_eq!(
        via_query["export"]["share_query"],
        out["export"]["share_query"]
    );
    let ef = &case["expected"]["filters"];
    compare_series(
        &via_query["combined"]["magnitude_db"],
        &ef["combined"]["magnitude_db"],
        "query round-trip combined.magnitude_db",
        tol_mag * 0.01,
    );
    compare_series(
        &via_query["combined"]["phase_deg"],
        &ef["combined"]["phase_deg"],
        "query round-trip combined.phase_deg",
        tol_phase * 0.01,
    );

    // 2) 原生 query（含 axis）回灌：非 roll 轴也保持一致。
    for c in cases {
        let input = &c["input"];
        if input["param_text_file"].is_string() {
            continue;
        }
        let original = run(&json!({
            "params": input["params"],
            "axis": input["axis"],
            "filtering": input["filtering"],
            "freq_step_hz": 0.5,
            "pid_freq_step_hz": 0.1,
        }));
        let native = original["export"]["native_share_query"]
            .as_str()
            .unwrap()
            .to_string();
        let again = run(&json!({
            "query": native,
            "freq_step_hz": 0.5,
            "pid_freq_step_hz": 0.1,
        }));
        let id = c["id"].as_str().unwrap();
        assert_eq!(
            again["inputs"]["options"]["axis"], original["inputs"]["options"]["axis"],
            "{id}: native query axis"
        );
        assert_eq!(
            again["inputs"]["options"]["filtering"], original["inputs"]["options"]["filtering"],
            "{id}: native query filtering"
        );
        assert_eq!(
            again["export"]["param_text"], original["export"]["param_text"],
            "{id}: native query param_text"
        );
        assert_eq!(
            again["freq_hz"], original["freq_hz"],
            "{id}: native query freq_hz"
        );
        compare_series(
            &again["combined"]["magnitude_db"],
            &original["combined"]["magnitude_db"],
            &format!("{id}: native query combined.magnitude_db"),
            1e-9,
        );
        compare_series(
            &again["combined"]["phase_deg"],
            &original["combined"]["phase_deg"],
            &format!("{id}: native query combined.phase_deg"),
            1e-9,
        );
        compare_series(
            &again["pid_response"]["magnitude_db"],
            &original["pid_response"]["magnitude_db"],
            &format!("{id}: native query pid.magnitude_db"),
            1e-9,
        );
        compare_series(
            &again["pid_response"]["phase_deg"],
            &original["pid_response"]["phase_deg"],
            &format!("{id}: native query pid.phase_deg"),
            1e-9,
        );
    }
}

#[test]
fn golden_features_reported_in_details() {
    // 检查 Bode/PID 细节字段与 WebTools 算法参数一致（不依赖参考数组的标量断言）。
    let out = run(&json!({
        "params": {
            "INS_GYRO_FILTER": 40,
            "INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 0, "INS_HNTCH_FREQ": 80,
            "INS_HNTCH_BW": 20, "INS_HNTCH_ATT": 40, "INS_HNTCH_REF": 1,
            "INS_HNTCH_FM_RAT": 1, "INS_HNTCH_HMNCS": 3, "INS_HNTCH_OPTS": 0,
        },
        "freqs_hz": [40.0, 80.0, 160.0],
        "pid_freqs_hz": [1.0, 10.0],
    }));
    let filters = out["filters"].as_array().unwrap();
    let n1 = &filters[0];
    assert_eq!(n1["id"].as_str(), Some("notch1"));
    assert_eq!(n1["kind"].as_str(), Some("harmonic_notch"));
    assert_eq!(n1["enabled"].as_bool(), Some(true));
    assert_eq!(n1["harmonics"], json!([1, 2]));
    assert_eq!(n1["notches"].as_array().unwrap().len(), 2);
    let centers: Vec<f64> = n1["notches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["center_hz"].as_f64().unwrap())
        .collect();
    assert_close(centers[0], 80.0, 1e-9, "1st harmonic center");
    assert_close(centers[1], 160.0, 1e-9, "2nd harmonic center");
    // HMNCS=3 时 2 次谐波带宽 = BW*2 = 40 Hz（filters.js: bandwidth_hz = bw * fmul），
    // 它在 80 Hz 处有约 -0.099 dB 的额外衰减；因此 80 Hz 处乘积为 -40.129356 dB（与 golden key point 一致），
    // 并非单陷波的 -40 dB。单谐波情形见下方第二个调用。
    let mags = as_f64_vec(&n1["magnitude_db"]);
    assert_close(
        mags[1],
        -40.129356,
        1e-5,
        "dual-harmonic combined depth at 80 Hz (golden)",
    );
    assert_close(
        mags[2],
        -40.129356,
        1e-5,
        "dual-harmonic combined depth at 160 Hz (golden)",
    );
    assert_close(
        n1["notches"][1]["bandwidth_hz"].as_f64().unwrap(),
        40.0,
        1e-12,
        "2nd harmonic bandwidth = 2*BW",
    );
    // 单谐波：中心频率处 |H| = A^2 = 10^(-ATT/20) → 精确 -ATT dB。
    let single = run(&json!({
        "params": {
            "INS_GYRO_FILTER": 40,
            "INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 0, "INS_HNTCH_FREQ": 80,
            "INS_HNTCH_BW": 20, "INS_HNTCH_ATT": 40, "INS_HNTCH_REF": 1,
            "INS_HNTCH_FM_RAT": 1, "INS_HNTCH_HMNCS": 1, "INS_HNTCH_OPTS": 0,
        },
        "freqs_hz": [80.0],
        "pid_freqs_hz": [1.0],
    }));
    let s1 = &single["filters"][0];
    assert_eq!(s1["harmonics"], json!([1]));
    assert_eq!(s1["notches"].as_array().unwrap().len(), 1);
    assert_close(
        as_f64_vec(&s1["magnitude_db"])[0],
        -40.0,
        1e-9,
        "80 Hz single notch depth",
    );
    assert_close(
        as_f64_vec(&s1["phase_deg"])[0],
        0.0,
        1e-9,
        "80 Hz single notch phase",
    );
    // 低通 40 Hz 在 40 Hz 处 -3 dB 附近（离散双二阶略偏）。
    let glp = &filters[2];
    assert_eq!(glp["id"].as_str(), Some("gyro_lpf"));
    assert_eq!(glp["cutoff_hz"].as_f64(), Some(40.0));
    assert_eq!(glp["order"].as_u64(), Some(2));
    let gmags = as_f64_vec(&glp["magnitude_db"]);
    assert!(
        gmags[0] < -2.9 && gmags[0] > -3.2,
        "40 Hz low-pass at cutoff is about -3 dB, got {}",
        gmags[0]
    );
    // notch2 禁用 → 直通
    assert_identity(&filters[1], "notch2");
    assert_eq!(out["combined"]["magnitude_db"].as_array().unwrap().len(), 3);
}

#[test]
fn param_text_variants_and_errors() {
    // 多种分隔符 / 未知参数 / 非法值 / 旧前缀 / 前后空行
    let text = "# comment\n\n  SYSID_THISMAV,1\nINS_GYRO_FILTER = 45\nINS_HNTCH_ENABLE  1\nINS_HNTCH_MODE\t0\nINS_HNTCH_FREQ,90\nINS_HNTCH_BW=25\nINS_HNTCH_ATT 35\nINS_HNTCH_REF,1\nINS_HNTCH_FM_RAT,1\nINS_HNTCH_HMNCS,1\nINS_HNTCH_OPTS,0\nQ_A_RAT_RLL_P 0.2\n";
    let out = run(&json!({ "param_text": text }));
    assert_eq!(out["inputs"]["sources"], json!(["param_text"]));
    let p = &out["inputs"]["params"];
    assert_eq!(p["INS_GYRO_FILTER"].as_f64(), Some(45.0));
    assert_eq!(p["INS_HNTCH_ENABLE"].as_f64(), Some(1.0));
    assert_eq!(p["INS_HNTCH_FREQ"].as_f64(), Some(90.0));
    assert_eq!(p["ATC_RAT_RLL_P"].as_f64(), Some(0.2));
    assert_eq!(
        p["ATC_RAT_RLL_I"].as_f64(),
        Some(0.135),
        "parameters absent from .param keep their defaults"
    );
    // 默认网格最后一个频点是 Nyquist（1000 Hz）：二阶低通在 z=-1 有精确零点 → -Infinity dB → null，
    // 因此这里只应出现 nonfinite 相关 warning，不应有参数解析/校验 warning。
    let warnings = out["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "warnings: {warnings:?}");
    assert!(
        warnings[0].as_str().unwrap().contains("null"),
        "warnings: {warnings:?}"
    );
    assert!(
        warnings[0]
            .as_str()
            .unwrap()
            .contains("combined.magnitude_db"),
        "warnings: {warnings:?}"
    );
    // 导出文本应包含新值且按 WebTools 顺序
    let exp = out["export"]["param_text"].as_str().unwrap();
    assert!(exp.starts_with("INS_GYRO_FILTER,45\nINS_HNTCH_FREQ,90\n"));
    assert!(
        exp.contains(
            "INS_HNTCH_ENABLE,1\nINS_HNTCH_MODE,0\nINS_HNTC2_ENABLE,0\nINS_HNTC2_MODE,0\n"
        )
    );
    // 导出只含 INS_*（WebTools Save Parameters 不导出 PID 参数），再解析后 INS_* 应等价，
    // 而 ATC_RAT_* 回到默认值。
    let round = run(&json!({ "param_text": exp }));
    for key in [
        "INS_GYRO_FILTER",
        "INS_HNTCH_ENABLE",
        "INS_HNTCH_MODE",
        "INS_HNTCH_FREQ",
        "INS_HNTCH_BW",
        "INS_HNTCH_ATT",
        "INS_HNTCH_REF",
        "INS_HNTCH_FM_RAT",
        "INS_HNTCH_HMNCS",
        "INS_HNTCH_OPTS",
    ] {
        assert_eq!(
            round["inputs"]["params"][key], out["inputs"]["params"][key],
            "round-trip {key}"
        );
    }
    assert_eq!(
        round["inputs"]["params"]["ATC_RAT_RLL_P"].as_f64(),
        Some(0.135),
        "PID parameters are not in the .param export and fall back to defaults"
    );
    assert_eq!(
        round["export"]["param_text"], out["export"]["param_text"],
        "export text should be stable"
    );
}

#[test]
fn log_params_source() {
    let path = common::shared_log("sample.bin");
    let log = logparse::parse_file(&path).expect("parse sample.bin");
    assert_eq!(log.kind, logparse::FileKind::DataFlash);
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    // 1) 传日志且不给显式参数 → 自动读取日志参数
    let out = filter_tool::run(Some(&log), &json!({}), &mut ctl).expect("run with log");
    assert_eq!(out["inputs"]["from_log"].as_bool(), Some(true));
    assert_eq!(out["inputs"]["sources"], json!(["log"]));
    // 与 log.params 中已知参数一致（取日志里确实存在的已知参数核对）
    let mut checked = 0;
    for (name, value) in &log.params {
        if let Some(slot) = out["inputs"]["params"].get(name.as_str()) {
            if slot.is_number() {
                assert_close(
                    slot.as_f64().unwrap(),
                    *value,
                    1e-9,
                    &format!("log param {name}"),
                );
                checked += 1;
            }
        }
    }
    assert!(
        checked > 0,
        "sample.bin should contain at least one known parameter"
    );
    println!(
        "sample.bin matched {checked} known params; sources={}",
        out["inputs"]["sources"]
    );
    for key in [
        "INS_GYRO_FILTER",
        "INS_HNTCH_ENABLE",
        "INS_HNTCH_FREQ",
        "INS_HNTCH_BW",
        "INS_HNTCH_HMNCS",
        "SCHED_LOOP_RATE",
        "ATC_RAT_RLL_P",
    ] {
        println!("  {key} = {}", out["inputs"]["params"][key]);
    }
    // 2) 显式参数覆盖日志参数
    let out2 = filter_tool::run(
        Some(&log),
        &json!({"params": {"INS_GYRO_FILTER": 33.0}}),
        &mut ctl,
    )
    .expect("override log");
    assert_eq!(out2["inputs"]["from_log"].as_bool(), Some(false));
    assert_eq!(out2["inputs"]["sources"], json!(["params"]));
    assert_eq!(
        out2["inputs"]["params"]["INS_GYRO_FILTER"].as_f64(),
        Some(33.0)
    );
    // 3) use_log_params=true 但无日志 → BadParams
    let err = filter_tool::run(None, &json!({"use_log_params": true}), &mut ctl).unwrap_err();
    assert!(
        matches!(err, logtools::ToolError::BadParams(_)),
        "err={err:?}"
    );
    // 4) 显式 use_log_params=true + 日志 + 覆盖项：层叠（日志 → params）
    let out3 = filter_tool::run(
        Some(&log),
        &json!({"use_log_params": true, "params": {"INS_GYRO_FILTER": 34.0}}),
        &mut ctl,
    )
    .expect("log + params");
    assert_eq!(out3["inputs"]["from_log"].as_bool(), Some(true));
    assert_eq!(out3["inputs"]["sources"], json!(["log", "params"]));
    assert_eq!(
        out3["inputs"]["params"]["INS_GYRO_FILTER"].as_f64(),
        Some(34.0)
    );
    for key in ["SCHED_LOOP_RATE", "ATC_RAT_RLL_P"] {
        if log.params.iter().any(|(n, _)| n == key) {
            assert_eq!(
                out3["inputs"]["params"][key], out["inputs"]["params"][key],
                "{key} should keep the log value"
            );
        }
    }
}

#[test]
fn bad_params_are_rejected() {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    let cases: Vec<(&str, Value)> = vec![
        ("params is not an object", json!([])),
        (
            "params conflicts with param_text",
            json!({"params": {}, "param_text": ""}),
        ),
        ("invalid axis", json!({"axis": "rolll"})),
        ("invalid filtering", json!({"filtering": "post2"})),
        ("max_points too large", json!({"max_points": 5000})),
        ("max_points too small", json!({"max_points": 1})),
        ("freq_step 0", json!({"freq_step_hz": 0})),
        ("freq_step larger than max", json!({"freq_step_hz": 2000})),
        ("freq_max beyond Nyquist", json!({"freq_max_hz": 1001})),
        ("freqs empty", json!({"freqs_hz": []})),
        ("freqs beyond Nyquist", json!({"freqs_hz": [2000]})),
        ("freqs contains 0", json!({"freqs_hz": [0]})),
        (
            "freqs exceeds max_points",
            json!({"freqs_hz": vec![1.0; 2001], "max_points": 2000}),
        ),
        (
            "pid_freqs beyond PID Nyquist",
            json!({"pid_freqs_hz": [201]}),
        ),
        ("GyroSampleRate 0", json!({"params": {"GyroSampleRate": 0}})),
        (
            "GyroSampleRate negative",
            json!({"params": {"GyroSampleRate": -100}}),
        ),
        (
            "INS_GYRO_FILTER negative",
            json!({"params": {"INS_GYRO_FILTER": -1}}),
        ),
        (
            "INS_GYRO_FILTER at Nyquist",
            json!({"params": {"INS_GYRO_FILTER": 1000}}),
        ),
        (
            "INS_GYRO_FILTER beyond Nyquist",
            json!({"params": {"INS_GYRO_FILTER": 1500}}),
        ),
        (
            "SCHED_LOOP_RATE 0",
            json!({"params": {"SCHED_LOOP_RATE": 0}}),
        ),
        (
            "MODE not an integer",
            json!({"params": {"INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 1.5, "INS_HNTCH_FREQ": 80, "INS_HNTCH_BW": 20, "INS_HNTCH_HMNCS": 1, "INS_HNTCH_REF": 1}}),
        ),
        (
            "MODE out of range",
            json!({"params": {"INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 6, "INS_HNTCH_FREQ": 80, "INS_HNTCH_BW": 20, "INS_HNTCH_HMNCS": 1, "INS_HNTCH_REF": 1}}),
        ),
        (
            "notch enabled but BW=0",
            json!({"params": {"INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 0, "INS_HNTCH_FREQ": 80, "INS_HNTCH_BW": 0, "INS_HNTCH_HMNCS": 1}}),
        ),
        (
            "Throttle mode REF=0",
            json!({"params": {"INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 1, "INS_HNTCH_FREQ": 80, "INS_HNTCH_BW": 20, "INS_HNTCH_HMNCS": 1, "INS_HNTCH_REF": 0}}),
        ),
        ("FREQ negative", json!({"params": {"INS_HNTCH_FREQ": -5}})),
        ("HMNCS negative", json!({"params": {"INS_HNTCH_HMNCS": -1}})),
        (
            "ENABLE negative",
            json!({"params": {"INS_HNTCH_ENABLE": -1}}),
        ),
        (
            "ESC chained NUM_MOTORS=0",
            json!({"params": {"INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 3, "INS_HNTCH_OPTS": 2, "INS_HNTCH_FREQ": 50, "INS_HNTCH_BW": 20, "INS_HNTCH_HMNCS": 1, "NUM_MOTORS": 0}}),
        ),
        (
            "nested params value not numeric",
            json!({"params": {"INS_GYRO_FILTER": "abc"}}),
        ),
        (
            "nested params value is the NaN string",
            json!({"params": {"INS_GYRO_FILTER": "NaN"}}),
        ),
        ("param_text is not a string", json!({"param_text": 12})),
        (
            "param_text invalid value",
            json!({"param_text": "INS_GYRO_FILTER,abc\n"}),
        ),
        (
            "use_log_params with no log",
            json!({"use_log_params": true}),
        ),
    ];
    for (label, params) in cases {
        let err = filter_tool::run(None, &params, &mut ctl).unwrap_err();
        assert!(
            matches!(err, logtools::ToolError::BadParams(_)),
            "{label}: should be BadParams, got {err:?}"
        );
    }
}
