//! RotationCheck 黄金回归：真实 WebTools 6a1e594 RotationCheck 页面输出 vs RGCS 原生 Rust 实现。
//!
//! 参考来源 / 版本 / 文件 sha256 / 容差：tests/fixtures/rotation_check/golden.json 的 reference 字段。
//! 参考数据由 Edge headless + CDP 打开真实页面 RotationCheck/index.html：
//!   - 对 44 个标准旋转逐一设置 #rotations 的 change 事件，读取页面 DOM 的 EulerRoll/Pitch/Yaw、
//!     页面全局 rotations_plot.data 的旋转轴端点（data[7]/[9]/[11]）、页面 Matrix3 的
//!     from_rotation/to_euler/to_euler312/rotate 结果；
//!   - 对 8 个自定义案例设置 #rotations=101/102 与三个输入框的 change 事件，读取 DOM、plot 端点与
//!     Matrix3.from_euler 结果。
//!
//! 提取脚本：.tmp/webtools/rotation-ref/extract.mjs（仅本地验收留档，不进分发）。
//!
//! 测试口径：
//! - 标准旋转 44 个：matrix / basis / 旋转轴端点 / 角度输入盒 / 上游原始欧拉角 / 页面的
//!   euler_table 与下拉表全部逐项对标；容差 matrix_abs=1e-12、rotated_axis_abs=1e-12、
//!   euler_deg_abs=1e-9。
//! - 自定义 8 个：matrix / 旋转轴端点 / 输入角度原值 / 上游欧拉角逐项对标；并验证
//!   standard_match.ids 与黄金矩阵推导出的等价标准编号一致（例如 [180,0,90] -> [10,27]）。
//! - 万向锁差异（正确性优先，见 src/rotation_check.rs 模块头「与 WebTools 的差异」）：
//!   WebTools to_euler()/to_euler312() 在带符号零的万向锁处返回值不能回代重建矩阵。
//!   例：rotation=24 Pitch90 的矩阵 [[0,0,1],[0,1,0],[-1,0,0]]，WebTools to_euler() 给出
//!   [-180°, 90°, 0°]（golden.standards[24].upstream_euler_deg），from_euler 回代最大差 2.0；
//!   RGCS euler_deg 用规范解 [0°, 90°, 0°]（回代误差 6.1e-17）。rotation=16 Roll90 的
//!   to_euler312() 给出 [90°, 0°, -180°]，RGCS 用 [90°, 0°, 0°]。
//!   测试同时断言：RGCS euler_upstream_deg 与 WebTools 原始值一致；euler_deg 可回代；
//!   golden 中 fix 标志与触发列表（321: 24,25,28,29,30,33,34,35；312: 16..23,31,32,36,37）一致。
//! - 日志上下文（log_context）不是 WebTools RotationCheck 的输入/输出；它由 RGCS 读取真实
//!   DataFlash 日志（共享夹具 tests/fixtures/_shared/logs/apm-copter.bin，源自 data/logs，来源/大小/
//!   SHA-256 见该目录 README；sha256 也见 golden log_reference）的 PARM 末值得到，期望值在
//!   golden.log_reference 中记录并与原始 PARM 交叉核对。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use logtools::{Ctl, rotation_check};
use serde_json::{Value, json};

mod common;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/rotation_check")
}

fn golden() -> Value {
    let text = fs::read_to_string(dir().join("golden.json")).expect("read golden.json");
    serde_json::from_str(&text).expect("parse golden.json")
}

fn run(log: Option<&logparse::LogFile>, params: &Value) -> Value {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    i18n::with_locale(i18n::Locale::En, || {
        rotation_check::run(log, params, &mut ctl)
    })
    .expect("rotation_check::run failed")
}

fn num(v: &Value) -> f64 {
    v.as_f64()
        .unwrap_or_else(|| panic!("expected number, got {v}"))
}

fn tol(g: &Value, key: &str) -> f64 {
    g["tolerances"][key]
        .as_f64()
        .unwrap_or_else(|| panic!("missing tolerance {key}"))
}

fn close(label: &str, got: f64, want: f64, t: f64) {
    assert!(
        got.is_finite() && want.is_finite(),
        "{label}: non-finite got={got} want={want}"
    );
    let d = (got - want).abs();
    assert!(
        d <= t,
        "{label}: got={got} want={want} diff={d:e} > tol={t:e}"
    );
}

fn vec3(v: &Value, label: &str) -> [f64; 3] {
    let a = v
        .as_array()
        .unwrap_or_else(|| panic!("{label}: expected array, got {v}"));
    assert_eq!(a.len(), 3, "{label}: length");
    [num(&a[0]), num(&a[1]), num(&a[2])]
}

fn rpy(v: &Value, label: &str) -> [f64; 3] {
    assert!(v.is_object(), "{label}: expected object, got {v}");
    [num(&v["roll"]), num(&v["pitch"]), num(&v["yaw"])]
}

fn mat3(v: &Value, label: &str) -> [[f64; 3]; 3] {
    let rows = v
        .as_array()
        .unwrap_or_else(|| panic!("{label}: expected matrix rows"));
    assert_eq!(rows.len(), 3, "{label}: row count");
    let mut m = [[0.0f64; 3]; 3];
    for i in 0..3 {
        let row = rows[i]
            .as_array()
            .unwrap_or_else(|| panic!("{label}: row {i}"));
        assert_eq!(row.len(), 3, "{label}: col count");
        for j in 0..3 {
            m[i][j] = num(&row[j]);
        }
    }
    m
}

fn assert_vec_close(label: &str, got: &[f64; 3], want: &[f64; 3], t: f64) {
    for i in 0..3 {
        close(&format!("{label}[{i}]"), got[i], want[i], t);
    }
}

fn assert_mat_close(label: &str, got: &[[f64; 3]; 3], want: &[[f64; 3]; 3], t: f64) {
    for i in 0..3 {
        for j in 0..3 {
            close(&format!("{label}[{i}][{j}]"), got[i][j], want[i][j], t);
        }
    }
}

fn max_mat_diff(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> f64 {
    let mut mx = 0.0f64;
    for i in 0..3 {
        for j in 0..3 {
            mx = mx.max((a[i][j] - b[i][j]).abs());
        }
    }
    mx
}

fn assert_finite(v: &Value, path: &str) {
    match v {
        Value::Number(n) => {
            assert!(
                n.as_f64().is_some_and(|x| x.is_finite()),
                "{path}: non-finite JSON number {v}"
            );
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                assert_finite(x, &format!("{path}[{i}]"));
            }
        }
        Value::Object(m) => {
            for (k, x) in m {
                assert_finite(x, &format!("{path}.{k}"));
            }
        }
        _ => {}
    }
}

fn check<'a>(out: &'a Value, id: &str) -> &'a Value {
    out["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("checks missing"))
        .iter()
        .find(|c| c["id"].as_str() == Some(id))
        .unwrap_or_else(|| panic!("missing check {id}"))
}

fn check_ids(out: &Value) -> Vec<String> {
    out["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_string())
        .collect()
}

/// 由黄金矩阵独立推导与给定矩阵等价的标准编号（阈值 = golden tolerances.standard_match_abs）。
fn expected_standard_matches(standards: &[Value], m: &[[f64; 3]; 3], t: f64) -> Vec<u32> {
    standards
        .iter()
        .filter(|s| {
            let sm = mat3(&s["matrix"], "golden standard matrix");
            max_mat_diff(&sm, m) <= t
        })
        .map(|s| s["id"].as_u64().unwrap() as u32)
        .collect()
}

#[test]
fn golden_standards_match_real_webtools_page() {
    let g = golden();
    let t_mat = tol(&g, "matrix_abs");
    let t_euler = tol(&g, "euler_deg_abs");
    let t_axis = tol(&g, "rotated_axis_abs");
    let t_cons = tol(&g, "euler_consistency_abs");
    let t_rt = tol(&g, "roundtrip_abs");
    let t_match = tol(&g, "standard_match_abs");
    let page = &g["page"];
    let standards = g["standards"].as_array().expect("golden standards");
    assert_eq!(standards.len(), 44);
    assert_eq!(page["title"], "ArduPilot Rotation Helper");
    assert_eq!(page["option_ids"].as_array().unwrap().len(), 46);

    let base_checks = [
        "matrix_orthonormal",
        "matrix_determinant",
        "euler_input_consistency",
        "euler_321_roundtrip",
        "euler_312_roundtrip",
        "standard_match",
    ];

    for (idx, s) in standards.iter().enumerate() {
        let id = s["id"].as_u64().unwrap() as u32;
        assert_eq!(id, idx as u32);
        let name = s["name"].as_str().unwrap();
        let out = run(None, &json!({ "rotation": id }));
        assert_finite(&out, &format!("standard[{id}]"));

        assert_eq!(out["schema"], 1);
        assert_eq!(out["kind"], "rotation_check");
        assert_eq!(out["mode"], "standard", "id {id}");
        assert_eq!(out["source"], "params", "id {id}");
        assert_eq!(out["rotation"]["id"], id);
        assert_eq!(out["rotation"]["name"], name);
        assert_eq!(out["rotation"]["enum_name"], s["enum_name"]);
        assert_eq!(out["rotation"]["is_custom"], false);
        assert!(out["log_context"].is_null());
        assert!(out["warnings"].is_array());

        // 角度输入盒（上游 DOM / euler_table）与标准化欧拉角
        let got_input = rpy(&out["euler_input_deg"], "euler_input_deg");
        let want_input = vec3(&s["euler_input_deg"], "golden euler_input_deg");
        assert_vec_close(
            &format!("id {id} euler_input_deg"),
            &got_input,
            &want_input,
            1e-12,
        );
        assert_eq!(
            page["euler_table"][idx], s["euler_input_deg"],
            "page euler_table vs golden id {id}"
        );
        let got_euler = rpy(&out["euler_deg"], "euler_deg");
        let want_euler = vec3(&s["euler_deg"], "golden euler_deg");
        assert_vec_close(
            &format!("id {id} canonical euler_321"),
            &got_euler,
            &want_euler,
            t_euler,
        );
        let got_up = rpy(&out["euler_upstream_deg"], "euler_upstream_deg");
        let want_up = vec3(&s["upstream_euler_deg"], "golden upstream_euler_deg");
        assert_vec_close(
            &format!("id {id} upstream euler_321"),
            &got_up,
            &want_up,
            t_euler,
        );
        let got_312 = rpy(&out["euler_312_deg"], "euler_312_deg");
        let want_312 = vec3(&s["euler_312_deg"], "golden euler_312_deg");
        assert_vec_close(
            &format!("id {id} canonical euler_312"),
            &got_312,
            &want_312,
            t_euler,
        );
        let got_up312 = rpy(&out["euler_312_upstream_deg"], "euler_312_upstream_deg");
        let want_up312 = vec3(
            &s["upstream_euler_312_deg"],
            "golden upstream_euler_312_deg",
        );
        assert_vec_close(
            &format!("id {id} upstream euler_312"),
            &got_up312,
            &want_up312,
            t_euler,
        );

        // 万向锁修正标志、误差与留痕
        let fix321 = s["fix_applied_321"].as_bool().unwrap();
        let fix312 = s["fix_applied_312"].as_bool().unwrap();
        assert_eq!(
            out["euler_fix"]["321"]["applied"].as_bool().unwrap(),
            fix321,
            "id {id} fix321"
        );
        assert_eq!(
            out["euler_fix"]["312"]["applied"].as_bool().unwrap(),
            fix312,
            "id {id} fix312"
        );
        close(
            &format!("id {id} upstream roundtrip 321"),
            num(&out["euler_fix"]["321"]["upstream_roundtrip_max_abs"]),
            num(&s["upstream_euler_roundtrip_error_321"]),
            1e-9,
        );
        close(
            &format!("id {id} upstream roundtrip 312"),
            num(&out["euler_fix"]["312"]["upstream_roundtrip_max_abs"]),
            num(&s["upstream_euler_roundtrip_error_312"]),
            1e-9,
        );
        assert!(
            num(&out["euler_fix"]["321"]["roundtrip_max_abs"]) <= t_rt,
            "id {id} 321 roundtrip"
        );
        assert!(
            num(&out["euler_fix"]["312"]["roundtrip_max_abs"]) <= t_rt,
            "id {id} 312 roundtrip"
        );
        if fix321 {
            assert!(
                num(&out["euler_fix"]["321"]["upstream_roundtrip_max_abs"]) > t_rt,
                "id {id} raw 321 must not roundtrip"
            );
            assert!(
                out["warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|w| w.as_str().unwrap().contains("to_euler()")),
                "id {id}"
            );
        }
        if fix312 {
            assert!(
                num(&out["euler_fix"]["312"]["upstream_roundtrip_max_abs"]) > t_rt,
                "id {id} raw 312 must not roundtrip"
            );
            assert!(
                out["warnings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|w| w.as_str().unwrap().contains("to_euler312()")),
                "id {id}"
            );
        }
        if !fix321 && !fix312 {
            assert_eq!(out["warnings"], json!([]), "id {id}: no warnings expected");
        }

        // 旋转矩阵与旋转后的轴（页面 plot 端点）
        let got_m = mat3(&out["matrix"], "matrix");
        let want_m = mat3(&s["matrix"], "golden matrix");
        assert_mat_close(&format!("id {id} matrix"), &got_m, &want_m, t_mat);
        for (k, key) in ["x", "y", "z"].iter().enumerate() {
            let col = [want_m[0][k], want_m[1][k], want_m[2][k]];
            assert_vec_close(
                &format!("id {id} basis_rotated.{key}"),
                &vec3(&out["basis_rotated"][key], key),
                &col,
                t_mat,
            );
            let want_end = vec3(&s["rotated_axes"][key], "golden rotated_axes");
            let want_end_from_col = [0.3 * col[0], 0.3 * col[1], 0.3 * col[2]];
            assert_vec_close(
                &format!("golden rotated_axes id {id} {key} vs 0.3*col"),
                &want_end,
                &want_end_from_col,
                t_axis,
            );
            let axes = out["visualization"]["axes"].as_array().unwrap();
            let got_end = vec3(&axes[k]["rotated_end"], "visualization rotated_end");
            assert_vec_close(
                &format!("id {id} visualization.rotated_end.{key}"),
                &got_end,
                &want_end,
                t_axis,
            );
            assert_vec_close(
                &format!("id {id} visualization.rotated_unit.{key}"),
                &vec3(&axes[k]["rotated_unit"], "unit"),
                &col,
                t_mat,
            );
            // 参考轴（0.2）与页面 layout/metadata 对照
            let want_ref_end = vec3(&page["reference_ends"][key], "page reference_end");
            let got_ref_end = vec3(&axes[k]["reference_end"], "reference_end");
            assert_vec_close(
                &format!("id {id} reference_end.{key}"),
                &got_ref_end,
                &want_ref_end,
                1e-12,
            );
            assert_eq!(axes[k]["key"], *key);
            assert_eq!(axes[k]["axis_title"], page["axis_titles"][key]);
        }

        // 可视化布局/颜色（上游 reset() 的 Plotly layout 与 line color）
        let v = &out["visualization"];
        close(
            "origin_size",
            num(&v["origin_size"]),
            num(&page["origin_size"]),
            0.0,
        );
        close(
            "arrow_length",
            num(&v["arrow_length"]),
            num(&page["arrow_length"]),
            0.0,
        );
        assert_eq!(v["origin"], json!([0.0, 0.0, 0.0]));
        assert_eq!(v["scene"]["ranges"], page["ranges"]);
        assert_eq!(v["scene"]["aspectratio"], page["aspectratio"]);
        assert_eq!(v["scene"]["camera_eye"], page["camera_eye"]);
        assert_eq!(v["scene"]["axis_titles"], page["axis_titles"]);
        let colors = ["#0000ff", "#ff0000", "#00ff00"];
        let ref_rgba = [
            "rgba(0,0,255,0.5)",
            "rgba(255,0,0,0.5)",
            "rgba(0,255,0,0.5)",
        ];
        let rot_rgba = [
            "rgba(0,0,255,1.0)",
            "rgba(255,0,0,1.0)",
            "rgba(0,255,0,1.0)",
        ];
        let axes = v["axes"].as_array().unwrap();
        for k in 0..3 {
            assert_eq!(axes[k]["color"], colors[k]);
            assert_eq!(num(&axes[k]["reference_opacity"]), 0.5);
            assert_eq!(num(&axes[k]["rotated_opacity"]), 1.0);
            assert_eq!(page["reference_colors"][["x", "y", "z"][k]], ref_rgba[k]);
            assert_eq!(page["rotated_colors"][["x", "y", "z"][k]], rot_rgba[k]);
        }
        assert_eq!(page["showlegend"], true);

        // 检查列表与标准匹配
        assert_eq!(check_ids(&out), base_checks, "id {id} checks order");
        for id_check in [
            "matrix_orthonormal",
            "matrix_determinant",
            "euler_input_consistency",
            "euler_321_roundtrip",
            "euler_312_roundtrip",
            "standard_match",
        ] {
            assert_eq!(
                check(&out, id_check)["ok"],
                true,
                "id {id} check {id_check}"
            );
        }
        assert!(
            num(&check(&out, "matrix_orthonormal")["detail"]["max_abs_error"]) <= 1e-9,
            "id {id}"
        );
        assert!(check(&out, "matrix_determinant")["detail"]["determinant"].is_number());
        close(
            &format!("id {id} euler input consistency"),
            num(&check(&out, "euler_input_consistency")["detail"]["max_abs_error"]),
            max_mat_diff(&got_m, &want_m),
            t_cons.max(1e-15),
        );
        assert!(num(&check(&out, "euler_input_consistency")["detail"]["max_abs_error"]) <= t_cons);

        let want_ids = expected_standard_matches(standards, &want_m, t_match);
        assert!(
            want_ids.contains(&id),
            "golden id {id} should match itself, got {want_ids:?}"
        );
        let sm = &out["standard_match"];
        assert_eq!(sm["matched"], true, "id {id}");
        assert_eq!(sm["ids"], json!(want_ids), "id {id} standard_match.ids");
        assert_eq!(
            sm["best_id"],
            json!(id),
            "id {id} best_id prefers selected id"
        );
        assert_eq!(sm["best_name"], name);
        assert_eq!(sm["tolerance"], t_match);
        assert!(num(&sm["max_abs_error"]) <= t_mat, "id {id} best error");
        let sm_names: Vec<&str> = want_ids
            .iter()
            .map(|mid| standards[*mid as usize]["name"].as_str().unwrap())
            .collect();
        assert_eq!(sm["names"], json!(sm_names), "id {id} names");
        assert_eq!(out["standard_match"]["closest_id"], json!(want_ids[0]));
    }
}

#[test]
fn golden_custom_cases_match_real_webtools_page() {
    let g = golden();
    let t_mat = tol(&g, "matrix_abs");
    let t_euler = tol(&g, "euler_deg_abs");
    let t_axis = tol(&g, "rotated_axis_abs");
    let t_match = tol(&g, "standard_match_abs");
    let t_rt = tol(&g, "roundtrip_abs");
    let standards = g["standards"].as_array().unwrap();
    let customs = g["customs"].as_array().expect("golden customs");
    assert_eq!(customs.len(), 8);

    for c in customs {
        let name = c["name"].as_str().unwrap();
        let rotation = c["rotation"].as_u64().unwrap();
        let roll = num(&c["roll"]);
        let pitch = num(&c["pitch"]);
        let yaw = num(&c["yaw"]);
        let params = json!({ "rotation": rotation, "roll": roll, "pitch": pitch, "yaw": yaw });
        let out = run(None, &params);
        assert_finite(&out, name);

        assert_eq!(out["mode"], "custom", "{name}");
        assert_eq!(out["source"], "params", "{name}");
        assert_eq!(out["rotation"]["id"], json!(rotation), "{name}");
        assert_eq!(out["rotation"]["is_custom"], true, "{name}");
        assert_eq!(
            out["rotation"]["name"],
            if rotation == 101 {
                "Custom 1"
            } else {
                "Custom 2"
            },
            "{name}"
        );
        assert!(out["log_context"].is_null());

        let want_input = vec3(&c["euler_input_deg"], "golden custom euler_input");
        assert_eq!(want_input, [roll, pitch, yaw], "{name}: DOM inputs");
        let got_input = rpy(&out["euler_input_deg"], "euler_input_deg");
        assert_vec_close(
            &format!("{name} euler_input_deg"),
            &got_input,
            &want_input,
            1e-12,
        );

        let got_m = mat3(&out["matrix"], "matrix");
        let want_m = mat3(&c["matrix"], "golden matrix");
        assert_mat_close(&format!("{name} matrix"), &got_m, &want_m, t_mat);

        let got_euler = rpy(&out["euler_deg"], "euler_deg");
        let want_euler = vec3(&c["euler_deg"], "golden euler_deg");
        assert_vec_close(
            &format!("{name} canonical euler_321"),
            &got_euler,
            &want_euler,
            t_euler,
        );
        let got_up = rpy(&out["euler_upstream_deg"], "euler_upstream_deg");
        let want_up = vec3(&c["upstream_euler_deg"], "golden upstream_euler_deg");
        assert_vec_close(
            &format!("{name} upstream euler_321"),
            &got_up,
            &want_up,
            t_euler,
        );
        let got_312 = rpy(&out["euler_312_deg"], "euler_312_deg");
        let want_312 = vec3(&c["euler_312_deg"], "golden euler_312_deg");
        assert_vec_close(
            &format!("{name} canonical euler_312"),
            &got_312,
            &want_312,
            t_euler,
        );
        let got_up312 = rpy(&out["euler_312_upstream_deg"], "euler_312_upstream_deg");
        let want_up312 = vec3(
            &c["upstream_euler_312_deg"],
            "golden upstream euler_312_deg",
        );
        assert_vec_close(
            &format!("{name} upstream euler_312"),
            &got_up312,
            &want_up312,
            t_euler,
        );

        assert_eq!(
            out["euler_fix"]["321"]["applied"], false,
            "{name}: custom raw 321 roundtrips"
        );
        assert_eq!(
            out["euler_fix"]["312"]["applied"], false,
            "{name}: custom raw 312 roundtrips"
        );
        assert!(
            num(&out["euler_fix"]["321"]["roundtrip_max_abs"]) <= t_rt,
            "{name}"
        );
        assert!(
            num(&out["euler_fix"]["312"]["roundtrip_max_abs"]) <= t_rt,
            "{name}"
        );
        assert_eq!(
            out["warnings"],
            json!([]),
            "{name}: custom cases should have no warnings"
        );

        for (k, key) in ["x", "y", "z"].iter().enumerate() {
            let col = [want_m[0][k], want_m[1][k], want_m[2][k]];
            let want_end = vec3(&c["rotated_axes"][key], "golden rotated_axes");
            let want_end_from_col = [0.3 * col[0], 0.3 * col[1], 0.3 * col[2]];
            assert_vec_close(
                &format!("golden rotated_axes {name} {key} vs 0.3*col"),
                &want_end,
                &want_end_from_col,
                t_axis,
            );
            let axes = out["visualization"]["axes"].as_array().unwrap();
            let got_end = vec3(&axes[k]["rotated_end"], "visualization rotated_end");
            assert_vec_close(
                &format!("{name} visualization.rotated_end.{key}"),
                &got_end,
                &want_end,
                t_axis,
            );
            assert_vec_close(
                &format!("{name} basis_rotated.{key}"),
                &vec3(&out["basis_rotated"][key], key),
                &col,
                t_mat,
            );
        }

        let want_ids = expected_standard_matches(standards, &want_m, t_match);
        let sm = &out["standard_match"];
        assert_eq!(
            sm["ids"],
            json!(want_ids),
            "{name} expected standard matches"
        );
        assert_eq!(sm["matched"], !want_ids.is_empty(), "{name}");
        assert_eq!(sm["tolerance"], t_match);
        if want_ids.is_empty() {
            assert!(sm["best_id"].is_null(), "{name}");
            assert!(sm["best_name"].is_null(), "{name}");
            assert!(sm["max_abs_error"].is_null(), "{name}");
            let closest_id = sm["closest_id"].as_u64().unwrap() as usize;
            let closest_diff =
                max_mat_diff(&mat3(&standards[closest_id]["matrix"], "golden"), &want_m);
            assert!(
                num(&sm["closest_max_abs_error"]) <= closest_diff + 1e-12,
                "{name} closest error"
            );
            assert!(
                closest_diff > t_match,
                "{name} closest should exceed match tolerance"
            );
            assert_eq!(check(&out, "standard_match")["ok"], false);
            assert_eq!(check(&out, "standard_match")["severity"], "info");
        } else {
            assert_eq!(sm["best_id"], json!(want_ids[0]), "{name}");
            assert_eq!(
                sm["best_name"], standards[want_ids[0] as usize]["name"],
                "{name}"
            );
            assert!(num(&sm["max_abs_error"]) <= t_match, "{name}");
            assert_eq!(check(&out, "standard_match")["ok"], true);
        }
        for id_check in [
            "matrix_orthonormal",
            "matrix_determinant",
            "euler_input_consistency",
            "euler_321_roundtrip",
            "euler_312_roundtrip",
        ] {
            assert_eq!(check(&out, id_check)["ok"], true, "{name} check {id_check}");
        }

        // 省略 rotation、直接给角度：同样矩阵，rotation.id=null / name="Custom"
        let out2 = run(None, &json!({ "roll": roll, "pitch": pitch, "yaw": yaw }));
        assert_eq!(out2["mode"], "custom", "{name} angles-only");
        assert_eq!(out2["source"], "params", "{name} angles-only");
        assert!(out2["rotation"]["id"].is_null(), "{name} angles-only id");
        assert_eq!(
            out2["rotation"]["name"], "Custom",
            "{name} angles-only name"
        );
        assert!(
            out2["rotation"]["enum_name"].is_null(),
            "{name} angles-only enum"
        );
        assert_eq!(out2["matrix"], out["matrix"], "{name} angles-only matrix");
        assert_eq!(
            out2["euler_deg"], out["euler_deg"],
            "{name} angles-only euler"
        );
        assert_eq!(
            out2["visualization"], out["visualization"],
            "{name} angles-only visualization"
        );
        assert_eq!(
            out2["standard_match"], out["standard_match"],
            "{name} angles-only standard_match"
        );
    }
}

#[test]
fn golden_page_catalog_matches_presets() {
    let g = golden();
    let page = &g["page"];
    let options = page["options"].as_array().unwrap();
    assert_eq!(options.len(), 46);
    // 0..=43 的标签与枚举名逐项一致；101/102 为 Custom 1/2
    for s in g["standards"].as_array().unwrap() {
        let id = s["id"].as_u64().unwrap() as usize;
        assert_eq!(options[id]["id"], s["id"]);
        assert_eq!(options[id]["label"], s["name"]);
        let out = run(None, &json!({ "rotation": id }));
        assert_eq!(out["rotation"]["name"], s["name"], "label id {id}");
        assert_eq!(out["rotation"]["enum_name"], s["enum_name"], "enum id {id}");
    }
    assert_eq!(options[44], json!({"id": 101, "label": "Custom 1"}));
    assert_eq!(options[45], json!({"id": 102, "label": "Custom 2"}));
    // 结果中的固定目录 catalog：46 项，顺序/标签/枚举名/角度输入与真实页面下拉表 & euler 表一致
    let out = run(None, &json!({}));
    let catalog = out["catalog"].as_array().expect("catalog");
    assert_eq!(catalog.len(), 46);
    for s in g["standards"].as_array().unwrap() {
        let id = s["id"].as_u64().unwrap() as usize;
        assert_eq!(catalog[id]["id"], s["id"]);
        assert_eq!(catalog[id]["name"], s["name"]);
        assert_eq!(catalog[id]["name"], options[id]["label"]);
        assert_eq!(catalog[id]["enum_name"], s["enum_name"]);
        assert_eq!(catalog[id]["is_custom"], false);
        assert_vec_close(
            &format!("catalog[{id}].euler_input_deg"),
            &vec3(&catalog[id]["euler_input_deg"], "catalog euler_input_deg"),
            &vec3(&s["euler_input_deg"], "golden euler_input_deg"),
            1e-12,
        );
    }
    assert_eq!(
        catalog[44],
        json!({"id": 101, "name": "Custom 1", "enum_name": "ROTATION_CUSTOM_1", "euler_input_deg": null, "is_custom": true})
    );
    assert_eq!(
        catalog[45],
        json!({"id": 102, "name": "Custom 2", "enum_name": "ROTATION_CUSTOM_2", "euler_input_deg": null, "is_custom": true})
    );
    // 目录不随所选旋转变化
    let out2 = run(None, &json!({"rotation": 2}));
    assert_eq!(out2["catalog"], out["catalog"]);
    // 上游 RotationCheck.js: origin_size=0.2、旋转轴 1.5 倍 = 0.3
    assert_eq!(num(&page["origin_size"]), 0.2);
    assert_eq!(num(&page["arrow_length"]), 0.3);
    // 页面加载时 euler 表：44 项且与 golden 输入角度一致
    let table = page["euler_table"].as_array().unwrap();
    assert_eq!(table.len(), 44);
    assert_vec_close(
        "euler_table[38]",
        &vec3(&table[38], "table38"),
        &[90.0, 68.8, 293.3],
        1e-12,
    );
    assert_vec_close(
        "euler_table[39]",
        &vec3(&table[39], "table39"),
        &[0.0, 315.0, 0.0],
        1e-12,
    );
}

#[test]
fn golden_log_context_from_real_dataflash_log() {
    let g = golden();
    let lr = &g["log_reference"];
    let lf = logparse::parse_any_file(&common::shared_log("apm-copter.bin"))
        .expect("parse shared apm-copter.bin");
    assert_eq!(lf.kind, logparse::FileKind::DataFlash);
    assert!(!lf.params.is_empty());

    // 缺省：采用日志 AHRS_ORIENTATION=0 (None)
    let out = run(Some(&lf), &json!({}));
    assert_finite(&out, "log default");
    let exp_ahrs = &lr["expected"]["ahrs"];
    assert_eq!(out["mode"], "standard");
    assert_eq!(out["source"], "log_ahrs");
    assert_eq!(out["rotation"]["id"], exp_ahrs["rotation_id"]);
    assert_eq!(out["rotation"]["name"], exp_ahrs["name"]);
    assert_eq!(out["rotation"]["enum_name"], exp_ahrs["enum_name"]);
    assert_eq!(out["rotation"]["is_custom"], false);

    let raw = &lr["raw_params"];
    let lc = &out["log_context"];
    assert_eq!(lc["present"], true);
    assert_eq!(lc["log_params_available"], true);
    let a = &lc["ahrs"];
    assert_eq!(a["param"], "AHRS_ORIENTATION");
    assert_eq!(a["present"], true);
    assert_eq!(num(&a["raw_value"]), num(&raw["AHRS_ORIENTATION"]));
    assert_eq!(a["valid"], exp_ahrs["valid"]);
    assert_eq!(a["rotation_id"], exp_ahrs["rotation_id"]);
    assert_eq!(a["name"], exp_ahrs["name"]);
    assert_eq!(a["enum_name"], exp_ahrs["enum_name"]);
    assert_eq!(a["is_custom"], false);
    assert!(a["custom_euler_deg"].is_null());
    assert!(a["custom_params"].is_null());
    assert_eq!(a["matches_selected"], exp_ahrs["matches_selected_default"]);
    assert!(a["note"].as_str().unwrap().contains("AHRS_ORIENTATION=0"));
    assert!(a["note"].as_str().unwrap().contains("None"));
    assert_eq!(lc["changed_during_log"], json!([]));

    let cs = lc["compasses"].as_array().unwrap();
    let exp_cs = lr["expected"]["compasses"].as_array().unwrap();
    assert_eq!(cs.len(), 3);
    assert_eq!(cs.len(), exp_cs.len());
    for (i, exp) in exp_cs.iter().enumerate() {
        let c = &cs[i];
        let suffix = c["suffix"].as_str().unwrap();
        assert_eq!(c["index"], exp["index"]);
        assert_eq!(suffix, ["", "2", "3"][i]);
        let orient_param = format!("COMPASS_ORIENT{suffix}");
        let ext_param = c["external_param"].as_str().unwrap();
        let use_param = c["use_param"].as_str().unwrap();
        let dev_param = c["device_id_param"].as_str().unwrap();
        assert_eq!(orient_param, format!("COMPASS_ORIENT{suffix}"));
        assert_eq!(c["orient"]["param"], orient_param);
        assert_eq!(c["orient"]["present"], true);
        assert_eq!(
            num(&c["orient"]["raw_value"]),
            num(&raw[&orient_param]),
            "compass {i} orient raw"
        );
        assert_eq!(c["orient"]["rotation_id"], exp["orient"]);
        assert_eq!(c["orient"]["valid"], true);
        assert_eq!(
            num(&c["external"]),
            num(&raw[ext_param]),
            "compass {i} external raw"
        );
        assert_eq!(num(&c["use"]), num(&raw[use_param]), "compass {i} use raw");
        assert_eq!(c["enabled"], exp["enabled"]);
        assert_eq!(
            num(&c["device_id"]),
            num(&raw[dev_param]),
            "compass {i} device id"
        );
        assert_eq!(c["external_class"], exp["external_class"]);
        assert_eq!(c["effective_source"], exp["effective_source"]);
        assert_eq!(c["effective_rotation_id"], exp["effective_rotation_id"]);
        if let Some(n) = exp.get("effective_name") {
            assert_eq!(&c["effective_name"], n);
        }
        assert_eq!(
            c["matches_selected"], exp["matches_selected_default"],
            "compass {i} matches default"
        );
        assert!(c["note"].as_str().unwrap().len() > 10, "compass {i} note");
    }
    // 外部罗盘 2：COMPASS_ORIENT2=6 (Yaw270)；罗盘 1/3 内部跟随 AHRS=0 (None)
    assert_eq!(cs[0]["orient"]["name"], "None");
    assert_eq!(cs[1]["orient"]["name"], "Yaw270");
    assert_eq!(cs[1]["effective_name"], "Yaw270");
    assert_eq!(cs[1]["matches_selected"], false);
    assert!(
        cs[1]["note"]
            .as_str()
            .unwrap()
            .contains("External compass 2")
    );
    assert!(
        cs[0]["note"]
            .as_str()
            .unwrap()
            .contains("Internal compass 1")
    );
    assert!(cs[2]["note"].as_str().unwrap().contains("disabled"));
    assert_eq!(lc["comparison"]["selected_matches_ahrs"], true);
    assert_eq!(lc["comparison"]["matching_compasses"], json!([1, 3]));
    assert_eq!(lc["comparison"]["mismatching_compasses"], json!([2]));
    assert_eq!(lc["comparison"]["unknown_compasses"], json!([]));

    let checks = out["checks"].as_array().unwrap();
    assert_eq!(
        check_ids(&out),
        vec![
            "matrix_orthonormal",
            "matrix_determinant",
            "euler_input_consistency",
            "euler_321_roundtrip",
            "euler_312_roundtrip",
            "standard_match",
            "log_ahrs_orientation",
            "log_compass_orientations",
            "log_selected_matches_ahrs",
        ]
    );
    assert!(
        checks.iter().all(|c| c["ok"] == true),
        "all checks should be ok: {checks:?}"
    );
    assert_eq!(check(&out, "log_ahrs_orientation")["severity"], "ok");
    assert_eq!(check(&out, "log_compass_orientations")["severity"], "ok");
    assert_eq!(check(&out, "log_selected_matches_ahrs")["severity"], "ok");
    assert!(
        check(&out, "log_compass_orientations")["message"]
            .as_str()
            .unwrap()
            .contains("Yaw270")
    );
    assert_eq!(
        out["warnings"],
        json!([]),
        "apm-copter.bin has no direction warnings"
    );

    // 显式选 Yaw270（6）：与外部罗盘 2 一致，与 AHRS=0 及内部罗盘不同
    let out = run(Some(&lf), &json!({ "rotation": 6 }));
    assert_eq!(out["source"], "params");
    assert_eq!(out["rotation"]["id"], 6);
    assert_eq!(out["rotation"]["name"], "Yaw270");
    let lc = &out["log_context"];
    assert_eq!(lc["ahrs"]["matches_selected"], false);
    assert_eq!(lc["compasses"][0]["matches_selected"], false);
    assert_eq!(lc["compasses"][1]["matches_selected"], true);
    assert_eq!(lc["compasses"][2]["matches_selected"], false);
    assert_eq!(lc["comparison"]["selected_matches_ahrs"], false);
    assert_eq!(lc["comparison"]["matching_compasses"], json!([2]));
    assert_eq!(lc["comparison"]["mismatching_compasses"], json!([1, 3]));
    let ck = check(&out, "log_selected_matches_ahrs");
    assert_eq!(ck["ok"], false);
    assert_eq!(ck["severity"], "info");
    assert!(ck["message"].as_str().unwrap().contains("Yaw270"));
    assert!(
        ck["message"]
            .as_str()
            .unwrap()
            .contains("AHRS_ORIENTATION=0")
    );
    // 日志上下文检查不让矩阵/欧拉检查失败
    for id_check in [
        "matrix_orthonormal",
        "matrix_determinant",
        "euler_input_consistency",
        "euler_321_roundtrip",
        "euler_312_roundtrip",
        "standard_match",
        "log_ahrs_orientation",
        "log_compass_orientations",
    ] {
        assert_eq!(
            check(&out, id_check)["ok"],
            true,
            "explicit rotation 6 check {id_check}"
        );
    }

    // 显式自定义角度覆盖日志默认：仍带日志上下文对比
    let out = run(
        Some(&lf),
        &json!({ "roll": 0.0, "pitch": 0.0, "yaw": 270.0 }),
    );
    assert_eq!(out["source"], "params");
    assert_eq!(out["mode"], "custom");
    assert!(out["rotation"]["id"].is_null());
    assert_eq!(
        out["euler_input_deg"],
        json!({"roll":0.0,"pitch":0.0,"yaw":270.0})
    );
    assert_eq!(
        out["log_context"]["comparison"]["matching_compasses"],
        json!([2])
    );
    assert_eq!(
        out["log_context"]["comparison"]["mismatching_compasses"],
        json!([1, 3])
    );
    assert_eq!(
        out["log_context"]["comparison"]["selected_matches_ahrs"],
        false
    );
    assert_eq!(out["warnings"], json!([]));
}
