//! log_finder — 扫描 RGCS 日志目录、按飞控唯一硬件 ID 分组并追踪日志间参数变化
//! （对标 ArduPilot WebTools LogFinder）。
//!
//! ## 来源、许可与修改说明
//!
//! 算法移植/改写自 ArduPilot WebTools（GPL-3.0-only）上游 commit 6a1e594 的
//! LogFinder/LogFinder.js（以及 Libraries/LogHelpers.js 的 get_version_and_board、
//! Libraries/Param_Helpers.js 的 param_to_string/get_param_download_text）：
//! - 递归扫描目录下所有 .bin（大小写不敏感）；非 .bin 不解析；
//! - 分组键 = 飞控横幅里的 flight_controller（MSG 中 "Pixhawk6X 004A0037 30335101 33383936" 这类
//!   字符串，含板名 + 唯一硬件 ID），与上游 setup_table 的 key = info.fc_string 一致；缺失时归入 "Unknown"；
//! - 组内日志按 GPS 起始时间升序（上游 Tabulator initialSort: info.time_stamp asc；缺失时间排最后，再按路径）；
//! - 相邻日志的参数差异：added（仅新日志有）/ missing（仅旧日志有）/ changed（两边都有但值不同），
//!   默认应用上游 param_diff_ignore 的 7 类忽略规则（STAT_* 与 SYS_NUM_RESETS、陀螺零偏、陀螺校准温度、
//!   气压计地面气压、COMPASS_DEC、空速偏移、SR/MAV 流速率）；可关；
//!   组底 total_param_diff = 最后一条 vs 第一条（上游 total_param_diff_calc）；
//! - 飞行时间 = PARM 记录中 STAT_FLTTIME 首末值之差；距离 = POS 轨迹逐点三维累加（上游公式）；
//!   告警：WDOG 消息、FILE 里 crash_dump.bin、ARMING_SKIPCHK>0 或 ARMING_CHECK==0。
//!
//! 修改说明：
//! 1. 数据源为 logparse::LogFile（server 传入白名单目录，只读）；输出 JSON，无 DOM/Leaflet/地图/Open In。
//! 2. 不调用上游 File System Access / 目录选择器；由 scan(dir, params, ctl) 直接扫描。
//! 3. 上游分组顺序是目录遍历插入顺序；本实现把 groups 按 hardware_id 字典序排序，组内顺序不变（确定性）。
//!    param_changes 是本实现新增的跨日志参数追踪视图（上游只在每行存相邻 diff）。
//! 4. 上游只支持有 showDirectoryPicker 的 Chromium；本实现走 server 端目录白名单，无浏览器限制。
//! 5. 未实现：Leaflet 地图缩略图（POS 轨迹）、Open In 转发、Tabulator 展示、每行 Parameters 按钮
//!    （数据已给出：每个日志的 params；可用 hardware_report::param_text 格式化）、warning 图标文案。
//! 6. 上游 LogFinder.js 的 get_param_diff 在比较前应用 UI 复选框（默认全选）；本实现默认同样忽略，
//!    可用 ignore_expected_changes=false 得到 raw diff。
//!
//! ## 输入参数（params，均可省略）
//!
//! - recursive: bool，默认 true；false 只扫描目录第一层。
//! - ignore_expected_changes: bool，默认 true。
//! - include_params: bool，默认 true；false 时每个日志不带完整 params（仍给 param_count 与 diff）。
//! - max_log_bytes: 整数，默认 268435456（256 MiB）；0 表示不限；超过的 .bin 跳过并记 warning。
//!
//! ## 结果 JSON（schema = 1, tool = "log_finder"）
//!
//! - directory: 目录名（不含完整路径）；recursive / ignore_expected_changes 回显。
//! - groups: [{hardware_id, board_id, board_name, firmware, flight_controller, log_count,
//!     logs:[{name, rel_path, size, mtime(Unix 秒), start_time_utc(ISO UTC 或 null),
//!       start_time_unix_ms, firmware, git_hash, board_id, board_name, fc_string, os_string,
//!       build_type, param_count, params:{NAME:number}?, flight_time_s, distance_traveled_m,
//!       watchdog, crash_dump, arming_checks_disabled, available_log_messages:[...],
//!       param_diff:null|{added,missing,changed{from,to}}, params_changed:null|number}],
//!     param_changes:[{name, kind:"changed"|"added"|"missing"|"mixed", from, to,
//!       values:[{log:rel_path, name, value}], events:[{log, previous_log, kind, from, to}]}],
//!     total_param_diff:null|{from_log, to_log, added, missing, changed}}]
//! - other_files: [{name, rel_path, size, mtime}]（非 .bin，仅列出不解析）。
//! - summary: {logs_found, logs_parsed, groups, other_files}。
//! - warnings: [string]（解析失败、跳过超大/非 DataFlash、目录为空等）。
//!
//! 该函数不经过 logtools::run，由 server 侧用 LogState 的白名单目录调用；也可以脱离 server 直接单测。

#![allow(clippy::doc_overindented_list_items)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::{Map, Value, json};

use crate::hardware_report::{
    board_name_for, extract_start_time_ms, finite_or_null, get_version_and_board, has_crash_dump,
    has_watchdog, load_param_state, natural_cmp, unix_ms_to_iso,
};
use crate::{Ctl, ToolError};

const SCHEMA: u64 = 1;
const DEFAULT_MAX_LOG_BYTES: u64 = 256 * 1024 * 1024;

fn bad(msg: impl Into<String>) -> ToolError {
    ToolError::BadParams(msg.into())
}

fn internal(msg: impl Into<String>) -> ToolError {
    ToolError::Internal(msg.into())
}

struct Options {
    recursive: bool,
    ignore_expected_changes: bool,
    include_params: bool,
    max_log_bytes: u64,
}

fn parse_options(params: &Value) -> Result<Options, ToolError> {
    if !params.is_object() && !params.is_null() {
        return Err(bad(i18n::tr!("be.lt_review.err.params_must_be_object")));
    }
    let empty = Map::new();
    let p = params.as_object().unwrap_or(&empty);
    let get_bool = |key: &str, default: bool| -> Result<bool, ToolError> {
        match p.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(bad(i18n::tr!(
                "be.lt_review.err.must_be_bool",
                "key" => key
            ))),
        }
    };
    let recursive = get_bool("recursive", true)?;
    let ignore_expected_changes = get_bool("ignore_expected_changes", true)?;
    let include_params = get_bool("include_params", true)?;
    let max_log_bytes = match p.get("max_log_bytes") {
        None | Some(Value::Null) => DEFAULT_MAX_LOG_BYTES,
        Some(v) => match v.as_u64() {
            Some(n) => n,
            None => {
                return Err(bad(i18n::tr!(
                    "be.lt_review.log_finder.max_log_bytes_non_negative"
                )));
            }
        },
    };
    Ok(Options {
        recursive,
        ignore_expected_changes,
        include_params,
        max_log_bytes,
    })
}

// ---------------------------------------------------------------------------
// 参数差异与忽略规则（LogFinder.js get_param_diff / param_diff_ignore）
// ---------------------------------------------------------------------------

fn has_byte_at(b: &[u8], i: usize, c: u8) -> bool {
    i < b.len() && b[i] == c
}

fn starts_at(b: &[u8], i: usize, pat: &[u8]) -> bool {
    i + pat.len() <= b.len() && &b[i..i + pat.len()] == pat
}

fn opt_num(b: &[u8], i: usize, opts: &[u8]) -> usize {
    if i < b.len() && opts.contains(&b[i]) {
        i + 1
    } else {
        i
    }
}

fn pat_ins_gyro_offs(n: &str) -> bool {
    let b = n.as_bytes();
    for i in 0..b.len() {
        if !starts_at(b, i, b"INS") {
            continue;
        }
        let mut j = i + 3;
        j = opt_num(b, j, b"45");
        if !starts_at(b, j, b"_GYR") {
            continue;
        }
        j += 4;
        j = opt_num(b, j, b"23");
        if !starts_at(b, j, b"OFFS_") {
            continue;
        }
        j += 5;
        if j < b.len() && matches!(b[j], b'X'..=b'Z') {
            return true;
        }
    }
    false
}

fn pat_ins_gyro_caltemp(n: &str) -> bool {
    let b = n.as_bytes();
    for i in 0..b.len() {
        if !starts_at(b, i, b"INS") {
            continue;
        }
        let mut j = i + 3;
        j = opt_num(b, j, b"45");
        if !starts_at(b, j, b"_GYR") {
            continue;
        }
        j += 4;
        j = opt_num(b, j, b"123");
        if starts_at(b, j, b"_CALTEMP") {
            return true;
        }
    }
    false
}

fn pat_prefix_optional_digit(n: &str, prefix: &[u8], digits: &[u8], suffix: &[u8]) -> bool {
    let b = n.as_bytes();
    for i in 0..b.len() {
        if !starts_at(b, i, prefix) {
            continue;
        }
        let mut j = i + prefix.len();
        j = opt_num(b, j, digits);
        if starts_at(b, j, suffix) {
            return true;
        }
    }
    false
}

fn pat_stream_rate(n: &str) -> bool {
    const SUFFIXES: [&[u8]; 10] = [
        b"_RAW_SENS",
        b"_EXT_STAT",
        b"_RC_CHAN",
        b"_RAW_CTRL",
        b"_POSITION",
        b"_EXTRA1",
        b"_EXTRA2",
        b"_EXTRA3",
        b"_PARAMS",
        b"_ADSB",
    ];
    let b = n.as_bytes();
    for i in 0..b.len() {
        let mut j = if starts_at(b, i, b"SR") {
            i + 2
        } else if starts_at(b, i, b"MAV") {
            i + 3
        } else {
            continue;
        };
        let d0 = j;
        while j < b.len() && b[j].is_ascii_digit() && j - d0 < 2 {
            j += 1;
        }
        if j == d0 || !has_byte_at(b, j, b'_') {
            continue;
        }
        if SUFFIXES.iter().any(|s| starts_at(b, j, s)) {
            return true;
        }
    }
    false
}

/// 上游 LogFinder param_diff_ignore 默认勾选的 7 类（按原始 JS 正则的“子串匹配”语义手工实现）。
fn is_ignored_change(name: &str) -> bool {
    name.starts_with("STAT_")
        || name == "SYS_NUM_RESETS"
        || pat_ins_gyro_offs(name)
        || pat_ins_gyro_caltemp(name)
        || pat_prefix_optional_digit(name, b"BARO", b"123", b"_GND_PRESS")
        || name == "COMPASS_DEC"
        || pat_prefix_optional_digit(name, b"ARSPD", b"123", b"_OFFSET")
        || pat_stream_rate(name)
}

fn get_param_diff(
    curr: &BTreeMap<String, f64>,
    prev: &BTreeMap<String, f64>,
    ignore: bool,
) -> Value {
    let names: BTreeSet<&String> = prev.keys().chain(curr.keys()).collect();
    let mut added = Map::new();
    let mut missing = Map::new();
    let mut changed = Map::new();
    for name in names {
        match (prev.get(name), curr.get(name)) {
            (None, Some(v)) => {
                added.insert(name.clone(), finite_or_null(*v));
            }
            (Some(v), None) => {
                missing.insert(name.clone(), finite_or_null(*v));
            }
            (Some(p), Some(c)) if p != c => {
                if ignore && is_ignored_change(name) {
                    continue;
                }
                changed.insert(
                    name.clone(),
                    json!({"from": finite_or_null(*p), "to": finite_or_null(*c)}),
                );
            }
            _ => {}
        }
    }
    json!({"added": Value::Object(added), "missing": Value::Object(missing), "changed": Value::Object(changed)})
}

// ---------------------------------------------------------------------------
// 日志摘要
// ---------------------------------------------------------------------------

struct LogSummary {
    name: String,
    rel_path: String,
    size: u64,
    mtime: Option<i64>,
    start_ms: Option<i64>,
    firmware: Option<String>,
    git_hash: Option<String>,
    board_id: Option<u32>,
    board_name: Option<&'static str>,
    fc_string: Option<String>,
    os_string: Option<String>,
    build_type: Option<u32>,
    params: BTreeMap<String, f64>,
    flight_time: Option<f64>,
    distance: Option<f64>,
    watchdog: bool,
    crash_dump: bool,
    arming_checks_disabled: bool,
    available_messages: Vec<String>,
}

fn distance_traveled(log: &logparse::LogFile) -> Option<f64> {
    log.format_by_name("POS")?;
    let lat = log.series("POS", "Lat");
    let lng = log.series("POS", "Lng");
    let alt = log.series("POS", "Alt");
    let n = lat.len().min(lng.len()).min(alt.len());
    let mut d = 0.0f64;
    // 上游常量：LATLON_TO_M = 0.011131884502145034（每 1e-7 度）；logparse 的 'L' 字段已换算成度。
    const LATLON_TO_M_PER_DEG: f64 = 111_318.845_021_450_34;
    for i in 1..n {
        let x = (lat[i - 1].1 - lat[i].1) * LATLON_TO_M_PER_DEG;
        let mut dlon = lng[i - 1].1 - lng[i].1;
        if dlon > 180.0 {
            dlon -= 360.0;
        } else if dlon < -180.0 {
            dlon += 360.0;
        }
        let mid = (lat[i - 1].1 + lat[i].1) * 0.5;
        let scale = mid.to_radians().cos().max(0.01);
        let y = dlon * LATLON_TO_M_PER_DEG * scale;
        let z = alt[i - 1].1 - alt[i].1;
        d += (x * x + y * y + z * z).sqrt();
    }
    Some(d)
}

fn flight_time_of(log: &logparse::LogFile) -> Option<f64> {
    let mut first: Option<f64> = None;
    let mut last: Option<f64> = None;
    for p in &log.param_history {
        if p.name == "STAT_FLTTIME" {
            first.get_or_insert(p.value);
            last = Some(p.value);
        }
    }
    match (first, last) {
        (Some(a), Some(b)) => Some(b - a),
        _ => None,
    }
}

fn arming_disabled(params: &BTreeMap<String, f64>) -> bool {
    params
        .get("ARMING_SKIPCHK")
        .map(|v| *v > 0.0)
        .unwrap_or(false)
        || params.get("ARMING_CHECK") == Some(&0.0)
}

fn summarize(
    dir_file: &FileEntry,
    log: &logparse::LogFile,
    ctl: &mut Ctl<'_>,
) -> Result<LogSummary, ToolError> {
    let ver = get_version_and_board(log);
    ctl.checkpoint()?;
    let st = load_param_state(log, ctl)?;
    ctl.checkpoint()?;
    let start_ms = extract_start_time_ms(log);
    let board_id = ver.board_id;
    let board_name = board_id.and_then(board_name_for);
    let fc_string = ver.flight_controller.clone();
    let params = st.params;
    let available_messages = {
        let mut v: Vec<String> = log.message_counts().into_iter().map(|(n, _)| n).collect();
        v.sort();
        v
    };
    Ok(LogSummary {
        name: dir_file.name.clone(),
        rel_path: dir_file.rel_path.clone(),
        size: dir_file.size,
        mtime: dir_file.mtime,
        start_ms,
        firmware: ver.fw_string.clone(),
        git_hash: ver.fw_hash.clone(),
        board_id,
        board_name,
        fc_string,
        os_string: ver.os_string.clone(),
        build_type: ver.build_type,
        arming_checks_disabled: arming_disabled(&params),
        flight_time: flight_time_of(log),
        distance: distance_traveled(log),
        watchdog: has_watchdog(log),
        crash_dump: has_crash_dump(log),
        params,
        available_messages,
    })
}

fn log_json(
    l: &LogSummary,
    diff: Option<&Value>,
    params_changed: Option<usize>,
    include_params: bool,
) -> Value {
    let mut o = Map::new();
    o.insert("name".into(), json!(l.name));
    o.insert("rel_path".into(), json!(l.rel_path));
    o.insert("size".into(), json!(l.size));
    o.insert(
        "mtime".into(),
        l.mtime.map(|x| json!(x)).unwrap_or(Value::Null),
    );
    o.insert(
        "start_time_utc".into(),
        l.start_ms
            .map(|m| json!(unix_ms_to_iso(m)))
            .unwrap_or(Value::Null),
    );
    o.insert(
        "start_time_unix_ms".into(),
        l.start_ms.map(|m| json!(m)).unwrap_or(Value::Null),
    );
    o.insert(
        "firmware".into(),
        l.firmware.clone().map(Value::String).unwrap_or(Value::Null),
    );
    o.insert(
        "git_hash".into(),
        l.git_hash.clone().map(Value::String).unwrap_or(Value::Null),
    );
    o.insert(
        "board_id".into(),
        l.board_id.map(|x| json!(x)).unwrap_or(Value::Null),
    );
    o.insert(
        "board_name".into(),
        l.board_name.map(|x| json!(x)).unwrap_or(Value::Null),
    );
    o.insert(
        "fc_string".into(),
        l.fc_string
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    o.insert(
        "os_string".into(),
        l.os_string
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    o.insert(
        "build_type".into(),
        l.build_type.map(|x| json!(x)).unwrap_or(Value::Null),
    );
    o.insert("param_count".into(), json!(l.params.len()));
    if include_params {
        let mut p = Map::new();
        for (k, v) in &l.params {
            p.insert(k.clone(), finite_or_null(*v));
        }
        o.insert("params".into(), Value::Object(p));
    }
    o.insert(
        "flight_time_s".into(),
        l.flight_time.map(finite_or_null).unwrap_or(Value::Null),
    );
    o.insert(
        "distance_traveled_m".into(),
        l.distance.map(finite_or_null).unwrap_or(Value::Null),
    );
    o.insert("watchdog".into(), json!(l.watchdog));
    o.insert("crash_dump".into(), json!(l.crash_dump));
    o.insert(
        "arming_checks_disabled".into(),
        json!(l.arming_checks_disabled),
    );
    o.insert("available_log_messages".into(), json!(l.available_messages));
    o.insert("param_diff".into(), diff.cloned().unwrap_or(Value::Null));
    o.insert(
        "params_changed".into(),
        params_changed.map(|x| json!(x)).unwrap_or(Value::Null),
    );
    Value::Object(o)
}

fn build_param_changes(logs: &[LogSummary], diffs: &[Option<Value>]) -> Vec<Value> {
    // 按参数名聚合跨日志变化事件。
    struct Acc {
        events: Vec<Value>,
        from: Option<f64>,
        to: Option<f64>,
        kinds: BTreeSet<String>,
    }
    let mut acc: BTreeMap<String, Acc> = BTreeMap::new();
    for i in 1..logs.len() {
        let Some(diff) = diffs[i].as_ref() else {
            continue;
        };
        let prev = &logs[i - 1];
        let curr = &logs[i];
        let mut add_event = |name: &str, kind: &str, from: Option<f64>, to: Option<f64>| {
            let e = acc.entry(name.to_string()).or_insert_with(|| Acc {
                events: Vec::new(),
                from: None,
                to: None,
                kinds: BTreeSet::new(),
            });
            if e.events.is_empty() {
                e.from = from;
            }
            e.to = to;
            e.kinds.insert(kind.to_string());
            e.events.push(json!({
                "log": curr.rel_path, "previous_log": prev.rel_path, "kind": kind,
                "from": from.map(finite_or_null).unwrap_or(Value::Null),
                "to": to.map(finite_or_null).unwrap_or(Value::Null)
            }));
        };
        if let Some(m) = diff.get("added").and_then(Value::as_object) {
            for (name, v) in m {
                add_event(name, "added", None, v.as_f64());
            }
        }
        if let Some(m) = diff.get("missing").and_then(Value::as_object) {
            for (name, v) in m {
                add_event(name, "missing", v.as_f64(), None);
            }
        }
        if let Some(m) = diff.get("changed").and_then(Value::as_object) {
            for (name, v) in m {
                add_event(
                    name,
                    "changed",
                    v.get("from").and_then(Value::as_f64),
                    v.get("to").and_then(Value::as_f64),
                );
            }
        }
    }
    let mut names: Vec<&String> = acc.keys().collect();
    names.sort_by(|a, b| natural_cmp(a, b).then_with(|| a.cmp(b)));
    let all_logs: Vec<(&str, &str, &BTreeMap<String, f64>)> = logs
        .iter()
        .map(|l| (l.rel_path.as_str(), l.name.as_str(), &l.params))
        .collect();
    let mut out = Vec::new();
    for name in names {
        let a = &acc[name];
        let kind = if a.kinds.len() == 1 {
            a.kinds.iter().next().cloned().unwrap_or_default()
        } else {
            "mixed".to_string()
        };
        let values: Vec<Value> = all_logs
            .iter()
            .filter_map(|(rel, nm, params)| {
                params
                    .get(name)
                    .map(|v| json!({"log": rel, "name": nm, "value": finite_or_null(*v)}))
            })
            .collect();
        out.push(json!({
            "name": name,
            "kind": kind,
            "from": a.from.map(finite_or_null).unwrap_or(Value::Null),
            "to": a.to.map(finite_or_null).unwrap_or(Value::Null),
            "values": values,
            "events": a.events
        }));
    }
    out
}

// ---------------------------------------------------------------------------
// 目录扫描
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct FileEntry {
    name: String,
    rel_path: String,
    abs: PathBuf,
    size: u64,
    mtime: Option<i64>,
}

fn file_entry(path: &Path, name: String, rel_path: String) -> Option<FileEntry> {
    let md = std::fs::metadata(path).ok()?;
    if !md.is_file() {
        return None;
    }
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    Some(FileEntry {
        name,
        rel_path,
        abs: path.to_path_buf(),
        size: md.len(),
        mtime,
    })
}

fn collect_dir(
    dir: &Path,
    rel: &str,
    recursive: bool,
    out: &mut Vec<FileEntry>,
    warnings: &mut Vec<String>,
) {
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) => {
            warnings.push(i18n::tr!(
                "be.lt_review.log_finder.read_dir_failed",
                "path" => if rel.is_empty() {
                    ".".to_string()
                } else {
                    rel.to_string()
                },
                "error" => e
            ));
            return;
        }
    };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for ent in entries {
        let name = ent.file_name().to_string_lossy().into_owned();
        let rel_path = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let ft = match ent.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if ft.is_dir() {
            if recursive {
                collect_dir(&ent.path(), &rel_path, true, out, warnings);
            }
        } else if ft.is_file() {
            if let Some(fe) = file_entry(&ent.path(), name, rel_path) {
                out.push(fe);
            }
        }
    }
}

fn metadata_json(f: &FileEntry) -> Value {
    json!({"name": f.name, "rel_path": f.rel_path, "size": f.size, "mtime": f.mtime})
}

/// 扫描日志目录：按飞控唯一硬件 ID 分组、按时间排序、计算相邻日志参数差异与跨日志参数变化。
pub fn scan(dir: &Path, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    let opts = parse_options(params)?;
    ctl.checkpoint()?;
    let md = std::fs::metadata(dir).map_err(|e| {
        internal(i18n::tr!(
            "be.lt_review.log_finder.access_dir_failed",
            "path" => dir.display(),
            "error" => e
        ))
    })?;
    if !md.is_dir() {
        return Err(internal(i18n::tr!(
            "be.lt_review.log_finder.not_a_dir",
            "path" => dir.display()
        )));
    }
    ctl.report(&i18n::tr!("be.lt_review.log_finder.stage_scan_dir"), 0.0);
    let mut warnings: Vec<String> = Vec::new();
    let mut files: Vec<FileEntry> = Vec::new();
    collect_dir(dir, "", opts.recursive, &mut files, &mut warnings);
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    ctl.checkpoint()?;

    let mut bin_files: Vec<FileEntry> = Vec::new();
    let mut other_files: Vec<FileEntry> = Vec::new();
    for f in files {
        if f.name.to_ascii_lowercase().ends_with(".bin") {
            bin_files.push(f);
        } else {
            other_files.push(f);
        }
    }
    let total_bins = bin_files.len();
    if total_bins == 0 {
        warnings.push(i18n::tr!("be.lt_review.log_finder.no_bin_logs"));
    }

    let mut by_hw: HashMap<String, Vec<LogSummary>> = HashMap::new();
    let mut parsed_count = 0usize;
    for (idx, f) in bin_files.iter().enumerate() {
        ctl.checkpoint()?;
        ctl.report(
            &i18n::tr!(
                "be.lt_review.log_finder.stage_parse_log",
                "index" => idx + 1,
                "total" => total_bins
            ),
            if total_bins > 0 {
                5.0 + 75.0 * idx as f32 / total_bins as f32
            } else {
                80.0
            },
        );
        if opts.max_log_bytes > 0 && f.size > opts.max_log_bytes {
            warnings.push(i18n::tr!(
                "be.lt_review.log_finder.skip_too_large",
                "path" => f.rel_path,
                "size" => f.size,
                "limit" => opts.max_log_bytes
            ));
            continue;
        }
        let log = match logparse::parse_file(&f.abs) {
            Ok(l) => l,
            Err(e) => {
                warnings.push(i18n::tr!(
                    "be.lt_review.log_finder.parse_failed",
                    "path" => f.rel_path,
                    "error" => e
                ));
                continue;
            }
        };
        ctl.checkpoint()?;
        if log.kind != logparse::FileKind::DataFlash {
            warnings.push(i18n::tr!(
                "be.lt_review.log_finder.skip_not_dataflash",
                "path" => f.rel_path,
                "kind" => log.kind.as_str()
            ));
            continue;
        }
        let summary = summarize(f, &log, ctl)?;
        parsed_count += 1;
        let key = summary
            .fc_string
            .clone()
            .unwrap_or_else(|| "Unknown".to_string());
        by_hw.entry(key).or_default().push(summary);
    }
    ctl.checkpoint()?;

    ctl.report(
        &i18n::tr!("be.lt_review.log_finder.stage_param_changes"),
        85.0,
    );
    let mut hw_keys: Vec<String> = by_hw.keys().cloned().collect();
    hw_keys.sort();
    let mut groups_json: Vec<Value> = Vec::new();
    for key in hw_keys {
        ctl.checkpoint()?;
        let mut logs = by_hw.remove(&key).unwrap_or_default();
        logs.sort_by(|a, b| {
            let ta = a.start_ms.unwrap_or(i64::MAX);
            let tb = b.start_ms.unwrap_or(i64::MAX);
            ta.cmp(&tb).then_with(|| a.rel_path.cmp(&b.rel_path))
        });
        let mut diffs: Vec<Option<Value>> = Vec::with_capacity(logs.len());
        diffs.push(None);
        for i in 1..logs.len() {
            diffs.push(Some(get_param_diff(
                &logs[i].params,
                &logs[i - 1].params,
                opts.ignore_expected_changes,
            )));
        }
        let param_changes = build_param_changes(&logs, &diffs);
        let total_param_diff = if logs.len() > 1 {
            let d = get_param_diff(
                &logs[logs.len() - 1].params,
                &logs[0].params,
                opts.ignore_expected_changes,
            );
            let mut o = match d {
                Value::Object(m) => m,
                _ => Map::new(),
            };
            o.insert("from_log".into(), json!(logs[0].rel_path));
            o.insert("to_log".into(), json!(logs[logs.len() - 1].rel_path));
            Value::Object(o)
        } else {
            Value::Null
        };
        let mut log_rows: Vec<Value> = Vec::new();
        for (i, l) in logs.iter().enumerate() {
            let changed_count = diffs[i].as_ref().map(|d| {
                ["added", "missing", "changed"]
                    .iter()
                    .map(|k| {
                        d.get(*k)
                            .and_then(Value::as_object)
                            .map(|m| m.len())
                            .unwrap_or(0)
                    })
                    .sum::<usize>()
            });
            log_rows.push(log_json(
                l,
                diffs[i].as_ref(),
                changed_count,
                opts.include_params,
            ));
        }
        let first = &logs[0];
        groups_json.push(json!({
            "hardware_id": key,
            "board_id": first.board_id,
            "board_name": first.board_name,
            "firmware": first.firmware,
            "flight_controller": first.fc_string,
            "log_count": logs.len(),
            "logs": log_rows,
            "param_changes": param_changes,
            "total_param_diff": total_param_diff
        }));
    }
    ctl.report(&i18n::tr!("be.lt_review.stage.done"), 100.0);
    let dir_name = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(json!({
        "schema": SCHEMA,
        "tool": "log_finder",
        "directory": dir_name,
        "recursive": opts.recursive,
        "ignore_expected_changes": opts.ignore_expected_changes,
        "groups": groups_json,
        "other_files": other_files.iter().map(metadata_json).collect::<Vec<_>>(),
        "summary": {
            "logs_found": total_bins,
            "logs_parsed": parsed_count,
            "groups": groups_json.len(),
            "other_files": other_files.len()
        },
        "warnings": warnings
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignore_rules_match_upstream_examples() {
        for n in [
            "STAT_FLTTIME",
            "STAT_BOOTCNT",
            "SYS_NUM_RESETS",
            "INS_GYROFFS_X",
            "INS_GYR2OFFS_Y",
            "INS_GYR3OFFS_Z",
            "INS4_GYROFFS_X",
            "INS_GYR1_CALTEMP",
            "INS_GYR2_CALTEMP",
            "INS_GYR3_CALTEMP",
            "BARO1_GND_PRESS",
            "BARO2_GND_PRESS",
            "BARO3_GND_PRESS",
            "COMPASS_DEC",
            "ARSPD_OFFSET",
            "ARSPD2_OFFSET",
            "ARSPD3_OFFSET",
            "SR0_RAW_SENS",
            "SR2_EXTRA3",
            "SR4_POSITION",
            "MAV1_ADSB",
            "MAV2_RAW_CTRL",
            "MAV3_EXTRA1",
        ] {
            assert!(is_ignored_change(n), "{n} should be ignored");
        }
        for n in [
            "AHRS_TRIM_X",
            "INS_ACCOFFS_X",
            "INS_ACC2_CALTEMP",
            "FFT_FREQ_HOVER",
            "SR2_RAW",
            "BARO_ALT_OFFSET",
            "COMPASS_OFS_X",
            "ARSPD_RATIO",
            "SR2_OPTIONS",
            "MAV1_OPTIONS",
            "STATUS_X",
        ] {
            assert!(!is_ignored_change(n), "{n} should NOT be ignored");
        }
    }

    #[test]
    fn diff_basic() {
        let prev: BTreeMap<String, f64> = [
            ("A".to_string(), 1.0),
            ("B".to_string(), 2.0),
            ("C".to_string(), 3.0),
        ]
        .into_iter()
        .collect();
        let curr: BTreeMap<String, f64> = [
            ("A".to_string(), 1.0),
            ("B".to_string(), 4.0),
            ("D".to_string(), 5.0),
        ]
        .into_iter()
        .collect();
        let d = get_param_diff(&curr, &prev, true);
        assert_eq!(d["added"]["D"], 5.0);
        assert_eq!(d["missing"]["C"], 3.0);
        assert_eq!(d["changed"]["B"]["from"], 2.0);
        assert_eq!(d["changed"]["B"]["to"], 4.0);
        assert!(d["changed"].get("A").is_none());
    }

    #[test]
    fn dir_missing_is_internal_error() {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut prog = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut prog);
        let r = scan(
            Path::new("Z:/definitely/not/a/dir/for/rgcs"),
            &json!({}),
            &mut ctl,
        );
        assert!(matches!(r, Err(ToolError::Internal(_))));
    }

    #[test]
    fn bad_params_rejected() {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut prog = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut prog);
        let r = scan(Path::new("."), &json!({"recursive": "yes"}), &mut ctl);
        assert!(matches!(r, Err(ToolError::BadParams(_))));
        let r = scan(Path::new("."), &json!({"max_log_bytes": -1}), &mut ctl);
        assert!(matches!(r, Err(ToolError::BadParams(_))));
    }
}
