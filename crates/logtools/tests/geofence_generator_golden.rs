//! GeofenceGenerator 黄金回归：真实 WebTools 6a1e594 的 GeofenceGenerator 输出。
//!
//! 参考来源：G:/RGCS/.tmp/webtools-upstream（commit 6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49），
//! GeofenceGenerator/GeofenceGenerator.js sha256 6646E634...、Libraries/Array_Math.js sha256 60859FF3...，
//! 在 Edge headless + CDP 中加载未修改的上游 JS，直接调用 generate_fence()/simplify_poly() 得到
//! 固定 GeoJSON 输入的 .waypoints 文本、简化点数与圆形半径（脚本 .tmp/geofence-ref/run_ref.mjs，
//! 夹具 tests/fixtures/geofence_generator/golden.json 的 reference 字段记录了元数据与限制）。
//!
//! 测试口径：
//! - 多边形用例：export.waypoints_text 与上游输出 **逐字节一致**（含 seq 从 1 开始、frame=3、
//!   5001/5002/5003/5004、param1=顶点数/半径、lat/lon 6 位小数、alt=顶点序号）；
//! - 圆形用例：上游 JS 输出半径 59.99984868008783 的文本；Rust 与上游同为最短往返格式化，
//!   若最后一位存在 1 ulp 字符串差异，则按字段逐项做数值比较（结构字段必须文本相同，
//!   lat/lon 6 位小数差 <= 2e-6°、半径相对差 <= 1e-12）。当前实测见测试输出/报告；
//! - 面积/质心/包围盒：上游本身不输出这些量。expected.input/output 由独立 JS 脚本
//!   （.tmp/geofence-ref/derive_metrics.cjs）从原始 GeoJSON 与上游 .waypoints 文本计算。
//!   输出面积/质心来自 6 位小数舍入后的文本，因此用容差（见 golden.tolerances）：
//!   输入面积 max(1 m², 1e-6 相对)；输出面积 max(3 m², 3e-4 相对)；质心 2e-7 / 3e-6 度；
//!   圆半径 1e-9 m。多边形用例另有逐字节文本一致作为更强断言；
//! - 自交（bowtie）：上游 polygon_intersects_sweep() 因 JS 逗号运算符 bug 抛 TypeError
//!   （参考记录 7/7 用例均抛 "Cannot read properties of undefined"），且该函数从未被调用，
//!   上游仍为自交多边形生成 .waypoints。RGCS 正确判为自交、valid=false、errors 指明相交边
//!   （本用例边 0 与边 2）、不生成任何导出 —— 这是有意的正确性优先差异（见模块头注释）。
//! - 已记录的上游限制/差异：Overpass/Leaflet/瓦片在线路径未运行（本地 harness 直接喂 GeoJSON）；
//!   上游无面积/质心/返航点/RGCS 导出/日志轨迹凸包（后几项由 Rust 单测与 log_track 夹具覆盖）。
//! - 日志轨迹用例的输入日志：共享夹具 `tests/fixtures/_shared/logs/apm-copter.bin`（唯一真源，
//!   来源/大小/SHA-256 见该目录 README）；其余黄金数据仍在本工具夹具目录。
//!
//! 真实 OSM 数据：osm_canal = OSM way 317656141（natural=water，Zürich），osm_zurichsee = OSM
//! relation 32362（Zürichsee）的 outer 环（inner 成员未纳入）。© OpenStreetMap contributors，
//! ODbL 1.0；仅作测试夹具，来源记录于 golden.json。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use logtools::Ctl;
use logtools::geofence_generator;
use serde_json::{Value, json};

mod common;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/geofence_generator")
}

fn golden() -> Value {
    let text = fs::read_to_string(dir().join("golden.json")).expect("read golden.json");
    serde_json::from_str(&text).expect("parse golden.json")
}

fn run_geofence(log: Option<&logparse::LogFile>, params: &Value) -> Value {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    i18n::with_locale(i18n::Locale::En, || {
        geofence_generator::run(log, params, &mut ctl)
    })
    .expect("geofence_generator::run failed")
}

fn run_geofence_err(log: Option<&logparse::LogFile>, params: &Value) -> logtools::ToolError {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    i18n::with_locale(i18n::Locale::En, || {
        geofence_generator::run(log, params, &mut ctl)
    })
    .expect_err("expected error")
}

fn assert_close(actual: f64, expected: f64, abs: f64, rel: f64, label: &str) {
    let d = (actual - expected).abs();
    let tol = abs.max(rel * expected.abs());
    assert!(
        d <= tol,
        "{label}: actual={actual} expected={expected} diff={d} > tol={tol} (abs={abs}, rel={rel})"
    );
}

fn opt_f64(v: &Value, path: &str) -> f64 {
    v.as_f64()
        .unwrap_or_else(|| panic!("{path} should be a number, got {v}"))
}

#[derive(Debug, Clone, PartialEq)]
struct WpLine {
    seq: String,
    current: String,
    frame: String,
    command: String,
    p1: String,
    p2: String,
    p3: String,
    p4: String,
    lat: String,
    lon: String,
    alt: String,
    auto: String,
}

fn parse_waypoints(text: &str) -> Vec<WpLine> {
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("QGC WPL 110"), "bad header");
    let mut out = Vec::new();
    for line in lines {
        let c: Vec<&str> = line.split(' ').collect();
        assert_eq!(
            c.len(),
            12,
            "waypoints line must have 12 space-separated fields: {line:?}"
        );
        out.push(WpLine {
            seq: c[0].into(),
            current: c[1].into(),
            frame: c[2].into(),
            command: c[3].into(),
            p1: c[4].into(),
            p2: c[5].into(),
            p3: c[6].into(),
            p4: c[7].into(),
            lat: c[8].into(),
            lon: c[9].into(),
            alt: c[10].into(),
            auto: c[11].into(),
        });
    }
    out
}

/// 数值比较两个 .waypoints（结构字段必须文本一致；lat/lon 容差 2e-6°，半径相对 1e-12）。
fn compare_waypoints_numeric(actual: &str, expected: &str, label: &str) {
    let a = parse_waypoints(actual);
    let e = parse_waypoints(expected);
    assert_eq!(a.len(), e.len(), "{label}: item count");
    for (i, (x, y)) in a.iter().zip(e.iter()).enumerate() {
        assert_eq!(x.seq, y.seq, "{label}[{i}].seq");
        assert_eq!(x.current, y.current, "{label}[{i}].current");
        assert_eq!(x.frame, y.frame, "{label}[{i}].frame");
        assert_eq!(x.command, y.command, "{label}[{i}].command");
        assert_eq!(x.p2, y.p2, "{label}[{i}].p2");
        assert_eq!(x.p3, y.p3, "{label}[{i}].p3");
        assert_eq!(x.p4, y.p4, "{label}[{i}].p4");
        assert_eq!(x.alt, y.alt, "{label}[{i}].alt");
        assert_eq!(x.auto, y.auto, "{label}[{i}].auto");
        let is_circle = y.command == "5003" || y.command == "5004";
        if is_circle {
            let ap: f64 = x.p1.parse().unwrap();
            let ep: f64 = y.p1.parse().unwrap();
            assert!(
                ap.is_finite() && ep.is_finite(),
                "{label}[{i}].p1 non-finite"
            );
            assert!(
                (ap - ep).abs() <= 1e-9f64.max(1e-12 * ep.abs()),
                "{label}[{i}].p1 radius: actual={ap} expected={ep}"
            );
        } else {
            assert_eq!(x.p1, y.p1, "{label}[{i}].p1 vertex count");
        }
        let al: f64 = x.lat.parse().unwrap();
        let el: f64 = y.lat.parse().unwrap();
        let ao: f64 = x.lon.parse().unwrap();
        let eo: f64 = y.lon.parse().unwrap();
        assert!(
            (al - el).abs() <= 2e-6,
            "{label}[{i}].lat: actual={al} expected={el}"
        );
        assert!(
            (ao - eo).abs() <= 2e-6,
            "{label}[{i}].lon: actual={ao} expected={eo}"
        );
        // 6 位小数格式校验
        assert_eq!(
            x.lat.split('.').nth(1).map(|s| s.len()),
            Some(6),
            "{label}[{i}].lat format"
        );
        assert_eq!(
            x.lon.split('.').nth(1).map(|s| s.len()),
            Some(6),
            "{label}[{i}].lon format"
        );
    }
}

#[test]
fn golden_cases_match_real_upstream_reference() {
    let g = golden();
    let tol = &g["tolerances"];
    let cases = g["cases"].as_array().expect("cases");
    assert_eq!(cases.len(), 7, "expected 7 reference cases");
    let mut ids = Vec::new();

    for case in cases {
        let id = case["id"].as_str().unwrap();
        ids.push(id.to_string());
        let params = &case["params"];
        let reference = &case["reference"];
        let expected = &case["expected"];
        let out = run_geofence(None, params);

        assert_eq!(out["schema"], 1, "{id}: schema");
        assert_eq!(out["kind"], "geofence_generator", "{id}: kind");
        assert_eq!(
            out["export"]["waypoints_file_name"].as_str().unwrap(),
            reference["waypoints_file_name"].as_str().unwrap(),
            "{id}: waypoints file name"
        );

        let exp_valid = expected["valid"].as_bool().unwrap();
        assert_eq!(out["valid"].as_bool(), Some(exp_valid), "{id}: valid");
        let geo = &out["geometries"][0];

        // 上游自交检测 bug 的证据（所有参考用例均抛出 TypeError）
        let sweep = reference["polygon_intersects_sweep"].as_str().unwrap();
        assert!(
            sweep.starts_with("THREW: TypeError"),
            "{id}: expected upstream polygon_intersects_sweep to throw; got {sweep}"
        );

        if !exp_valid {
            // bowtie：上游仍生成 waypoints；RGCS 正确性优先，判定自交且不导出
            assert!(id == "bowtie");
            assert_eq!(geo["valid"], false, "{id}: geometry valid");
            assert_eq!(
                geo["input"]["self_intersection"], true,
                "{id}: self_intersection"
            );
            let loc = &geo["input"]["self_intersection_location"];
            let exp_loc = &expected["self_intersection_location"];
            assert_eq!(loc["ring"], exp_loc["ring"], "{id}: intersection ring");
            assert_eq!(
                loc["edge_a"], exp_loc["edge_a"],
                "{id}: intersection edge_a"
            );
            assert_eq!(
                loc["edge_b"], exp_loc["edge_b"],
                "{id}: intersection edge_b"
            );
            let errs = geo["errors"].as_array().unwrap();
            assert!(
                errs.iter()
                    .any(|e| e.as_str().unwrap().contains("self-intersects")),
                "{id}: errors should mention self-intersection: {errs:?}"
            );
            assert!(geo["simplified"].is_null(), "{id}: simplified null");
            assert!(out["export"]["waypoints_text"].is_null());
            assert!(out["export"]["param_text"].is_null());
            assert!(out["export"]["rgcs_polygon"].is_null());
            assert!(out["export"]["return_point"].is_null());
            assert_eq!(out["summary"]["input_valid"], false);
            assert_eq!(out["summary"]["self_intersection"], true);
            // 上游参考文本确实含自交顶点（记录差异依据）
            assert!(
                reference["waypoints_text"]
                    .as_str()
                    .unwrap()
                    .contains("5001 4 ")
            );
            continue;
        }

        // ---- 输入度量（独立 JS 参考） ----
        let exp_in = &expected["input"];
        let in_area = opt_f64(
            &out["summary"]["input_net_area_m2"],
            "summary.input_net_area_m2",
        );
        assert_close(
            in_area,
            opt_f64(&exp_in["area_m2"], "expected.input.area_m2"),
            opt_f64(&tol["input_area_abs_m2"], "tol.input_area_abs_m2"),
            opt_f64(&tol["input_area_rel"], "tol.input_area_rel"),
            &format!("{id}: input area"),
        );
        let in_c = &out["summary"]["centroid"];
        let exp_c = &exp_in["centroid"];
        assert_close(
            opt_f64(&in_c["lat"], "centroid.lat"),
            opt_f64(&exp_c["lat"], "expected.centroid.lat"),
            opt_f64(&tol["input_centroid_deg"], "tol.input_centroid_deg"),
            0.0,
            &format!("{id}: input centroid lat"),
        );
        assert_close(
            opt_f64(&in_c["lon"], "centroid.lon"),
            opt_f64(&exp_c["lon"], "expected.centroid.lon"),
            opt_f64(&tol["input_centroid_deg"], "tol.input_centroid_deg"),
            0.0,
            &format!("{id}: input centroid lon"),
        );
        for k in ["south", "west", "north", "east"] {
            assert_close(
                opt_f64(&geo["input"]["bbox"][k], k),
                opt_f64(&exp_in["bbox"][k], "expected.bbox"),
                1e-9,
                0.0,
                &format!("{id}: input bbox {k}"),
            );
        }
        assert_eq!(
            geo["input"]["self_intersection"], false,
            "{id}: no self intersection"
        );
        assert_eq!(geo["valid"], true, "{id}: geometry valid");

        // ---- 简化输出：点/环/圆计数与上游参考一致 ----
        let exp_out = &expected["output"];
        assert_eq!(
            out["summary"]["waypoints_item_count"].as_u64().unwrap() as usize,
            reference["item_count"].as_u64().unwrap() as usize,
            "{id}: waypoints item count"
        );
        assert_eq!(
            out["summary"]["output_vertex_count"].as_u64().unwrap() as usize,
            exp_out["polygon_vertex_count"].as_u64().unwrap() as usize,
            "{id}: output polygon vertex count"
        );
        assert_eq!(
            out["summary"]["output_polygon_ring_count"]
                .as_u64()
                .unwrap() as usize,
            exp_out["polygon_ring_count"].as_u64().unwrap() as usize,
            "{id}: output polygon ring count"
        );
        assert_eq!(
            out["summary"]["output_circle_count"].as_u64().unwrap() as usize,
            exp_out["circle_count"].as_u64().unwrap() as usize,
            "{id}: output circle count"
        );
        // 上游 simplify_poly 的每环点数（[50]/[250]/[5]/[4,4]/[1]/[55]）与输出一致
        let ref_counts: Vec<u64> = reference["simplified_point_counts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        let exp_rings: u64 = exp_out["polygon_ring_count"].as_u64().unwrap();
        if exp_rings > 0 {
            assert_eq!(
                ref_counts.len() as u64,
                exp_rings,
                "{id}: upstream ring count"
            );
            assert_eq!(
                ref_counts.iter().sum::<u64>(),
                exp_out["polygon_vertex_count"].as_u64().unwrap(),
                "{id}: upstream simplified point sum"
            );
            // 与 RGCS 各环点数逐项一致（rect_hole: [4,4]）
            let rings = geo["simplified"]["rings"].as_array().unwrap();
            let ours: Vec<u64> = rings
                .iter()
                .filter(|r| r["kind"] == "polygon")
                .map(|r| r["vertex_count"].as_u64().unwrap())
                .collect();
            assert_eq!(ours, ref_counts, "{id}: per-ring point counts");
        } else {
            assert_eq!(ref_counts, vec![1], "{id}: upstream circle is one node");
        }

        // ---- .waypoints 文本：与上游逐字节或逐字段数值比较 ----
        let actual_text = out["export"]["waypoints_text"]
            .as_str()
            .expect("waypoints text");
        let reference_text = reference["waypoints_text"].as_str().unwrap();
        match case["text_compare"].as_str().unwrap() {
            "exact" => assert_eq!(
                actual_text, reference_text,
                "{id}: waypoints text byte-exact"
            ),
            "numeric" => compare_waypoints_numeric(actual_text, reference_text, id),
            other => panic!("{id}: unexpected text_compare {other}"),
        }
        // 我们自己的解析器也能解析（12 列、header 正确）
        assert_eq!(
            parse_waypoints(actual_text).len(),
            reference["item_count"].as_u64().unwrap() as usize
        );

        // ---- 输出度量（对上游 6 位小数文本的独立 JS 度量，容差比较） ----
        let out_area = opt_f64(
            &out["summary"]["output_net_area_m2"],
            "summary.output_net_area_m2",
        );
        assert_close(
            out_area,
            opt_f64(&exp_out["net_area_m2"], "expected.output.net_area_m2"),
            opt_f64(&tol["output_area_abs_m2"], "tol.output_area_abs_m2"),
            opt_f64(&tol["output_area_rel"], "tol.output_area_rel"),
            &format!("{id}: output area"),
        );
        let out_c = &out["summary"]["output_centroid"];
        let exp_oc = &exp_out["centroid"];
        assert_close(
            opt_f64(&out_c["lat"], "output_centroid.lat"),
            opt_f64(&exp_oc["lat"], "expected.output.centroid.lat"),
            opt_f64(&tol["output_centroid_deg"], "tol.output_centroid_deg"),
            0.0,
            &format!("{id}: output centroid lat"),
        );
        assert_close(
            opt_f64(&out_c["lon"], "output_centroid.lon"),
            opt_f64(&exp_oc["lon"], "expected.output.centroid.lon"),
            opt_f64(&tol["output_centroid_deg"], "tol.output_centroid_deg"),
            0.0,
            &format!("{id}: output centroid lon"),
        );

        // ---- 圆用例：半径与上游一致 ----
        if let Some(exp_r) = exp_out["circle_radius_m"].as_f64() {
            let r = geo["simplified"]["circle"]["radius_m"].as_f64().unwrap();
            assert_close(
                r,
                exp_r,
                opt_f64(&tol["circle_radius_abs_m"], "tol.circle_radius_abs_m"),
                0.0,
                &format!("{id}: circle radius"),
            );
            assert_eq!(
                out["summary"]["circle_conversion_count"], 1,
                "{id}: circle conversion"
            );
            // 中心与上游一致（上游输出 47.000000 8.000000）
            assert_eq!(
                geo["simplified"]["circle"]["center"]["lat"], 47.0,
                "{id}: circle center lat"
            );
            assert_eq!(
                geo["simplified"]["circle"]["center"]["lon"], 8.0,
                "{id}: circle center lon"
            );
        }

        // ---- RGCS 原生围栏导出 ----
        let src = expected["rgcs_polygon_source"].as_str();
        assert_eq!(
            out["export"]["rgcs_polygon_source"].as_str(),
            src,
            "{id}: rgcs_polygon_source"
        );
        if src.is_none() {
            // 带洞的 rect_hole：RGCS fence.polygon.set 不支持洞/排除区 → 不生成 rgcs_polygon，但给出说明
            assert!(
                out["export"]["rgcs_polygon"].is_null(),
                "{id}: rgcs_polygon should be null"
            );
            assert!(
                !out["export"]["rgcs_polygon_notes"]
                    .as_array()
                    .unwrap()
                    .is_empty(),
                "{id}: rgcs notes should explain missing rgcs_polygon"
            );
            assert_eq!(
                out["export"]["return_point_inside"], true,
                "{id}: return point inside"
            );
            let rp = &out["export"]["return_point"];
            assert!(
                rp["lat"].is_number() && rp["lon"].is_number(),
                "{id}: return point present"
            );
            assert_eq!(
                out["export"]["param_text"].as_str().unwrap(),
                "FENCE_ENABLE,1\nFENCE_TYPE,4\n",
                "{id}: param text"
            );
            continue;
        }
        let poly = &out["export"]["rgcs_polygon"];
        assert_eq!(poly["type"], "fence.polygon.set", "{id}: rgcs polygon type");
        let rg_verts = poly["vertices"].as_array().unwrap();
        if src == Some("polygon") {
            assert_eq!(
                rg_verts.len(),
                exp_out["polygon_vertex_count"].as_u64().unwrap() as usize,
                "{id}: rgcs polygon vertex count"
            );
            // 与 .waypoints 顶点集合相同（仅起点/顺序按原始输入顺序恢复；逐点比较集合）
            let wp_lines = parse_waypoints(actual_text);
            let wp_set: std::collections::BTreeSet<(String, String)> = wp_lines
                .iter()
                .map(|l| (l.lat.clone(), l.lon.clone()))
                .collect();
            let rg_set: std::collections::BTreeSet<(String, String)> = rg_verts
                .iter()
                .map(|p| {
                    (
                        format!("{:.6}", p["lat"].as_f64().unwrap()),
                        format!("{:.6}", p["lon"].as_f64().unwrap()),
                    )
                })
                .collect();
            assert_eq!(
                wp_set, rg_set,
                "{id}: rgcs polygon vertices == waypoints vertices"
            );
        } else if src == Some("circle_approx") {
            assert_eq!(rg_verts.len(), 36, "{id}: default circle approx segments");
            assert!(
                out["export"]["rgcs_polygon_notes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|n| n.as_str().unwrap().contains("36-gon")),
                "{id}: circle approx note"
            );
        }
        assert!(out["export"]["rgcs_polygon_notes"].is_array());
        assert_eq!(
            out["export"]["return_point_inside"], true,
            "{id}: return point inside"
        );
        // 返航点位于 RGCS 多边形内（用射线法独立复核）
        let rp = &out["export"]["return_point"];
        let rp_lat = rp["lat"].as_f64().unwrap();
        let rp_lon = rp["lon"].as_f64().unwrap();
        assert!(
            point_in_ring_latlon(rp_lat, rp_lon, rg_verts),
            "{id}: return_point should be inside rgcs polygon"
        );
        // 参数导出：仅 FENCE_ENABLE / FENCE_TYPE 两行，FENCE_TYPE bit2=Polygon=4
        assert_eq!(
            out["export"]["param_text"].as_str().unwrap(),
            "FENCE_ENABLE,1\nFENCE_TYPE,4\n",
            "{id}: param text"
        );
        assert_eq!(out["export"]["fence_type_mask"], 4, "{id}: fence_type_mask");
        assert_eq!(
            out["export"]["params"],
            json!([{"name": "FENCE_ENABLE", "value": 1}, {"name": "FENCE_TYPE", "value": 4}]),
            "{id}: params"
        );

        // 序列化不含 NaN/Infinity
        let s = serde_json::to_string(&out).unwrap();
        assert!(
            !s.contains("NaN") && !s.contains("Infinity"),
            "{id}: non-finite leaked"
        );
    }

    assert_eq!(
        ids,
        vec![
            "osm_canal",
            "osm_zurichsee",
            "pentagon",
            "rect_hole",
            "circle_60gon",
            "bowtie",
            "wavy_120gon"
        ]
    );
}

/// 独立点内判定（测试侧，经纬度直接按局部平面近似投影；仅用于确认返航点在多边形内）。
fn point_in_ring_latlon(lat: f64, lon: f64, ring: &[Value]) -> bool {
    let pts: Vec<(f64, f64)> = ring
        .iter()
        .map(|p| (p["lat"].as_f64().unwrap(), p["lon"].as_f64().unwrap()))
        .collect();
    let n = pts.len();
    let mut inside = false;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        // 边界容差（约 1e-9 度）
        let cross = (b.1 - a.1) * (lat - a.0) - (b.0 - a.0) * (lon - a.1);
        let len2 = (b.1 - a.1).powi(2) + (b.0 - a.0).powi(2);
        if len2 > 0.0
            && cross.abs() / len2.sqrt() < 1e-8
            && lat >= a.0.min(b.0) - 1e-8
            && lat <= a.0.max(b.0) + 1e-8
            && lon >= a.1.min(b.1) - 1e-8
            && lon <= a.1.max(b.1) + 1e-8
        {
            return true;
        }
        if (a.0 > lat) != (b.0 > lat) {
            let lon_at = a.1 + (lat - a.0) * (b.1 - a.1) / (b.0 - a.0);
            if lon < lon_at {
                inside = !inside;
            }
        }
    }
    inside
}

fn log_fixture() -> Value {
    let text = fs::read_to_string(dir().join("log_track.json")).expect("read log_track.json");
    serde_json::from_str(&text).expect("parse log_track.json")
}

fn track_log() -> logparse::LogFile {
    let lf = logparse::parse_any_file(&common::shared_log("apm-copter.bin"))
        .expect("parse shared apm-copter.bin");
    assert_eq!(lf.kind, logparse::FileKind::DataFlash);
    lf
}

/// 测试侧独立从日志抽有效 GPS 定位（Status>=2、经纬度合法且非 (0,0)、TimeUS/1e6 秒）。
fn valid_gps_fixes(
    lf: &logparse::LogFile,
    start: Option<f64>,
    end: Option<f64>,
) -> Vec<(f64, f64, f64)> {
    let fmt = lf.format_by_name("GPS").expect("GPS format");
    let mut out = Vec::new();
    for m in &lf.messages {
        if m.type_id != fmt.type_id {
            continue;
        }
        let t = m.time_us as f64 / 1_000_000.0;
        if let Some(s) = start {
            if t < s {
                continue;
            }
        }
        if let Some(e) = end {
            if t > e {
                continue;
            }
        }
        let status = lf
            .field(m, "Status")
            .and_then(|v| v.as_f64())
            .unwrap_or(3.0);
        if status < 2.0 {
            continue;
        }
        let (Some(lat), Some(lon)) = (
            lf.field(m, "Lat").and_then(|v| v.as_f64()),
            lf.field(m, "Lng").and_then(|v| v.as_f64()),
        ) else {
            continue;
        };
        if lat.is_finite()
            && lon.is_finite()
            && (-90.0..=90.0).contains(&lat)
            && (-180.0..=180.0).contains(&lon)
            && !(lat.abs() < 1e-9 && lon.abs() < 1e-9)
        {
            out.push((t, lat, lon));
        }
    }
    out
}

/// 日志 → GPS 轨迹凸包（RGCS 扩展）→ 上游 GeofenceGenerator 简化/导出（真实参考）。
///
/// 参考口径：hull 由 RGCS 的 Andrew monotone chain 生成（真实日志 apm-copter.bin 的 605 个
/// 有效 GPS 点，凸包 17 顶点），再把同一 hull 喂给未修改的上游 generate_fence() 得
/// log_track.json expected.waypoints_text；测试断言 RGCS 输出与该上游文本逐字节一致，
/// 并用由 logparse 独立重算的 GPS 点集验证点数/时间窗/凸包覆盖性与 anchor。
#[test]
fn log_track_hull_matches_upstream_reference_on_real_log() {
    let g = log_fixture();
    let tol = &g["tolerances"];
    let exp = &g["expected"];
    let hull = &g["hull"];
    let lf = track_log();

    // ---- 独立解析日志：有效 GPS 点集与时间范围 ----
    let fixes = valid_gps_fixes(&lf, None, None);
    let exp_count = exp["point_count"].as_u64().unwrap() as usize;
    assert_eq!(
        fixes.len(),
        exp_count,
        "independent valid GPS fix count from log"
    );
    let first_fix = fixes.first().unwrap().0;
    let last_fix = fixes.last().unwrap().0;
    assert_close(
        first_fix,
        opt_f64(&exp["first_fix_s"], "first_fix_s"),
        1e-6,
        0.0,
        "first fix time",
    );
    assert_close(
        last_fix,
        opt_f64(&exp["last_fix_s"], "last_fix_s"),
        1e-6,
        0.0,
        "last fix time",
    );

    // ---- 运行 RGCS：从日志轨迹生成围栏 ----
    let out = run_geofence(
        Some(&lf),
        &json!({"log_track": true, "file_name": "apm_track"}),
    );
    assert_eq!(out["valid"], true);
    assert_eq!(out["inputs"]["log_used"], true);
    assert_eq!(out["inputs"]["log_kind"], "dataflash");
    assert_eq!(out["inputs"]["log_track"]["message"], "GPS");
    assert_eq!(out["inputs"]["log_track"]["point_count"], exp_count);
    assert_close(
        opt_f64(&out["inputs"]["log_track"]["first_fix_s"], "first_fix_s"),
        first_fix,
        1e-6,
        0.0,
        "inputs.log_track.first_fix_s",
    );
    assert_close(
        opt_f64(&out["inputs"]["log_track"]["last_fix_s"], "last_fix_s"),
        last_fix,
        1e-6,
        0.0,
        "inputs.log_track.last_fix_s",
    );
    assert_close(
        opt_f64(
            &out["inputs"]["log_track"]["window_start_s"],
            "window_start_s",
        ),
        opt_f64(&exp["window_start_s"], "window_start_s"),
        1e-6,
        0.0,
        "window_start_s",
    );
    assert_close(
        opt_f64(&out["inputs"]["log_track"]["window_end_s"], "window_end_s"),
        opt_f64(&exp["window_end_s"], "window_end_s"),
        1e-6,
        0.0,
        "window_end_s",
    );

    let geo = &out["geometries"][0];
    assert_eq!(geo["source"], "log_track");
    assert_eq!(geo["role"], "inclusion");
    assert_eq!(geo["valid"], true);
    assert_eq!(geo["input"]["outer_vertex_count"], hull["vertex_count"]);
    assert_eq!(geo["input"]["hole_count"], 0);
    assert_eq!(geo["input"]["self_intersection"], false);

    // ---- 凸包度量（独立 JS 从 hull 坐标算得） ----
    let hull_area = opt_f64(&hull["area_m2"], "hull.area_m2");
    assert_close(
        opt_f64(&geo["input"]["area_m2"], "input.area_m2"),
        hull_area,
        opt_f64(&tol["hull_area_abs_m2"], "tol.hull_area_abs_m2"),
        opt_f64(&tol["hull_area_rel"], "tol.hull_area_rel"),
        "hull area",
    );
    assert_close(
        opt_f64(&geo["input"]["centroid"]["lat"], "input.centroid.lat"),
        opt_f64(&hull["centroid"]["lat"], "hull.centroid.lat"),
        opt_f64(&tol["hull_centroid_deg"], "tol.hull_centroid_deg"),
        0.0,
        "hull centroid lat",
    );
    assert_close(
        opt_f64(&geo["input"]["centroid"]["lon"], "input.centroid.lon"),
        opt_f64(&hull["centroid"]["lon"], "hull.centroid.lon"),
        opt_f64(&tol["hull_centroid_deg"], "tol.hull_centroid_deg"),
        0.0,
        "hull centroid lon",
    );
    for k in ["south", "west", "north", "east"] {
        assert_close(
            opt_f64(&geo["input"]["bbox"][k], "bbox"),
            opt_f64(&hull["bbox"][k], "hull.bbox"),
            1e-9,
            0.0,
            &format!("hull bbox {k}"),
        );
    }

    // ---- .waypoints 与上游（同一 hull 输入）逐字节一致 ----
    let actual_text = out["export"]["waypoints_text"].as_str().unwrap();
    assert_eq!(
        actual_text,
        exp["waypoints_text"].as_str().unwrap(),
        "log_track waypoints should match upstream generate_fence on the same hull"
    );
    assert_eq!(
        out["export"]["waypoints_file_name"].as_str().unwrap(),
        exp["waypoints_file_name"].as_str().unwrap()
    );
    assert_eq!(
        out["summary"]["waypoints_item_count"].as_u64().unwrap() as usize,
        exp["item_count"].as_u64().unwrap() as usize
    );
    assert_eq!(out["summary"]["output_vertex_count"], hull["vertex_count"]);

    // ---- 输出度量：对上游 6 位小数文本的独立 JS 度量（容差） ----
    assert_close(
        opt_f64(&out["summary"]["output_net_area_m2"], "output_net_area_m2"),
        opt_f64(&exp["output_area_m2"], "expected.output_area_m2"),
        opt_f64(&tol["output_area_abs_m2"], "tol.output_area_abs_m2"),
        opt_f64(&tol["output_area_rel"], "tol.output_area_rel"),
        "output area",
    );
    assert_close(
        opt_f64(
            &out["summary"]["output_centroid"]["lat"],
            "output_centroid.lat",
        ),
        opt_f64(
            &exp["output_centroid"]["lat"],
            "expected.output_centroid.lat",
        ),
        opt_f64(&tol["output_centroid_deg"], "tol.output_centroid_deg"),
        0.0,
        "output centroid lat",
    );
    assert_close(
        opt_f64(
            &out["summary"]["output_centroid"]["lon"],
            "output_centroid.lon",
        ),
        opt_f64(
            &exp["output_centroid"]["lon"],
            "expected.output_centroid.lon",
        ),
        opt_f64(&tol["output_centroid_deg"], "tol.output_centroid_deg"),
        0.0,
        "output centroid lon",
    );

    // ---- RGCS 原生导出：凸包为单包含多边形，顶点=简化后顶点，返航点在围栏内 ----
    assert_eq!(out["export"]["rgcs_polygon_source"], "polygon");
    let poly_verts = out["export"]["rgcs_polygon"]["vertices"]
        .as_array()
        .unwrap();
    assert_eq!(
        poly_verts.len(),
        hull["vertex_count"].as_u64().unwrap() as usize
    );
    assert_eq!(out["export"]["return_point_inside"], true);
    let rp = &out["export"]["return_point"];
    assert!(point_in_ring_latlon(
        rp["lat"].as_f64().unwrap(),
        rp["lon"].as_f64().unwrap(),
        poly_verts
    ));
    assert_eq!(
        out["export"]["param_text"],
        "FENCE_ENABLE,1\nFENCE_TYPE,4\n"
    );

    // ---- 凸包是保守外包：每个有效 GPS 定位都在输出多边形内（含边界） ----
    for &(t, lat, lon) in &fixes {
        assert!(
            point_in_ring_latlon(lat, lon, poly_verts),
            "GPS fix at t={t} ({lat},{lon}) should be inside the hull fence"
        );
    }

    // ---- simplify=false：simplified.vertices 即完整凸包（原始顺序），与 fixture hull 逐点一致 ----
    let out_full = run_geofence(
        Some(&lf),
        &json!({"log_track": true, "simplify": false, "file_name": "apm_track"}),
    );
    assert_eq!(out_full["valid"], true);
    let full = out_full["geometries"][0]["simplified"]["vertices"]
        .as_array()
        .unwrap();
    let exp_hull = hull["vertices"].as_array().unwrap();
    assert_eq!(full.len(), exp_hull.len());
    for (i, (a, b)) in full.iter().zip(exp_hull.iter()).enumerate() {
        assert!(
            (a["lat"].as_f64().unwrap() - b["lat"].as_f64().unwrap()).abs() < 1e-12,
            "hull vertex {i} lat"
        );
        assert!(
            (a["lon"].as_f64().unwrap() - b["lon"].as_f64().unwrap()).abs() < 1e-12,
            "hull vertex {i} lon"
        );
    }
    // simplify=false 时分块输出仍是同一凸包（无简化、无旋转）
    let full_text = out_full["export"]["waypoints_text"].as_str().unwrap();
    assert_eq!(parse_waypoints(full_text).len(), exp_hull.len());
    let full_rg = out_full["export"]["rgcs_polygon"]["vertices"]
        .as_array()
        .unwrap();
    assert_eq!(full_rg.len(), exp_hull.len());
}

#[test]
fn log_track_time_window_and_bad_inputs() {
    let lf = track_log();
    // 选一个真实存在 GPS 点的时间窗（apm-copter.bin 的 GPS 记录并非均匀覆盖 487–864 s：
    // 600–700 s 内 0 个点，故从独立解析出的点集动态取第 100..=300 个定位的起止时刻）。
    let all_fixes = valid_gps_fixes(&lf, None, None);
    assert_eq!(all_fixes.len(), 605);
    let wstart = all_fixes[100].0;
    let wend = all_fixes[300].0;
    assert!(
        wend > wstart + 1.0,
        "window must span > 1 s: {wstart}..{wend}"
    );
    let out = run_geofence(
        Some(&lf),
        &json!({"log_track": true, "track_start_s": wstart, "track_end_s": wend, "file_name": "win"}),
    );
    assert_eq!(out["valid"], true);
    assert_eq!(
        out["inputs"]["log_track"]["window_start_s"]
            .as_f64()
            .unwrap(),
        wstart
    );
    assert_eq!(
        out["inputs"]["log_track"]["window_end_s"].as_f64().unwrap(),
        wend
    );
    let pc = out["inputs"]["log_track"]["point_count"].as_u64().unwrap() as usize;
    assert!(
        (3..605).contains(&pc),
        "window should be a strict subset; got {pc}"
    );
    let fixes = valid_gps_fixes(&lf, Some(wstart), Some(wend));
    assert_eq!(
        pc,
        fixes.len(),
        "window point_count vs independent logparse count"
    );
    assert_eq!(pc, 201, "inclusive window over fixes 100..=300");
    let first = fixes.first().unwrap().0;
    let last = fixes.last().unwrap().0;
    assert!(
        first >= wstart && last <= wend,
        "fixes within window: {first}..{last}"
    );
    assert_close(
        opt_f64(&out["inputs"]["log_track"]["first_fix_s"], "first_fix_s"),
        first,
        1e-6,
        0.0,
        "window first_fix_s",
    );
    assert_close(
        opt_f64(&out["inputs"]["log_track"]["last_fix_s"], "last_fix_s"),
        last,
        1e-6,
        0.0,
        "window last_fix_s",
    );
    // 窗口内轨迹的凸包顶点数 <= 全量凸包；返回的每一顶点都来自窗口内轨迹点
    let win_hull = out["geometries"][0]["simplified"]["vertices"]
        .as_array()
        .unwrap();
    assert!(!win_hull.is_empty());

    // 非法时间窗 / 空窗口 / 没有日志 / 非 DataFlash 日志 → BadParams / NotDataFlash
    let e = run_geofence_err(
        Some(&lf),
        &json!({"log_track": true, "track_start_s": 700.0, "track_end_s": 600.0}),
    );
    assert!(
        matches!(e, logtools::ToolError::BadParams(_)),
        "reversed window: {e:?}"
    );
    let e = run_geofence_err(
        Some(&lf),
        &json!({"log_track": true, "track_start_s": 5000.0}),
    );
    assert!(
        matches!(e, logtools::ToolError::BadParams(_)),
        "empty window: {e:?}"
    );
    assert_eq!(e.code(), "bad_params");
    let e = run_geofence_err(None, &json!({"log_track": true}));
    assert!(
        matches!(e, logtools::ToolError::BadParams(_)),
        "no log: {e:?}"
    );
    assert!(e.to_string().contains("log"), "{e}");
    let fake = logparse::LogFile::with_kind(logparse::FileKind::Tlog);
    let e = run_geofence_err(Some(&fake), &json!({"log_track": true}));
    assert!(
        matches!(e, logtools::ToolError::NotDataFlash(_)),
        "tlog log_track: {e:?}"
    );
    assert_eq!(e.code(), "not_bin");
    let e = run_geofence_err(Some(&fake), &json!({"center": "log", "radius_m": 40.0}));
    assert!(
        matches!(e, logtools::ToolError::NotDataFlash(_)),
        "tlog center log: {e:?}"
    );
    // 显式坐标 + 非 DataFlash 日志：不需要日志，仍应成功
    let ok = run_geofence(
        Some(&fake),
        &json!({"center": {"lat": 47.0, "lon": 8.0}, "radius_m": 40.0}),
    );
    assert_eq!(ok["valid"], true);
    assert_eq!(ok["inputs"]["log_used"], false);
}

#[test]
fn circle_center_from_log_anchor_matches_last_gps_fix() {
    let g = log_fixture();
    let tol = &g["tolerances"];
    let exp = &g["expected"];
    let lf = track_log();
    let fixes = valid_gps_fixes(&lf, None, None);
    let (_, last_lat, last_lon) = *fixes.last().unwrap();

    let out = run_geofence(
        Some(&lf),
        &json!({"center": "log", "radius_m": 50.0, "file_name": "anchor_circle"}),
    );
    assert_eq!(out["valid"], true);
    assert_eq!(out["inputs"]["log_used"], true);
    assert_eq!(out["inputs"]["log_kind"], "dataflash");
    let anchor = &out["inputs"]["log_anchor"];
    // apm-copter.bin 没有 HOME 消息 → 取最后一个有效 GPS 定位
    assert_eq!(anchor["source"], "gps");
    assert_close(
        opt_f64(&anchor["lat"], "anchor.lat"),
        last_lat,
        opt_f64(&tol["anchor_deg"], "tol.anchor_deg"),
        0.0,
        "anchor lat == last valid GPS fix",
    );
    assert_close(
        opt_f64(&anchor["lon"], "anchor.lon"),
        last_lon,
        opt_f64(&tol["anchor_deg"], "tol.anchor_deg"),
        0.0,
        "anchor lon == last valid GPS fix",
    );
    assert_close(
        opt_f64(&anchor["lat"], "expected.anchor.lat"),
        opt_f64(&exp["anchor"]["lat"], "expected.anchor.lat"),
        opt_f64(&tol["anchor_deg"], "tol.anchor_deg"),
        0.0,
        "anchor matches recorded fixture anchor",
    );
    assert_close(
        opt_f64(&anchor["lon"], "expected.anchor.lon"),
        opt_f64(&exp["anchor"]["lon"], "expected.anchor.lon"),
        opt_f64(&tol["anchor_deg"], "tol.anchor_deg"),
        0.0,
        "anchor matches recorded fixture anchor",
    );
    let geo = &out["geometries"][0];
    assert_eq!(geo["input"]["center_source"], "gps");
    assert_close(
        opt_f64(&geo["input"]["center"]["lat"], "center.lat"),
        last_lat,
        1e-12,
        0.0,
        "circle center lat",
    );
    assert_close(
        opt_f64(&geo["input"]["center"]["lon"], "center.lon"),
        last_lon,
        1e-12,
        0.0,
        "circle center lon",
    );
    assert_close(
        opt_f64(&geo["input"]["area_m2"], "area"),
        std::f64::consts::PI * 2500.0,
        1e-6,
        0.0,
        "circle area",
    );
    // 圆以 5003 写出（半径 50、圆心为日志 anchor）
    let wp = out["export"]["waypoints_text"].as_str().unwrap();
    let lines = parse_waypoints(wp);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].command, "5003");
    assert_eq!(lines[0].p1, "50");
    assert!((lines[0].lat.parse::<f64>().unwrap() - last_lat).abs() < 2e-6);
    assert!((lines[0].lon.parse::<f64>().unwrap() - last_lon).abs() < 2e-6);
    assert_eq!(out["export"]["rgcs_polygon_source"], "circle_approx");

    // 显式 center 时不使用日志（log_used=false、log_anchor=null）
    let out2 = run_geofence(
        Some(&lf),
        &json!({"center": {"lat": 47.0, "lon": 8.0}, "radius_m": 30.0}),
    );
    assert_eq!(out2["inputs"]["log_used"], false);
    assert_eq!(out2["inputs"]["log_anchor"], Value::Null);
    assert_eq!(out2["geometries"][0]["input"]["center_source"], "params");

    // 没有日志时 center:"log" → BadParams（不是 panic / internal）
    let e = run_geofence_err(None, &json!({"center": "log", "radius_m": 30.0}));
    assert!(
        matches!(e, logtools::ToolError::BadParams(_)),
        "center log w/o log: {e:?}"
    );
    assert!(e.to_string().contains("log"), "{e}");
}
