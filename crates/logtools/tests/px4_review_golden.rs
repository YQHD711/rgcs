//! px4_review 黄金回归 + 参数/错误/取消/抽稀/非有限覆盖。
//!
//! 黄金参考由 .tmp/px4_reference.py（副本 tests/fixtures/px4_review/reference.py）用本机 pyulog（Flight Review
//! 同款 ULog 解析库）独立重算，生成 tests/fixtures/px4_review/golden.json；日志 SHA-256、来源、容差与口径说明
//! 见同目录 README.md 与 golden.json。
//!
//! 覆盖：
//! - 3 份真实日志（sample.ulg 旧固件 / px4-log40.ulg 新固件无 GPS / px4-log11.ulg 带 GPS）× 整段 + 时间窗 + 裁剪窗 +
//!   max_points 抽稀 + 仅给终点 -> 共 9 个 golden case：逐项断言 log/window/summary/modes/charts 采样值、events.text、
//!   checks 的 id/顺序/severity，以及数组等长、无 NaN/Infinity、抽稀首末保持。
//! - 错误参数（非数字/非对象/start>=end/越界/无重叠/窗口过窄）-> BadParams；.bin/DataFlash -> not_ulog；无日志 -> no_log。
//! - 取消（预置取消 / 首次 progress 回调内取消）-> Cancelled。
//! - 抽稀上限（max_points clamp 200..=2000；数组等长 <= max_points；首末采样点与全分辨率一致；全分辨率统计不受抽稀影响）。
//! - 非有限值：EKF NaN ratio 不进入统计、curve 写 null、JSON 不含 NaN/Infinity；actuator_motors NaN 通道被过滤。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use logparse::{FileKind, LogFile};
use logtools::{Ctl, ToolError, run};
use serde_json::Value;

const CHECK_IDS: [&str; 12] = [
    "log_integrity",
    "arming",
    "attitude_tracking",
    "battery",
    "vibration",
    "actuators",
    "ekf_innovation",
    "gps",
    "cpu",
    "text_events",
    "failsafe",
    "modes",
];

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/px4_review")
}

fn load_json(path: &PathBuf) -> Value {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()))
}

fn parse_fixture(name: &str) -> Arc<LogFile> {
    let file = match name {
        "log40.ulg" => "px4-log40.ulg",
        "log11.ulg" => "px4-log11.ulg",
        other => other,
    };
    let p = fixture_dir().join("logs").join(file);
    Arc::new(
        logparse::parse_any_file(&p)
            .unwrap_or_else(|e| panic!("failed to parse fixture {}: {e}", p.display())),
    )
}

fn run_with(lf: Arc<LogFile>, params: &Value) -> Result<Value, ToolError> {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    run("px4_review", Some(lf), params, &mut ctl)
}

fn run_ok(lf: &Arc<LogFile>, params: &Value) -> Value {
    run_with(Arc::clone(lf), params).unwrap_or_else(|e| panic!("px4_review must succeed: {e:?}"))
}

fn close(actual: f64, expected: f64, abs: f64, rel: f64) -> bool {
    (actual - expected).abs() <= abs + rel * expected.abs()
}

fn short(v: &Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 180 {
        format!("{}…", s.chars().take(180).collect::<String>())
    } else {
        s
    }
}

#[derive(Clone, Copy, PartialEq)]
enum KeyMode {
    Exact,
    Subset,
}

/// 递归断言 expected 的数值/字符串/null/bool/数组/对象与 actual 一致（浮点容差 abs+rel*|expected|）。
fn compare_value(actual: &Value, expected: &Value, path: &str, abs: f64, rel: f64, keys: KeyMode) {
    match expected {
        Value::Null => assert!(
            actual.is_null(),
            "{path}: expected null, got {}",
            short(actual)
        ),
        Value::Bool(b) => assert_eq!(actual.as_bool(), Some(*b), "{path}: bool"),
        Value::String(s) => assert_eq!(actual.as_str(), Some(s.as_str()), "{path}: string"),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                let a = actual.as_i64().or_else(|| {
                    actual
                        .as_f64()
                        .filter(|x| x.fract() == 0.0)
                        .map(|x| x as i64)
                });
                assert_eq!(
                    a,
                    Some(i),
                    "{path}: integer expected {i}, got {}",
                    short(actual)
                );
            } else {
                let e = n.as_f64().unwrap();
                let a = actual.as_f64().unwrap_or_else(|| {
                    panic!("{path}: expected number {e}, got {}", short(actual))
                });
                assert!(
                    a.is_finite() && close(a, e, abs, rel),
                    "{path}: actual={a} expected={e} diff={} (tol abs={abs} rel={rel})",
                    (a - e).abs()
                );
            }
        }
        Value::Array(ea) => {
            let aa = actual
                .as_array()
                .unwrap_or_else(|| panic!("{path}: expected an array, got {}", short(actual)));
            assert_eq!(
                aa.len(),
                ea.len(),
                "{path}: array length actual={} expected={}",
                aa.len(),
                ea.len()
            );
            for (i, (a, e)) in aa.iter().zip(ea.iter()).enumerate() {
                compare_value(a, e, &format!("{path}[{i}]"), abs, rel, keys);
            }
        }
        Value::Object(eo) => {
            let ao = actual
                .as_object()
                .unwrap_or_else(|| panic!("{path}: expected an object, got {}", short(actual)));
            if keys == KeyMode::Exact {
                let mut ak: Vec<&String> = ao.keys().collect();
                let mut ek: Vec<&String> = eo.keys().collect();
                ak.sort();
                ek.sort();
                assert_eq!(ak, ek, "{path}: object key sets differ");
            }
            for (k, ev) in eo {
                let av = ao.get(k).unwrap_or_else(|| {
                    panic!(
                        "{path}.{k}: missing key (actual keys: {:?})",
                        ao.keys().collect::<Vec<_>>()
                    )
                });
                compare_value(av, ev, &format!("{path}.{k}"), abs, rel, keys);
            }
        }
    }
}

fn get_path<'a>(v: &'a Value, dotted: &str) -> &'a Value {
    let mut cur = v;
    for seg in dotted.split('.') {
        cur = cur
            .get(seg)
            .unwrap_or_else(|| panic!("chart is missing path {dotted}"));
    }
    cur
}

fn compare_sampled(actual_full: &[Value], expected: &[Value], path: &str, abs: f64, rel: f64) {
    assert_eq!(
        actual_full.len(),
        expected.len(),
        "{path}: decimated array length actual={} expected={}",
        actual_full.len(),
        expected.len()
    );
    for (i, (a, e)) in actual_full.iter().zip(expected.iter()).enumerate() {
        compare_value(a, e, &format!("{path}[{i}]"), abs, rel, KeyMode::Exact);
    }
}

/// 校验一个 chart：null 对齐、等长、期望采样值、null 列、labels/unit。
fn compare_chart(actual: &Value, expected: &Value, name: &str, abs: f64, rel: f64) {
    if expected.is_null() {
        assert!(
            actual.is_null(),
            "charts.{name}: expected null, got non-null"
        );
        return;
    }
    let eo = expected.as_object().expect("golden chart object");
    let ao = actual
        .as_object()
        .unwrap_or_else(|| panic!("charts.{name}: expected an object, got {}", short(actual)));
    let n = eo["len"].as_u64().expect("chart.len") as usize;
    let t = ao
        .get("t_s")
        .and_then(|v| v.as_array())
        .unwrap_or_else(|| panic!("charts.{name}.t_s missing"));
    assert_eq!(t.len(), n, "charts.{name}: t_s length");
    let first = t.first().and_then(|v| v.as_f64()).expect("t_s first value");
    let last = t.last().and_then(|v| v.as_f64()).expect("t_s last value");
    assert!(
        close(first, eo["t_first"].as_f64().unwrap(), abs, rel),
        "charts.{name}: t_first {first}"
    );
    assert!(
        close(last, eo["t_last"].as_f64().unwrap(), abs, rel),
        "charts.{name}: t_last {last}"
    );
    for w in t.windows(2) {
        assert!(
            w[1].as_f64().unwrap() > w[0].as_f64().unwrap(),
            "charts.{name}: t_s is not strictly increasing"
        );
    }

    // 同一 chart 内所有数组等长（= n）；可选列要么整列为 null，要么长度为 n
    for (k, v) in ao {
        match k.as_str() {
            "t_s" | "labels" | "unit" => {}
            "ratios" => {
                let ro = v.as_object().expect("ekf.ratios object");
                assert_eq!(ro.len(), 8, "ekf.ratios should have 8 short names");
                for (short, rv) in ro {
                    if !rv.is_null() {
                        let ra = rv.as_array().unwrap_or_else(|| {
                            panic!("ekf.ratios.{short} should be an array or null")
                        });
                        assert_eq!(ra.len(), n, "charts.{name}.ratios.{short} length");
                    }
                }
            }
            "channels" => {
                let chs = v.as_array().expect("channels array");
                for (ci, ch) in chs.iter().enumerate() {
                    let ca = ch.as_array().expect("channel array");
                    assert_eq!(ca.len(), n, "charts.{name}.channels[{ci}] length");
                }
            }
            _ => {
                if !v.is_null() {
                    let arr = v
                        .as_array()
                        .unwrap_or_else(|| panic!("charts.{name}.{k} should be an array or null"));
                    assert_eq!(arr.len(), n, "charts.{name}.{k} length");
                }
            }
        }
    }

    // 期望的非空列：逐采样点比对
    for (series, exp) in eo["series"].as_object().expect("golden chart.series") {
        let av = get_path(actual, series);
        let is_2d = exp
            .as_array()
            .and_then(|a| a.first())
            .is_some_and(|x| x.is_array());
        if is_2d {
            let exp_chs = exp.as_array().unwrap();
            let achss = av
                .as_array()
                .unwrap_or_else(|| panic!("charts.{name}.{series} should be a 2D array"));
            assert_eq!(
                achss.len(),
                exp_chs.len(),
                "charts.{name}.{series}: channel count"
            );
            for (ci, (exp_ch, ach)) in exp_chs.iter().zip(achss.iter()).enumerate() {
                let ae = ach
                    .as_array()
                    .unwrap_or_else(|| panic!("charts.{name}.{series}[{ci}] should be a 1D array"));
                compare_sampled(
                    ae,
                    exp_ch.as_array().unwrap(),
                    &format!("charts.{name}.{series}[{ci}]"),
                    abs,
                    rel,
                );
            }
        } else {
            let ae = av.as_array().unwrap_or_else(|| {
                panic!(
                    "charts.{name}.{series}: expected an array, got {}",
                    short(av)
                )
            });
            compare_sampled(
                ae,
                exp.as_array().unwrap(),
                &format!("charts.{name}.{series}"),
                abs,
                rel,
            );
        }
    }
    // 期望为 null 的列
    for ns in eo["null_series"]
        .as_array()
        .expect("golden chart.null_series")
    {
        let key = ns.as_str().unwrap();
        let av = get_path(actual, key);
        assert!(
            av.is_null(),
            "charts.{name}.{key}: expected null, got {}",
            short(av)
        );
    }
    // labels / unit
    if let Some(labels) = eo["labels"].as_array() {
        let al = ao
            .get("labels")
            .and_then(|v| v.as_array())
            .unwrap_or_else(|| panic!("charts.{name}.labels missing"));
        assert_eq!(al, labels, "charts.{name}.labels");
        if let Some(chs) = ao.get("channels").and_then(|v| v.as_array()) {
            assert_eq!(
                chs.len(),
                labels.len(),
                "charts.{name}: channel count should equal label count"
            );
        }
    }
    if let Some(unit) = eo.get("unit").and_then(|v| v.as_str()) {
        assert_eq!(
            ao.get("unit").and_then(|v| v.as_str()),
            Some(unit),
            "charts.{name}.unit"
        );
    }
}

/// 递归确认 JSON 中没有非有限数字（serde_json 正常不会产出，但防止 f64 NaN 被写成字符串等）。
/// 只报告第一处差异路径的摘要（避免 assert_eq 打印整个 7MB data）。
fn first_diff(a: &Value, b: &Value, path: &str) -> Option<String> {
    fn fmt(v: &Value) -> String {
        let s = v.to_string();
        if s.chars().count() > 120 {
            format!("{}…", s.chars().take(120).collect::<String>())
        } else {
            s
        }
    }
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            if x == y {
                None
            } else {
                Some(format!("{path}: {x} vs {y}"))
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                return Some(format!("{path}: array length {} vs {}", x.len(), y.len()));
            }
            for (i, (xi, yi)) in x.iter().zip(y.iter()).enumerate() {
                if let Some(d) = first_diff(xi, yi, &format!("{path}[{i}]")) {
                    return Some(d);
                }
            }
            None
        }
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys() {
                match y.get(k) {
                    Some(yv) => {
                        if let Some(d) = first_diff(&x[k], yv, &format!("{path}.{k}")) {
                            return Some(d);
                        }
                    }
                    None => return Some(format!("{path}.{k}: only on the left")),
                }
            }
            for k in y.keys() {
                if !x.contains_key(k) {
                    return Some(format!("{path}.{k}: only on the right"));
                }
            }
            None
        }
        _ => {
            if a == b {
                None
            } else {
                Some(format!("{path}: {} vs {}", fmt(a), fmt(b)))
            }
        }
    }
}

fn assert_all_finite(v: &Value, path: &str) {
    match v {
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                assert!(f.is_finite(), "{path}: non-finite number {n}");
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                assert_all_finite(x, &format!("{path}[{i}]"));
            }
        }
        Value::Object(o) => {
            for (k, x) in o {
                assert_all_finite(x, &format!("{path}.{k}"));
            }
        }
        // 字符串不参与数值有限性判定（warnings/message 会合法地提到 "NaN/Inf"）；
        // 非有限数值由 serde_json 序列化 round-trip 校验：若出现裸 NaN/Infinity 则重新解析失败。
        _ => {}
    }
}

fn assert_common_shape(out: &Value, lf: &LogFile, warnings_must: &[&str]) {
    let obj = out.as_object().expect("data object");
    for k in [
        "schema", "kind", "model", "log", "window", "summary", "modes", "checks", "events",
        "charts", "warnings",
    ] {
        assert!(obj.contains_key(k), "missing top-level key {k}");
    }
    assert_eq!(out["schema"], 1, "schema");
    assert_eq!(out["kind"], "px4_review", "kind");
    assert_eq!(out["model"], "rgcs-native-px4-review-rust", "model");
    // round-trip：硬断言为"可重新解析（裸 NaN/Infinity 会失败）、无字符串 NaN 字面量、数值 finite"；
    // 数值本身容差比较（serde_json 未开 float_roundtrip 时 f64 往返可差 1 ULP，不是数据错误）。
    let s = serde_json::to_string(out).expect("serialize");
    let reparsed: Value =
        serde_json::from_str(&s).expect("JSON round-trip (bare NaN/Infinity would fail to parse)");
    compare_value(out, &reparsed, "roundtrip", 1e-9, 1e-12, KeyMode::Exact);
    assert_all_finite(out, "data");
    // log 统计（logparse 侧）
    assert_eq!(out["log"]["kind"], "ulog");
    assert_eq!(
        out["log"]["records"].as_u64().unwrap() as usize,
        lf.record_count(),
        "log.records = lf.record_count()"
    );
    assert!(out["log"]["records"].as_u64().unwrap() > 0);
    for k in [
        "resync_bytes",
        "unknown_type",
        "truncated",
        "malformed_fmt",
        "length_mismatch",
    ] {
        assert_eq!(
            out["log"]["parse"][k], 0,
            "fixture should be clean: parse.{k}"
        );
    }
    assert_eq!(
        out["log"]["parse"].as_object().unwrap().len(),
        5,
        "parse has exactly 5 keys"
    );
    // checks：12 条固定 id/顺序 + 字段类型
    let checks = out["checks"].as_array().expect("checks array");
    assert_eq!(checks.len(), 12, "checks must have 12 entries");
    for (i, c) in checks.iter().enumerate() {
        assert_eq!(c["id"].as_str(), Some(CHECK_IDS[i]), "checks[{i}].id/order");
        let sev = c["severity"].as_str().expect("severity");
        assert!(
            ["ok", "info", "warn", "error"].contains(&sev),
            "checks[{i}].severity invalid: {sev}"
        );
        assert!(
            c["title"].as_str().is_some_and(|s| !s.is_empty()),
            "checks[{i}].title non-empty"
        );
        assert!(
            c["message"].as_str().is_some_and(|s| !s.is_empty()),
            "checks[{i}].message non-empty"
        );
        assert!(
            c["detail"].is_string(),
            "checks[{i}].detail is always a string"
        );
    }
    // charts：固定 10 组
    let charts = out["charts"].as_object().expect("charts object");
    let mut ck: Vec<&String> = charts.keys().collect();
    ck.sort();
    assert_eq!(
        ck,
        vec![
            "actuators",
            "altitude",
            "attitude",
            "battery",
            "cpu",
            "ekf",
            "gps",
            "rc",
            "velocity",
            "vibration"
        ],
        "charts key set"
    );
    // events.text：最多 50、按时间升序、level 合法
    let texts = out["events"]["text"].as_array().expect("events.text array");
    assert!(texts.len() <= 50, "events.text has at most 50 entries");
    let mut prev = f64::NEG_INFINITY;
    for e in texts {
        let t = e["t_s"].as_f64().expect("events.text.t_s");
        assert!(t >= prev, "events.text is not in ascending time order");
        prev = t;
        assert!(["info", "warn", "error"].contains(&e["level"].as_str().unwrap_or("")));
        assert!(e["message"].is_string());
    }
    // warnings
    let warns = out["warnings"].as_array().expect("warnings array");
    assert!(
        !warns.is_empty(),
        "warnings must not be empty (at least the heuristic disclaimer)"
    );
    let all: String = warns
        .iter()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for needle in warnings_must {
        assert!(
            all.contains(needle),
            "warnings should contain {needle:?}, actual: {all}"
        );
    }
}

// ---------------------------------------------------------------------------
// 1) 黄金：3 日志 × 9 cases
// ---------------------------------------------------------------------------

#[test]
fn golden_pyulog_reference() {
    let dir = fixture_dir();
    let golden = load_json(&dir.join("golden.json"));
    let tol = &golden["reference"]["tolerances"];
    let abs = tol["abs"].as_f64().unwrap();
    let rel = tol["rel"].as_f64().unwrap();
    let cases = golden["cases"].as_array().expect("golden.cases");
    assert!(cases.len() >= 9, "at least 3 logs x 3 scenarios");
    assert_eq!(
        golden["logs"].as_object().unwrap().len(),
        3,
        "3 fixture logs"
    );

    // 夹具日志大小必须与 golden 记录一致（确保黄金可复现）
    for (name, meta) in golden["logs"].as_object().unwrap() {
        let p = dir.join("logs").join(name);
        let data =
            fs::read(&p).unwrap_or_else(|e| panic!("failed to read fixture {}: {e}", p.display()));
        assert_eq!(
            data.len() as u64,
            meta["size"].as_u64().unwrap(),
            "{name}: size differs from golden"
        );
    }

    let mut logs: HashMap<String, Arc<LogFile>> = HashMap::new();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let log_name = case["log"].as_str().unwrap();
        let params = &case["params"];
        let expected = &case["expected"];
        let lf = logs
            .entry(log_name.to_string())
            .or_insert_with(|| parse_fixture(log_name));
        let out = i18n::with_locale(i18n::Locale::En, || run_ok(lf, params));
        if let Ok(dump) = std::env::var("PX4_REVIEW_DUMP") {
            let _ = fs::create_dir_all(&dump);
            let _ = fs::write(
                format!("{dump}/{name}.json"),
                serde_json::to_string_pretty(&out).unwrap(),
            );
        }

        assert_common_shape(&out, lf, &["heuristics"]);

        // ---- log：golden 给出 pyulog 能独立得到的子集（kind/time/info 三键/topics/param_count） ----
        compare_value(
            &out["log"],
            &expected["log"],
            &format!("{name}.log"),
            abs,
            rel,
            KeyMode::Subset,
        );
        assert!(out["log"]["info"].is_object());
        assert_eq!(
            out["log"]["info"].as_object().unwrap().len(),
            lf.info.len(),
            "{name}: log.info should contain all lf.info keys"
        );

        // ---- window / summary / modes：键集合精确一致 + 数值容差 ----
        compare_value(
            &out["window"],
            &expected["window"],
            &format!("{name}.window"),
            abs,
            rel,
            KeyMode::Exact,
        );
        compare_value(
            &out["summary"],
            &expected["summary"],
            &format!("{name}.summary"),
            abs,
            rel,
            KeyMode::Exact,
        );
        compare_value(
            &out["modes"],
            &expected["modes"],
            &format!("{name}.modes"),
            abs,
            rel,
            KeyMode::Exact,
        );
        assert_eq!(
            out["summary"]["mode_count"].as_u64().unwrap() as usize,
            out["modes"].as_array().unwrap().len()
        );

        // ---- checks：id/顺序/severity 与参考一致（title/message/detail 由 Rust 生成） ----
        let expected_checks = expected["checks"].as_array().expect("golden checks");
        let checks = out["checks"].as_array().unwrap();
        assert_eq!(checks.len(), expected_checks.len());
        for (i, (c, e)) in checks.iter().zip(expected_checks.iter()).enumerate() {
            assert_eq!(c["id"], e["id"], "{name}: checks[{i}].id");
            assert_eq!(
                c["severity"],
                e["severity"],
                "{name}: checks[{i}] ({}) severity differs; message={}",
                e["id"].as_str().unwrap_or("?"),
                c["message"]
            );
        }
        // 关键数值 token 出现在 message 中（防止"只有 severity 对、文字没数值"）
        let msg_of = |id: &str| -> &str {
            checks
                .iter()
                .find(|c| c["id"] == id)
                .and_then(|c| c["message"].as_str())
                .unwrap_or("")
        };
        if expected["checks"][2]["severity"] != "info" {
            let m = msg_of("attitude_tracking");
            assert!(
                m.contains("RMS") && m.contains("max error"),
                "{name}: attitude message should contain RMS/max error: {m}"
            );
        }
        if !out["summary"]["battery"].is_null() {
            let m = msg_of("battery");
            assert!(
                m.contains("min cell") && m.contains("min remaining"),
                "{name}: battery message: {m}"
            );
        }
        if !out["summary"]["ekf"].is_null() && !out["summary"]["ekf"]["max_ratio"].is_null() {
            let m = msg_of("ekf_innovation");
            assert!(
                m.contains("EKF max innovation ratio"),
                "{name}: ekf message: {m}"
            );
        }
        if !out["summary"]["gps"].is_null() {
            let m = msg_of("gps");
            assert!(
                m.contains("satellites") && m.contains("eph"),
                "{name}: gps message: {m}"
            );
        }
        if !out["summary"]["cpu"].is_null() && !out["summary"]["cpu"]["max_load_pct"].is_null() {
            let m = msg_of("cpu");
            assert!(m.contains("CPU max load"), "{name}: cpu message: {m}");
        }
        if !out["summary"]["actuators"].is_null() {
            let m = msg_of("actuators");
            assert!(
                m.contains("saturation time share") && m.contains("imbalance"),
                "{name}: actuators message: {m}"
            );
        }
        if !out["summary"]["vibration"].is_null() {
            let m = msg_of("vibration");
            assert!(
                m.contains("clipping") || m.contains("Vibration"),
                "{name}: vibration message: {m}"
            );
        }
        if out["modes"].as_array().is_some_and(|a| !a.is_empty()) {
            let m = msg_of("modes");
            assert!(m.contains("mode segments"), "{name}: modes message: {m}");
            assert!(
                m.contains(out["modes"][0]["name"].as_str().unwrap()),
                "{name}: modes message should contain the first mode name"
            );
        }

        // ---- events.text ----
        compare_value(
            &out["events"]["text"],
            &expected["events"]["text"],
            &format!("{name}.events.text"),
            abs,
            rel,
            KeyMode::Exact,
        );
        compare_value(
            &out["summary"]["events"],
            &expected["events"]["summary"],
            &format!("{name}.summary.events"),
            abs,
            rel,
            KeyMode::Exact,
        );
        let total = out["summary"]["events"]["text_total"].as_u64().unwrap() as usize;
        assert!(out["events"]["text"].as_array().unwrap().len() <= total.min(50));

        // ---- charts：null/长度/采样值/null 列/labels ----
        for (cname, cexp) in expected["charts"].as_object().unwrap() {
            compare_chart(
                &out["charts"][cname],
                cexp,
                &format!("{name}.{cname}"),
                abs,
                rel,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 2) 错误参数 / 非 ULog / 无日志
// ---------------------------------------------------------------------------

#[test]
fn bad_params_are_rejected_with_localized_reasons() {
    let lf = parse_fixture("log40.ulg");
    let bad = [
        serde_json::json!({"time_start_s": "abc"}),
        serde_json::json!({"time_start_s": true}),
        serde_json::json!({"time_end_s": [1.0]}),
        serde_json::json!({"time_start_s": {"x": 1}}),
        serde_json::json!({"max_points": "500"}),
        serde_json::json!({"max_points": true}),
        serde_json::json!({"time_start_s": 700.0, "time_end_s": 600.0}),
        serde_json::json!({"time_start_s": 650.0, "time_end_s": 650.0}),
        serde_json::json!({"time_start_s": 1000.0, "time_end_s": 1100.0}),
        serde_json::json!({"time_start_s": -100.0, "time_end_s": -50.0}),
        serde_json::json!({"time_start_s": 0.0, "time_end_s": 0.0000001}),
        serde_json::json!({"time_start_s": 900.0}),
        serde_json::json!({"time_end_s": 0.001}),
    ];
    for params in bad {
        let err = i18n::with_locale(i18n::Locale::En, || {
            run_with(Arc::clone(&lf), &params)
                .expect_err(&format!("params={params} should be BadParams"))
        });
        assert_eq!(err.code(), "bad_params", "params={params}: {err:?}");
        let msg = err.to_string();
        assert!(
            !msg.is_empty() && msg.is_ascii(),
            "BadParams reason should be English: {msg}"
        );
    }
    // 顶层参数必须是对象（lib 统一拦截）
    let err = run_with(Arc::clone(&lf), &serde_json::json!([1, 2])).unwrap_err();
    assert_eq!(err.code(), "bad_params");
    // null / {} / 未知键：均按整段处理且结果一致
    let full = run_ok(&lf, &serde_json::json!({}));
    let null_params = run_ok(&lf, &Value::Null);
    if let Some(d) = first_diff(&null_params, &full, "data") {
        panic!("params=null should equal {{}}: {d}");
    }
    let unknown = run_ok(
        &lf,
        &serde_json::json!({"unknown_key": 123, "time_start_s": null}),
    );
    if let Some(d) = first_diff(&unknown, &full, "data") {
        panic!("unknown keys should be ignored: {d}");
    }
    assert_eq!(full["window"]["whole"], true);
    assert_eq!(full["window"]["clipped"], false);
    assert!(full["window"]["requested_start_s"].is_null());
}

#[test]
fn not_ulog_and_no_log_are_blocked() {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    // 无日志 -> no_log
    let err = run("px4_review", None, &serde_json::json!({}), &mut ctl).unwrap_err();
    assert_eq!(err.code(), "no_log");
    // DataFlash (.bin) -> not_ulog（由 lib.rs require_ulog 拦截，不会进入 px4_review）
    let bin = Arc::new(LogFile::with_kind(FileKind::DataFlash));
    let err = run("px4_review", Some(bin), &serde_json::json!({}), &mut ctl).unwrap_err();
    assert_eq!(err.code(), "not_ulog");
    assert!(matches!(err, ToolError::NotUlog(_)));
    let tlog = Arc::new(LogFile::with_kind(FileKind::Tlog));
    let err = run("px4_review", Some(tlog), &serde_json::json!({}), &mut ctl).unwrap_err();
    assert_eq!(err.code(), "not_ulog");
    // 真实 .bin 解析后同样被拦截（用仓库 data/logs 的小样本；不存在则跳过该断言）
    let bin_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/logs/apm-copter.bin");
    if bin_path.exists() {
        let lf = Arc::new(logparse::parse_file(&bin_path).expect("parse sample .bin"));
        assert_eq!(lf.kind, FileKind::DataFlash);
        let err = run("px4_review", Some(lf), &serde_json::json!({}), &mut ctl).unwrap_err();
        assert_eq!(err.code(), "not_ulog");
    }
}

// ---------------------------------------------------------------------------
// 3) 取消
// ---------------------------------------------------------------------------

#[test]
fn cancellation_returns_cancelled_error() {
    let lf = parse_fixture("sample.ulg");
    // 预置取消：第一个 checkpoint 即返回 Cancelled
    let cancel = AtomicBool::new(true);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    let err = run(
        "px4_review",
        Some(Arc::clone(&lf)),
        &serde_json::json!({}),
        &mut ctl,
    )
    .unwrap_err();
    assert_eq!(err, ToolError::Cancelled);
    assert_eq!(err.code(), "cancelled");

    // 取消发生在 progress 回调中（report 之后的下一个 checkpoint 应生效）
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {
        cancel.store(true, Ordering::Relaxed);
    };
    let mut ctl = Ctl::new(&cancel, &mut progress);
    let err = run(
        "px4_review",
        Some(Arc::clone(&lf)),
        &serde_json::json!({}),
        &mut ctl,
    )
    .unwrap_err();
    assert_eq!(err, ToolError::Cancelled);

    // 正常（未取消）可以成功
    let ok = run_ok(&lf, &serde_json::json!({}));
    assert_eq!(ok["kind"], "px4_review");
}

// ---------------------------------------------------------------------------
// 4) 抽稀（max_points）
// ---------------------------------------------------------------------------

fn chart_lens(out: &Value) -> Vec<(String, usize)> {
    let mut v = Vec::new();
    for (name, ch) in out["charts"].as_object().unwrap() {
        if ch.is_null() {
            continue;
        }
        let n = ch["t_s"].as_array().unwrap().len();
        v.push((name.clone(), n));
    }
    v
}

#[test]
fn max_points_clamps_and_downsample_keeps_endpoints() {
    let lf = parse_fixture("log40.ulg");
    // 全分辨率参考（默认 1600）与抽稀/上限场景
    let full = run_ok(&lf, &serde_json::json!({}));
    let p200 = run_ok(&lf, &serde_json::json!({"max_points": 200}));
    let p100 = run_ok(&lf, &serde_json::json!({"max_points": 100})); // clamp 到 200
    let p5000 = run_ok(&lf, &serde_json::json!({"max_points": 5000})); // clamp 到 2000
    let p2000 = run_ok(&lf, &serde_json::json!({"max_points": 2000}));
    let pfrac = run_ok(&lf, &serde_json::json!({"max_points": 333.4})); // 四舍五入 333

    // 所有 chart 数组长度 <= max_points（默认 1600；最大 2000）
    for (name, n) in chart_lens(&full) {
        assert!(n <= 1600, "default max_points=1600: {name} len={n}");
    }
    for (name, n) in chart_lens(&p200) {
        assert!(n <= 200, "max_points=200: {name} len={n}");
    }
    assert_eq!(
        chart_lens(&p200),
        chart_lens(&p100),
        "max_points<200 should clamp to 200 with identical results"
    );
    if let Some(d) = first_diff(&p100, &p200, "data") {
        panic!("max_points=100 and 200 should be identical (clamp): {d}");
    }
    assert_eq!(
        chart_lens(&p5000),
        chart_lens(&p2000),
        "max_points>2000 should clamp to 2000"
    );
    if let Some(d) = first_diff(&p5000, &p2000, "data") {
        panic!("max_points=5000 and 2000 should be identical (clamp): {d}");
    }
    for (name, n) in chart_lens(&p2000) {
        assert!(n <= 2000, "max_points=2000: {name} len={n}");
    }
    // sensor_combined 22k+ -> 2000；attitude 2255 -> 1600（默认）
    assert_eq!(
        p2000["charts"]["vibration"]["t_s"]
            .as_array()
            .unwrap()
            .len(),
        2000
    );
    assert_eq!(
        full["charts"]["attitude"]["t_s"].as_array().unwrap().len(),
        1600
    );
    assert_eq!(
        p200["charts"]["attitude"]["t_s"].as_array().unwrap().len(),
        200
    );
    // 333.4 -> 333（四舍五入）
    assert_eq!(
        pfrac["charts"]["attitude"]["t_s"].as_array().unwrap().len(),
        333
    );

    // 首末采样点保留：p200 的 t_s 首末 == 全分辨率 t_s 首末
    for (name, ch) in p200["charts"].as_object().unwrap() {
        if ch.is_null() {
            continue;
        }
        let sc = full["charts"][name]["t_s"].as_array().unwrap();
        let pc = ch["t_s"].as_array().unwrap();
        assert_eq!(
            pc.first(),
            sc.first(),
            "max_points=200 {name}: first point should be kept"
        );
        assert_eq!(
            pc.last(),
            sc.last(),
            "max_points=200 {name}: last point should be kept"
        );
    }
    // 首末值本身也保留（对应序列）
    assert_eq!(
        p200["charts"]["attitude"]["roll_deg"][0], full["charts"]["attitude"]["roll_deg"][0],
        "roll first point kept"
    );
    let full_att = full["charts"]["attitude"]["roll_deg"].as_array().unwrap();
    let p200_att = p200["charts"]["attitude"]["roll_deg"].as_array().unwrap();
    assert_eq!(p200_att.last(), full_att.last(), "roll last point kept");

    // 抽稀不影响统计/检查：summary 与 checks 完全一致
    if let Some(d) = first_diff(&p200["summary"], &full["summary"], "summary") {
        panic!("decimation must not change summary: {d}");
    }
    if let Some(d) = first_diff(&p200["checks"], &full["checks"], "checks") {
        panic!("decimation must not change checks: {d}");
    }
    if let Some(d) = first_diff(&p2000["summary"], &full["summary"], "summary") {
        panic!("max_points=2000 must not change summary: {d}");
    }

    // 0/负数会被 clamp 到 200
    let p0 = run_ok(&lf, &serde_json::json!({"max_points": 0}));
    assert_eq!(chart_lens(&p0), chart_lens(&p200));
    let pneg = run_ok(&lf, &serde_json::json!({"max_points": -5}));
    assert_eq!(chart_lens(&pneg), chart_lens(&p200));

    // 已知样本位置：均匀抽稀 idx_i = i*(n-1)/(m-1)；attitude n=2255, m=200 -> idx_1=11。
    // p2000 对 attitude 仍抽稀（n=2255 > 2000）：idx_j = j*2254/1999 -> j=10 时 = 11，故 p2000[10] 即原始 idx=11。
    let p2000_att = p2000["charts"]["attitude"]["roll_deg"].as_array().unwrap();
    assert_eq!(
        p200_att[1], p2000_att[10],
        "the 2nd uniform-decimated point should be full-res idx=11"
    );
    assert_eq!(
        p200["charts"]["attitude"]["t_s"][1], p2000["charts"]["attitude"]["t_s"][10],
        "the 2nd uniform-decimated point time should be full-res idx=11"
    );
}

// ---------------------------------------------------------------------------
// 5) 非有限值 / NaN 通道 / 真实日志口径
// ---------------------------------------------------------------------------

#[test]
fn nonfinite_values_become_null_and_nan_motor_channels_are_filtered() {
    let lf = parse_fixture("log40.ulg");
    let out = i18n::with_locale(i18n::Locale::En, || run_ok(&lf, &serde_json::json!({})));
    // 整个 JSON 无 NaN/Infinity
    let s = serde_json::to_string(&out).unwrap();
    let reparsed: Value =
        serde_json::from_str(&s).expect("JSON must not contain bare NaN/Infinity");
    compare_value(&out, &reparsed, "roundtrip", 1e-9, 1e-12, KeyMode::Exact);
    assert_all_finite(&out, "data");

    // EKF：vel/tas/hagl/beta 在 log40 全为 NaN -> summary null；non_finite_samples=565（窗口内全部样本）
    let ekf = &out["summary"]["ekf"];
    assert_eq!(ekf["source"], "estimator_status_0");
    assert!(ekf["ratios"]["vel"].is_null());
    assert!(ekf["ratios"]["tas"].is_null());
    assert!(ekf["ratios"]["hagl"].is_null());
    assert!(ekf["ratios"]["beta"].is_null());
    assert!(
        ekf["ratios"]["mag"].is_null(),
        "mag_test_ratio field absent -> null"
    );
    assert!(ekf["ratios"]["pos"].as_f64().unwrap() > 0.0);
    assert_eq!(ekf["max_ratio_field"], "pos");
    assert_eq!(ekf["non_finite_samples"], 565);
    assert_eq!(ekf["over_one_fields"].as_array().unwrap().len(), 0);
    // EKF chart：存在字段（vel 等）为数组且含 null；缺失字段（mag）为 null
    let ec = &out["charts"]["ekf"];
    assert!(
        ec["ratios"]["mag"].is_null(),
        "mag field missing -> whole column null"
    );
    let vel = ec["ratios"]["vel"]
        .as_array()
        .expect("vel should be an array (field exists but values are NaN)");
    assert_eq!(vel.len(), ec["t_s"].as_array().unwrap().len());
    assert!(
        vel.iter().all(|v| v.is_null()),
        "all-NaN vel_test_ratio should be written as null"
    );
    assert!(vel.contains(&Value::Null));
    let pos = ec["ratios"]["pos"].as_array().unwrap();
    assert!(
        pos.iter().any(|v| v.as_f64().is_some_and(f64::is_finite)),
        "pos should contain finite values"
    );
    assert!(
        pos.iter()
            .all(|v| v.is_null() || v.as_f64().is_some_and(f64::is_finite))
    );
    let over = ec["over_one"].as_array().unwrap();
    assert!(over.iter().all(|v| v == 0), "log40 has no ratio > 1");
    assert_eq!(over.len(), ec["t_s"].as_array().unwrap().len());

    // actuator_motors：log40 control[4..11] 全 NaN -> 仅 4 个有效通道；通道数据内无 null
    let a = &out["summary"]["actuators"];
    assert_eq!(a["source"], "actuator_motors");
    assert_eq!(a["unit"], "normalized");
    assert_eq!(a["channels"], 4);
    assert_eq!(a["sample_count"], 1128);
    assert!(a["max_pct"].as_f64().unwrap() > 70.0 && a["max_pct"].as_f64().unwrap() <= 100.0);
    assert!(a["imbalance_pct"].as_f64().unwrap() > 0.0);
    let ac = &out["charts"]["actuators"];
    assert_eq!(ac["labels"], serde_json::json!(["M1", "M2", "M3", "M4"]));
    let chs = ac["channels"].as_array().unwrap();
    assert_eq!(chs.len(), 4);
    for ch in chs {
        let arr = ch.as_array().unwrap();
        assert!(
            arr.iter().all(|v| v.as_f64().is_some_and(f64::is_finite)),
            "valid channels must not contain null/NaN"
        );
    }
    assert_eq!(ac["unit"], "normalized");

    // 非有限 warning 存在；voltage_cell_v 全 0 的 warning 存在
    let warns = out["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        warns.contains("NaN/Inf"),
        "should explain NaN/Inf handling: {warns}"
    );
    assert!(
        warns.contains("voltage_cell_v"),
        "should explain the all-zero cell field: {warns}"
    );
    assert!(
        warns.contains("Missing key data") && warns.contains("GPS"),
        "should merge the missing-GPS warning: {warns}"
    );
    // battery：cells=0, min_cell null；检查用估算串数 4 -> 13.72/4=3.43 -> warn
    assert_eq!(out["summary"]["battery"]["cells"], 0);
    assert!(out["summary"]["battery"]["min_cell_voltage_v"].is_null());
    assert!(
        out["summary"]["battery"]["remaining_start_pct"]
            .as_f64()
            .unwrap()
            > 99.0
    );
    let batt_check = out["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "battery")
        .unwrap();
    assert_eq!(batt_check["severity"], "warn");
    assert!(batt_check["message"].as_str().unwrap().contains("3.43"));
}

#[test]
fn sample_old_firmware_semantics() {
    let lf = parse_fixture("sample.ulg");
    let out = run_ok(&lf, &serde_json::json!({}));
    // 旧固件：无 battery/gps/rc/land_detected；commander_state 全 MANUAL；outputs PWM 900 -> 8 通道全 0
    assert!(out["summary"]["battery"].is_null());
    assert!(out["summary"]["gps"].is_null());
    assert!(out["summary"]["rc"].is_null());
    assert!(out["summary"]["flight_s"].is_null());
    assert_eq!(out["summary"]["armed_s"], 0.0);
    let a = &out["summary"]["actuators"];
    assert_eq!(a["source"], "actuator_outputs");
    assert_eq!(a["unit"], "pwm_us");
    assert_eq!(a["channels"], 8);
    assert_eq!(a["max_pct"], 0.0);
    assert_eq!(a["mean_pct"], 0.0);
    assert_eq!(a["imbalance_pct"], 0.0);
    assert_eq!(a["saturation_time_pct"], 0.0);
    assert_eq!(out["modes"].as_array().unwrap().len(), 1);
    assert_eq!(out["modes"][0]["name"], "MANUAL");
    assert_eq!(out["modes"][0]["code"], 0);
    // 振动来自 estimator_status.vibe（0.0）+ sensor_combined 的 rms/max
    let v = &out["summary"]["vibration"];
    assert_eq!(v["source"], "estimator_status");
    assert_eq!(v["vibe_max"], 0.0);
    assert!(v["accel_clip_total"].is_null() && v["gyro_clip_total"].is_null());
    assert!(v["accel_rms_mps2"].as_f64().unwrap() > 9.0);
    // EKF：没有 hdg/beta 字段 -> null；有 mag 且为 0
    let e = &out["summary"]["ekf"];
    assert_eq!(e["source"], "estimator_status");
    assert!(e["ratios"]["hdg"].is_null());
    assert!(e["ratios"]["beta"].is_null());
    assert_eq!(e["ratios"]["mag"], 0.0);
    assert!(e["ratios"]["pos"].as_f64().is_some());
    // 姿态/位置设定：q_d 存在（非零 yaw），位置 setpoint 缺失 -> alt_sp/vz_sp 列 null
    assert!(out["charts"]["altitude"]["alt_sp_m"].is_null());
    assert!(out["charts"]["altitude"]["vz_sp_mps"].is_null());
    assert!(out["charts"]["attitude"]["roll_sp_deg"].is_array());
    assert!(out["charts"]["velocity"]["speed_sp_mps"].is_null());
    // 文本事件：4 dropout(warn) + 4 [sensors] error（8 条，按时间）
    let texts = out["events"]["text"].as_array().unwrap();
    assert_eq!(texts.len(), 8);
    assert_eq!(texts[0]["level"], "warn");
    assert!(
        texts[0]["message"]
            .as_str()
            .unwrap()
            .starts_with("dropout ")
    );
    assert_eq!(out["summary"]["events"]["text_warnings"], 4);
    assert_eq!(out["summary"]["events"]["text_errors"], 4);
    // 旧固件 fallback：arming 来自 vehicle_status.arming_state==2（无 actuator_armed）
    // 姿态错误 >= 阈值 -> error（此旧样例为地面手带动，未解锁；按口径用窗口内全部配对）
    let att = out["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "attitude_tracking")
        .unwrap();
    assert_eq!(att["severity"], "error");
}

#[test]
fn log11_gps_modes_and_vibration() {
    let lf = parse_fixture("px4-log11.ulg");
    let out = run_ok(&lf, &serde_json::json!({}));
    // 新 nav 表：commander_state=POSCTL（2）
    assert_eq!(out["modes"].as_array().unwrap().len(), 1);
    assert_eq!(out["modes"][0]["name"], "POSCTL");
    assert_eq!(out["modes"][0]["code"], 2);
    // GPS
    let g = &out["summary"]["gps"];
    assert_eq!(g["source"], "vehicle_gps_position");
    assert_eq!(g["fix_types"], serde_json::json!([4]));
    assert_eq!(g["has_3d_fix"], true);
    assert_eq!(g["sample_count"], 67);
    assert_eq!(g["min_sats"], 21.0);
    assert_eq!(g["max_sats"], 24.0);
    assert!(g["max_eph_m"].as_f64().unwrap() < 1.0);
    let gps_check = out["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "gps")
        .unwrap();
    assert_eq!(gps_check["severity"], "ok");
    // 振动：vehicle_imu_status_0；旧固件字段无 gyro_clipping -> gyro_clip_total null；accel clip 0；gyro_max 仍由 sensor_combined 得出
    let v = &out["summary"]["vibration"];
    assert_eq!(v["source"], "vehicle_imu_status_0");
    assert_eq!(v["accel_clip_total"], 0);
    assert!(v["gyro_clip_total"].is_null());
    assert!(v["gyro_max_rads"].as_f64().unwrap() > 1.0);
    let vc = &out["charts"]["vibration"];
    assert!(vc["gyro_x_rads"].is_array());
    assert!(vc["accel_x_mps2"].is_array());
    // EKF：多实例首个 estimator_status_0，mag ratio 4.69 -> warn；over_one=['mag']
    let e = &out["summary"]["ekf"];
    assert_eq!(e["source"], "estimator_status_0");
    assert_eq!(e["max_ratio_field"], "mag");
    assert!(e["max_ratio"].as_f64().unwrap() > 4.0 && e["max_ratio"].as_f64().unwrap() < 5.0);
    assert_eq!(e["over_one_fields"], serde_json::json!(["mag"]));
    assert_eq!(e["non_finite_samples"], 0);
    let ekf_check = out["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "ekf_innovation")
        .unwrap();
    assert_eq!(ekf_check["severity"], "warn");
    // 执行器：4 通道；饱和 12.1% / 不均衡 22.5% -> warn
    let a = &out["summary"]["actuators"];
    assert_eq!(a["source"], "actuator_motors");
    assert_eq!(a["channels"], 4);
    assert!(a["saturation_time_pct"].as_f64().unwrap() > 5.0);
    let act_check = out["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "actuators")
        .unwrap();
    assert_eq!(act_check["severity"], "warn");
    // 旧固件 rc rssi=0（字段存在）-> 0 不是 null
    assert_eq!(out["summary"]["rc"]["rssi_min"], 0.0);
    assert_eq!(out["summary"]["rc"]["rssi_max"], 0.0);
}

#[test]
fn log40_modes_failsafe_and_window_semantics() {
    let lf = parse_fixture("log40.ulg");
    let out = run_ok(&lf, &serde_json::json!({}));
    // 新 nav 表（含 nav_state_timestamp）：14=OFFBOARD, 18=AUTO_LAND, 2=POSCTL
    let modes = out["modes"].as_array().unwrap();
    let names: Vec<&str> = modes.iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["OFFBOARD", "AUTO_LAND", "POSCTL"]);
    let codes: Vec<i64> = modes.iter().map(|m| m["code"].as_i64().unwrap()).collect();
    assert_eq!(codes, vec![14, 18, 2]);
    assert_eq!(out["summary"]["mode_count"], 3);
    // 段连续覆盖窗口：[first.start, window.end]，无重叠/无零长度
    let win_end = out["window"]["end_s"].as_f64().unwrap();
    assert!((modes.last().unwrap()["end_s"].as_f64().unwrap() - win_end).abs() < 1e-9);
    for w in modes.windows(2) {
        assert!((w[0]["end_s"].as_f64().unwrap() - w[1]["start_s"].as_f64().unwrap()).abs() < 1e-9);
    }
    for m in modes {
        assert!(m["duration_s"].as_f64().unwrap() > 0.0);
        assert!(
            (m["end_s"].as_f64().unwrap()
                - m["start_s"].as_f64().unwrap()
                - m["duration_s"].as_f64().unwrap())
            .abs()
                < 1e-9
        );
    }
    // failsafe：vehicle_status.failsafe 全 0 -> false；failsafe_flags 的 mode_req_*/global_position_invalid 等不应误报
    assert_eq!(out["summary"]["events"]["failsafe_triggered"], false);
    assert!(out["events"]["failsafe_time_us"].is_null());
    let fs = out["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "failsafe")
        .unwrap();
    assert_eq!(fs["severity"], "ok");
    // 解锁/飞行 / 高度速度（口径与 golden 同）
    assert!(out["summary"]["armed_s"].as_f64().unwrap() > 100.0);
    assert!(out["summary"]["flight_s"].as_f64().unwrap() > 100.0);
    assert!(
        out["summary"]["flight_s"].as_f64().unwrap() <= out["summary"]["armed_s"].as_f64().unwrap()
    );
    assert!(out["summary"]["max_altitude_m"].as_f64().unwrap() > 0.3);
    assert!(out["summary"]["min_altitude_m"].as_f64().unwrap() < 0.0);
    // 时间窗：620..720 -> whole=false, clipped=false；末段 POSCTL 被截到 720（窗口末）
    let w = run_ok(
        &lf,
        &serde_json::json!({"time_start_s": 620.0, "time_end_s": 720.0}),
    );
    assert_eq!(w["window"]["whole"], false);
    assert_eq!(w["window"]["clipped"], false);
    assert_eq!(w["window"]["start_s"], 620.0);
    assert_eq!(w["window"]["end_s"], 720.0);
    assert_eq!(w["window"]["duration_s"], 100.0);
    assert_eq!(w["window"]["requested_start_s"], 620.0);
    assert_eq!(w["window"]["requested_end_s"], 720.0);
    let wm = w["modes"].as_array().unwrap();
    assert_eq!(
        wm.iter()
            .map(|m| m["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["OFFBOARD", "AUTO_LAND", "POSCTL"]
    );
    assert_eq!(wm.last().unwrap()["end_s"], 720.0);
    assert!(
        wm[0]["start_s"].as_f64().unwrap() >= 620.0,
        "the first segment's start should be clamped into the window"
    );
    // 窗口内样本计数小于整段（battery sample_count 565 -> 约 500）
    assert!(
        w["summary"]["battery"]["sample_count"].as_u64().unwrap()
            < out["summary"]["battery"]["sample_count"].as_u64().unwrap()
    );
    assert!(w["summary"]["ekf"]["non_finite_samples"].as_u64().unwrap() < 565);
    // 仅给终点：起点取日志起点；whole=false, clipped=false
    let e = run_ok(&lf, &serde_json::json!({"time_end_s": 650.0}));
    assert!(e["window"]["requested_start_s"].is_null());
    assert_eq!(e["window"]["requested_end_s"], 650.0);
    assert_eq!(e["window"]["start_s"], out["log"]["start_s"]);
    assert_eq!(e["window"]["end_s"], 650.0);
    assert_eq!(e["window"]["whole"], false);
    assert_eq!(e["window"]["clipped"], false);
    assert_eq!(
        e["summary"]["mode_count"], 1,
        "only OFFBOARD before 650 s (AUTO_LAND at 716 s)"
    );
    // 低请求起点被夹到日志起点：clipped=true
    let c = run_ok(
        &lf,
        &serde_json::json!({"time_start_s": 0.0, "time_end_s": 10.0}),
    );
    assert_eq!(c["window"]["clipped"], true);
    assert_eq!(c["window"]["start_s"], out["log"]["start_s"]);
    assert_eq!(c["window"]["requested_start_s"], 0.0);
    assert_eq!(c["window"]["whole"], false);
}

#[test]
fn failsafe_location_uses_the_first_active_sample_clock() {
    let mut log = Arc::try_unwrap(parse_fixture("log40.ulg")).unwrap();
    let fmt = log.format_by_name("vehicle_status").unwrap();
    let type_id = fmt.type_id;
    let offset = usize::from(fmt.fields[fmt.field_index("failsafe").unwrap()].offset);
    let source = log
        .messages
        .iter()
        .find(|msg| msg.type_id == type_id)
        .unwrap();
    let mut payload = log.payload(source).to_vec();
    payload[offset] = 1;
    let timestamp = log.time_range_us().unwrap().1 + 100_000;
    log.push_record(type_id, timestamp, &payload);
    log.push_record(type_id, timestamp + 100_000, &payload);
    let result = run_ok(&Arc::new(log), &serde_json::json!({}));
    assert_eq!(result["summary"]["events"]["failsafe_triggered"], true);
    assert_eq!(result["events"]["failsafe_time_us"], timestamp);
}

#[test]
fn check_thresholds_table() {
    // 与模块头/文档一致的固定阈值（纯边界断言见模块内单测；这里校验真实日志里已知边界行为）。
    let lf = parse_fixture("log11.ulg");
    let out = run_ok(&lf, &serde_json::json!({}));
    let checks = out["checks"].as_array().unwrap();
    let sev = |id: &str| {
        checks.iter().find(|c| c["id"] == id).unwrap()["severity"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(sev("log_integrity"), "ok");
    assert_eq!(sev("arming"), "ok");
    assert_eq!(sev("attitude_tracking"), "warn");
    assert_eq!(sev("battery"), "warn");
    assert_eq!(sev("vibration"), "ok");
    assert_eq!(sev("actuators"), "warn");
    assert_eq!(sev("ekf_innovation"), "warn");
    assert_eq!(sev("gps"), "ok");
    assert_eq!(sev("cpu"), "ok");
    assert_eq!(sev("text_events"), "info");
    assert_eq!(sev("failsafe"), "ok");
    assert_eq!(sev("modes"), "info");
}
