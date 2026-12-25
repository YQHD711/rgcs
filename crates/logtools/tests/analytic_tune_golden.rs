//! AnalyticTune 黄金回归 + 单元测试。
//!
//! 参考来源（真实 WebTools，非拟合）：
//! - 上游 ArduPilot WebTools commit 6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49，AnalyticTune/AnalyticTune.js
//!   + AnalyticTune/index.html（sha256 记录在 golden.json.meta.upstream_files）。
//! - 参考环境：Edge headless + CDP，本地静态服务器提供 .tmp/ref-web-filterreview（上游 AnalyticTune.js +
//!   mirror modules/fft.js 4.0.4、JsDataflashParser、plotly），经 #fileItem 上传日志，调用页面
//!   calculate_freq_resp() 后直接读取页面全局 calc_freq_resp / pred_freq_resp / data_set.FFT；
//!   脚本见 .tmp/webtools/ref_analytic_tune.mjs；指标期望值由 .tmp/webtools/analytic_tune_metrics.mjs 按
//!   与 Rust 相同的定义从参考曲线计算，写入 golden.json.cases[].expected_metrics。
//!
//! 输入日志：tests/fixtures/analytic_tune/synthetic_sysid.bin（约 2.2 MB，SHA-256 见 golden.meta.fixture_sha256）。
//! **合成日志说明**：data/logs 的 6 个真实 .bin 均无 SIDD/SIDP 数据记录（仅 FMT 定义；apm-copter.bin 的
//! SIDD 消息计数为 0），本机没有真实 SysID 模式飞行日志，因此黄金输入是「合法 DataFlash 合成日志」：
//! FMT 定义逐字节取自 data/logs/apm-copter.bin，参数/三轴 SysID 段由 analytic_tune_gen_log.mjs 用与
//! WebTools 相同的离散 PID/滤波公式仿真（Roll/Pitch/Yaw 三个 run、400 Hz、10 s、48 线 0.3–120 Hz 多正弦、
//! 2000 Hz 对象 + INS 双二阶 + 4 ms 延迟 + 极小陀螺噪声）。同一 fixture 在真实 WebTools 页面与 RGCS 中都
//! 可运行；黄金不是「真实飞行数据」的数值，真实日志只用于验证缺 SIDD 时的清晰报错（见下方测试）。
//!
//! 4 个 Copter 黄金 case（golden.json.cases）+ 1 个固定翼 FW 黄金 case（golden_fw.json.cases[0]，
//! SIDP+SIDD，Roll，window=1024，SIDP FMT 为合成定义但字段名严格按上游 load_fw_time_history_data）：
//! - roll_default：Roll，use_attitude=false，window=1024，默认日志参数。
//! - roll_attitude_tuned：Roll，use_attitude=true，window=1024；改 P/I/D/FF/D_FF/FLTT/FLTE/FLTD、NTF=1、
//!   NEF=2、HNTCH 固定 55 Hz/BW25/ATT35/HMNCS=3（覆盖微分 s、FF、目标/误差陷波、INS 谐波陷波）。
//! - yaw_attitude_notch：Yaw，use_attitude=true，window=512；改 Yaw P/I/D/FF/FLTT/FLTD、PILOT_Y_RATE_TC=0.08、
//!   HNTCH 40 Hz/BW20/ATT40/HMNCS=1/OPTS=1（覆盖 Yaw pilot=Rate、复合双陷波）。
//! - pitch_default_2048：Pitch，use_attitude=false，window=2048（覆盖 2 窗、以及上游数组长度 bug；见下）。
//! - fw_roll_default（golden_fw.json）：ArduPlane_FW，SIDP/SIDD Roll，use_attitude=false，window=1024；
//!   aspd=20/eastas=1（验证固定翼 aspeed² PID 缩放、aspeed/eas2tas FF 缩放、TCONST 姿态环、TC 关闭=恒等）。
//!   输入 fixture：synthetic_sysid_fw.bin（SHA-256 在 golden_fw.meta.fixture_sha256）。
//!
//! 容差（golden.meta.tolerances）：mag_db 2e-3 dB；phase_deg 2e-2°（两者均 < -80 dB 的近零点不比较相位）；
//! coherence 1e-4（近 Nyquist 极小能量 bin 的 FFT 舍入；实测最大 ~2e-6）；freq 1e-9 Hz；sample_rate 相对 1e-12；指标 hz/dB/deg 0.05。
//!
//! 已留痕的上游 bug / 差异（正确性优先）：
//! 1) 上游 calculate_predicted_TF 的数组多分配 1 点并循环到 k<=L：att_ctrl_ff / sys_stab 末尾多出 NaN；
//!    window=2048（sample_rate=400.10005002501254，step=sr/2048）时 array_from_range 的 floor 得到 1023 个
//!    频点，导致预测曲线只有 1023 个有效点、rate_ctrl/drb/att_stab/rate_stab 第 1024 点为 NaN、att_ctrl_ff/
//!    sys_stab 为 1025 点且尾两点 NaN。RGCS 一律输出正确长度 L=window/2 并对齐到实测频率网格。
//!    测试对每个预测曲线只比较「上游有效前缀」（到第一个 null 或 L 为止），并断言上游多出的尾部均为 null；
//!    对 window=2048 只比较前 1023 个有效点（上游缺失的 Nyquist 点由 RGCS 正确补全）。
//! 2) 上游 Yaw 的实测 pilot_ctrl=PilotInput->Rate 而预测 pilot_ctrl 为姿态环公式；保留上游口径并在 warnings 说明。
//! 3) 上游 HNTCH mode 4 无分支（按固定 FREQ）；本实现相同并文档化。
//!
//! 真实日志（源自 data/logs/apm-copter.bin，测试读共享夹具 tests/fixtures/_shared/logs/apm-copter.bin；
//! 唯一真源，来源/大小/SHA-256 见该目录 README）无 SIDD 数据 → RGCS 返回 BadParams，消息含「SIDD」；
//! 这是比上游页面直接抛 RangeError 更清晰的行为。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use logtools::analytic_tune;
use logtools::{Ctl, ToolError};
use serde_json::{Value, json};

mod common;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/analytic_tune")
}
fn fixture() -> PathBuf {
    dir().join("synthetic_sysid.bin")
}
fn golden() -> Value {
    let text = fs::read_to_string(dir().join("golden.json")).expect("read golden.json");
    serde_json::from_str(&text).expect("parse golden.json")
}
fn run_with(log: &logparse::LogFile, params: &Value) -> Result<Value, ToolError> {
    // Pin the English locale so the text assertions below are independent of the host default.
    i18n::with_locale(i18n::Locale::En, || {
        let cancel = AtomicBool::new(false);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        analytic_tune::run(log, params, &mut ctl)
    })
}
fn load_fixture() -> logparse::LogFile {
    logparse::parse_file(&fixture()).expect("parse synthetic_sysid.bin")
}

fn axis_name(v: &Value) -> &'static str {
    match v.as_i64().unwrap_or(0) {
        7 | 20 => "Roll",
        8 | 21 => "Pitch",
        9 | 22 => "Yaw",
        other => panic!("unexpected golden axis {other}"),
    }
}
fn case_params(case: &Value) -> Value {
    json!({
        "axis": axis_name(&case["axis"]),
        "sid_run": case["sid_run"],
        "use_attitude": case["use_attitude"],
        "window_size": case["window_size"],
        "params": case["overrides"],
    })
}

fn num(v: &Value, label: &str) -> f64 {
    v.as_f64()
        .unwrap_or_else(|| panic!("{label}: expected number, got {v}"))
}
fn circular_deg(a: f64, b: f64) -> f64 {
    let mut d = (a - b) % 360.0;
    if d > 180.0 {
        d -= 360.0;
    }
    if d < -180.0 {
        d += 360.0;
    }
    d.abs()
}

/// Compare a {mag_db, phase_deg} curve against the reference; returns (worst_mag, worst_phase, compared).
fn compare_curve(actual: &Value, reference: &Value, label: &str, l: usize) -> (f64, f64, usize) {
    let am = actual["mag_db"]
        .as_array()
        .unwrap_or_else(|| panic!("{label}: actual mag_db missing"));
    let ap = actual["phase_deg"]
        .as_array()
        .unwrap_or_else(|| panic!("{label}: actual phase_deg missing"));
    assert_eq!(
        am.len(),
        l,
        "{label}: actual mag_db length must be L=window/2 ({l})"
    );
    assert_eq!(
        ap.len(),
        l,
        "{label}: actual phase_deg length must be L=window/2 ({l})"
    );
    let rm = reference["mag_db"]
        .as_array()
        .unwrap_or_else(|| panic!("{label}: ref mag_db missing"));
    let rp = reference["phase_deg"]
        .as_array()
        .unwrap_or_else(|| panic!("{label}: ref phase_deg missing"));
    let mlen = rm.len().min(rp.len());
    // valid prefix of upstream reference: stop at first non-finite (null) point
    let mut valid = mlen.min(l);
    for i in 0..valid {
        if rm[i].is_null() || rp[i].is_null() {
            valid = i;
            break;
        }
    }
    // upstream trailing garbage (beyond L, or null tail) is a known bug; assert it is null only
    for i in valid..mlen {
        if i < l {
            assert!(
                rm[i].is_null() && rp[i].is_null(),
                "{label}[{i}]: reference null inside L? unexpected"
            );
        } else {
            assert!(
                rm[i].is_null(),
                "{label}[{i}]: upstream trailing extra point must be null (documented bug), got {}",
                rm[i]
            );
            assert!(
                rp[i].is_null(),
                "{label}[{i}]: upstream trailing extra point phase must be null, got {}",
                rp[i]
            );
        }
    }
    let (mut wm, mut wp, mut wmi, mut wpi, mut compared) = (0.0f64, 0.0f64, 0usize, 0usize, 0usize);
    for i in 0..valid {
        let a = &am[i];
        let r = &rm[i];
        match (a.as_f64(), r.as_f64()) {
            (Some(x), Some(y)) => {
                let d = (x - y).abs();
                if d > wm {
                    wm = d;
                    wmi = i;
                }
                assert!(
                    d <= 2e-3,
                    "{label}.mag_db[{i}]: actual={x} ref={y} diff={d} > 2e-3 dB"
                );
            }
            (None, None) => {}
            _ => panic!("{label}.mag_db[{i}]: null mismatch actual={a} ref={r}"),
        }
        match (ap[i].as_f64(), rp[i].as_f64()) {
            (Some(x), Some(y)) => {
                // near-zero magnitudes have meaningless phase; skip when both are below -80 dB
                let both_tiny = rm[i].as_f64().map(|m| m < -80.0).unwrap_or(false)
                    && am[i].as_f64().map(|m| m < -80.0).unwrap_or(false);
                if both_tiny {
                    continue;
                }
                let d = circular_deg(x, y);
                if d > wp {
                    wp = d;
                    wpi = i;
                }
                assert!(
                    d <= 2e-2,
                    "{label}.phase_deg[{i}]: actual={x} ref={y} circ_diff={d} > 2e-2 deg"
                );
                compared += 1;
            }
            (None, None) => {}
            _ => panic!(
                "{label}.phase_deg[{i}]: null mismatch actual={} ref={}",
                ap[i], rp[i]
            ),
        }
    }
    let _ = (wmi, wpi);
    (wm, wp, compared)
}

fn compare_coh(actual: &Value, reference: &Value, label: &str, l: usize) -> f64 {
    let a = actual
        .as_array()
        .unwrap_or_else(|| panic!("{label}: actual coherence missing"));
    let r = reference
        .as_array()
        .unwrap_or_else(|| panic!("{label}: ref coherence missing"));
    assert_eq!(a.len(), l);
    assert_eq!(r.len(), l);
    let mut worst = 0.0f64;
    for i in 0..l {
        match (a[i].as_f64(), r[i].as_f64()) {
            (Some(x), Some(y)) => {
                let d = (x - y).abs();
                if d > worst {
                    worst = d;
                }
                assert!(
                    d <= 1e-4,
                    "{label}[{i}]: actual={x} ref={y} diff={d} > 1e-4"
                );
            }
            (None, None) => {}
            _ => panic!("{label}[{i}]: null mismatch actual={} ref={}", a[i], r[i]),
        }
    }
    worst
}

/// Recursively compare our metrics with expected_metrics from the reference curves.
fn compare_metrics(
    actual: &Value,
    expected: &Value,
    path: &str,
    diffs: &mut Vec<String>,
    worst: &mut Vec<(String, f64)>,
) {
    match (actual, expected) {
        (Value::Number(a), Value::Number(e)) => {
            let av = a.as_f64().unwrap();
            let ev = e.as_f64().unwrap();
            let tol = if path.ends_with("_hz") || path.ends_with("_db") || path.ends_with("_deg") {
                0.05
            } else if path.ends_with(".mean") {
                0.002
            } else if path.contains("band_hz") {
                1e-9
            } else {
                1e-6
            };
            let d = (av - ev).abs();
            worst.push((path.to_string(), d));
            if d > tol {
                diffs.push(format!(
                    "{path}: actual={av} expected={ev} diff={d} > {tol}"
                ));
            }
        }
        (Value::Null, Value::Null) => {}
        (Value::Array(a), Value::Array(e)) => {
            if a.len() != e.len() {
                diffs.push(format!(
                    "{path}: len actual={} expected={}",
                    a.len(),
                    e.len()
                ));
                return;
            }
            for (i, (av, ev)) in a.iter().zip(e.iter()).enumerate() {
                compare_metrics(av, ev, &format!("{path}[{i}]"), diffs, worst);
            }
        }
        (Value::Object(a), Value::Object(e)) => {
            for (k, ev) in e {
                let p = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                match a.get(k) {
                    Some(av) => compare_metrics(av, ev, &p, diffs, worst),
                    None => diffs.push(format!("{p}: missing in actual")),
                }
            }
        }
        _ => diffs.push(format!(
            "{path}: type mismatch actual={actual} expected={expected}"
        )),
    }
}

#[test]
fn golden_cases_match_real_webtools_reference() {
    let g = golden();
    let log = load_fixture();
    let cases = g["cases"].as_array().expect("golden cases");
    assert_eq!(cases.len(), 4, "expected 4 golden cases");
    let mut summary: Vec<String> = Vec::new();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let reference = &case["reference"];
        let params = case_params(case);
        let data =
            run_with(&log, &params).unwrap_or_else(|e| panic!("case {name}: run failed: {e}"));
        assert_eq!(data["schema"], json!(1));
        assert_eq!(data["kind"], json!("analytic_tune"));
        assert_eq!(data["axis"], json!(axis_name(&case["axis"])));
        assert_eq!(data["sid_run"], case["sid_run"]);
        assert_eq!(data["use_attitude"], case["use_attitude"]);
        assert_eq!(data["vehicle"], json!("ArduCopter"));
        let w = case["window_size"].as_u64().unwrap() as usize;
        let l = w / 2;
        let freq = data["freq_hz"].as_array().expect("freq_hz");
        assert_eq!(freq.len(), l, "case {name}: freq_hz length");
        let rfreq = reference["freq_hz"].as_array().expect("ref freq_hz");
        assert_eq!(rfreq.len(), l);
        let mut wf = 0.0f64;
        for i in 0..l {
            let d = (num(&freq[i], "freq") - num(&rfreq[i], "ref freq")).abs();
            if d > wf {
                wf = d;
            }
            assert!(d <= 1e-9, "case {name}: freq[{i}] diff {d}");
        }
        let fft = &data["fft"];
        assert_eq!(fft["window_size"], json!(w));
        assert_eq!(fft["num_bins"], json!(l));
        assert_eq!(fft["thinned"], json!(false));
        assert_eq!(fft["num_windows"], reference["fft"]["num_windows"]);
        let sr = num(&fft["sample_rate_hz"], "sample_rate");
        let rsr = num(&reference["fft"]["sample_rate"], "ref sample_rate");
        assert!(
            (sr - rsr).abs() / rsr.abs() <= 1e-12,
            "case {name}: sample_rate {sr} vs {rsr}"
        );
        assert!(
            (num(&data["time_window"]["start_s"], "start")
                - num(&reference["time_range"]["start_s"], "ref start"))
            .abs()
                <= 1e-9
        );
        assert!(
            (num(&data["time_window"]["end_s"], "end")
                - num(&reference["time_range"]["end_s"], "ref end"))
            .abs()
                <= 1e-9
        );
        let mut worst_mag = 0.0f64;
        let mut worst_phase = 0.0f64;
        for key in [
            "bare_ac",
            "rate_ctrl",
            "att_ctrl",
            "pilot_ctrl",
            "drb",
            "sys_bl",
        ] {
            let (wm, wp, _) = compare_curve(
                &data["measured"][key],
                &reference["measured"][key],
                &format!("case {name}: measured.{key}"),
                l,
            );
            worst_mag = worst_mag.max(wm);
            worst_phase = worst_phase.max(wp);
            let wc = compare_coh(
                &data["coherence"][key],
                &reference["coherence"][key],
                &format!("case {name}: coherence.{key}"),
                l,
            );
            assert!(wc <= 1e-4);
        }
        for key in [
            "rate_ctrl",
            "att_ctrl_ff",
            "att_ctrl_nff",
            "pilot_ctrl",
            "drb",
            "att_stab",
            "rate_stab",
            "sys_stab",
        ] {
            let (wm, wp, _) = compare_curve(
                &data["predicted"][key],
                &reference["predicted"][key],
                &format!("case {name}: predicted.{key}"),
                l,
            );
            worst_mag = worst_mag.max(wm);
            worst_phase = worst_phase.max(wp);
        }
        let mut diffs = Vec::new();
        let mut mworst: Vec<(String, f64)> = Vec::new();
        compare_metrics(
            &data["metrics"],
            &case["expected_metrics"],
            "",
            &mut diffs,
            &mut mworst,
        );
        assert!(
            diffs.is_empty(),
            "case {name}: metric mismatches:\n{}",
            diffs.join("\n")
        );
        let metric_worst =
            mworst.iter().cloned().fold(
                (String::new(), 0.0f64),
                |acc, x| if x.1 > acc.1 { x } else { acc },
            );
        let cands = data["candidates"].as_array().expect("candidates");
        assert_eq!(cands.len(), 5, "case {name}: baseline + 4 auto candidates");
        assert_eq!(cands[0]["name"], json!("baseline"));
        assert_eq!(
            cands[0]["metrics"]["rate_loop"],
            data["metrics"]["rate_loop"]
        );
        assert_eq!(cands[0]["metrics"]["att_loop"], data["metrics"]["att_loop"]);
        let names: Vec<&str> = cands.iter().map(|c| c["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["baseline", "P-20%", "P+20%", "D-20%", "D+25%"]);
        for c in cands.iter().skip(1) {
            let ch = c["changed"].as_array().expect("changed");
            assert_eq!(
                ch.len(),
                1,
                "case {name}: candidate {} should change exactly one param",
                c["name"]
            );
            let ov = c["overrides"].as_object().unwrap();
            assert_eq!(ov.len(), 1);
            assert_eq!(
                c["predicted"]["rate_ctrl"]["mag_db"]
                    .as_array()
                    .unwrap()
                    .len(),
                l
            );
        }
        assert_eq!(data["recommendation"]["advisory"], json!(true));
        assert!(names.contains(&data["recommendation"]["candidate"].as_str().unwrap()));
        let warnings = data["warnings"].as_array().expect("warnings");
        if name == "roll_attitude_tuned" {
            assert!(
                warnings
                    .iter()
                    .any(|w| w.as_str().unwrap().contains("RMS deviation")),
                "tuned case should warn about measured-vs-predicted RMS mismatch: {warnings:?}"
            );
            assert!(
                !warnings
                    .iter()
                    .any(|w| w.as_str().unwrap().contains("closed-loop unstable")),
                "tuned case has GM=+16.85 dB in band, must not be flagged unstable: {warnings:?}"
            );
            assert!(names.contains(&data["recommendation"]["candidate"].as_str().unwrap()));
        }
        if name == "yaw_attitude_notch" {
            assert!(
                warnings
                    .iter()
                    .any(|w| w.as_str().unwrap().contains("coherence")),
                "low coherence should warn: {warnings:?}"
            );
            assert!(
                warnings
                    .iter()
                    .any(|w| w.as_str().unwrap().contains("pilot_ctrl")),
                "yaw pilot quirk should be documented"
            );
            assert_eq!(
                data["recommendation"]["candidate"],
                json!("baseline"),
                "low coherence must suppress gain recommendation"
            );
            assert!(
                data["recommendation"]["reason"]
                    .as_str()
                    .unwrap()
                    .contains("coherence")
            );
        }
        if name == "pitch_default_2048" {
            assert!(
                warnings
                    .iter()
                    .any(|w| w.as_str().unwrap().contains("2 averaged FFT windows")),
                "2 windows should warn: {warnings:?}"
            );
            let last = data["predicted"]["rate_ctrl"]["mag_db"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()
                .clone();
            assert!(
                last.is_f64(),
                "RGCS must fill the Nyquist bin upstream dropped: {last}"
            );
        }
        summary.push(format!(
            "{name}: max mag diff {:.3e} dB, max phase diff {:.3e} deg, worst metric {} diff {:.3e}, warnings {}",
            worst_mag, worst_phase, metric_worst.0, metric_worst.1, warnings.len()
        ));
    }
    for s in &summary {
        println!("golden {s}");
    }
}

#[test]
fn sid_run_defaults_axis_and_time_from_sids() {
    let g = golden();
    let log = load_fixture();
    let cases = g["cases"].as_array().unwrap();
    let pitch_case = cases
        .iter()
        .find(|c| c["name"] == "pitch_default_2048")
        .unwrap();
    let data =
        run_with(&log, &json!({"sid_run": 1, "window_size": 2048})).expect("run pitch default");
    assert_eq!(data["axis"], json!("Pitch"));
    assert_eq!(data["sid_axis"], json!(8));
    assert_eq!(data["use_attitude"], json!(false));
    let st = num(&data["time_window"]["start_s"], "start");
    let en = num(&data["time_window"]["end_s"], "end");
    assert!(
        (st - 21.0).abs() < 1e-9 && (en - 30.9975).abs() < 1e-9,
        "run1 window {st}..{en}"
    );
    assert_eq!(data["sids"]["runs"].as_array().unwrap().len(), 3);
    let explicit = run_with(&log, &case_params(pitch_case)).unwrap();
    assert_eq!(data["measured"], explicit["measured"]);
    assert_eq!(data["predicted"], explicit["predicted"]);
    assert_eq!(data["metrics"], explicit["metrics"]);
    let yaw = run_with(&log, &json!({"sid_run": 2, "window_size": 512})).expect("run yaw");
    assert_eq!(yaw["axis"], json!("Yaw"));
    assert_eq!(yaw["sid_axis"], json!(9));
}

#[test]
fn real_log_without_sid_data_reports_clear_error() {
    // data/logs has no real SysID-mode log; reuse the shared fixture copy of apm-copter.bin
    let path = common::shared_log("apm-copter.bin");
    let log = logparse::parse_file(&path).expect("parse apm-copter.bin");
    assert_eq!(
        log.count_of("SIDD"),
        0,
        "apm-copter.bin has no SIDD records (only FMT definitions)"
    );
    let err = run_with(&log, &json!({})).expect_err("must fail without SIDD data");
    assert_eq!(err.code(), "bad_params");
    let msg = err.to_string();
    assert!(
        msg.contains("SIDD"),
        "error should name missing SIDD data: {msg}"
    );
    assert!(
        msg.contains("SysID"),
        "error should explain SysID requirement: {msg}"
    );
}

#[test]
fn invalid_params_are_rejected_with_bad_params() {
    let log = load_fixture();
    for (label, params) in [
        ("window not power of two", json!({"window_size": 1000})),
        ("window too large", json!({"window_size": 16384})),
        ("window too small", json!({"window_size": 16})),
        ("window not integer", json!({"window_size": 1024.5})),
        (
            "time reversed",
            json!({"time_start_s": 15.0, "time_end_s": 12.0}),
        ),
        (
            "time out of range",
            json!({"time_start_s": 0.0, "time_end_s": 12.0}),
        ),
        (
            "time after data",
            json!({"time_start_s": 50.0, "time_end_s": 60.0}),
        ),
        ("axis invalid", json!({"axis": "thrust"})),
        ("axis wrong type", json!({"axis": 7})),
        ("use_attitude wrong type", json!({"use_attitude": "yes"})),
        ("sid_run out of range", json!({"sid_run": 3})),
        ("sid_run negative", json!({"sid_run": -1})),
        ("sid_run fractional", json!({"sid_run": 0.5})),
        (
            "unknown override",
            json!({"params": {"ATC_RAT_RLL_NOPE": 0.2}}),
        ),
        (
            "override non numeric",
            json!({"params": {"ATC_RAT_RLL_P": "0.2"}}),
        ),
        (
            "NTF out of range",
            json!({"params": {"ATC_RAT_RLL_NTF": 9}}),
        ),
        ("NUM_MOTORS invalid", json!({"params": {"NUM_MOTORS": 0}})),
        ("loop rate zero", json!({"params": {"SCHED_LOOP_RATE": 0}})),
        (
            "candidates wrong type",
            json!({"candidates": {"name": "x"}}),
        ),
        (
            "candidate duplicate name",
            json!({"candidates": [{"name": "a"}, {"name": "a"}]}),
        ),
        (
            "candidate reserved name",
            json!({"candidates": [{"name": "baseline", "params": {}}]}),
        ),
        (
            "candidate unknown param",
            json!({"candidates": [{"name": "x", "params": {"BOGUS": 1}}]}),
        ),
        (
            "empty time window",
            json!({"time_start_s": 10.5, "time_end_s": 10.500001, "window_size": 1024}),
        ),
    ] {
        match run_with(&log, &params) {
            Ok(_) => panic!("{label}: expected error, got Ok"),
            Err(e) => assert_eq!(e.code(), "bad_params", "{label}: wrong code ({e})"),
        }
    }
    let err = run_with(&log, &json!([])).expect_err("array params");
    assert_eq!(err.code(), "bad_params");
}

#[test]
fn cancellation_is_honoured() {
    let log = load_fixture();
    let cancel = AtomicBool::new(true);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    let err = analytic_tune::run(&log, &json!({}), &mut ctl).expect_err("cancelled");
    assert_eq!(err.code(), "cancelled");
}

#[test]
fn explicit_candidates_and_auto_candidates_false() {
    let log = load_fixture();
    let data = run_with(&log, &json!({"auto_candidates": false})).expect("run no auto");
    assert_eq!(data["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(data["candidates"][0]["name"], json!("baseline"));
    let base = run_with(&log, &json!({})).expect("baseline");
    let params = json!({
        "candidates": [
            {"name": "P_up", "params": {"ATC_RAT_RLL_P": 0.20}},
            {"name": "notch60", "params": {"INS_HNTCH_ENABLE": 1, "INS_HNTCH_MODE": 0, "INS_HNTCH_FREQ": 60.0, "INS_HNTCH_BW": 30.0, "INS_HNTCH_ATT": 40.0, "INS_HNTCH_HMNCS": 3}}
        ]
    });
    let data = run_with(&log, &params).expect("run explicit candidates");
    let cands = data["candidates"].as_array().unwrap();
    assert_eq!(cands.len(), 3);
    assert_eq!(cands[1]["name"], json!("P_up"));
    assert_eq!(cands[2]["name"], json!("notch60"));
    let changed_p = cands[1]["changed"].as_array().unwrap();
    assert_eq!(changed_p.len(), 1);
    assert_eq!(changed_p[0]["name"], json!("ATC_RAT_RLL_P"));
    assert!(
        (changed_p[0]["from"].as_f64().unwrap() - 0.12).abs() < 1e-6,
        "from is f32 PARM value"
    );
    assert!((changed_p[0]["to"].as_f64().unwrap() - 0.20).abs() < 1e-9);
    let changed_n = cands[2]["changed"].as_array().unwrap();
    assert!(changed_n.iter().any(|c| c["name"] == "INS_HNTCH_ENABLE"));
    assert!(changed_n.iter().any(|c| c["name"] == "INS_HNTCH_FREQ"));
    assert_ne!(
        cands[1]["metrics"]["rate_loop"],
        base["metrics"]["rate_loop"]
    );
    assert_ne!(
        cands[2]["metrics"]["rate_loop"],
        base["metrics"]["rate_loop"]
    );
    let base_p = base["params"]["effective"]["ATC_RAT_RLL_P"]
        .as_f64()
        .unwrap();
    let same = run_with(
        &log,
        &json!({"candidates": [{"name": "same", "params": {"ATC_RAT_RLL_P": base_p}}]}),
    )
    .expect("run same");
    assert_eq!(
        same["candidates"][1]["metrics"]["rate_loop"],
        same["metrics"]["rate_loop"]
    );
    assert_eq!(
        same["candidates"][1]["changed"].as_array().unwrap().len(),
        0
    );
}

#[test]
fn parameter_overrides_and_derivation() {
    let log = load_fixture();
    let base = run_with(&log, &json!({"auto_candidates": false})).expect("base");
    assert_eq!(base["params"]["resolved"]["pid_rate_hz"], json!(400.0));
    assert_eq!(
        base["params"]["resolved"]["gyro_sample_rate_hz"],
        json!(2000.0)
    );
    // PARM is float32 in the log: 0.12 f32 = 0.11999999731779099
    assert!(
        (base["params"]["effective"]["ATC_RAT_RLL_P"]
            .as_f64()
            .unwrap()
            - 0.12)
            .abs()
            < 1e-6
    );
    assert_eq!(base["params"]["changed"].as_array().unwrap().len(), 0);
    let d = run_with(
        &log,
        &json!({"auto_candidates": false, "params": {"INS_GYRO_RATE": 2}}),
    )
    .expect("override gyro");
    assert_eq!(
        d["params"]["resolved"]["gyro_sample_rate_hz"],
        json!(4000.0)
    );
    assert!(
        d["params"]["changed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "GyroSampleRate")
    );
    let d = run_with(
        &log,
        &json!({"auto_candidates": false, "params": {"GyroSampleRate": 1000.0}}),
    )
    .expect("override gyro explicit");
    assert_eq!(
        d["params"]["resolved"]["gyro_sample_rate_hz"],
        json!(1000.0)
    );
    assert_eq!(d["measured"], base["measured"]);
    assert_ne!(d["predicted"]["rate_ctrl"], base["predicted"]["rate_ctrl"]);
    let ff = run_with(
        &log,
        &json!({"auto_candidates": false, "params": {"ATC_RAT_RLL_FF": 0.3}}),
    )
    .expect("ff");
    assert_ne!(ff["predicted"]["rate_ctrl"], base["predicted"]["rate_ctrl"]);
    let flt = run_with(
        &log,
        &json!({"auto_candidates": false, "params": {"INS_GYRO_FILTER": 10.0}}),
    )
    .expect("filter");
    let b = base["predicted"]["rate_ctrl"]["mag_db"].as_array().unwrap();
    let f = flt["predicted"]["rate_ctrl"]["mag_db"].as_array().unwrap();
    let idx = 40usize;
    assert!(
        f[idx].as_f64().unwrap() < b[idx].as_f64().unwrap(),
        "lower gyro LPF should reduce predicted gain near 16 Hz"
    );
}

#[test]
fn output_is_deterministic_and_bounded() {
    let log = load_fixture();
    let a = run_with(&log, &json!({})).expect("a");
    let b = run_with(&log, &json!({})).expect("b");
    assert_eq!(a, b, "same input must give identical output");
    let l = a["fft"]["num_bins"].as_u64().unwrap() as usize;
    for key in [
        "bare_ac",
        "rate_ctrl",
        "att_ctrl",
        "pilot_ctrl",
        "drb",
        "sys_bl",
    ] {
        let arr = a["measured"][key]["mag_db"].as_array().unwrap();
        assert_eq!(arr.len(), l);
        for v in arr {
            assert!(v.is_null() || v.is_f64());
        }
    }
    for key in [
        "rate_ctrl",
        "att_ctrl_ff",
        "att_ctrl_nff",
        "pilot_ctrl",
        "drb",
        "att_stab",
        "rate_stab",
        "sys_stab",
    ] {
        let arr = a["predicted"][key]["mag_db"].as_array().unwrap();
        assert_eq!(
            arr.len(),
            l,
            "predicted.{key} must align with measured bins"
        );
        for v in arr {
            assert!(v.is_null() || v.is_f64());
        }
    }
    assert!(
        a["warnings"].as_array().unwrap().len() <= 12,
        "warnings should stay concise: {:?}",
        a["warnings"]
    );
}

#[test]
fn recommendation_respects_heuristic_and_low_coherence() {
    let log = load_fixture();
    // default roll: recommendation must be one of the candidates and satisfy the heuristic gates
    let d = run_with(&log, &json!({})).expect("default");
    let pick = d["recommendation"]["candidate"].as_str().unwrap();
    let cands = d["candidates"].as_array().unwrap();
    let chosen = cands
        .iter()
        .find(|c| c["name"].as_str() == Some(pick))
        .expect("recommended name must be a candidate");
    let gm = chosen["metrics"]["rate_loop"]["open_loop"]["gain_margin_db"]
        .as_f64()
        .expect("gm");
    let peak = chosen["metrics"]["rate_loop"]["closed_loop"]["peak_gain_db"]
        .as_f64()
        .expect("peak");
    assert!(
        gm >= 6.0,
        "recommended candidate must keep gain margin >= 6 dB, got {gm}"
    );
    assert!(
        peak <= 6.0,
        "recommended candidate must keep peak gain <= 6 dB, got {peak}"
    );
    // D+25% has the largest bandwidth among eligible auto candidates in the default golden case
    assert_eq!(pick, "D+25%");
    assert_eq!(d["recommendation"]["advisory"], json!(true));
    assert!(
        d["recommendation"]["reason"]
            .as_str()
            .unwrap()
            .contains("baseline")
    );
    // explicit aggressive candidate must not be recommended (negative gain margin => unstable)
    let hot = run_with(&log, &json!({"candidates": [{"name": "hot", "params": {"ATC_RAT_RLL_P": 2.0, "ATC_RAT_RLL_D": 0.012}}]})).expect("hot");
    let hot_gm = hot["candidates"][1]["metrics"]["rate_loop"]["open_loop"]["gain_margin_db"]
        .as_f64()
        .unwrap_or(f64::NEG_INFINITY);
    assert!(
        hot_gm < 6.0,
        "aggressive P/D candidate should have GM < 6 dB, got {hot_gm}"
    );
    assert_eq!(
        hot["recommendation"]["candidate"],
        json!("baseline"),
        "aggressive candidate must not be recommended"
    );
    assert!(
        hot["warnings"].as_array().unwrap().iter().any(|w| {
            let s = w.as_str().unwrap();
            s.contains("gain margin")
                || s.contains("phase margin")
                || s.contains("closed-loop unstable")
        }),
        "aggressive candidate should trigger a stability-margin warning: {:?}",
        hot["warnings"]
    );
    // low coherence (yaw run) suppresses gain advice entirely
    let yaw = run_with(
        &log,
        &json!({"sid_run": 2, "window_size": 512, "use_attitude": true}),
    )
    .expect("yaw");
    assert_eq!(yaw["recommendation"]["candidate"], json!("baseline"));
    assert!(
        yaw["recommendation"]["reason"]
            .as_str()
            .unwrap()
            .contains("coherence")
    );
}

/// Fixed-wing (ArduPlane_FW, SIDP+SIDD) golden case captured from the same real WebTools page.
/// The SIDP FMT is synthetic but uses exactly the field names upstream load_fw_time_history_data reads.
#[test]
fn fw_golden_case_matches_real_webtools_reference() {
    let text = fs::read_to_string(dir().join("golden_fw.json")).expect("read golden_fw.json");
    let g: Value = serde_json::from_str(&text).expect("parse golden_fw.json");
    let log = logparse::parse_file(&dir().join("synthetic_sysid_fw.bin"))
        .expect("parse synthetic_sysid_fw.bin");
    let case = &g["cases"][0];
    let name = "fw_roll_default";
    let reference = &case["reference"];
    let data = run_with(&log, &case_params(case))
        .unwrap_or_else(|e| panic!("case {name}: run failed: {e}"));
    assert_eq!(data["vehicle"], json!("ArduPlane_FW"));
    assert_eq!(data["axis"], json!("Roll"));
    assert_eq!(data["sid_axis"], json!(20));
    assert_eq!(data["sid_run"], json!(0));
    let l = case["window_size"].as_u64().unwrap() as usize / 2;
    assert_eq!(data["freq_hz"].as_array().unwrap().len(), l);
    let rfreq = reference["freq_hz"].as_array().unwrap();
    assert_eq!(rfreq.len(), l);
    for i in 0..l {
        let d = (num(&data["freq_hz"][i], "freq") - num(&rfreq[i], "ref freq")).abs();
        assert!(d <= 1e-9, "fw freq[{i}] diff {d}");
    }
    assert_eq!(data["fft"]["window_size"], case["window_size"]);
    assert_eq!(data["fft"]["num_windows"], reference["fft"]["num_windows"]);
    let sr = num(&data["fft"]["sample_rate_hz"], "sample_rate");
    let rsr = num(&reference["fft"]["sample_rate"], "ref sample_rate");
    assert!(
        (sr - rsr).abs() / rsr.abs() <= 1e-12,
        "fw sample_rate {sr} vs {rsr}"
    );
    assert!(
        (num(&data["params"]["resolved"]["aspeed"], "aspeed") - 20.0).abs() < 1e-6,
        "FW aspeed mean from SIDP.aspd"
    );
    assert!((num(&data["params"]["resolved"]["eas2tas"], "eas2tas") - 1.0).abs() < 1e-6);
    let mut worst_mag = 0.0f64;
    let mut worst_phase = 0.0f64;
    for key in [
        "bare_ac",
        "rate_ctrl",
        "att_ctrl",
        "pilot_ctrl",
        "drb",
        "sys_bl",
    ] {
        let (wm, wp, _) = compare_curve(
            &data["measured"][key],
            &reference["measured"][key],
            &format!("fw measured.{key}"),
            l,
        );
        worst_mag = worst_mag.max(wm);
        worst_phase = worst_phase.max(wp);
        let wc = compare_coh(
            &data["coherence"][key],
            &reference["coherence"][key],
            &format!("fw coherence.{key}"),
            l,
        );
        assert!(wc <= 1e-4);
    }
    for key in [
        "rate_ctrl",
        "att_ctrl_ff",
        "att_ctrl_nff",
        "pilot_ctrl",
        "drb",
        "att_stab",
        "rate_stab",
        "sys_stab",
    ] {
        let (wm, wp, _) = compare_curve(
            &data["predicted"][key],
            &reference["predicted"][key],
            &format!("fw predicted.{key}"),
            l,
        );
        worst_mag = worst_mag.max(wm);
        worst_phase = worst_phase.max(wp);
    }
    let mut diffs = Vec::new();
    let mut mworst: Vec<(String, f64)> = Vec::new();
    compare_metrics(
        &data["metrics"],
        &case["expected_metrics"],
        "",
        &mut diffs,
        &mut mworst,
    );
    assert!(
        diffs.is_empty(),
        "fw metric mismatches:\n{}",
        diffs.join("\n")
    );
    let metric_worst =
        mworst.iter().cloned().fold(
            (String::new(), 0.0f64),
            |acc, x| if x.1 > acc.1 { x } else { acc },
        );
    // FW candidate P/D names use the RLL_RATE_ prefix
    let cands = data["candidates"].as_array().unwrap();
    assert_eq!(cands.len(), 5);
    assert_eq!(cands[1]["changed"][0]["name"], json!("RLL_RATE_P"));
    assert_eq!(cands[3]["changed"][0]["name"], json!("RLL_RATE_D"));
    // FW attitude feedforward is disabled by upstream (tc_freq=0 => identity); sanity: pilot_ctrl uses same formula
    println!(
        "fw golden: max mag diff {:.3e} dB, max phase diff {:.3e} deg, worst metric {} diff {:.3e}, warnings {}",
        worst_mag,
        worst_phase,
        metric_worst.0,
        metric_worst.1,
        data["warnings"].as_array().unwrap().len()
    );
}

#[test]
fn lib_dispatch_runs_analytic_tune() {
    // The server calls logtools::run("analytic_tune", Some(Arc<LogFile>), params, ctl); verify the dispatch arm.
    let log = std::sync::Arc::new(load_fixture());
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut progress);
    let out = logtools::run(
        "analytic_tune",
        Some(log),
        &json!({"auto_candidates": false}),
        &mut ctl,
    )
    .expect("logtools::run dispatch");
    assert_eq!(out["kind"], json!("analytic_tune"));
    assert_eq!(out["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(out["candidates"][0]["name"], json!("baseline"));
    // no log -> NeedsLog mapped to no_log by server
    let err = logtools::run("analytic_tune", None, &json!({}), &mut ctl).expect_err("needs log");
    assert_eq!(err.code(), "no_log");
}
