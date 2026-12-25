//! HardwareReport 黄金回归：真实 WebTools HardwareReport 参考输出（见 fixtures/hardware_report/golden_*.json）。
//!
//! 参考来源与版本：ArduPilot WebTools 上游 commit 6a1e594 的 HardwareReport（+ Libraries/LogHelper.js、
//! Param_Helpers.js、DecodeDevID.js、Array_Math.js、*/params.json、board_types.txt），模块用
//! G:/RGCS/.tmp/webtools-mirror/modules 补齐；在 headless Edge 中通过真实 file input 上传日志，
//! 读取报告 DOM、全局状态与 save_text/saveAs 真正导出的 .param / waypoints / files 内容。
//! 参考日期：2026-12-15。日志与 .param 的 SHA-256、输入参数见各 golden 的 input 字段。
//! 输入日志：共享夹具 `tests/fixtures/_shared/logs/sample.bin` 与 `apm-copter.bin`（唯一真源，
//! 来源/大小/SHA-256 见该目录 README）；各 golden 与 .param 参考仍在 `tests/fixtures/hardware_report/`。
//!
//! 有意的差异（均在 golden.differences 与模块头记录）：
//! - 版本核对（GitHub API）在 RGCS 离线不执行；参考 sections.VER 里的 "Official release / Warning" 行忽略。
//! - @SYS/storage.bin：参考因上游 processFiles 对 64B 块做 C 字符串裁剪丢掉 NUL，只得到 5974 B / 7414 B；
//!   RGCS 按 FILE.Length 拼接原始字节得到 65536 B（两份 32768 B dump，与上游对文本多份拼接的语义一致）。
//! - .param 文本解析跳过注释与非法行（参考会把 # 当参数名、把非法值当 NaN）；本测试的 golden 输入无注释。
//! - 参考 sections.warnings 有前导 Tab（DOM 缩进），本测试只比较语义文本。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use logtools::Ctl;
use serde_json::{Value, json};

mod common;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hardware_report")
}

fn load_golden(name: &str) -> Value {
    let p = fixture_dir().join(name);
    serde_json::from_str(
        &fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display())),
    )
    .unwrap()
}

fn run_hr(log: &logparse::LogFile, params: &Value) -> Value {
    let cancel = AtomicBool::new(false);
    let mut prog = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut prog);
    i18n::with_locale(i18n::Locale::En, || {
        logtools::hardware_report::run(log, params, &mut ctl)
    })
    .expect("hardware_report::run")
}

fn run_text(text: &str, params: &Value) -> Value {
    let cancel = AtomicBool::new(false);
    let mut prog = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut prog);
    i18n::with_locale(i18n::Locale::En, || {
        logtools::hardware_report::run_param_text(text, params, &mut ctl)
    })
    .expect("hardware_report::run_param_text")
}

fn num(v: &Value) -> f64 {
    v.as_f64()
        .unwrap_or_else(|| panic!("expected number, got {v}"))
}

fn approx(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol * 1.0f64.max(a.abs()).max(b.abs())
}

fn assert_num_eq(actual: &Value, expected: f64, tol: f64, what: &str) {
    let a = num(actual);
    assert!(
        approx(a, expected, tol),
        "{what}: actual {a} expected {expected} (tol {tol})"
    );
}

fn truthy(v: &Value) -> bool {
    v.as_f64().map(|x| x != 0.0).unwrap_or(false) || v.as_bool().unwrap_or(false)
}

fn lines_of(text: &str) -> Vec<&str> {
    text.trim_end_matches('\n').lines().collect()
}

fn first_int_after_colon(line: &str) -> Option<i64> {
    let (_, rest) = line.split_once(':')?;
    let digits: String = rest
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn b64_decode(s: &str) -> Vec<u8> {
    let val = |c: u8| -> u8 {
        match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 0,
        }
    };
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < bytes.len() {
        let n = ((val(bytes[i]) as u32) << 18)
            | ((val(bytes[i + 1]) as u32) << 12)
            | ((val(bytes[i + 2]) as u32) << 6)
            | val(bytes[i + 3]) as u32;
        out.push((n >> 16) as u8);
        if bytes[i + 2] != b'=' {
            out.push((n >> 8) as u8);
        }
        if bytes[i + 3] != b'=' {
            out.push(n as u8);
        }
        i += 4;
    }
    out
}

/// 逐项对比传感器识别结果与参考全局状态（ins/compass/baro/airspeed/gps/rangefinder/flow/viso）。
fn assert_sensors(
    out: &Value,
    golden: &Value,
    expected_ins_devices: &[(&str, &str)],
    expected_compass_devices: &[(&str, &str)],
    expected_baro_devices: &[&str],
) {
    let r = &golden["reference"];
    let sections = &r["sections"];
    let hw = &out["hardware"];

    // ---- INS ----
    let ref_ins = r["ref"]["ins"].as_array().unwrap();
    let our_ins = hw["inertial_sensors"].as_array().unwrap();
    let present_ins: Vec<(usize, &Value)> = ref_ins
        .iter()
        .enumerate()
        .filter(|(_, v)| !v.is_null())
        .collect();
    assert_eq!(our_ins.len(), present_ins.len(), "INS count");
    for (pos, (i, rr)) in present_ins.iter().enumerate() {
        let oo = &our_ins[pos];
        assert_eq!(oo["index"], json!(i + 1));
        assert_num_eq(&oo["gyro_id"], num(&rr["gyro_id"]), 1e-12, "INS gyro_id");
        assert_num_eq(&oo["acc_id"], num(&rr["acc_id"]), 1e-12, "INS acc_id");
        assert_num_eq(&oo["use"], num(&rr["use"]), 1e-12, "INS use");
        assert_eq!(
            oo["acc_cal"].as_bool().unwrap(),
            truthy(&rr["acc_cal"]),
            "INS acc_cal"
        );
        assert_eq!(
            oo["gyro_cal"].as_bool().unwrap(),
            truthy(&rr["gyro_cal"]),
            "INS gyro_cal"
        );
        assert_eq!(
            oo["acc_temp_cal"].as_bool().unwrap(),
            truthy(&rr["acc_temp_cal"]),
            "INS acc_temp_cal"
        );
        assert_eq!(
            oo["gyro_temp_cal"].as_bool().unwrap(),
            truthy(&rr["gyro_temp_cal"]),
            "INS gyro_temp_cal"
        );
        for (k, rv) in rr["pos"].as_array().unwrap().iter().enumerate() {
            assert_num_eq(&oo["pos"][k], num(rv), 1e-12, "INS pos");
        }
        if let Some(v) = rr.get("acc_all_healthy") {
            assert_eq!(oo["acc_all_healthy"], *v, "INS acc health");
        }
        if let Some(v) = rr.get("gyro_all_healthy") {
            assert_eq!(oo["gyro_all_healthy"], *v, "INS gyro health");
        }
        let (gname, gbus) = expected_ins_devices[pos];
        assert_eq!(
            oo["gyro_device"]["name"],
            json!(gname),
            "INS gyro device name"
        );
        assert_eq!(oo["gyro_device"]["bus_type"], json!(gbus), "INS gyro bus");
        // 参考 DOM 的 "ICM42688 via SPI" 文本（同 gyro/acc 时只出现一次，分开时各一行）。
        let needle = format!("{gname} via {gbus}");
        assert!(
            sections["INS"].as_str().unwrap().contains(&needle),
            "reference INS text should contain {needle:?}"
        );
    }

    // ---- Compass ----
    let ref_c = r["ref"]["compass"].as_array().unwrap();
    let our_c = hw["compasses"].as_array().unwrap();
    let present_c: Vec<(usize, &Value)> = ref_c
        .iter()
        .enumerate()
        .filter(|(_, v)| !v.is_null())
        .collect();
    assert_eq!(our_c.len(), present_c.len(), "compass count");
    for (pos, (i, rr)) in present_c.iter().enumerate() {
        let oo = &our_c[pos];
        assert_eq!(oo["index"], json!(i + 1));
        assert_num_eq(&oo["id"], num(&rr["id"]), 1e-12, "compass id");
        assert_eq!(oo["full_inst"], rr["full_inst"], "compass full_inst");
        let (name, bus) = expected_compass_devices[pos];
        assert_eq!(oo["device"]["name"], json!(name), "compass device name");
        assert_eq!(oo["device"]["bus_type"], json!(bus), "compass bus");
        if rr.get("full_inst").and_then(Value::as_bool) == Some(true) {
            assert_num_eq(&oo["use"], num(&rr["use"]), 1e-12, "compass use");
            assert_num_eq(
                &oo["external"],
                num(&rr["external"]),
                1e-12,
                "compass external",
            );
            assert_eq!(
                oo["offsets_set"].as_bool().unwrap(),
                truthy(&rr["offsets_set"]),
                "compass offsets_set"
            );
            assert_eq!(
                oo["matrix_set"].as_bool().unwrap(),
                truthy(&rr["matrix_set"]),
                "compass matrix_set"
            );
            assert_eq!(
                oo["motor_set"].as_bool().unwrap(),
                truthy(&rr["motor_set"]),
                "compass motor_set"
            );
            if let Some(v) = rr.get("all_healthy") {
                assert_eq!(oo["all_healthy"], *v, "compass health");
            }
        }
    }

    // ---- Baro ----
    let ref_b = r["ref"]["baro"].as_array().unwrap();
    let our_b = hw["barometers"].as_array().unwrap();
    let present_b: Vec<(usize, &Value)> = ref_b
        .iter()
        .enumerate()
        .filter(|(_, v)| !v.is_null())
        .collect();
    assert_eq!(our_b.len(), present_b.len(), "baro count");
    for (pos, (i, rr)) in present_b.iter().enumerate() {
        let oo = &our_b[pos];
        assert_eq!(oo["index"], json!(i + 1));
        assert_num_eq(&oo["id"], num(&rr["id"]), 1e-12, "baro id");
        assert_eq!(
            oo["wind_cmp"].as_bool().unwrap(),
            truthy(&rr["wind_cmp"]),
            "baro wind_cmp"
        );
        assert_eq!(
            oo["device"]["name"],
            json!(expected_baro_devices[pos]),
            "baro device name"
        );
        assert_eq!(oo["device"]["bus_type"], json!("I2C"));
        if let Some(v) = rr.get("all_healthy") {
            assert_eq!(oo["all_healthy"], *v, "baro health");
        }
    }

    // ---- Airspeed ----
    let ref_a = r["ref"]["airspeed"].as_array().unwrap();
    let our_a = hw["airspeed_sensors"].as_array().unwrap();
    let present_a: Vec<(usize, &Value)> = ref_a
        .iter()
        .enumerate()
        .filter(|(_, v)| !v.is_null())
        .collect();
    assert_eq!(our_a.len(), present_a.len(), "airspeed count");
    for (pos, (i, rr)) in present_a.iter().enumerate() {
        let oo = &our_a[pos];
        assert_eq!(oo["index"], json!(i + 1));
        assert_num_eq(&oo["id"], num(&rr["id"]), 1e-12, "airspeed id");
        assert_num_eq(&oo["use"], num(&rr["use"]), 1e-12, "airspeed use");
        if let Some(v) = rr.get("all_healthy") {
            assert_eq!(oo["all_healthy"], *v, "airspeed health");
        }
        if let Some(s) = sections["ARSPD"].as_str() {
            if !s.trim().is_empty() {
                assert!(s.contains("ASP5033 via I2C"), "reference ARSPD text: {s}");
            }
        }
    }

    // ---- GPS ----
    let ref_g = r["ref"]["gps"].as_array().unwrap();
    let our_g = hw["gps"].as_array().unwrap();
    let present_g: Vec<(usize, &Value)> = ref_g
        .iter()
        .enumerate()
        .filter(|(_, v)| !v.is_null())
        .collect();
    assert_eq!(our_g.len(), present_g.len(), "gps count");
    for (pos, (i, rr)) in present_g.iter().enumerate() {
        let oo = &our_g[pos];
        assert_eq!(oo["index"], json!(i + 1));
        assert_num_eq(&oo["type"], num(&rr["type"]), 1e-12, "gps type");
        for k in 0..3 {
            assert_num_eq(&oo["pos"][k], num(&rr["pos"][k]), 1e-12, "gps pos");
        }
        let ref_node = rr.get("node_id").and_then(Value::as_f64);
        match ref_node {
            Some(v) => assert_num_eq(&oo["node_id"], v, 1e-12, "gps node_id"),
            None => assert!(oo["node_id"].is_null(), "gps node_id should be null"),
        }
        let ref_dev = rr.get("device").and_then(Value::as_str);
        assert_eq!(oo["device"].as_str(), ref_dev, "gps device");
    }

    // ---- Rangefinder / flow / viso ----
    for (key, ref_key) in [
        ("rangefinders", "rangefinder"),
        ("flow", "flow"),
        ("viso", "viso"),
    ] {
        let ref_arr = r["ref"][ref_key].as_array().unwrap();
        let ours = hw[key].as_array().unwrap();
        let present: Vec<(usize, &Value)> = ref_arr
            .iter()
            .enumerate()
            .filter(|(_, v)| !v.is_null())
            .collect();
        assert_eq!(ours.len(), present.len(), "{key} count");
        for (pos, (i, rr)) in present.iter().enumerate() {
            let oo = &ours[pos];
            assert_eq!(oo["index"], json!(i + 1));
            assert_num_eq(&oo["type"], num(&rr["type"]), 1e-12, "sensor type");
            for k in 0..3 {
                assert_num_eq(&oo["pos"][k], num(&rr["pos"][k]), 1e-12, "{key} pos");
            }
        }
    }
}

/// 对比 outputs / vehicle+frame / iomcu / offsets / files / waypoints / warnings。
fn assert_hardware_extras(out: &Value, golden: &Value) {
    let r = &golden["reference"];
    let sections = &r["sections"];
    let hw = &out["hardware"];

    // ---- vehicle / frame ----
    let veh_text = sections["VEHICLE"].as_str().unwrap();
    let veh_lines: Vec<&str> = veh_text.lines().filter(|l| !l.trim().is_empty()).collect();
    if veh_lines.is_empty() {
        assert!(hw["vehicle"].is_null(), "vehicle should be null");
        assert_eq!(hw["frame"].as_array().unwrap().len(), 0);
    } else {
        assert_eq!(
            hw["vehicle"].as_str(),
            Some(veh_lines[0].trim()),
            "vehicle label"
        );
        let our_frame = hw["frame"].as_array().unwrap();
        assert_eq!(
            our_frame.len(),
            veh_lines.len().saturating_sub(1),
            "frame count"
        );
        for (i, line) in veh_lines.iter().skip(1).enumerate() {
            let (name, label) = line
                .split_once(": ")
                .unwrap_or_else(|| panic!("bad frame line {line}"));
            assert_eq!(our_frame[i]["name"].as_str(), Some(name), "frame name");
            assert_eq!(our_frame[i]["label"].as_str(), Some(label), "frame label");
        }
    }

    // ---- outputs ----
    let out_text = sections["OUTPUTS"].as_str().unwrap();
    let out_lines: Vec<&str> = out_text.lines().filter(|l| !l.trim().is_empty()).collect();
    if out_lines.is_empty() {
        assert!(hw["outputs"].is_null(), "outputs should be null");
    } else {
        let outputs = &hw["outputs"];
        let rows = outputs["rows"].as_array().unwrap();
        let body = &out_lines[1..];
        assert_eq!(rows.len(), body.len(), "output row count");
        for (i, line) in body.iter().enumerate() {
            let (n, func) = line
                .split_once('\t')
                .unwrap_or_else(|| panic!("bad output line {line}"));
            assert_eq!(rows[i]["output"].to_string(), n, "output number");
            assert_eq!(
                rows[i]["function"].as_str().unwrap(),
                func,
                "output function text"
            );
        }
    }

    // ---- iomcu ----
    let iom = sections["IOMCU"].as_str().unwrap();
    if iom.trim().is_empty() {
        assert!(hw["iomcu"].is_null(), "iomcu should be null");
    } else {
        let o = &hw["iomcu"];
        let expect = |line_prefix: &str, key: &str| {
            let line = iom
                .lines()
                .find(|l| l.starts_with(line_prefix))
                .unwrap_or_else(|| panic!("missing {line_prefix} in {iom:?}"));
            let v = first_int_after_colon(line).unwrap_or_else(|| panic!("no int in {line}"));
            assert_num_eq(&o[key], v as f64, 1e-12, "iomcu value");
        };
        expect("Status read errors:", "status_read_errors");
        expect("Flight Controller errors:", "fc_errors");
        expect("IOMCU errors:", "iomcu_errors");
        expect("Delayed packets:", "delayed_packets");
    }

    // ---- sensor offsets (参考 Sensor_Offset.data 中 visible=true 的点，x/y/z 是单元素数组) ----
    let ref_pts: Vec<(&str, f64, f64, f64)> = r["ref"]["sensor_offset_plot"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["visible"].as_bool() == Some(true))
        .map(|d| {
            (
                d["name"].as_str().unwrap(),
                num(&d["x"][0]),
                num(&d["y"][0]),
                num(&d["z"][0]),
            )
        })
        .collect();
    let so = &out["sensor_offsets"];
    let our_pts = so["sensors"].as_array().unwrap();
    assert_eq!(our_pts.len(), ref_pts.len(), "sensor offset count");
    let mut max_abs = 0.0f64;
    for (i, (name, x, y, z)) in ref_pts.iter().enumerate() {
        assert_eq!(our_pts[i]["name"].as_str(), Some(*name), "offset name");
        assert_num_eq(&our_pts[i]["x"], *x, 1e-9, "offset x");
        assert_num_eq(&our_pts[i]["y"], *y, 1e-9, "offset y");
        assert_num_eq(&our_pts[i]["z"], *z, 1e-9, "offset z");
        max_abs = max_abs.max(x.abs()).max(y.abs()).max(z.abs());
    }
    assert_eq!(so["has_plot"].as_bool().unwrap(), max_abs > 0.0, "has_plot");
    assert_num_eq(&so["max_offset"], max_abs, 1e-9, "max_offset");
    assert_eq!(so["origin"], json!({"name":"CG","x":0.0,"y":0.0,"z":0.0}));

    // ---- files: 与参考 saveAs 真实下载内容逐字节对比（文本与 waypoint），二进制记录有意差异 ----
    let downloads = &r["downloads"];
    let ref_files_text = sections["FILES"].as_str().unwrap().trim();
    let our_files = out["files"].as_array();
    if ref_files_text.is_empty() {
        assert!(
            our_files.is_none(),
            "files should be null when reference FILES is empty"
        );
    } else {
        let our_files = our_files.expect("files present");
        let ref_names: Vec<&str> = ref_files_text
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        let our_names: Vec<&str> = our_files
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect();
        assert_eq!(our_names, ref_names, "embedded file names/order");
        for f in our_files {
            let name = f["name"].as_str().unwrap();
            let dl = &downloads[name];
            assert!(!dl.is_null(), "reference download missing for {name}");
            let ref_bytes = b64_decode(dl["b64"].as_str().unwrap());
            assert_eq!(dl["size"].as_u64().unwrap() as usize, ref_bytes.len());
            if name.ends_with(".bin") {
                // 上游 bug：参考丢 NUL；我们按 Length 保留原始字节，并像参考一样拼接两份 dump（2×32768）。
                assert_eq!(
                    f["size"].as_u64().unwrap(),
                    65536,
                    "corrected binary size for {name}"
                );
                assert_eq!(f["encoding"].as_str(), Some("base64"));
                assert_eq!(f["content_omitted"].as_bool(), Some(false));
                let ours = b64_decode(f["base64"].as_str().unwrap());
                assert_eq!(ours.len(), 65536, "decoded embedded binary length");
                assert!(
                    ref_bytes.len() < 65536,
                    "reference should be truncated by its NUL-stripping bug"
                );
            } else {
                assert_eq!(
                    f["encoding"].as_str(),
                    Some("utf8"),
                    "text file encoding for {name}"
                );
                assert_eq!(
                    f["size"].as_u64().unwrap() as usize,
                    ref_bytes.len(),
                    "text file size {name}"
                );
                assert_eq!(
                    f["text"].as_str().unwrap().as_bytes(),
                    ref_bytes.as_slice(),
                    "text content exact for {name}"
                );
            }
        }
    }

    // ---- waypoints: QGC WPL 110 文本与参考链接下载逐字节对比 ----
    let wp_text = sections["WAYPOINTS"].as_str().unwrap();
    let ref_wp_names: Vec<&str> = wp_text.lines().filter(|l| l.ends_with(".txt")).collect();
    let our_missions: &[Value] = out["waypoints"]["missions"]
        .as_array()
        .map(|v| v.as_slice())
        .unwrap_or(&[]);
    if ref_wp_names.is_empty() {
        assert!(our_missions.is_empty(), "no missions expected");
        assert!(
            out["waypoints"].is_null()
                || out["waypoints"]["missions"].as_array().unwrap().is_empty()
        );
    } else {
        assert_eq!(our_missions.len(), ref_wp_names.len(), "mission count");
        for (i, m) in our_missions.iter().enumerate() {
            let name = m["name"].as_str().unwrap();
            assert_eq!(name, ref_wp_names[i], "mission name");
            let dl = &downloads[name];
            assert!(!dl.is_null(), "reference waypoint download missing");
            let ref_bytes = b64_decode(dl["b64"].as_str().unwrap());
            assert_eq!(
                m["text"].as_str().unwrap().as_bytes(),
                ref_bytes.as_slice(),
                "mission QGC text exact for {name}"
            );
            let text = m["text"].as_str().unwrap();
            assert!(text.starts_with("QGC WPL 110\n"));
            let data_lines = text.lines().skip(1).filter(|l| !l.is_empty()).count();
            assert_eq!(
                m["item_count"].as_u64().unwrap() as usize,
                data_lines,
                "mission item_count"
            );
            let ct = m["command_total"].as_u64().unwrap() as usize;
            assert_eq!(
                m["incomplete"].as_bool().unwrap(),
                ct != data_lines,
                "incomplete flag"
            );
            if ct == data_lines {
                assert_eq!(m["items"].as_array().unwrap().len(), data_lines);
            }
        }
    }
    // 这两份 RALLY/FNCE 样本没有围栏/集结点记录。
    if let Some(wp) = out["waypoints"].as_object() {
        assert_eq!(wp["fences"].as_array().unwrap().len(), 0);
        assert_eq!(wp["rally"].as_array().unwrap().len(), 0);
    }

    // ---- warnings ----
    let warnings: Vec<&str> = out["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let ref_warn = sections["warnings"].as_str().unwrap();
    if ref_warn.contains("Arming checks disabled") {
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("Arming checks disabled")),
            "arming warning present: {warnings:?}"
        );
    }
    assert_eq!(out["hardware"]["watchdog"], json!(false));
    assert_eq!(out["hardware"]["crash_dump"], json!(false));
}

/// 对比参数集文本（逐字节）、计数与 values 映射。
fn assert_param_sets(out: &Value, out_all_groups: &Value, golden: &Value, expected_base: &str) {
    let exports = &golden["reference"]["exports"];
    let ref_params = golden["reference"]["ref"]["params"].as_object().unwrap();
    let sets = &out["parameter_sets"];
    let expect_text = |key: &str, exp: &Value| -> String {
        let t = exp
            .as_str()
            .unwrap_or_else(|| panic!("missing reference export {key}"));
        assert!(!t.is_empty(), "reference export {key} empty");
        t.to_string()
    };
    let all_text = expect_text("all", &exports["all"]);
    let changed_text = expect_text("changed", &exports["changed"]);
    let minimal_text = expect_text("minimal_default", &exports["minimal_default"]);
    let minimal_all_text = expect_text("minimal_all_groups", &exports["minimal_all_groups"]);

    assert_eq!(
        sets["all"]["text"].as_str().unwrap(),
        all_text,
        "all .param text exact"
    );
    assert_eq!(
        sets["changed"]["text"].as_str().unwrap(),
        changed_text,
        "changed .param text exact"
    );
    assert_eq!(
        sets["minimal"]["text"].as_str().unwrap(),
        minimal_text,
        "minimal default .param text exact"
    );
    assert_eq!(
        out_all_groups["parameter_sets"]["minimal"]["text"]
            .as_str()
            .unwrap(),
        minimal_all_text,
        "minimal all-groups .param text exact"
    );

    for (set, text) in [
        ("all", &all_text),
        ("changed", &changed_text),
        ("minimal", &minimal_text),
    ] {
        let s = &sets[set];
        let names = lines_of(text);
        assert_eq!(
            s["count"].as_u64().unwrap() as usize,
            names.len(),
            "{set} count"
        );
        let values = s["values"]
            .as_object()
            .unwrap_or_else(|| panic!("{set} values missing"));
        assert_eq!(values.len(), names.len(), "{set} values count");
        for line in names {
            let (name, val_s) = line.split_once(',').unwrap();
            assert!(values.contains_key(name), "{set} values missing {name}");
            let rv = num(&ref_params[name]);
            let ov = num(&values[name]);
            assert!(
                approx(ov, rv, 1e-14),
                "{set} value for {name}: ours {ov} ref {rv} (text {val_s})"
            );
        }
    }
    let all_values = sets["all"]["values"].as_object().unwrap();
    assert_eq!(
        all_values.len(),
        ref_params.len(),
        "all values count == reference params count"
    );
    // minimal groups 回显 & base
    assert_eq!(
        sets["minimal"]["base"],
        json!(expected_base),
        "minimal base"
    );
    assert_eq!(
        out_all_groups["parameter_sets"]["minimal"]["count"]
            .as_u64()
            .unwrap() as usize,
        lines_of(&minimal_all_text).len()
    );
}

#[allow(clippy::too_many_arguments)]
fn assert_golden_bin(
    golden_file: &str,
    log_name: &str,
    expected_build_type: u32,
    expected_vehicle: &str,
    ins_devices: &[(&str, &str)],
    compass_devices: &[(&str, &str)],
    baro_devices: &[&str],
    expected_param_change_names: &[&str],
) {
    let golden = load_golden(golden_file);
    let log_path = common::shared_log(log_name);
    let meta = fs::metadata(&log_path).unwrap();
    assert_eq!(
        meta.len(),
        golden["input"]["bytes"].as_u64().unwrap(),
        "fixture log size matches golden"
    );
    let log = logparse::parse_file(&log_path).expect("parse fixture log");

    let out = run_hr(&log, &json!({}));
    let out_all_groups = run_hr(&log, &json!({"minimal_groups": ["all"]}));
    assert_eq!(out["schema"], json!(1));
    assert_eq!(out["tool"], json!("hardware_report"));
    assert_eq!(out["input"]["kind"], json!("bin"));

    // ---- firmware / hardware header ----
    let sections = &golden["reference"]["sections"];
    let fw = &out["firmware"];
    let hw = &out["hardware"];
    let ver_lines: Vec<&str> = sections["VER"]
        .as_str()
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let fc_lines: Vec<&str> = sections["FC"]
        .as_str()
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    assert_eq!(fw["fw_string"].as_str(), Some(ver_lines[0]), "fw_string");
    assert_eq!(fw["os_string"].as_str(), Some(ver_lines[1]), "os_string");
    assert_eq!(
        fw["flight_controller"].as_str(),
        Some(fc_lines[0]),
        "flight_controller"
    );
    let fw_str = fw["fw_string"].as_str().unwrap();
    let hash_in_parens = fw_str.trim_end_matches(')').rsplit('(').next().unwrap();
    assert_eq!(
        fw["fw_hash"].as_str(),
        Some(hash_in_parens),
        "fw_hash from banner"
    );
    let board_id: u32 = fc_lines[1]
        .strip_prefix("Board ID: ")
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(hw["board_id"].as_u64(), Some(board_id as u64), "board_id");
    assert_eq!(fw["board_id"].as_u64(), Some(board_id as u64));
    let ref_board_name = golden["reference"]["ref"]["board_types"]
        .get(board_id.to_string())
        .and_then(Value::as_str);
    assert_eq!(
        hw["board_name"].as_str(),
        ref_board_name,
        "board_name from board_types.txt"
    );
    assert_eq!(
        hw["build_type"].as_u64(),
        Some(expected_build_type as u64),
        "build_type"
    );
    assert_eq!(hw["vehicle"].as_str(), Some(expected_vehicle), "vehicle");
    assert_eq!(fw["build_type"].as_u64(), Some(expected_build_type as u64));
    assert_eq!(fw["version_check"], json!("offline"));
    assert_eq!(out["hardware"]["arming_checks_disabled"], json!(true));

    assert_sensors(&out, &golden, ins_devices, compass_devices, baro_devices);
    assert_hardware_extras(&out, &golden);
    assert_param_sets(&out, &out_all_groups, &golden, "changed");

    // ---- param_changes (日志记录期间变化，排除 STAT_*) ----
    let ref_change_names: Vec<&str> = sections["ParameterChanges"]
        .as_str()
        .unwrap()
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let our_changes = out["param_changes"].as_array().unwrap();
    let our_names: Vec<&str> = our_changes
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        our_names, expected_param_change_names,
        "in-log changed param names/order"
    );
    assert_eq!(
        our_names, ref_change_names,
        "in-log changed names match reference DOM"
    );
    for c in our_changes {
        let ch = c["changes"].as_array().unwrap();
        assert!(
            ch.len() >= 2,
            "param change should include original + new value"
        );
        assert_ne!(
            ch[0]["value"],
            ch[ch.len() - 1]["value"],
            "first/last changed value differ"
        );
        for (i, x) in ch.iter().enumerate() {
            assert!(x["time_s"].as_f64().unwrap() >= 0.0);
            if i > 0 {
                assert!(x["time_s"].as_f64().unwrap() >= ch[i - 1]["time_s"].as_f64().unwrap());
            }
        }
    }

    // ---- log_stats 基本一致性 ----
    let stats = &out["log_stats"];
    assert_eq!(
        stats["records"].as_u64().unwrap() as usize,
        log.stats.total_records as usize
    );
    assert_eq!(
        stats["data_records"].as_u64().unwrap() as usize,
        log.messages.len()
    );
    assert!(stats["duration_s"].as_f64().unwrap() > 0.0);
}

#[test]
fn golden_sample_bin() {
    assert_golden_bin(
        "golden_sample.json",
        "sample.bin",
        3,
        "Plane",
        &[("ICM42688", "SPI"), ("BMI055", "SPI")],
        &[("IST8310", "I2C"), ("HMC5883_OLD", "DRONECAN")],
        &["MS5611"],
        &["BARO1_GND_PRESS"],
    );
    let golden = load_golden("golden_sample.json");
    let out = run_hr(
        &logparse::parse_file(&common::shared_log("sample.bin")).unwrap(),
        &json!({}),
    );
    // GPS 设备名由 MSG "GPS 1: specified as DroneCAN1-125" 解析。
    assert_eq!(out["hardware"]["gps"][0]["device"], json!("DroneCAN1-125"));
    assert_eq!(out["hardware"]["gps"][0]["type_name"], json!("DroneCAN"));
    // 指南针 2 是 DroneCAN 设备：bus 0, node id 125, sensor 0。
    let c2 = &out["hardware"]["compasses"][1]["device"];
    assert_eq!(c2["bus_type_index"], json!(3));
    assert_eq!(c2["bus"], json!(0));
    assert_eq!(c2["address"], json!(125));
    assert_eq!(c2["sensor_id"], json!(0));
    // 内嵌文件 @SYS/storage.bin 的参考修正细节：两段 dump 均保留（2×32768），且不是参考的 5974。
    let files = out["files"].as_array().unwrap();
    let storage = files
        .iter()
        .find(|f| f["name"] == json!("@SYS/storage.bin"))
        .unwrap();
    assert_eq!(storage["size"], json!(65536));
    let storage_bytes = b64_decode(storage["base64"].as_str().unwrap());
    assert_eq!(storage_bytes.len(), 65536);
    let ref_storage = b64_decode(
        golden["reference"]["downloads"]["@SYS/storage.bin"]["b64"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(
        ref_storage.len(),
        5974,
        "reference download is the NUL-truncated buggy content"
    );
    // 文档化差异：参考对每个 64B 块做 C 字符串裁剪丢 NUL；去 NUL 后两者内容一致（差异恰为 NUL 保留）。
    let ours_no_nul: Vec<u8> = storage_bytes.iter().copied().filter(|&b| b != 0).collect();
    let ref_no_nul: Vec<u8> = ref_storage.iter().copied().filter(|&b| b != 0).collect();
    assert_eq!(
        ours_no_nul, ref_no_nul,
        "after dropping NULs both extractions agree (bug is exactly NUL loss)"
    );
    assert!(
        ours_no_nul.len() < storage_bytes.len(),
        "storage binary contains NUL bytes that upstream would lose"
    );
}

#[test]
fn golden_apm_copter_bin() {
    assert_golden_bin(
        "golden_apm_copter.json",
        "apm-copter.bin",
        2,
        "Copter",
        &[("ICM42688", "SPI"), ("BMI088", "SPI"), ("ICM20649", "SPI")],
        &[("RM3100_OLD", "I2C"), ("IST8310", "I2C")],
        &["ICP201XX", "ICP201XX"],
        &["FFT_FREQ_HOVER", "FFT_BW_HOVER", "FFT_THR_REF"],
    );
    let golden = load_golden("golden_apm_copter.json");
    let out = run_hr(
        &logparse::parse_file(&common::shared_log("apm-copter.bin")).unwrap(),
        &json!({}),
    );
    // 参考 GPS 区为空（MSG 无 "as <device>"）；参数仍配置了 GPS（type 1 AUTO, 移动基线、pos 非零）。
    assert_eq!(out["hardware"]["gps"][0]["device"], Value::Null);
    assert_eq!(out["hardware"]["gps"][0]["type_name"], json!("AUTO"));
    assert_num_eq(
        &out["sensor_offsets"]["sensors"][3]["y"],
        0.27000001072883606,
        1e-9,
        "GPS pos Y",
    );
    assert_eq!(out["sensor_offsets"]["has_plot"], json!(true));
    // DroneCAN 设备（参考 can 对象无 node_id；node id 来自 CAND.NodeId=51，Driver=0）。
    let can = out["hardware"]["can_devices"].as_array().unwrap();
    assert_eq!(can.len(), 1);
    assert_eq!(can[0]["name"], json!("org.cuav.pmu_lite"));
    assert_eq!(can[0]["version"], json!("1.4"));
    assert_eq!(can[0]["hash"], json!("00000000"));
    assert_num_eq(&can[0]["driver"], 0.0, 1e-12, "CAN driver");
    assert_eq!(can[0]["node_id"], json!(51));
    let ref_can = golden["reference"]["ref"]["can"].as_array().unwrap();
    let ref_obj = ref_can
        .iter()
        .flat_map(|a| a.as_array().into_iter().flatten())
        .flat_map(|a| a.as_array().into_iter().flatten())
        .find(|v| v.is_object())
        .expect("reference can object");
    assert_eq!(
        can[0]["uid2"].as_u64(),
        ref_obj["UID2"].as_u64(),
        "UID2 exact"
    );
    // 参考 JS 用 Float64Array 存 U64，UID1 被舍入；RGCS 输出精确 u64，两者应在 f64 舍入误差内。
    let ref_uid1 = ref_obj["UID1"].as_f64().unwrap();
    let our_uid1 = can[0]["uid1"].as_u64().unwrap() as f64;
    assert!(
        (our_uid1 - ref_uid1).abs() <= 2048.0,
        "UID1 within U64->f64 rounding (ours {our_uid1}, ref {ref_uid1})"
    );
    assert_eq!(can[0]["uid1_hex"], json!("0x3233510100070002"));
    // 参考里 UID1 被舍入到 3617323990445916000，精确值低 bit 保留在 hex 中。
    assert_eq!(ref_uid1, 3617323990445916000.0);
}

#[test]
fn golden_param_text_input() {
    let golden = load_golden("golden_paramfile.json");
    let text = fs::read_to_string(fixture_dir().join("sample_ref_all.param")).unwrap();
    assert_eq!(
        text.len() as u64,
        golden["input"]["bytes"].as_u64().unwrap()
    );
    let out = run_text(&text, &json!({}));
    let out_all_groups = run_text(&text, &json!({"minimal_groups": ["all"]}));
    assert_eq!(out["schema"], json!(1));
    assert_eq!(out["input"]["kind"], json!("param"));
    assert_eq!(
        out["input"]["param_text_chars"].as_u64().unwrap() as usize,
        text.chars().count()
    );

    // 参数输入不含固件/飞控/车型/航点/文件。
    for k in [
        "fw_string",
        "fw_hash",
        "os_string",
        "flight_controller",
        "board_id",
        "board_name",
        "build_type",
        "filter_version",
        "maj",
        "min",
        "pat",
    ] {
        assert!(
            out["firmware"][k].is_null(),
            "firmware.{k} should be null for .param input"
        );
    }
    assert_eq!(out["firmware"]["version_check"], json!("offline"));
    for k in [
        "flight_controller",
        "board_id",
        "board_name",
        "build_type",
        "vehicle",
        "vehicle_key",
    ] {
        assert!(
            out["hardware"][k].is_null(),
            "hardware.{k} should be null for .param input"
        );
    }
    assert_eq!(out["hardware"]["frame"].as_array().unwrap().len(), 0);
    assert!(out["waypoints"].is_null());
    assert!(out["files"].is_null());
    assert!(out["log_stats"].is_null());
    assert!(out["hardware"]["iomcu"].is_null());
    assert_eq!(out["hardware"]["watchdog"], json!(false));
    assert_eq!(out["hardware"]["crash_dump"], json!(false));
    assert_eq!(out["hardware"]["arming_checks_disabled"], json!(true));
    assert!(out["param_changes"].as_array().unwrap().is_empty());

    assert_sensors(
        &out,
        &golden,
        &[("ICM42688", "SPI"), ("BMI055", "SPI")],
        &[("IST8310", "I2C"), ("HMC5883_OLD", "DRONECAN")],
        &["MS5611"],
    );
    assert_hardware_extras(&out, &golden);
    assert_param_sets(&out, &out_all_groups, &golden, "all");
    // .param 输入无 Default：changed 等同 all（参考函数行为），minimal base=all。
    assert_eq!(out["parameter_sets"]["changed"]["available"], json!(false));
    assert_eq!(
        out["parameter_sets"]["changed"]["text"],
        out["parameter_sets"]["all"]["text"]
    );
    assert_eq!(out["parameter_sets"]["minimal"]["base"], json!("all"));
    assert!(
        out["parameter_sets"]["changed"]["note"]
            .as_str()
            .unwrap()
            .contains("changed is equivalent to all")
    );
    // 参考 paramfile 的 minimal_default(783 项) 与 minimal_all_groups(1055 项) 已由 assert_param_sets 逐字节对上。
    let warnings: Vec<&str> = out["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        warnings.iter().any(|w| w.contains("Parameter text input")),
        "param text note warning: {warnings:?}"
    );
}

#[test]
fn param_text_parser_handles_comments_and_bad_lines() {
    // 与上游 load_param_file 的有意差异：跳过注释/非法行，不产生 "#" 参数或 NaN。
    let text = "# comment line\n; another\n\nA,1\nB = 2.5\nC\t3\nBADLINE\nD,notanumber\nE,4 # trailing comment\n";
    let out = run_text(text, &json!({}));
    let vals = out["parameter_sets"]["all"]["values"].as_object().unwrap();
    assert_eq!(vals.len(), 4, "A,B,C,E parsed; #, BADLINE, D skipped");
    assert_eq!(vals["A"], json!(1.0));
    assert_eq!(vals["B"], json!(2.5));
    assert_eq!(vals["C"], json!(3.0));
    assert_eq!(vals["E"], json!(4.0));
    assert!(!vals.contains_key("#"));
    assert!(!vals.contains_key("D"));
    let all_text = out["parameter_sets"]["all"]["text"].as_str().unwrap();
    assert_eq!(all_text, "A,1\nB,2.5\nC,3\nE,4\n");
    let warnings: Vec<&str> = out["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("could not be parsed as NAME,VALUE")),
        "bad line warning: {warnings:?}"
    );
    // 完全空/无有效行 → BadParams
    let cancel = AtomicBool::new(false);
    let mut prog = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut prog);
    let err =
        logtools::hardware_report::run_param_text("# only comments\n\n", &json!({}), &mut ctl)
            .unwrap_err();
    assert!(matches!(err, logtools::ToolError::BadParams(_)));
}

#[test]
fn options_and_validation() {
    let log = logparse::parse_file(&common::shared_log("sample.bin")).unwrap();
    // include_files=false → files null
    let out = run_hr(&log, &json!({"include_files": false}));
    assert!(out["files"].is_null());
    assert_eq!(out["hardware"]["crash_dump"], json!(false));
    // include_file_content=false → 全部 omitted、size 保留
    let out = run_hr(&log, &json!({"include_file_content": false}));
    let files = out["files"].as_array().unwrap();
    assert_eq!(files.len(), 7);
    assert!(files.iter().all(|f| f["encoding"] == json!("omitted")
        && f["content_omitted"] == json!(true)
        && f.get("text").is_none()
        && f.get("base64").is_none()));
    assert!(
        files
            .iter()
            .any(|f| f["name"] == json!("@SYS/storage.bin") && f["size"] == json!(65536))
    );
    // max_file_bytes=100 → 超过 100 B 的 omitted，小文件保留
    let out = run_hr(&log, &json!({"max_file_bytes": 100}));
    let files = out["files"].as_array().unwrap();
    assert!(files.iter().all(|f| if f["size"].as_u64().unwrap() > 100 {
        f["encoding"] == json!("omitted")
    } else {
        f["encoding"] == json!("utf8")
    }));
    assert!(
        out["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("exceeds max_file_bytes"))
    );
    // include_param_values=false → 只给 count/text
    let out = run_hr(&log, &json!({"include_param_values": false}));
    for set in ["all", "changed", "minimal"] {
        assert!(
            out["parameter_sets"][set]["values"].is_null(),
            "{set} values should be null"
        );
        assert!(
            !out["parameter_sets"][set]["text"]
                .as_str()
                .unwrap()
                .is_empty()
        );
    }
    // minimal_base=all 比 changed 多（默认值项被包含进来）
    let out_all = run_hr(&log, &json!({"minimal_base": "all"}));
    let out_changed = run_hr(&log, &json!({}));
    assert_eq!(out_all["parameter_sets"]["minimal"]["base"], json!("all"));
    assert!(
        out_all["parameter_sets"]["minimal"]["count"]
            .as_u64()
            .unwrap()
            > out_changed["parameter_sets"]["minimal"]["count"]
                .as_u64()
                .unwrap()
    );
    // minimal_groups 指定类别（ins_gyro）会加入该类参数；未知类别报 BadParams
    let out_g = run_hr(
        &log,
        &json!({"minimal_groups": ["ins_gyro", "rc_calibration"]}),
    );
    let text = out_g["parameter_sets"]["minimal"]["text"].as_str().unwrap();
    assert!(text.contains("INS_GYROFFS_X,"));
    assert!(text.contains("RC1_MIN,"));
    assert!(!text.contains("INS_ACCOFFS_X,"), "ins_accel not selected");

    let cancel = AtomicBool::new(false);
    let mut prog = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut prog);
    let bad_cases = [
        json!([]),
        json!({"minimal_base": "most"}),
        json!({"minimal_groups": ["not_a_group"]}),
        json!({"minimal_groups": 3}),
        json!({"include_files": "yes"}),
        json!({"max_file_bytes": -1}),
        json!({"max_file_bytes": 99_999_999_u64}),
    ];
    for p in bad_cases {
        let e = logtools::hardware_report::run(&log, &p, &mut ctl).unwrap_err();
        assert!(
            matches!(e, logtools::ToolError::BadParams(_)),
            "params {p} should be BadParams, got {e:?}"
        );
        let e = logtools::hardware_report::run_param_text("A,1\n", &p, &mut ctl).unwrap_err();
        assert!(
            matches!(e, logtools::ToolError::BadParams(_)),
            "params {p} should be BadParams for text, got {e:?}"
        );
    }
}

#[test]
fn cancellation_and_logtools_dispatch() {
    let text = "A,1\nB,2\n";
    let cancel = AtomicBool::new(true);
    let mut prog = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut prog);
    let e = logtools::hardware_report::run_param_text(text, &json!({}), &mut ctl).unwrap_err();
    assert!(
        matches!(e, logtools::ToolError::Cancelled),
        "cancel before start: {e:?}"
    );

    let log_path = common::shared_log("sample.bin");
    let log = logparse::parse_file(&log_path).unwrap();
    let cancel = AtomicBool::new(false);
    let stages = std::cell::RefCell::new(Vec::<String>::new());
    let mut prog = |stage: &str, pct: f32| {
        assert!((0.0..=100.0).contains(&pct), "pct out of range: {pct}");
        stages.borrow_mut().push(format!("{stage}@{pct}"));
    };
    let mut ctl = Ctl::new(&cancel, &mut prog);
    let ok = logtools::hardware_report::run(&log, &json!({}), &mut ctl);
    assert!(ok.is_ok());
    assert!(stages.borrow().iter().any(|s| s.ends_with("@100")));

    // logtools::run 分发：bin / param_text（lib.rs 已由 lead 接好，不改它，只验证约定）。
    let cancel = AtomicBool::new(false);
    let mut prog = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut prog);
    let via_run = logtools::run(
        "hardware_report",
        Some(std::sync::Arc::new(log)),
        &json!({}),
        &mut ctl,
    )
    .unwrap();
    assert_eq!(
        via_run["hardware"]["flight_controller"],
        json!("Pixhawk6C 00360024 33335102 31313837")
    );
    let via_text = logtools::run(
        "hardware_report",
        None,
        &json!({"param_text": text}),
        &mut ctl,
    )
    .unwrap();
    assert_eq!(via_text["input"]["kind"], json!("param"));
    assert_eq!(
        via_text["parameter_sets"]["all"]["text"],
        json!("A,1\nB,2\n")
    );

    // 直接调用非 DataFlash 日志 → NotDataFlash（与 lib::run 的 require_dataflash 相呼应）。
    let ulog = logparse::LogFile::with_kind(logparse::FileKind::Ulog);
    let cancel = AtomicBool::new(false);
    let mut ctl = Ctl::new(&cancel, &mut prog);
    let e = logtools::hardware_report::run(&ulog, &json!({}), &mut ctl).unwrap_err();
    assert!(matches!(e, logtools::ToolError::NotDataFlash(_)));
}
