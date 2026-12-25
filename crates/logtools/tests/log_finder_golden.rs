//! LogFinder 黄金回归：真实 WebTools LogFinder 参考输出（fixtures/log_finder/golden_scan.json）。
//!
//! 参考来源与版本：ArduPilot WebTools 上游 commit 6a1e594 的 LogFinder/LogFinder.js（+ Libraries/LogHelpers.js、
//! Param_Helpers.js），模块用 G:/RGCS/.tmp/webtools-mirror/modules；在 headless Edge 中运行真实页面：
//! 原生 showDirectoryPicker 在无头环境不可用，故用同一 fixture 目录的 mock FileSystemDirectoryHandle
//! （同样的文件名/相对路径/字节）替换 dirHandle；其余 load_log / setup_table / get_param_diff /
//! param_diff_ignore 全部走上游原代码。参考日期 2026-12-15；日志 SHA-256 与输入参数见 golden.input。
//!
//! 参考捕获说明与差异：
//! - 参考 tables.rows 是 Tabulator getRows 的内部顺序（=数据插入顺序 apm-copter-2, apm-copter），不是显示顺序；
//!   filtered param_diff 是 dataSorted 后挂在各日志对象上的值（apm-copter-2 为 old→new 的 17 项）。
//!   本测试按日志名对齐；RGCS 输出组内按 GPS 时间升序（apm-copter → apm-copter-2），与显示排序一致。
//! - raw_param_diffs_sorted 是关闭忽略复选框后，按显示排序（时间升序）调用上游 get_param_diff 的真实结果。
//! - groups 顺序：参考为目录遍历插入顺序（Pixhawk6X 先、Pixhawk6C 后）；RGCS 按 hardware_id 字典序
//!   （Pixhawk6C 先、Pixhawk6X 后），组内顺序与 diff 与参考一致。
//! - 参考 rows.info.rel_path 带 mock 根 "logs/" 前缀；RGCS 直接扫描共享日志目录的干净视图
//!   （见 `ScanView`：logs/ 下仅 3 个 .bin + notes.txt），故 rel_path 无前缀（name 相同）。
//!   测试按 name 对齐。日志唯一真源为 tests/fixtures/_shared/logs/（来源/大小/SHA-256 见该目录
//!   README）；该目录自身另有 README.md，会被 LogFinder 当作非 .bin，而原 log_finder/logs 只有
//!   3 个 .bin + notes.txt；为保持 directory / rel_path / other_files 断言语义不变，测试在系统
//!   临时目录用硬链接（失败则复制）搭一个只含原文件集的扫描视图，测试结束即清理。
//! - golden 的参考数值经 JSON 文本保存；工作区 serde_json 未开 float_roundtrip 时解析可能差 1 ULP，
//!   数值比较用 1e-12 相对容差。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use logtools::Ctl;
use serde_json::{Value, json};

mod common;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/log_finder")
}

/// LogFinder 会把扫描目录下的非 `.bin` 都计入 `other_files`。共享日志目录里多了说明文档
/// `README.md`，而原 `tests/fixtures/log_finder/logs` 只有 3 个 `.bin` + `notes.txt`。
/// 为保持 directory / rel_path / other_files 断言语义不变，在系统临时目录搭一个只含原文件集的
/// 扫描视图：`<tmp>/logs/{sample.bin, apm-copter.bin, apm-copter-2.bin, notes.txt}` 与
/// `<tmp>/golden_scan.json`。文件优先硬链接到共享真源（不占额外磁盘），跨卷等失败时退回复制。
/// 一次测试独占的扫描视图，`Drop` 时删除临时目录（避免每次 cargo test 残留约 13 MB）。
struct ScanView {
    root: PathBuf,
}

impl ScanView {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "rgcs-logtools-log-finder-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("logs")).expect("create LogFinder scan staging dir");
        for name in [
            "sample.bin",
            "apm-copter.bin",
            "apm-copter-2.bin",
            "notes.txt",
        ] {
            let src = common::shared_log(name);
            let dst = root.join("logs").join(name);
            if fs::hard_link(&src, &dst).is_err() {
                fs::copy(&src, &dst).unwrap_or_else(|e| {
                    panic!(
                        "stage shared fixture {} -> {}: {e}",
                        src.display(),
                        dst.display()
                    )
                });
            }
        }
        fs::copy(
            fixture_dir().join("golden_scan.json"),
            root.join("golden_scan.json"),
        )
        .expect("copy golden_scan.json into LogFinder scan staging dir");
        Self { root }
    }

    fn root(&self) -> &Path {
        &self.root
    }

    fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
}

impl Drop for ScanView {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn load_golden() -> Value {
    serde_json::from_str(&fs::read_to_string(fixture_dir().join("golden_scan.json")).unwrap())
        .unwrap()
}

fn run_scan(dir: &Path, params: &Value) -> Value {
    let cancel = AtomicBool::new(false);
    let mut prog = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut prog);
    logtools::log_finder::scan(dir, params, &mut ctl).expect("log_finder::scan")
}

fn approx(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol * 1.0f64.max(a.abs()).max(b.abs())
}

/// 递归比较两个 JSON（数值用相对容差；对象允许额一侧缺省视为 null；忽略键顺序）。
fn json_approx_eq(a: &Value, b: &Value, tol: f64) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Number(x), Value::Number(y)) => {
            let (Some(x), Some(y)) = (x.as_f64(), y.as_f64()) else {
                return false;
            };
            approx(x, y, tol)
        }
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(u, v)| json_approx_eq(u, v, tol))
        }
        (Value::Object(x), Value::Object(y)) => {
            let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
            keys.sort();
            keys.dedup();
            keys.iter().all(|k| {
                let xv = x.get(*k).unwrap_or(&Value::Null);
                let yv = y.get(*k).unwrap_or(&Value::Null);
                json_approx_eq(xv, yv, tol)
            })
        }
        _ => false,
    }
}

fn ref_time_to_utc(s: &str) -> String {
    // 参考的 luxon toISO() 带 +08:00（本机时区）；fixture 三条日志都在同一天内减去 8 小时，不会跨日。
    let (date, rest) = s.split_once('T').expect("ISO datetime");
    let (time, off) = rest.split_once('+').expect("offset +08:00");
    let off_h: i32 = off[..2].parse().unwrap();
    let hh: i32 = time[..2].parse().unwrap();
    let tail = &time[2..]; // :MM:SS.mmm
    let nh = hh - off_h;
    assert!(
        (0..24).contains(&nh),
        "fixture time does not cross day: {s}"
    );
    format!("{date}T{nh:02}{tail}Z")
}

/// 对每个参考 table：按日志名对齐、比较元数据与 filtered param_diff。
fn compare_filtered(out: &Value, golden: &Value) -> usize {
    let tables = golden["reference"]["tables"].as_array().unwrap();
    let mut checked = 0usize;
    for t in tables {
        let rows = t["rows"].as_array().unwrap();
        let hw = rows[0]["info"]["fc_string"].as_str().unwrap();
        let grp = out["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["hardware_id"] == json!(hw))
            .unwrap_or_else(|| panic!("group {hw} missing"));
        assert_eq!(
            grp["log_count"].as_u64().unwrap() as usize,
            rows.len(),
            "log_count {hw}"
        );
        // 参考 rows 为 getRows 内部顺序；按 time_stamp 升序得到显示顺序。
        let mut refs: Vec<&Value> = rows.iter().collect();
        refs.sort_by(|a, b| {
            a["info"]["time_stamp"]
                .as_str()
                .cmp(&b["info"]["time_stamp"].as_str())
        });
        // 参考 time_stamp 是 luxon ISO（+08:00），字典序与时间序一致。
        let ours = grp["logs"].as_array().unwrap();
        assert_eq!(ours.len(), refs.len(), "log rows {hw}");
        for (i, rr) in refs.iter().enumerate() {
            let info = &rr["info"];
            let oo = &ours[i];
            let name = info["name"].as_str().unwrap();
            assert_eq!(oo["name"].as_str(), Some(name), "row order/name {hw} [{i}]");
            assert_eq!(
                oo["rel_path"].as_str(),
                Some(name),
                "rel_path (fixture scan has no logs/ prefix)"
            );
            assert_eq!(oo["size"].as_u64(), info["size"].as_u64(), "size {name}");
            assert_eq!(
                oo["firmware"].as_str(),
                info["fw_string"].as_str(),
                "firmware {name}"
            );
            assert_eq!(
                oo["git_hash"].as_str(),
                info["git_hash"].as_str(),
                "git_hash {name}"
            );
            assert_eq!(
                oo["fc_string"].as_str(),
                info["fc_string"].as_str(),
                "fc_string {name}"
            );
            assert_eq!(
                oo["os_string"].as_str(),
                info["os_string"].as_str(),
                "os_string {name}"
            );
            assert_eq!(
                oo["board_id"].as_u64(),
                info["board_id"].as_u64(),
                "board_id {name}"
            );
            let ref_bn = info.get("board_name").and_then(Value::as_str);
            assert_eq!(oo["board_name"].as_str(), ref_bn, "board_name {name}");
            assert_eq!(
                oo["build_type"].as_u64(),
                info["build_type"].as_u64(),
                "build_type {name}"
            );
            assert_eq!(
                oo["param_count"].as_u64(),
                info["param_count"].as_u64(),
                "param_count {name}"
            );
            assert_eq!(oo["watchdog"], info["watchdog"], "watchdog {name}");
            assert_eq!(oo["crash_dump"], info["crash_dump"], "crash_dump {name}");
            // 飞行时间（秒）
            match info.get("flight_time").and_then(Value::as_f64) {
                Some(ft) => assert!(
                    approx(oo["flight_time_s"].as_f64().unwrap(), ft, 1e-12),
                    "flight_time {name}: ours {} ref {ft}",
                    oo["flight_time_s"]
                ),
                None => assert!(
                    oo["flight_time_s"].is_null(),
                    "flight_time should be null {name}"
                ),
            }
            // 距离（米）：公式一致，容差 1e-6 相对。
            match info.get("distance_traveled").and_then(Value::as_f64) {
                Some(d) => assert!(
                    approx(oo["distance_traveled_m"].as_f64().unwrap(), d, 1e-6),
                    "distance {name}: ours {} ref {d}",
                    oo["distance_traveled_m"]
                ),
                None => assert!(
                    oo["distance_traveled_m"].is_null(),
                    "distance should be null {name}"
                ),
            }
            // GPS 起始时间：参考 luxon 本地时区 +08:00 → UTC。
            let ref_ts = info["time_stamp"].as_str().unwrap();
            assert_eq!(
                oo["start_time_utc"].as_str(),
                Some(ref_time_to_utc(ref_ts).as_str()),
                "start_time_utc {name}"
            );
            assert!(oo["start_time_unix_ms"].as_i64().unwrap() > 0);
            // filtered param_diff（按日志对象对齐，与参考 dataSorted 后挂在对象上的值比较）
            let rd = &rr["param_diff"];
            let od = &oo["param_diff"];
            assert!(
                json_approx_eq(od, rd, 1e-12),
                "filtered param_diff mismatch for {name}:\n ours={od}\n ref={rd}"
            );
            let count = if rd.is_null() {
                None
            } else {
                Some(
                    ["added", "missing", "changed"]
                        .iter()
                        .map(|k| rd[*k].as_object().unwrap().len())
                        .sum::<usize>(),
                )
            };
            match count {
                None => assert!(
                    oo["params_changed"].is_null(),
                    "params_changed should be null for {name}"
                ),
                Some(c) => assert_eq!(
                    oo["params_changed"].as_u64().unwrap() as usize,
                    c,
                    "params_changed count {name}"
                ),
            }
            checked += 1;
        }
    }
    checked
}

#[test]
fn golden_scan_filtered() {
    let view = ScanView::new();
    let logs_dir = view.logs_dir();
    let golden = load_golden();
    // fixture 输入文件 hash 与大小校验（golden.input.files）。
    for f in golden["input"]["files"].as_array().unwrap() {
        let p = logs_dir.join(f["rel_path"].as_str().unwrap());
        assert_eq!(
            fs::metadata(&p).unwrap().len(),
            f["bytes"].as_u64().unwrap(),
            "fixture size {}",
            f["rel_path"]
        );
    }
    let out = run_scan(&logs_dir, &json!({}));
    assert_eq!(out["schema"], json!(1));
    assert_eq!(out["tool"], json!("log_finder"));
    assert_eq!(out["directory"], json!("logs"));
    assert_eq!(out["recursive"], json!(true));
    assert_eq!(out["ignore_expected_changes"], json!(true));
    assert_eq!(
        out["summary"],
        json!({"logs_found": 3, "logs_parsed": 3, "groups": 2, "other_files": 1})
    );
    assert!(
        out["warnings"].as_array().unwrap().is_empty(),
        "warnings: {}",
        out["warnings"]
    );

    // 非 .bin：只列出、不解析（notes.txt）。
    let other = out["other_files"].as_array().unwrap();
    assert_eq!(other.len(), 1);
    assert_eq!(other[0]["name"], json!("notes.txt"));
    assert_eq!(other[0]["rel_path"], json!("notes.txt"));
    // notes.txt 是文本文件：不同平台按 .gitattributes 检出为 LF 或 CRLF，不能写死字节数。
    let notes_len = fs::metadata(logs_dir.join("notes.txt")).unwrap().len();
    assert_eq!(other[0]["size"], json!(notes_len));
    assert!(other[0]["mtime"].as_i64().unwrap() > 0);

    // 分组按 hardware_id 字典序（RGCS 确定性排序；参考为插入顺序，见模块头差异说明）。
    let groups = out["groups"].as_array().unwrap();
    let hw: Vec<&str> = groups
        .iter()
        .map(|g| g["hardware_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        hw,
        vec![
            "Pixhawk6C 00360024 33335102 31313837",
            "Pixhawk6X 004A0037 30335101 33383936"
        ]
    );

    let checked = compare_filtered(&out, &golden);
    assert_eq!(checked, 3, "compared 3 reference log rows");

    // ---- Pixhawk6X 组：2 条日志、17 项 filtered 变化、跨日志 param_changes 与 total_param_diff ----
    let gx = &groups[1];
    assert_eq!(gx["board_id"], json!(53));
    assert_eq!(gx["board_name"], json!("PX4_FMU_V6X"));
    assert_eq!(gx["firmware"], json!("ArduCopter V4.6.2 (1ebd4d99)"));
    assert_eq!(
        gx["flight_controller"],
        json!("Pixhawk6X 004A0037 30335101 33383936")
    );
    let logs = gx["logs"].as_array().unwrap();
    assert_eq!(
        logs.iter()
            .map(|l| l["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["apm-copter.bin", "apm-copter-2.bin"]
    );
    assert!(logs[0]["param_diff"].is_null());
    assert_eq!(logs[0]["params_changed"], Value::Null);
    assert_eq!(logs[1]["params_changed"], json!(17));
    let diff = &logs[1]["param_diff"];
    assert!(
        diff["added"].as_object().unwrap().is_empty()
            && diff["missing"].as_object().unwrap().is_empty()
    );
    let changed = diff["changed"].as_object().unwrap();
    assert_eq!(changed.len(), 17);
    // 具体参考值（来自真实 HardwareReport/LogFinder 的 diff）：AHRS_TRIM_X、FFT 频率等。
    assert!(approx(
        changed["AHRS_TRIM_X"]["from"].as_f64().unwrap(),
        0.0273903738707304,
        1e-12
    ));
    assert_eq!(changed["AHRS_TRIM_X"]["to"].as_f64().unwrap(), 0.0);
    assert!(approx(
        changed["AHRS_TRIM_Y"]["from"].as_f64().unwrap(),
        -0.03915880620479584,
        1e-12
    ));
    assert!(approx(
        changed["FFT_FREQ_HOVER"]["from"].as_f64().unwrap(),
        113.98633575439453,
        1e-12
    ));
    assert!(approx(
        changed["FFT_FREQ_HOVER"]["to"].as_f64().unwrap(),
        122.44226837158203,
        1e-12
    ));

    // 跨日志 param_changes：17 个 changed 参数，每个含 from/to、两条日志的 values 与一条 event。
    let pcs = gx["param_changes"].as_array().unwrap();
    assert_eq!(pcs.len(), 17, "group param_changes count");
    let pc_names: std::collections::BTreeSet<&str> =
        pcs.iter().map(|c| c["name"].as_str().unwrap()).collect();
    let diff_names: std::collections::BTreeSet<&str> = changed.keys().map(|s| s.as_str()).collect();
    assert_eq!(
        pc_names, diff_names,
        "param_changes names == filtered changed names"
    );
    for c in pcs {
        let name = c["name"].as_str().unwrap();
        assert_eq!(c["kind"], json!("changed"), "{name} kind");
        assert!(
            json_approx_eq(&c["from"], &changed[name]["from"], 1e-12),
            "{name} from"
        );
        assert!(
            json_approx_eq(&c["to"], &changed[name]["to"], 1e-12),
            "{name} to"
        );
        let vals = c["values"].as_array().unwrap();
        assert_eq!(vals.len(), 2, "{name} values should cover both logs");
        assert_eq!(vals[0]["log"], json!("apm-copter.bin"));
        assert_eq!(vals[1]["log"], json!("apm-copter-2.bin"));
        assert!(json_approx_eq(
            &vals[0]["value"],
            &changed[name]["from"],
            1e-12
        ));
        assert!(json_approx_eq(
            &vals[1]["value"],
            &changed[name]["to"],
            1e-12
        ));
        let ev = c["events"].as_array().unwrap();
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["kind"], json!("changed"));
        assert_eq!(ev[0]["previous_log"], json!("apm-copter.bin"));
        assert_eq!(ev[0]["log"], json!("apm-copter-2.bin"));
        assert!(json_approx_eq(
            &ev[0]["from"],
            &changed[name]["from"],
            1e-12
        ));
        assert!(json_approx_eq(&ev[0]["to"], &changed[name]["to"], 1e-12));
    }
    // total_param_diff = 最后一条 vs 第一条（上游 total_param_diff_calc），此处与相邻 diff 相同。
    let total = &gx["total_param_diff"];
    assert_eq!(total["from_log"], json!("apm-copter.bin"));
    assert_eq!(total["to_log"], json!("apm-copter-2.bin"));
    for k in ["added", "missing", "changed"] {
        assert!(
            json_approx_eq(&total[k], &diff[k], 1e-12),
            "total_param_diff.{k}"
        );
    }

    // ---- Pixhawk6C 组：单条日志 ----
    let gc = &groups[0];
    assert_eq!(gc["board_id"], json!(56));
    assert!(
        gc["board_name"].is_null(),
        "board 56 is not in the upstream board_types.txt"
    );
    assert_eq!(gc["firmware"], json!("ArduPlane V4.7.0-dev (f0ea3094)"));
    assert_eq!(gc["log_count"], json!(1));
    assert!(gc["total_param_diff"].is_null());
    assert!(gc["param_changes"].as_array().unwrap().is_empty());
    assert_eq!(gc["logs"][0]["name"], json!("sample.bin"));
    assert!(gc["logs"][0]["param_diff"].is_null());
}

#[test]
fn golden_scan_raw_ignore_rules() {
    let view = ScanView::new();
    let logs_dir = view.logs_dir();
    let golden = load_golden();
    let out = run_scan(
        &logs_dir,
        &json!({"ignore_expected_changes": false, "include_params": false}),
    );
    assert_eq!(out["ignore_expected_changes"], json!(false));
    // include_params=false：不返回完整 params，但 diff/计数仍在。
    for g in out["groups"].as_array().unwrap() {
        for l in g["logs"].as_array().unwrap() {
            assert!(
                l.get("params").is_none(),
                "params should be omitted when include_params=false"
            );
            assert!(l["param_count"].as_u64().unwrap() > 1000);
        }
    }
    let tables = golden["reference"]["tables"].as_array().unwrap();
    let raw_all = golden["reference"]["raw_param_diffs_sorted"]
        .as_array()
        .unwrap();
    for (ti, t) in tables.iter().enumerate() {
        let rows = t["rows"].as_array().unwrap();
        let hw = rows[0]["info"]["fc_string"].as_str().unwrap();
        let grp = out["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["hardware_id"] == json!(hw))
            .unwrap();
        let mut refs: Vec<&Value> = rows.iter().collect();
        refs.sort_by(|a, b| {
            a["info"]["time_stamp"]
                .as_str()
                .cmp(&b["info"]["time_stamp"].as_str())
        });
        let ours = grp["logs"].as_array().unwrap();
        let raw = raw_all[ti].as_array().unwrap();
        assert_eq!(ours.len(), refs.len());
        for i in 0..refs.len() {
            let name = refs[i]["info"]["name"].as_str().unwrap();
            // raw 参考是关闭忽略后按显示排序调用上游 get_param_diff 的结果（首条为 null）。
            assert!(
                json_approx_eq(&ours[i]["param_diff"], &raw[i], 1e-12),
                "raw param_diff mismatch for {name}:\n ours={}\n ref={}",
                ours[i]["param_diff"],
                raw[i]
            );
            assert_eq!(
                ours[i]["param_diff"].is_null(),
                i == 0,
                "first row diff should be null {name}"
            );
        }
    }
    // 明确核对忽略规则实际生效：raw 42 项 changed → filtered 17 项；差集正是 7 类忽略项。
    let gx = out["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["hardware_id"] == json!("Pixhawk6X 004A0037 30335101 33383936"))
        .unwrap();
    let raw_changed = gx["logs"][1]["param_diff"]["changed"].as_object().unwrap();
    assert_eq!(raw_changed.len(), 42, "raw changed count from reference");
    let filtered = run_scan(&logs_dir, &json!({}));
    let gx_f = filtered["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["hardware_id"] == json!("Pixhawk6X 004A0037 30335101 33383936"))
        .unwrap();
    let filt_changed = gx_f["logs"][1]["param_diff"]["changed"]
        .as_object()
        .unwrap();
    assert_eq!(filt_changed.len(), 17);
    let ignored: std::collections::BTreeSet<&str> = raw_changed
        .keys()
        .filter(|k| !filt_changed.contains_key(*k))
        .map(|s| s.as_str())
        .collect();
    let expected: std::collections::BTreeSet<&str> = [
        "COMPASS_DEC",
        "INS_GYROFFS_X",
        "INS_GYROFFS_Y",
        "INS_GYROFFS_Z",
        "INS_GYR2OFFS_X",
        "INS_GYR2OFFS_Y",
        "INS_GYR2OFFS_Z",
        "INS_GYR3OFFS_X",
        "INS_GYR3OFFS_Y",
        "INS_GYR3OFFS_Z",
        "INS_GYR1_CALTEMP",
        "INS_GYR2_CALTEMP",
        "INS_GYR3_CALTEMP",
        "SR2_RAW_SENS",
        "SR2_EXT_STAT",
        "SR2_RC_CHAN",
        "SR2_POSITION",
        "SR2_EXTRA1",
        "SR2_EXTRA2",
        "SR2_EXTRA3",
        "BARO1_GND_PRESS",
        "BARO2_GND_PRESS",
        "STAT_BOOTCNT",
        "STAT_FLTTIME",
        "STAT_RUNTIME",
    ]
    .into_iter()
    .collect();
    assert_eq!(
        ignored, expected,
        "ignored changes = 7 upstream ignore categories"
    );
    // filtered 中不应出现被忽略项，且公共项的值与 raw 一致。
    for name in [
        "INS_GYROFFS_X",
        "BARO1_GND_PRESS",
        "STAT_FLTTIME",
        "COMPASS_DEC",
        "SR2_RAW_SENS",
        "INS_GYR1_CALTEMP",
    ] {
        assert!(
            !filt_changed.contains_key(name),
            "{name} should be ignored by default"
        );
    }
    for (name, v) in filt_changed {
        assert!(
            json_approx_eq(v, &raw_changed[name], 1e-12),
            "filtered/raw mismatch for {name}"
        );
    }
}

#[test]
fn recursive_option_and_other_files() {
    // scan 临时视图（含 logs/ 子目录与 golden_scan.json）：recursive 默认 true 能找到 3 个日志。
    let view = ScanView::new();
    let root = view.root().to_path_buf();
    let out = run_scan(&root, &json!({}));
    assert_eq!(out["summary"]["logs_found"], json!(3));
    assert_eq!(out["summary"]["logs_parsed"], json!(3));
    let gx = out["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["hardware_id"] == json!("Pixhawk6X 004A0037 30335101 33383936"))
        .unwrap();
    for l in gx["logs"].as_array().unwrap() {
        assert!(
            l["rel_path"].as_str().unwrap().starts_with("logs/"),
            "nested rel_path: {}",
            l["rel_path"]
        );
    }
    // recursive=false：不进入 logs/，只有 golden_scan.json 一个非 .bin；无 .bin 时给 warning、groups 为空。
    let out = run_scan(&root, &json!({"recursive": false}));
    assert_eq!(
        out["summary"],
        json!({"logs_found": 0, "logs_parsed": 0, "groups": 0, "other_files": 1})
    );
    assert!(out["groups"].as_array().unwrap().is_empty());
    assert!(
        out["other_files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["name"] == json!("golden_scan.json"))
    );
    assert!(
        out["warnings"].as_array().unwrap().iter().any(|w| w
            .as_str()
            .unwrap()
            .contains(&i18n::tr!("be.lt_review.log_finder.no_bin_logs"))),
        "warnings: {}",
        out["warnings"]
    );
}

#[test]
fn max_log_bytes_skips_large_files() {
    // 4.1 MB 上限：apm-copter-2.bin（5.6 MB）跳过；其余两条解析。
    let view = ScanView::new();
    let logs_dir = view.logs_dir();
    let out = run_scan(&logs_dir, &json!({"max_log_bytes": 4_100_000}));
    assert_eq!(
        out["summary"],
        json!({"logs_found": 3, "logs_parsed": 2, "groups": 2, "other_files": 1})
    );
    let warnings: Vec<&str> = out["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].contains("apm-copter-2.bin") && warnings[0].contains("max_log_bytes"),
        "warning: {warnings:?}"
    );
    let gx = out["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["hardware_id"] == json!("Pixhawk6X 004A0037 30335101 33383936"))
        .unwrap();
    assert_eq!(gx["log_count"], json!(1));
    assert_eq!(gx["logs"][0]["name"], json!("apm-copter.bin"));
    assert!(gx["total_param_diff"].is_null());
    assert!(gx["param_changes"].as_array().unwrap().is_empty());
    // 0 表示不限 → 3 条全解析。
    let out = run_scan(&logs_dir, &json!({"max_log_bytes": 0}));
    assert_eq!(out["summary"]["logs_parsed"], json!(3));
    assert!(out["warnings"].as_array().unwrap().is_empty());
}

#[test]
fn errors_and_cancellation() {
    let view = ScanView::new();
    let logs_dir = view.logs_dir();
    let cancel = AtomicBool::new(false);
    let mut prog = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut prog);
    // 缺目录 / 不是目录 → Internal；目录不存在。
    let e = logtools::log_finder::scan(
        Path::new("Z:/definitely/not/a/rgcs/log/dir"),
        &json!({}),
        &mut ctl,
    )
    .unwrap_err();
    assert!(
        matches!(e, logtools::ToolError::Internal(_)),
        "missing dir: {e:?}"
    );
    let file = logs_dir.join("notes.txt");
    let e = logtools::log_finder::scan(&file, &json!({}), &mut ctl).unwrap_err();
    assert!(
        matches!(e, logtools::ToolError::Internal(_)),
        "not a dir: {e:?}"
    );
    // 非法参数 → BadParams。
    for p in [
        json!([]),
        json!({"recursive": "yes"}),
        json!({"ignore_expected_changes": 1}),
        json!({"include_params": "no"}),
        json!({"max_log_bytes": -5}),
        json!({"max_log_bytes": 1.5}),
    ] {
        let e = logtools::log_finder::scan(&logs_dir, &p, &mut ctl).unwrap_err();
        assert!(
            matches!(e, logtools::ToolError::BadParams(_)),
            "params {p} should be BadParams, got {e:?}"
        );
    }
    // 取消：开始前已置位 → Cancelled。
    let cancel = AtomicBool::new(true);
    let mut prog = |_: &str, _: f32| {};
    let mut ctl = Ctl::new(&cancel, &mut prog);
    let e = logtools::log_finder::scan(&logs_dir, &json!({}), &mut ctl).unwrap_err();
    assert!(
        matches!(e, logtools::ToolError::Cancelled),
        "cancelled: {e:?}"
    );
}

#[test]
fn scan_is_deterministic_and_param_values_present() {
    let view = ScanView::new();
    let logs_dir = view.logs_dir();
    let a = run_scan(&logs_dir, &json!({}));
    let b = run_scan(&logs_dir, &json!({}));
    assert_eq!(a, b, "two identical scans should produce identical JSON");
    // include_params 默认 true：每个日志带完整 params，数量与 param_count 一致；抽样值来自参考。
    let gx = a["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["hardware_id"] == json!("Pixhawk6X 004A0037 30335101 33383936"))
        .unwrap();
    let l = &gx["logs"][0];
    let params = l["params"].as_object().unwrap();
    assert_eq!(params.len() as u64, l["param_count"].as_u64().unwrap());
    assert!(approx(
        params["FFT_FREQ_HOVER"].as_f64().unwrap(),
        113.98633575439453,
        1e-12
    ));
    assert!(approx(
        params["INS_ACCOFFS_X"].as_f64().unwrap(),
        0.12067390233278275,
        1e-12
    ));
}
