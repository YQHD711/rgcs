//! stream_stats — DataFlash 消息流速率/带宽统计（对标 ArduPilot WebTools StreamStats）。
//!
//! ## 来源、许可与修改说明
//!
//! 算法与统计口径移植/改写自 ArduPilot WebTools（GPL-3.0-only）上游 commit
//! `6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49`：
//! - `StreamStats/StreamStats.js`：`plot_log`（.bin 路径）、`bin_count`、`bin_time`、`total_count`、
//!   `rate_plot`（bits / count 两种单位）、`plot_tlog`（仅 .tlog，本模块未用）、`load_log`；
//! - `StreamStats/index.html`：默认窗口 10 s、单位默认 Bits per second（`Unit_bps`）、
//!   Messages per second（`Unit_count`）；
//! - `modules/JsDataflashParser/parser.js`（`stats()`：`msg_size = FMT 格式串推导 Size + 3`、
//!   `count = Total_Length`、`size = msg_size * count`；`messageTypes` 仅保留
//!   `Total_Length != 0` 的定义；实例消息的 TimeUS 跨实例拼接）；
//! - `Libraries/Array_Math.js`（`array_from_range` 含首尾、`array_scale`、`array_offset`）。
//!
//! RGCS 为 GPL-3.0-or-later；本文件是 Rust 重写，不复制上游页面/JS/资源。修改说明：
//! 1. 数据源改为 `logparse::LogFile`（只支持 ArduPilot DataFlash .bin）；纯计算、无 DOM、无网络。
//!    logparse 不把 FMT 记录放进 `messages`，本模块用 `log.stats.fmt_records` + FMT 自身格式
//!    （89 字节）补齐上游 `stats()` 中同样存在的 `FMT` 行（计数 = FMT 记录条数）。
//! 2. 行按 FMT type_id 升序排列，与上游 `Object.entries(log.stats())`（`this.FMT` 数组索引顺序）一致；
//!    composition 的标签/数值顺序与上游饼图相同（含零记录的定义）。
//! 3. 输出为结构化 JSON：`rows`（表）、`composition`（饼图）、`rate`（可选时间序列图）、`summary`；
//!    不返回 NaN/Infinity（不可用值转 null 并在 `warnings` 说明）。
//! 4. **RGCS 扩展（上游页面没有）**：
//!    - `time_start_s` / `time_end_s` 时间窗（闭区间，按消息时间戳秒筛选；见下）；
//!    - `min_hz` 最小平均频率过滤（从 `rows`、`rate.messages` 隐藏低频率行；`rate.total` 由剩余速率可用消息重新累计，因此总曲线 = 可见消息之和；`composition` 与 `summary` 总量仍为全量；`summary.excluded_by_min_hz` 记录被隐藏行数）；
//!    - `include_series` 可关闭时间序列（`rate = null`）；
//!    - `rows` 增加平均 Hz、B/s、占比、首末时间，以及按 `WindowSize` 分箱的序列；
//!    - 每序列最多 2000 点：原始分箱超过 2000 时等距抽稀（保留首末点；抽稀值仍是原始分箱速率，
//!      不是区间平均），并置 `decimated: true` / `raw_bins`。
//! 5. 未移植：`.tlog`（MAVLink 帧）路径、Plotly 交互/联动/悬停、Open In、页面文案。本工具只做 .bin。
//! 6. 已知语义差异（有意）：上游 `stats()` 以消息名作为对象键，同名不同类型会互相覆盖；本实现按消息名
//!    合并计数（真实日志无重名，出现时写 warning）。上游 `log.data.byteLength` 的 Total size 含未解析
//!    字节；本实现 `summary.total_bytes` 是已解析记录（含 FMT）的 `msg_size * count` 之和，与上游
//!    composition 各值之和一致，通常比文件字节数少几字节到几十字节（尾字节/重同步丢弃）。
//!    上游用格式串推导长度决定扫描步长；本实现计数来自 logparse（按 FMT 声明长度），若二者不一致
//!    （logparse `length_mismatch`）会在 warnings 说明；`msg_size` 仍按格式串推导值（同上游 stats）。
//! 7. 分箱语义照抄上游：`bin = floor(t / window_s)`，t = TimeUS/1e6（绝对日志时间秒，非相对起点）；
//!    分箱中心 = `(bin + 0.5) * window_s`；每箱值 = 箱内权重之和 / window_s（bits 模式权重 =
//!    `msg_size * 8`，messages 模式权重 = 1）。每个消息序列只覆盖它自己的最小..最大箱；total 覆盖
//!    所有速率可用消息的全局最小..最大箱（空箱补 0）。窗口边界所在箱只统计窗口内记录但仍除以
//!    `window_s`（不按部分覆盖归一）。速率序列只包含列名精确含 `TimeUS` 的消息（同上游
//!    `expressions.includes("TimeUS")`）；只有 `TimeMS` 等其它时间字段的消息计入 rows/composition
//!    但不进速率序列。实例消息（UNIT 标记 instance）按消息名合并，所有实例时间一起分箱（等价上游
//!    跨实例拼接后的按名汇总；不产出按实例拆分的序列）。
//!
//! ## 输入参数（`params` 对象，均可省略；未知键忽略；类型/取值非法回 `ToolError::BadParams`）
//!
//! - `window_s`：分箱窗宽（秒），默认 10.0；允许 0.1..=3600.0。分箱总数上限见 `MAX_TOTAL_BINS`，
//!   过小窗宽会因分箱过多报 bad_params（提示增大 window_s 或缩小时间窗）。
//! - `unit`：`"bits"`（默认，等价上游 Bits per second / pie 的 bits）或 `"messages"`（等价
//!   Messages per second / pie 的 count）。只影响 `rate` 的 y 值与 `composition`，rows 同时给出
//!   Hz/B/s/bits/s。
//! - `time_start_s` / `time_end_s`：可选时间窗（秒，绝对日志时间，与 TimeUS/1e6 同轴），闭区间
//!   `start <= t <= end`；给定时只统计带时间戳且落在窗内的数据记录；无时间戳的记录与 FMT 不计入
//!   （FMT 是格式定义，无时间戳），并写 warning。缺省端分别取日志时间范围起/止。二者都给时需
//!   end > start；与日志数据范围重叠须有正时长，否则 bad_params。
//! - `min_hz`：>= 0，默认 0；平均频率 `count / summary.duration_s` 低于该值的行从 `rows` 和
//!   `rate.messages` 隐藏（`hz` 为 null 的行在 min_hz > 0 时隐藏）；`rate.total` 只累计剩余行，
//!   `composition`/`summary` 不受影响。
//! - `include_series`：bool，默认 true；false 时 `rate = null`（rows/composition 仍计算）。
//!
//! ## 结果 JSON（`data`，`schema = 1`，`kind = "stream_stats"`）
//!
//! - `params`：生效参数回显 `{window_s, unit, time_start_s|null, time_end_s|null, min_hz, include_series}`。
//! - `summary`：
//!   - `duration_s`：分析区间时长（秒）= 有效窗口与日志数据范围交集长度；无时间戳数据时为 0。
//!     用于 rows 的 `hz/bytes_per_s/bits_per_s` 归一化。
//!   - `data_start_s` / `data_end_s`：日志全部带时间戳数据记录的首/末时间（秒，绝对 TimeUS），无则 null。
//!   - `window_start_s` / `window_end_s`：实际参与统计的时间窗（秒）；无时间戳数据时 null。
//!   - `windowed`：bool，是否显式给了时间窗。
//!   - `total_messages`：rows count 之和（含 FMT；时间窗模式下不含 FMT）；`total_bytes` / `total_bits`
//!     为对应总字节/比特（`msg_size * count` 之和，FMT 计入）；`data_records` = logparse 数据记录数
//!     （不含 FMT）；`records_in_window` = 时间窗内计入的数据记录数；`fmt_records` = FMT 记录数；
//!     `format_count` = FMT 定义数；`row_count` = 输出 rows 行数；`excluded_by_min_hz` = 被 min_hz
//!     隐藏的行数；`rate_message_count` = `rate.messages` 条数。
//! - `rows[]`：每个消息名一行（FMT type_id 升序；min_hz 过滤后），字段：
//!   - `type_id`(u16)、`name`、`is_fmt`(bool)、`count`(u64，记录条数)、`msg_size`(u64，单条字节数 =
//!     格式串推导长度 + 3 字节头，同上游 stats)、`total_bytes`(u64 = msg_size*count)、
//!     `total_bits`(u64 = total_bytes*8)；
//!   - `hz`(f64|null = count/duration_s，平均频率)、`bytes_per_s`(f64|null)、`bits_per_s`(f64|null)；
//!   - `share_bytes_pct` / `share_count_pct`(f64，0..100；总量为 0 时为 0.0)；
//!   - `has_time`(bool，有任一 Time* 字段)、`rate_eligible`(bool，列名含 TimeUS，可进速率序列)、
//!     `first_time_s` / `last_time_s`(f64|null，带时间戳记录的首末秒)、`span_s`(f64|null = last-first)。
//! - `composition`：`{unit: "bits"|"messages", total: u64, items: [{name, value: u64, pct: f64}]}`；
//!   顺序同 rows 全量（不受 min_hz 影响，含零值定义）；`pct = value / total * 100`（total=0 时 0）。
//!   bits 模式 value = total_bits，messages 模式 value = count；total 为各项之和。与上游饼图一致
//!   （上游 pie 也含零记录定义，bits 值 = size*8，count 值 = count）。
//! - `rate`（`include_series=false` 时为 null）：
//!   `{window_s, unit, max_points: 2000, total: Series|null, messages: [Series...]}`；Series =
//!   `{name, time: [f64 分箱中心秒], values: [f64], raw_bins, decimated: bool}`（total 的 name 为
//!   "Total"）。`messages` 顺序 = rows 顺序（type_id 升序），只含 `rate_eligible` 且窗内 count>0
//!   且通过 min_hz 的消息。`values` 单位：bits 模式为 bits/s，messages 模式为 messages/s。
//!   当 `raw_bins > 2000` 时 `time/values` 等距抽稀到 2000 点（取索引 round(i*(n-1)/(1999))），
//!   `decimated=true`，`raw_bins` 为原始分箱数；否则 `decimated=false`。没有可用速率消息时
//!   `total=null, messages=[]`。
//! - `warnings`：[string]，中文说明（数据不完整、时间窗排除 FMT/无时间戳记录、抽稀、无 TimeUS 等）。
//!
//! 函数入口：`run(log, params, ctl)`（DataFlash .bin）。

use std::collections::HashMap;

use logparse::{Format, LogFile, Message};
use serde_json::{Value, json};

use crate::{Ctl, ToolError};

pub const SCHEMA: u32 = 1;
/// 每条时间序列最多输出的点数（超过则等距抽稀）。
pub const MAX_POINTS: usize = 2000;
/// 所有分箱（total + 各消息序列）加起来的 f64 元素上限，保护内存。
const MAX_TOTAL_BINS: u128 = 8_000_000;
const FMT_RECORD_BYTES: u64 = 89;

fn bad(msg: impl Into<String>) -> ToolError {
    ToolError::BadParams(msg.into())
}

#[derive(Debug, Clone)]
struct Params {
    window_s: f64,
    unit_bits: bool,
    time_start_s: Option<f64>,
    time_end_s: Option<f64>,
    min_hz: f64,
    include_series: bool,
}

fn opt_number(params: &Value, key: &str) -> Result<Option<f64>, ToolError> {
    let Some(v) = params.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let Some(x) = v.as_f64() else {
        return Err(bad(i18n::tr!(
            "be.lt_geo.stream_stats.err_must_be_number",
            "key" => key
        )));
    };
    if !x.is_finite() {
        return Err(bad(i18n::tr!(
            "be.lt_geo.stream_stats.err_must_be_finite_number",
            "key" => key
        )));
    }
    Ok(Some(x))
}

fn opt_bool(params: &Value, key: &str) -> Result<Option<bool>, ToolError> {
    let Some(v) = params.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let Some(x) = v.as_bool() else {
        return Err(bad(i18n::tr!(
            "be.lt_geo.stream_stats.err_must_be_bool",
            "key" => key
        )));
    };
    Ok(Some(x))
}

fn parse_params(params: &Value) -> Result<Params, ToolError> {
    if !params.is_object() && !params.is_null() {
        return Err(bad(i18n::tr!(
            "be.lt_geo.stream_stats.err_params_must_be_object"
        )));
    }
    let window_s = opt_number(params, "window_s")?.unwrap_or(10.0);
    if !(0.1..=3600.0).contains(&window_s) {
        return Err(bad(i18n::tr!(
            "be.lt_geo.stream_stats.err_window_out_of_range",
            "window_s" => window_s
        )));
    }
    let unit_bits = match params.get("unit") {
        None | Some(Value::Null) => true,
        Some(v) => match v.as_str() {
            Some("bits") => true,
            Some("messages") => false,
            _ => {
                return Err(bad(i18n::tr!("be.lt_geo.stream_stats.err_unit_invalid")));
            }
        },
    };
    let time_start_s = opt_number(params, "time_start_s")?;
    let time_end_s = opt_number(params, "time_end_s")?;
    if let Some(s) = time_start_s {
        if s < 0.0 {
            return Err(bad(i18n::tr!(
                "be.lt_geo.stream_stats.err_time_start_negative"
            )));
        }
    }
    if let (Some(s), Some(e)) = (time_start_s, time_end_s) {
        if e <= s {
            return Err(bad(i18n::tr!(
                "be.lt_geo.stream_stats.err_time_end_before_start",
                "e" => e,
                "s" => s
            )));
        }
    }
    let min_hz = opt_number(params, "min_hz")?.unwrap_or(0.0);
    if min_hz < 0.0 {
        return Err(bad(i18n::tr!("be.lt_geo.stream_stats.err_min_hz_negative")));
    }
    let include_series = opt_bool(params, "include_series")?.unwrap_or(true);
    Ok(Params {
        window_s,
        unit_bits,
        time_start_s,
        time_end_s,
        min_hz,
        include_series,
    })
}

#[inline]
fn bin_index(t_s: f64, window_s: f64) -> i64 {
    (t_s / window_s).floor() as i64
}

#[inline]
fn now_s(msg: &Message) -> f64 {
    msg.time_us as f64 * 1e-6
}

#[derive(Debug, Clone)]
struct Row {
    type_id: u16,
    name: String,
    msg_size: u64,
    count: u64,
    has_time: bool,
    rate_eligible: bool,
    is_fmt: bool,
    first_time_s: Option<f64>,
    last_time_s: Option<f64>,
    min_bin: i64,
    max_bin: i64,
    hz: Option<f64>,
    bytes_per_s: Option<f64>,
    bits_per_s: Option<f64>,
    share_bytes_pct: f64,
    share_count_pct: f64,
}

impl Row {
    fn total_bytes(&self) -> u64 {
        self.msg_size.saturating_mul(self.count)
    }
}

fn rec_size(fmt: &Format) -> u64 {
    if fmt.computed_length >= 3 {
        u64::from(fmt.computed_length)
    } else {
        u64::from(fmt.length)
    }
}

/// 把原始分箱序列按 `MAX_POINTS` 等距抽稀（保留首末点）；未超限时原样返回。
fn finalize_series(
    name: &str,
    low_bin: i64,
    counts: &[f64],
    window_s: f64,
    decimated_any: &mut bool,
) -> Value {
    let raw_bins = counts.len();
    let (time, values, decimated) = if raw_bins > MAX_POINTS {
        *decimated_any = true;
        let n = raw_bins;
        let m = MAX_POINTS;
        let mut t = Vec::with_capacity(m);
        let mut v = Vec::with_capacity(m);
        let denom = (m - 1) as f64;
        for k in 0..m {
            let idx = ((k as f64 * (n - 1) as f64 / denom).round() as usize).min(n - 1);
            t.push((low_bin + idx as i64) as f64 * window_s + window_s * 0.5);
            v.push(counts[idx] / window_s);
        }
        (t, v, true)
    } else {
        let t: Vec<f64> = (0..raw_bins)
            .map(|i| (low_bin + i as i64) as f64 * window_s + window_s * 0.5)
            .collect();
        let v: Vec<f64> = counts.iter().map(|c| *c / window_s).collect();
        (t, v, false)
    };
    json!({
        "name": name,
        "time": time,
        "values": values,
        "raw_bins": raw_bins,
        "decimated": decimated,
    })
}

pub fn run(log: &LogFile, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    let p = parse_params(params)?;
    let mut warnings: Vec<String> = Vec::new();
    ctl.report(
        &i18n::tr!("be.lt_geo.stream_stats.progress_build_format_table"),
        2.0,
    );
    ctl.checkpoint()?;

    // ---- 1) 行骨架：按 FMT type_id 升序（= 上游 this.FMT 数组索引顺序），同名合计 ----
    let mut fmts: Vec<&Format> = log.formats.iter().collect();
    fmts.sort_by_key(|f| f.type_id);
    let mut rows: Vec<Row> = Vec::with_capacity(fmts.len() + 1);
    let mut name_to_idx: HashMap<String, usize> = HashMap::new();
    let mut fmt_row_idx: Option<usize> = None;
    let mut duplicate_names: Vec<String> = Vec::new();
    let mut synthetic_fmt = false;

    let push_row = |rows: &mut Vec<Row>,
                    name_to_idx: &mut HashMap<String, usize>,
                    fmt_row_idx: &mut Option<usize>,
                    duplicate_names: &mut Vec<String>,
                    row: Row| {
        if let Some(&existing) = name_to_idx.get(&row.name) {
            if !duplicate_names.contains(&row.name) {
                duplicate_names.push(row.name.clone());
            }
            if row.is_fmt && rows[existing].is_fmt {
                // 重复的 FMT 定义：保留已有行。
            }
            return;
        }
        let idx = rows.len();
        name_to_idx.insert(row.name.clone(), idx);
        if row.is_fmt {
            *fmt_row_idx = Some(idx);
        }
        rows.push(row);
    };

    for f in &fmts {
        if f.type_id == 128 || f.name == "FMT" {
            let size = if f.name == "FMT" {
                rec_size(f)
            } else {
                FMT_RECORD_BYTES
            };
            push_row(
                &mut rows,
                &mut name_to_idx,
                &mut fmt_row_idx,
                &mut duplicate_names,
                Row {
                    type_id: 128,
                    name: "FMT".into(),
                    msg_size: if size >= 3 { size } else { FMT_RECORD_BYTES },
                    count: 0,
                    has_time: false,
                    rate_eligible: false,
                    is_fmt: true,
                    first_time_s: None,
                    last_time_s: None,
                    min_bin: i64::MAX,
                    max_bin: i64::MIN,
                    hz: None,
                    bytes_per_s: None,
                    bits_per_s: None,
                    share_bytes_pct: 0.0,
                    share_count_pct: 0.0,
                },
            );
            continue;
        }
        if fmt_row_idx.is_none() && f.type_id > 128 && !synthetic_fmt {
            synthetic_fmt = true;
            push_row(
                &mut rows,
                &mut name_to_idx,
                &mut fmt_row_idx,
                &mut duplicate_names,
                Row {
                    type_id: 128,
                    name: "FMT".into(),
                    msg_size: FMT_RECORD_BYTES,
                    count: 0,
                    has_time: false,
                    rate_eligible: false,
                    is_fmt: true,
                    first_time_s: None,
                    last_time_s: None,
                    min_bin: i64::MAX,
                    max_bin: i64::MIN,
                    hz: None,
                    bytes_per_s: None,
                    bits_per_s: None,
                    share_bytes_pct: 0.0,
                    share_count_pct: 0.0,
                },
            );
        }
        let rate_eligible = f.columns.iter().any(|c| c == "TimeUS");
        push_row(
            &mut rows,
            &mut name_to_idx,
            &mut fmt_row_idx,
            &mut duplicate_names,
            Row {
                type_id: f.type_id,
                name: f.name.clone(),
                msg_size: rec_size(f),
                count: 0,
                has_time: f.time_field.is_some(),
                rate_eligible,
                is_fmt: false,
                first_time_s: None,
                last_time_s: None,
                min_bin: i64::MAX,
                max_bin: i64::MIN,
                hz: None,
                bytes_per_s: None,
                bits_per_s: None,
                share_bytes_pct: 0.0,
                share_count_pct: 0.0,
            },
        );
    }
    if fmt_row_idx.is_none() {
        synthetic_fmt = true;
        push_row(
            &mut rows,
            &mut name_to_idx,
            &mut fmt_row_idx,
            &mut duplicate_names,
            Row {
                type_id: 128,
                name: "FMT".into(),
                msg_size: FMT_RECORD_BYTES,
                count: 0,
                has_time: false,
                rate_eligible: false,
                is_fmt: true,
                first_time_s: None,
                last_time_s: None,
                min_bin: i64::MAX,
                max_bin: i64::MIN,
                hz: None,
                bytes_per_s: None,
                bits_per_s: None,
                share_bytes_pct: 0.0,
                share_count_pct: 0.0,
            },
        );
    }
    if synthetic_fmt {
        warnings.push(i18n::tr!(
            "be.lt_geo.stream_stats.warn_missing_fmt_definition"
        ));
    }
    if !duplicate_names.is_empty() {
        warnings.push(i18n::tr!(
            "be.lt_geo.stream_stats.warn_duplicate_message_names",
            "names" => format!("{duplicate_names:?}")
        ));
    }

    // ---- 2) 日志时间范围（所有带时间字段的数据记录；FMT/无时间字段的 time_us=0 不参与） ----
    ctl.report(
        &i18n::tr!("be.lt_geo.stream_stats.progress_scan_time_range"),
        5.0,
    );
    let mut data_start: Option<f64> = None;
    let mut data_end: Option<f64> = None;
    let mut non_timed: u64 = 0;
    for (i, msg) in log.messages.iter().enumerate() {
        if i & 0x3ff == 0 {
            ctl.checkpoint()?;
        }
        let Some(f) = log.format_of(msg) else {
            continue;
        };
        if f.time_field.is_some() {
            let t = now_s(msg);
            data_start = Some(match data_start {
                Some(s) => s.min(t),
                None => t,
            });
            data_end = Some(match data_end {
                Some(e) => e.max(t),
                None => t,
            });
        } else {
            non_timed += 1;
        }
    }

    let explicit_window = p.time_start_s.is_some() || p.time_end_s.is_some();
    let (window_start, window_end): (f64, f64) = if explicit_window {
        let Some(ds) = data_start else {
            return Err(bad(i18n::tr!(
                "be.lt_geo.stream_stats.err_no_timed_records_for_window"
            )));
        };
        let de = data_end.unwrap_or(ds);
        if de <= ds {
            return Err(bad(i18n::tr!(
                "be.lt_geo.stream_stats.err_zero_time_span",
                "ds" => ds
            )));
        }
        let ws = p.time_start_s.unwrap_or(ds);
        let we = p.time_end_s.unwrap_or(de);
        let cs = ws.max(ds);
        let ce = we.min(de);
        // 先判是否与数据范围相交（只给一端且完全落在范围外时，报"没有重叠"比报 end<=start 更直观）。
        if we < ds || ws > de || ce < cs {
            return Err(bad(i18n::tr!(
                "be.lt_geo.stream_stats.err_window_no_overlap",
                "ws" => ws,
                "we" => we,
                "ds" => ds,
                "de" => de
            )));
        }
        if ce <= cs {
            return Err(bad(i18n::tr!(
                "be.lt_geo.stream_stats.err_window_no_positive_overlap",
                "ws" => ws,
                "we" => we,
                "ds" => ds,
                "de" => de
            )));
        }
        (cs, ce)
    } else {
        match (data_start, data_end) {
            (Some(ds), Some(de)) => (ds, de),
            _ => (0.0, 0.0),
        }
    };
    let duration_s = if data_start.is_some() {
        (window_end - window_start).max(0.0)
    } else {
        0.0
    };
    let in_window = |f: &Format, msg: &Message| -> bool {
        if !explicit_window {
            return true;
        }
        if f.time_field.is_some() {
            let t = now_s(msg);
            t >= window_start && t <= window_end
        } else {
            false
        }
    };

    // ---- 3) 计数、每条消息的首末时间与分箱边界 ----
    ctl.report(
        &i18n::tr!("be.lt_geo.stream_stats.progress_count_message_streams"),
        10.0,
    );
    let n_msgs = log.messages.len();
    for (i, msg) in log.messages.iter().enumerate() {
        if i & 0x3ff == 0 {
            ctl.checkpoint()?;
            if n_msgs > 0 && i % 32768 == 0 {
                let pct = 10.0 + 40.0 * (i as f32 / n_msgs as f32);
                ctl.report(
                    &i18n::tr!("be.lt_geo.stream_stats.progress_count_message_streams"),
                    pct,
                );
            }
        }
        let Some(f) = log.format_of(msg) else {
            continue;
        };
        let Some(&ri) = name_to_idx.get(&f.name) else {
            continue;
        };
        if !in_window(f, msg) {
            continue;
        }
        let row = &mut rows[ri];
        row.count += 1;
        if f.time_field.is_some() {
            let t = now_s(msg);
            row.first_time_s = Some(match row.first_time_s {
                Some(x) => x.min(t),
                None => t,
            });
            row.last_time_s = Some(match row.last_time_s {
                Some(x) => x.max(t),
                None => t,
            });
            if row.rate_eligible {
                let b = bin_index(t, p.window_s);
                row.min_bin = row.min_bin.min(b);
                row.max_bin = row.max_bin.max(b);
            }
        }
    }
    if let Some(fi) = fmt_row_idx {
        rows[fi].count = if explicit_window {
            0
        } else {
            log.stats.fmt_records
        };
    }

    // ---- 4) 汇总与派生指标 ----
    let total_messages: u64 = rows.iter().map(|r| r.count).sum();
    let total_bytes: u64 = rows.iter().map(|r| r.total_bytes()).sum();
    let total_bits: u64 = total_bytes.saturating_mul(8);
    let fmt_counted: u64 = rows.iter().filter(|r| r.is_fmt).map(|r| r.count).sum();
    let records_in_window: u64 = total_messages.saturating_sub(fmt_counted);
    let dur = if duration_s > 0.0 {
        Some(duration_s)
    } else {
        None
    };
    for r in &mut rows {
        let tb = r.total_bytes() as f64;
        r.hz = dur.and_then(|d| {
            let x = r.count as f64 / d;
            if x.is_finite() { Some(x) } else { None }
        });
        r.bytes_per_s = dur.and_then(|d| {
            let x = tb / d;
            if x.is_finite() { Some(x) } else { None }
        });
        r.bits_per_s = dur.and_then(|d| {
            let x = tb * 8.0 / d;
            if x.is_finite() { Some(x) } else { None }
        });
        r.share_bytes_pct = if total_bytes > 0 {
            tb / total_bytes as f64 * 100.0
        } else {
            0.0
        };
        r.share_count_pct = if total_messages > 0 {
            r.count as f64 / total_messages as f64 * 100.0
        } else {
            0.0
        };
    }

    // min_hz 过滤：rows 与 rate.messages 隐藏；rate.total 由剩余速率可用行重新累计；composition/summary 全量
    let mut keep: Vec<bool> = vec![true; rows.len()];
    let mut excluded_by_min_hz = 0usize;
    if p.min_hz > 0.0 {
        for (i, r) in rows.iter().enumerate() {
            let ok = r.hz.is_some_and(|h| h >= p.min_hz);
            if !ok {
                keep[i] = false;
                excluded_by_min_hz += 1;
            }
        }
    }

    // 速率可用行（窗内 count>0 且列名含 TimeUS）
    let eligible: Vec<usize> = (0..rows.len())
        .filter(|&i| keep[i] && rows[i].rate_eligible && rows[i].count > 0)
        .collect();
    let any_rate_eligible = rows.iter().any(|r| r.rate_eligible);

    let mut global_low: i64 = i64::MAX;
    let mut global_high: i64 = i64::MIN;
    for &i in &eligible {
        global_low = global_low.min(rows[i].min_bin);
        global_high = global_high.max(rows[i].max_bin);
    }
    let have_rate = !eligible.is_empty() && global_high >= global_low;

    // 分箱内存上限：total + 各消息序列
    let mut need_bins: u128 = 0;
    if have_rate {
        need_bins += (global_high - global_low + 1) as u128;
        for &i in &eligible {
            need_bins += (rows[i].max_bin - rows[i].min_bin + 1) as u128;
        }
        if need_bins > MAX_TOTAL_BINS {
            return Err(bad(i18n::tr!(
                "be.lt_geo.stream_stats.err_window_too_small",
                "need_bins" => need_bins,
                "max_bins" => MAX_TOTAL_BINS
            )));
        }
    }

    // ---- 5) 第二遍：按窗分箱累计（bits 或 messages 权重） ----
    let mut rate_total_json: Value = Value::Null;
    let mut rate_messages_json: Vec<Value> = Vec::new();
    let mut rate_message_count = 0usize;
    let mut decimated_any = false;
    if p.include_series {
        if have_rate {
            ctl.report(
                &i18n::tr!("be.lt_geo.stream_stats.progress_accumulate_rate_bins"),
                55.0,
            );
            let total_bins = (global_high - global_low + 1) as usize;
            let mut total_counts = vec![0.0f64; total_bins];
            let mut row_bins: Vec<Vec<f64>> = vec![Vec::new(); rows.len()];
            let mut row_active: Vec<bool> = vec![false; rows.len()];
            for &i in &eligible {
                let n = (rows[i].max_bin - rows[i].min_bin + 1) as usize;
                row_bins[i] = vec![0.0f64; n];
                row_active[i] = true;
            }
            for (i, msg) in log.messages.iter().enumerate() {
                if i & 0x3ff == 0 {
                    ctl.checkpoint()?;
                    if n_msgs > 0 && i % 32768 == 0 {
                        let pct = 55.0 + 35.0 * (i as f32 / n_msgs as f32);
                        ctl.report(
                            &i18n::tr!("be.lt_geo.stream_stats.progress_accumulate_rate_bins"),
                            pct,
                        );
                    }
                }
                let Some(f) = log.format_of(msg) else {
                    continue;
                };
                let Some(&ri) = name_to_idx.get(&f.name) else {
                    continue;
                };
                if !row_active[ri] {
                    continue;
                }
                if !in_window(f, msg) {
                    continue;
                }
                let t = now_s(msg);
                let b = bin_index(t, p.window_s);
                let off = (b - rows[ri].min_bin) as usize;
                let w = if p.unit_bits {
                    rows[ri].msg_size as f64 * 8.0
                } else {
                    1.0
                };
                row_bins[ri][off] += w;
                total_counts[(b - global_low) as usize] += w;
            }
            ctl.report(
                &i18n::tr!("be.lt_geo.stream_stats.progress_finalize_results"),
                92.0,
            );
            rate_total_json = finalize_series(
                "Total",
                global_low,
                &total_counts,
                p.window_s,
                &mut decimated_any,
            );
            for &i in &eligible {
                rate_messages_json.push(finalize_series(
                    &rows[i].name,
                    rows[i].min_bin,
                    &row_bins[i],
                    p.window_s,
                    &mut decimated_any,
                ));
                rate_message_count += 1;
            }
        } else if any_rate_eligible {
            warnings.push(i18n::tr!(
                "be.lt_geo.stream_stats.warn_no_rate_eligible_messages"
            ));
        } else {
            warnings.push(i18n::tr!("be.lt_geo.stream_stats.warn_no_timeus_messages"));
        }
    }
    if decimated_any {
        warnings.push(i18n::tr!(
            "be.lt_geo.stream_stats.warn_series_decimated",
            "max_points" => MAX_POINTS
        ));
    }

    // ---- 6) 警告（解析质量/时间窗说明） ----
    let st = &log.stats;
    if st.length_mismatch > 0 {
        warnings.push(i18n::tr!(
            "be.lt_geo.stream_stats.warn_length_mismatch",
            "count" => st.length_mismatch
        ));
    }
    if st.resync_bytes > 0 || st.unknown_type > 0 || st.truncated > 0 || st.malformed_fmt > 0 {
        warnings.push(i18n::tr!(
            "be.lt_geo.stream_stats.warn_corrupt_data",
            "resync_bytes" => st.resync_bytes,
            "unknown_type" => st.unknown_type,
            "truncated" => st.truncated,
            "malformed_fmt" => st.malformed_fmt
        ));
    }
    if explicit_window {
        warnings.push(i18n::tr!(
            "be.lt_geo.stream_stats.warn_window_excludes_non_timed",
            "non_timed" => non_timed,
            "fmt_records" => log.stats.fmt_records
        ));
    }
    if data_start.is_none() {
        warnings.push(i18n::tr!(
            "be.lt_geo.stream_stats.warn_no_timed_records_stats"
        ));
    }

    // ---- 7) 组装输出 ----
    ctl.report(
        &i18n::tr!("be.lt_geo.stream_stats.progress_assemble_output"),
        96.0,
    );
    let rows_json: Vec<Value> = rows
        .iter()
        .enumerate()
        .filter(|(i, _)| keep[*i])
        .map(|(_, r)| {
            let total_bits_r = r.total_bytes().saturating_mul(8);
            let span_s = match (r.first_time_s, r.last_time_s) {
                (Some(a), Some(b)) => Some((b - a).max(0.0)),
                _ => None,
            };
            json!({
                "type_id": r.type_id,
                "name": r.name,
                "is_fmt": r.is_fmt,
                "count": r.count,
                "msg_size": r.msg_size,
                "total_bytes": r.total_bytes(),
                "total_bits": total_bits_r,
                "hz": r.hz,
                "bytes_per_s": r.bytes_per_s,
                "bits_per_s": r.bits_per_s,
                "share_bytes_pct": r.share_bytes_pct,
                "share_count_pct": r.share_count_pct,
                "has_time": r.has_time,
                "rate_eligible": r.rate_eligible,
                "first_time_s": r.first_time_s,
                "last_time_s": r.last_time_s,
                "span_s": span_s,
            })
        })
        .collect();

    let comp_total: u64 = if p.unit_bits {
        total_bits
    } else {
        total_messages
    };
    let comp_items: Vec<Value> = rows
        .iter()
        .map(|r| {
            let value: u64 = if p.unit_bits {
                r.total_bytes().saturating_mul(8)
            } else {
                r.count
            };
            let pct = if comp_total > 0 {
                value as f64 / comp_total as f64 * 100.0
            } else {
                0.0
            };
            json!({ "name": r.name, "value": value, "pct": pct })
        })
        .collect();
    let composition = json!({
        "unit": if p.unit_bits { "bits" } else { "messages" },
        "total": comp_total,
        "items": comp_items,
    });

    let rate = if p.include_series {
        json!({
            "window_s": p.window_s,
            "unit": if p.unit_bits { "bits" } else { "messages" },
            "max_points": MAX_POINTS,
            "total": rate_total_json,
            "messages": rate_messages_json,
        })
    } else {
        Value::Null
    };
    let rate_message_count_out = if p.include_series {
        rate_message_count
    } else {
        0
    };

    let summary = json!({
        "duration_s": duration_s,
        "data_start_s": data_start,
        "data_end_s": data_end,
        "window_start_s": data_start.map(|_| window_start),
        "window_end_s": data_start.map(|_| window_end),
        "windowed": explicit_window,
        "total_messages": total_messages,
        "total_bytes": total_bytes,
        "total_bits": total_bits,
        "data_records": log.messages.len(),
        "records_in_window": records_in_window,
        "fmt_records": log.stats.fmt_records,
        "format_count": log.formats.len(),
        "row_count": rows_json.len(),
        "excluded_by_min_hz": excluded_by_min_hz,
        "rate_message_count": rate_message_count_out,
    });

    let result = json!({
        "schema": SCHEMA,
        "kind": "stream_stats",
        "params": {
            "window_s": p.window_s,
            "unit": if p.unit_bits { "bits" } else { "messages" },
            "time_start_s": p.time_start_s,
            "time_end_s": p.time_end_s,
            "min_hz": p.min_hz,
            "include_series": p.include_series,
        },
        "summary": summary,
        "rows": rows_json,
        "composition": composition,
        "rate": rate,
        "warnings": warnings,
    });
    ctl.report(&i18n::tr!("be.lt_geo.common.progress_done"), 100.0);
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Ctl, ToolError};
    use logparse::{LogFile, parse_bytes};
    use serde_json::json;
    use std::sync::atomic::AtomicBool;

    fn fmt_record(type_id: u8, length: u8, name: &str, format: &str, columns: &str) -> Vec<u8> {
        let mut v = vec![0xA3, 0x95, 0x80];
        v.push(type_id);
        v.push(length);
        let mut put = |s: &str, cap: usize| {
            let b = s.as_bytes();
            let n = b.len().min(cap);
            v.extend_from_slice(&b[..n]);
            v.extend(std::iter::repeat_n(0u8, cap - n));
        };
        put(name, 4);
        put(format, 16);
        put(columns, 64);
        assert_eq!(v.len(), 89);
        v
    }

    fn rec(type_id: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![0xA3, 0x95, type_id];
        v.extend_from_slice(body);
        v
    }

    fn time_us_rec(type_id: u8, us: u64, x: f32, y: f32) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&us.to_le_bytes());
        b.extend_from_slice(&x.to_le_bytes());
        b.extend_from_slice(&y.to_le_bytes());
        rec(type_id, &b)
    }

    fn time_us_f_rec(type_id: u8, us: u64, x: f32) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&us.to_le_bytes());
        b.extend_from_slice(&x.to_le_bytes());
        rec(type_id, &b)
    }

    fn time_ms_rec(type_id: u8, ms: u32, x: f32) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&ms.to_le_bytes());
        b.extend_from_slice(&x.to_le_bytes());
        rec(type_id, &b)
    }

    fn f32_rec(type_id: u8, x: f32, y: f32) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&x.to_le_bytes());
        b.extend_from_slice(&y.to_le_bytes());
        rec(type_id, &b)
    }

    // 合成 DataFlash 日志（手工按 2009 布局拼字节，不依赖真实文件）：
    // - AAA: TimeUS,A,B (Qff, 19 B)，4 条：0.2 / 0.6 / 1.4 / 2.1 s
    // - BBB: TimeUS,V (Qf, 15 B)，3 条：0.1 / 0.9 / 1.2 s
    // - TTM: TimeMS,V (If, 11 B)，3 条：300 / 700 / 1500 ms（无 TimeUS，不进速率序列）
    // - CCC: X,Y (ff, 11 B)，2 条（无时间字段）
    // - ZZZ: X (f, 7 B)，0 条（只有定义）
    // FMT 记录 6 条（FMT 自身 + 5 个定义），数据记录 12 条。
    fn demo_bytes() -> Vec<u8> {
        let mut b = Vec::new();
        b.extend(fmt_record(
            0x80,
            89,
            "FMT",
            "BBnNZ",
            "Type,Length,Name,Format,Columns",
        ));
        b.extend(fmt_record(1, 19, "AAA", "Qff", "TimeUS,A,B"));
        b.extend(fmt_record(2, 15, "BBB", "Qf", "TimeUS,V"));
        b.extend(fmt_record(3, 11, "TTM", "If", "TimeMS,V"));
        b.extend(fmt_record(4, 11, "CCC", "ff", "X,Y"));
        b.extend(fmt_record(5, 7, "ZZZ", "f", "X"));
        b.extend(time_us_rec(1, 200_000, 1.0, 2.0));
        b.extend(time_us_f_rec(2, 100_000, 3.0));
        b.extend(time_ms_rec(3, 300, 1.0));
        b.extend(f32_rec(4, 1.0, 2.0));
        b.extend(time_us_rec(1, 600_000, 1.0, 2.0));
        b.extend(time_us_f_rec(2, 900_000, 3.0));
        b.extend(time_ms_rec(3, 700, 1.0));
        b.extend(f32_rec(4, 1.0, 2.0));
        b.extend(time_us_rec(1, 1_400_000, 1.0, 2.0));
        b.extend(time_us_f_rec(2, 1_200_000, 3.0));
        b.extend(time_ms_rec(3, 1500, 1.0));
        b.extend(time_us_rec(1, 2_100_000, 1.0, 2.0));
        b
    }

    fn demo() -> LogFile {
        parse_bytes(&demo_bytes()).expect("synthetic log must parse")
    }

    fn run_params(log: &LogFile, params: Value) -> Value {
        let cancel = AtomicBool::new(false);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        i18n::with_locale(i18n::Locale::En, || run(log, &params, &mut ctl))
            .expect("run should succeed")
    }

    fn run_err(log: &LogFile, params: Value) -> ToolError {
        let cancel = AtomicBool::new(false);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        i18n::with_locale(i18n::Locale::En, || run(log, &params, &mut ctl))
            .expect_err("run should fail")
    }

    fn names(v: &Value) -> Vec<String> {
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap().to_string())
            .collect()
    }

    fn row<'a>(v: &'a Value, name: &str) -> &'a Value {
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name)
            .unwrap_or_else(|| panic!("rows missing {name}"))
    }

    fn approx(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "actual={actual} expected={expected}"
        );
    }

    fn series_names(rate: &Value) -> Vec<String> {
        rate["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["name"].as_str().unwrap().to_string())
            .collect()
    }

    fn series_f64(series: &Value, key: &str) -> Vec<f64> {
        series[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect()
    }

    #[test]
    fn synthetic_default_bits_stats_and_series() {
        let log = demo();
        assert_eq!(log.stats.fmt_records, 6);
        assert_eq!(log.messages.len(), 12);
        let v = run_params(&log, json!({}));
        assert_eq!(v["params"]["window_s"].as_f64().unwrap(), 10.0);
        assert_eq!(v["params"]["unit"], "bits");
        assert_eq!(names(&v), ["AAA", "BBB", "TTM", "CCC", "ZZZ", "FMT"]);

        let s = &v["summary"];
        assert_eq!(s["total_messages"].as_u64().unwrap(), 18);
        assert_eq!(s["total_bytes"].as_u64().unwrap(), 710);
        assert_eq!(s["total_bits"].as_u64().unwrap(), 5680);
        assert_eq!(s["data_records"].as_u64().unwrap(), 12);
        assert_eq!(s["records_in_window"].as_u64().unwrap(), 12);
        assert_eq!(s["fmt_records"].as_u64().unwrap(), 6);
        assert_eq!(s["format_count"].as_u64().unwrap(), 6);
        assert_eq!(s["rate_message_count"].as_u64().unwrap(), 2);
        assert_eq!(s["row_count"].as_u64().unwrap(), 6);
        assert_eq!(s["excluded_by_min_hz"].as_u64().unwrap(), 0);
        assert_eq!(s["windowed"], false);
        approx(s["data_start_s"].as_f64().unwrap(), 0.1);
        approx(s["data_end_s"].as_f64().unwrap(), 2.1);
        approx(s["duration_s"].as_f64().unwrap(), 2.0);

        // FMT 与数据记录区分；无记录定义保留 0 行；TimeMS/无时间消息不进速率序列。
        let expect = [
            ("AAA", 4u64, 19u64, 76u64, 2.0, true, true),
            ("BBB", 3, 15, 45, 1.5, true, true),
            ("TTM", 3, 11, 33, 1.5, true, false),
            ("CCC", 2, 11, 22, 1.0, false, false),
            ("ZZZ", 0, 7, 0, 0.0, false, false),
            ("FMT", 6, 89, 534, 3.0, false, false),
        ];
        for (name, count, size, bytes, hz, has_time, rate_eligible) in expect {
            let r = row(&v, name);
            assert_eq!(r["count"].as_u64().unwrap(), count, "{name}.count");
            assert_eq!(r["msg_size"].as_u64().unwrap(), size, "{name}.msg_size");
            assert_eq!(
                r["total_bytes"].as_u64().unwrap(),
                bytes,
                "{name}.total_bytes"
            );
            assert_eq!(
                r["total_bits"].as_u64().unwrap(),
                bytes * 8,
                "{name}.total_bits"
            );
            assert_eq!(
                r["has_time"].as_bool().unwrap(),
                has_time,
                "{name}.has_time"
            );
            assert_eq!(
                r["rate_eligible"].as_bool().unwrap(),
                rate_eligible,
                "{name}.rate_eligible"
            );
            approx(r["hz"].as_f64().unwrap(), hz);
            approx(r["bytes_per_s"].as_f64().unwrap(), bytes as f64 / 2.0);
            approx(r["bits_per_s"].as_f64().unwrap(), bytes as f64 * 8.0 / 2.0);
        }
        approx(
            row(&v, "AAA")["share_bytes_pct"].as_f64().unwrap(),
            76.0 / 710.0 * 100.0,
        );
        approx(
            row(&v, "AAA")["share_count_pct"].as_f64().unwrap(),
            4.0 / 18.0 * 100.0,
        );
        approx(row(&v, "AAA")["first_time_s"].as_f64().unwrap(), 0.2);
        approx(row(&v, "AAA")["last_time_s"].as_f64().unwrap(), 2.1);
        approx(row(&v, "AAA")["span_s"].as_f64().unwrap(), 1.9);
        assert!(row(&v, "CCC")["first_time_s"].is_null());
        assert!(row(&v, "FMT")["span_s"].is_null());
        assert_eq!(row(&v, "FMT")["is_fmt"], true);

        // composition（bits）：顺序同 rows 全量（含零值），total = 总 bits。
        let comp = &v["composition"];
        assert_eq!(comp["unit"], "bits");
        assert_eq!(comp["total"].as_u64().unwrap(), 5680);
        let items = comp["items"].as_array().unwrap();
        let vals: Vec<u64> = items.iter().map(|i| i["value"].as_u64().unwrap()).collect();
        assert_eq!(vals, [608, 360, 264, 176, 0, 4272]);
        let pcts: Vec<f64> = items.iter().map(|i| i["pct"].as_f64().unwrap()).collect();
        for (i, pct) in pcts.iter().enumerate() {
            approx(*pct, vals[i] as f64 / 5680.0 * 100.0);
        }

        // 默认 10 s 分箱：AAA 4 条、BBB 3 条都在 bin 0。
        let rate = &v["rate"];
        assert_eq!(rate["window_s"].as_f64().unwrap(), 10.0);
        assert_eq!(rate["max_points"].as_u64().unwrap(), 2000);
        assert_eq!(rate["total"]["name"], "Total");
        assert_eq!(rate["total"]["raw_bins"].as_u64().unwrap(), 1);
        assert_eq!(rate["total"]["decimated"], false);
        assert_eq!(series_f64(&rate["total"], "time"), vec![5.0]);
        assert_eq!(series_f64(&rate["total"], "values"), vec![96.8]);
        assert_eq!(series_names(rate), ["AAA", "BBB"]);
        let aaa = &rate["messages"][0];
        assert_eq!(series_f64(aaa, "time"), vec![5.0]);
        assert_eq!(series_f64(aaa, "values"), vec![60.8]);
        let bbb = &rate["messages"][1];
        assert_eq!(series_f64(bbb, "time"), vec![5.0]);
        assert_eq!(series_f64(bbb, "values"), vec![36.0]);
        assert_eq!(
            v["warnings"].as_array().unwrap().len(),
            0,
            "a clean log should not have warnings: {}",
            v["warnings"]
        );
    }

    #[test]
    fn synthetic_window_1s_bins() {
        let log = demo();
        let v = run_params(&log, json!({"window_s": 1.0}));
        let rate = &v["rate"];
        assert_eq!(series_f64(&rate["total"], "time"), vec![0.5, 1.5, 2.5]);
        let tv = series_f64(&rate["total"], "values");
        for (got, exp) in tv.iter().zip([544.0, 272.0, 152.0]) {
            approx(*got, exp);
        }
        assert_eq!(series_names(rate), ["AAA", "BBB"]);
        let aaa = &rate["messages"][0];
        assert_eq!(series_f64(aaa, "time"), vec![0.5, 1.5, 2.5]);
        assert_eq!(series_f64(aaa, "values"), vec![304.0, 152.0, 152.0]);
        let bbb = &rate["messages"][1];
        assert_eq!(series_f64(bbb, "time"), vec![0.5, 1.5]);
        assert_eq!(series_f64(bbb, "values"), vec![240.0, 120.0]);
        // 分箱结果与 composition 总量自洽（1 s 窗覆盖全部记录）
        let weighted: f64 = tv.iter().sum::<f64>() * 1.0;
        approx(weighted, 608.0 + 360.0);
    }

    #[test]
    fn synthetic_messages_unit() {
        let log = demo();
        let v = run_params(&log, json!({"unit": "messages"}));
        let comp = &v["composition"];
        assert_eq!(comp["unit"], "messages");
        assert_eq!(comp["total"].as_u64().unwrap(), 18);
        let vals: Vec<u64> = comp["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["value"].as_u64().unwrap())
            .collect();
        assert_eq!(vals, [4, 3, 3, 2, 0, 6]);
        let rate = &v["rate"];
        assert_eq!(rate["unit"], "messages");
        assert_eq!(series_f64(&rate["total"], "values"), vec![0.7]);
        assert_eq!(series_f64(&rate["messages"][0], "values"), vec![0.4]);
        assert_eq!(series_f64(&rate["messages"][1], "values"), vec![0.3]);
        // rows 的 Hz 与单位选择无关
        approx(row(&v, "AAA")["hz"].as_f64().unwrap(), 2.0);
    }

    #[test]
    fn synthetic_time_window_and_filters() {
        let log = demo();
        // 时间窗 [0.5, 1.5]（闭区间，window=1 s）：AAA 0.6/1.4；BBB 0.9/1.2；TTM 0.7/1.5；CCC/FMT 排除。
        let v = run_params(
            &log,
            json!({"time_start_s": 0.5, "time_end_s": 1.5, "window_s": 1.0}),
        );
        let s = &v["summary"];
        assert_eq!(s["windowed"], true);
        approx(s["duration_s"].as_f64().unwrap(), 1.0);
        approx(s["window_start_s"].as_f64().unwrap(), 0.5);
        approx(s["window_end_s"].as_f64().unwrap(), 1.5);
        approx(s["data_start_s"].as_f64().unwrap(), 0.1);
        approx(s["data_end_s"].as_f64().unwrap(), 2.1);
        assert_eq!(s["records_in_window"].as_u64().unwrap(), 6);
        assert_eq!(s["data_records"].as_u64().unwrap(), 12);
        assert_eq!(s["fmt_records"].as_u64().unwrap(), 6);
        assert_eq!(s["total_messages"].as_u64().unwrap(), 6);
        assert_eq!(s["total_bytes"].as_u64().unwrap(), 90);
        assert_eq!(s["total_bits"].as_u64().unwrap(), 720);
        let counts: Vec<(String, u64)> = v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["name"].as_str().unwrap().to_string(),
                    r["count"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            counts,
            [
                ("AAA".to_string(), 2),
                ("BBB".to_string(), 2),
                ("TTM".to_string(), 2),
                ("CCC".to_string(), 0),
                ("ZZZ".to_string(), 0),
                ("FMT".to_string(), 0)
            ]
        );
        approx(row(&v, "AAA")["hz"].as_f64().unwrap(), 2.0);
        approx(row(&v, "TTM")["hz"].as_f64().unwrap(), 2.0);
        approx(row(&v, "CCC")["hz"].as_f64().unwrap(), 0.0);
        approx(row(&v, "FMT")["hz"].as_f64().unwrap(), 0.0);
        let comp = &v["composition"];
        assert_eq!(comp["total"].as_u64().unwrap(), 720);
        let vals: Vec<u64> = comp["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["value"].as_u64().unwrap())
            .collect();
        assert_eq!(vals, [304, 240, 176, 0, 0, 0]);
        let rate = &v["rate"];
        assert_eq!(series_f64(&rate["total"], "time"), vec![0.5, 1.5]);
        assert_eq!(series_f64(&rate["total"], "values"), vec![272.0, 272.0]);
        assert_eq!(series_names(rate), ["AAA", "BBB"]);
        assert_eq!(
            series_f64(&rate["messages"][0], "values"),
            vec![152.0, 152.0]
        );
        assert_eq!(
            series_f64(&rate["messages"][1], "values"),
            vec![120.0, 120.0]
        );
        let warnings = v["warnings"].as_array().unwrap();
        assert!(
            warnings
                .iter()
                .any(|w| w.as_str().unwrap().contains("Window mode")),
            "window mode should warn about excluded untimed records/FMT: {warnings:?}"
        );

        // 只给 time_start_s：缺省 end = 数据末尾 2.1 s。
        let v2 = run_params(&log, json!({"time_start_s": 1.0}));
        approx(v2["summary"]["duration_s"].as_f64().unwrap(), 1.1);
        approx(v2["summary"]["window_start_s"].as_f64().unwrap(), 1.0);
        approx(v2["summary"]["window_end_s"].as_f64().unwrap(), 2.1);
        assert_eq!(row(&v2, "AAA")["count"].as_u64().unwrap(), 2);
        assert_eq!(row(&v2, "BBB")["count"].as_u64().unwrap(), 1);
        assert_eq!(row(&v2, "TTM")["count"].as_u64().unwrap(), 1);
        assert_eq!(row(&v2, "CCC")["count"].as_u64().unwrap(), 0);
        assert_eq!(row(&v2, "FMT")["count"].as_u64().unwrap(), 0);
        assert_eq!(series_f64(&v2["rate"]["total"], "values"), vec![42.4]);

        // 只给 time_end_s：缺省 start = 数据起点 0.1 s；闭区间含 0.1 s 的 BBB 记录，FMT/CCC 排除。
        let v3 = run_params(&log, json!({"time_end_s": 0.6}));

        approx(v3["summary"]["duration_s"].as_f64().unwrap(), 0.5);
        approx(v3["summary"]["window_start_s"].as_f64().unwrap(), 0.1);
        approx(v3["summary"]["window_end_s"].as_f64().unwrap(), 0.6);
        assert_eq!(row(&v3, "AAA")["count"].as_u64().unwrap(), 2); // 0.2, 0.6（含端点）
        assert_eq!(row(&v3, "BBB")["count"].as_u64().unwrap(), 1); // 0.1
        assert_eq!(row(&v3, "TTM")["count"].as_u64().unwrap(), 1); // 0.3
        assert_eq!(row(&v3, "FMT")["count"].as_u64().unwrap(), 0);

        // min_hz=2.0：只保留 AAA(2.0) 与 FMT(3.0)；rate.total 由剩余速率行 AAA 重新累计 = 60.8。
        let vf = run_params(&log, json!({"min_hz": 2.0}));
        assert_eq!(names(&vf), ["AAA", "FMT"]);
        assert_eq!(vf["summary"]["excluded_by_min_hz"].as_u64().unwrap(), 4);
        assert_eq!(
            vf["summary"]["total_messages"].as_u64().unwrap(),
            18,
            "summary is unaffected by min_hz"
        );
        assert_eq!(vf["summary"]["rate_message_count"].as_u64().unwrap(), 1);
        assert_eq!(vf["composition"]["total"].as_u64().unwrap(), 5680);
        assert_eq!(vf["composition"]["items"].as_array().unwrap().len(), 6);
        assert_eq!(series_names(&vf["rate"]), ["AAA"]);
        assert_eq!(series_f64(&vf["rate"]["total"], "values"), vec![60.8]);
        assert_eq!(series_f64(&vf["rate"]["messages"][0], "values"), vec![60.8]);

        // include_series=false：rate=null，rows/composition 照常。
        let vn = run_params(&log, json!({"include_series": false}));
        assert!(vn["rate"].is_null());
        assert_eq!(vn["summary"]["rate_message_count"].as_u64().unwrap(), 0);
        assert_eq!(vn["rows"].as_array().unwrap().len(), 6);
        assert_eq!(vn["composition"]["total"].as_u64().unwrap(), 5680);
    }

    #[test]
    fn synthetic_no_timeus_and_bad_params() {
        // 只有 TimeMS 与无时间字段的日志：可统计 rows/composition，但无速率序列。
        let mut b = Vec::new();
        b.extend(fmt_record(
            0x80,
            89,
            "FMT",
            "BBnNZ",
            "Type,Length,Name,Format,Columns",
        ));
        b.extend(fmt_record(3, 11, "TTM", "If", "TimeMS,V"));
        b.extend(time_ms_rec(3, 300, 1.0));
        b.extend(time_ms_rec(3, 700, 1.0));
        let lf = parse_bytes(&b).unwrap();
        assert_eq!(lf.stats.fmt_records, 2, "two FMT records: FMT itself + TTM");
        let v = run_params(&lf, json!({}));
        assert!(v["rate"]["total"].is_null());
        assert_eq!(v["rate"]["messages"].as_array().unwrap().len(), 0);
        assert_eq!(v["summary"]["rate_message_count"].as_u64().unwrap(), 0);
        assert_eq!(row(&v, "TTM")["count"].as_u64().unwrap(), 2);
        assert_eq!(row(&v, "FMT")["count"].as_u64().unwrap(), 2);
        assert!(
            v["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("TimeUS"))
        );

        let log = demo();
        let cases: Vec<(Value, &str)> = vec![
            (json!([]), "params must be an object"),
            (json!("x"), "params must be an object"),
            (json!({"window_s": 0.05}), "window_s"),
            (json!({"window_s": 3601}), "window_s"),
            (json!({"window_s": "10"}), "window_s"),
            (json!({"unit": "Hz"}), "unit"),
            (json!({"unit": 1}), "unit"),
            (json!({"time_start_s": -1.0}), "time_start_s"),
            (
                json!({"time_start_s": 1.5, "time_end_s": 1.0}),
                "time_end_s",
            ),
            (json!({"min_hz": -0.1}), "min_hz"),
            (json!({"min_hz": "1"}), "min_hz"),
            (json!({"include_series": "yes"}), "include_series"),
            (
                json!({"time_start_s": 5.0, "time_end_s": 6.0}),
                "does not overlap",
            ),
            (json!({"time_start_s": 2.2}), "does not overlap"),
            (json!({"time_end_s": 0.05}), "does not overlap"),
            (
                json!({"time_start_s": 2.1, "time_end_s": 3.0}),
                "has no positive-duration overlap",
            ),
            (
                json!({"time_start_s": 2.1}),
                "has no positive-duration overlap",
            ),
        ];
        for (params, needle) in cases {
            let err = run_err(&log, params.clone());
            match &err {
                ToolError::BadParams(msg) => assert!(
                    msg.contains(needle),
                    "params={params} error message should contain {needle:?}, got {msg:?}"
                ),
                other => panic!("params={params} should return BadParams, got {other:?}"),
            }
            assert_eq!(err.code(), "bad_params");
        }

        // 合法边界：空对象、null、未知键忽略、window_s 边界 0.1/3600、include_series=false 等。
        let a = run_params(&log, json!({}));
        let b2 = run_params(&log, Value::Null);
        assert_eq!(a, b2);
        let c = run_params(&log, json!({"unknown_key": 1, "window_s": 0.1}));
        assert_eq!(c["params"]["window_s"].as_f64().unwrap(), 0.1);
        let d = run_params(&log, json!({"window_s": 3600}));
        assert_eq!(d["params"]["window_s"].as_f64().unwrap(), 3600.0);

        // 取消：进入 run 前已置位 → Cancelled。
        let cancel = AtomicBool::new(true);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        let err = run(&log, &json!({}), &mut ctl).expect_err("a cancelled run should fail");
        assert_eq!(err, ToolError::Cancelled);
        assert_eq!(err.code(), "cancelled");
    }

    #[test]
    fn synthetic_progress_reports_and_decimation_and_overflow() {
        // 3000 条 1 Hz 消息（时间 1..=3000 s，AAA "Q" 11 B）：window=1 s → 3000 个原始分箱，抽稀到 2000。
        let mut b = Vec::new();
        b.extend(fmt_record(
            0x80,
            89,
            "FMT",
            "BBnNZ",
            "Type,Length,Name,Format,Columns",
        ));
        b.extend(fmt_record(1, 11, "AAA", "Q", "TimeUS"));
        for i in 1..=3000u64 {
            let us = i * 1_000_000; // 1..=3000 s，以微秒存储
            b.extend(rec(1, &us.to_le_bytes()));
        }
        let lf = parse_bytes(&b).unwrap();
        assert_eq!(lf.messages.len(), 3000);
        let cancel = AtomicBool::new(false);
        let mut reports: Vec<(String, f32)> = Vec::new();
        let v = {
            let mut progress = |stage: &str, pct: f32| reports.push((stage.to_string(), pct));
            let mut ctl = Ctl::new(&cancel, &mut progress);
            i18n::with_locale(i18n::Locale::En, || {
                run(&lf, &json!({"window_s": 1.0}), &mut ctl)
            })
            .unwrap()
        };
        assert!(
            reports
                .iter()
                .any(|(s, p)| s == "Done" && (*p - 100.0).abs() < 1e-6)
        );
        assert!(reports.iter().all(|(_, p)| (0.0..=100.0).contains(p)));
        assert!(
            reports.len() >= 3,
            "should have multiple progress stages: {reports:?}"
        );

        let rate = &v["rate"];
        let total = &rate["total"];
        assert_eq!(total["raw_bins"].as_u64().unwrap(), 3000);
        assert_eq!(total["decimated"], true);
        let t = series_f64(total, "time");
        let y = series_f64(total, "values");
        assert_eq!(t.len(), 2000, "at most 2000 points per series");
        assert_eq!(y.len(), 2000);
        approx(t[0], 1.5);
        approx(t[1999], 3000.5);
        // k=1 → idx=round(1*2999/1999)=2 → 原始分箱 2 → 中心 3.5；k=1000 → idx=1500 → 中心 1501.5。
        approx(t[1], 3.5);
        approx(t[1000], 1501.5);
        for val in &y {
            approx(*val, 88.0);
        }
        let aaa = &rate["messages"][0];
        assert_eq!(aaa["name"], "AAA");
        assert_eq!(aaa["raw_bins"].as_u64().unwrap(), 3000);
        assert_eq!(aaa["decimated"], true);
        assert_eq!(series_f64(aaa, "time").len(), 2000);
        assert!(
            v["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("decimated"))
        );

        // 分箱数保护：0 s 与 1e9 s 两条记录 + window_s=0.1 → 1e10 个箱，超上限应报 bad_params 而非 OOM。
        let mut ob = Vec::new();
        ob.extend(fmt_record(
            0x80,
            89,
            "FMT",
            "BBnNZ",
            "Type,Length,Name,Format,Columns",
        ));
        ob.extend(fmt_record(1, 11, "AAA", "Q", "TimeUS"));
        ob.extend(rec(1, &0u64.to_le_bytes()));
        ob.extend(rec(1, &1_000_000_000_000_000u64.to_le_bytes()));
        let lf2 = parse_bytes(&ob).unwrap();
        let err = run_err(&lf2, json!({"window_s": 0.1}));
        match &err {
            ToolError::BadParams(msg) => {
                assert!(msg.contains("window_s is too small"), "got: {msg}");
                assert!(msg.contains("bins"), "got: {msg}");
            }
            other => panic!("should return BadParams, got {other:?}"),
        }
    }
}
