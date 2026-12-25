//! `.tlog` 解析（阶段 4 的另一半）。
//!
//! ## 与 DataFlash 的区别
//!
//! | | `.bin`（DataFlash） | `.tlog` |
//! |---|---|---|
//! | 谁写的 | 飞控自己 | **地面站**（MP / MAVProxy / 我们） |
//! | 内容 | 飞控内部日志消息 | 链路上**收到和发出的每一帧 MAVLink** |
//! | 格式 | 2009 年的 FMT 体系 | 8 字节大端时间戳 + 一个完整 MAVLink 帧 |
//!
//! 所以 `.tlog` 能回答"当时地面站到底看到了什么"，而 `.bin` 回答"飞控内部发生了什么"。
//! 排查"显示异常但飞控正常"这类问题时，只有 `.tlog` 有用。
//!
//! ## 时间戳
//!
//! 每条记录 = **大端 u64 微秒（Unix 时间）** + 帧。这是 QGC/MAVProxy `--out=file.tlog` 的约定。
//! 注意它不是 `time_boot_ms`——`.tlog` 的时间是**墙钟**，因为写它的是地面站。

use std::path::Path;

use mav_core::MavMessage;
use mav_core::mavlink::Message as _;
use mav_core::{MavlinkVersion, mavlink::MavHeader};

use crate::error::LogError;

/// 一条 tlog 记录。
#[derive(Debug, Clone)]
pub struct TlogEntry {
    /// Unix 微秒（大端读出来的原值）
    pub time_us: u64,
    /// 消息名（`MavMessage` 的变体名，如 `ATTITUDE`）
    pub name: String,
    /// 该消息的字段（原始单位，与 wire 上一致）
    pub fields: Vec<(String, String)>,
}

/// 解析结果。
#[derive(Debug, Default)]
pub struct Tlog {
    pub entries: Vec<TlogEntry>,
    /// 尾部残留字节（掉电截断，正常现象）
    pub trailing_bytes: usize,
}

impl Tlog {
    pub fn count_of(&self, name: &str) -> usize {
        self.entries.iter().filter(|e| e.name == name).count()
    }

    /// 消息名 → 条数，按条数降序。
    pub fn counts(&self) -> Vec<(String, usize)> {
        let mut m: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
        for e in &self.entries {
            *m.entry(e.name.as_str()).or_insert(0) += 1;
        }
        let mut v: Vec<(String, usize)> = m.into_iter().map(|(k, n)| (k.to_string(), n)).collect();
        v.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        v
    }

    /// 取某条消息某个字段的序列 `[(time_us, value)]`。
    ///
    /// `fields` 里的值是字符串（`.tlog` 的字段是 wire 上的原始值），
    /// 这里尽力转成 f64；转不了就跳过那一条。
    pub fn series(&self, msg: &str, field: &str) -> Vec<(u64, f64)> {
        let want = field.to_ascii_lowercase();
        self.entries
            .iter()
            .filter(|e| e.name == msg)
            .filter_map(|e| {
                e.fields
                    .iter()
                    .find(|(k, _)| k.to_ascii_lowercase() == want)
                    .and_then(|(_, v)| v.parse::<f64>().ok())
                    .map(|v| (e.time_us, v))
            })
            .collect()
    }
}

/// 解析 `.tlog`。
pub fn parse_file(path: &Path) -> Result<Tlog, LogError> {
    let bytes = std::fs::read(path).map_err(|source| LogError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(parse_bytes(&bytes))
}

pub fn parse_bytes(buf: &[u8]) -> Tlog {
    let mut out = Tlog::default();
    let mut pos = 0usize;

    while pos + 8 <= buf.len() {
        let time_us = u64::from_be_bytes(buf[pos..pos + 8].try_into().expect("8 bytes"));
        pos += 8;
        if pos >= buf.len() {
            out.trailing_bytes = 0;
            break;
        }

        // **不能用 MavlinkReader 来推进位置**：它内部有 read-ahead 缓冲，
        // get_ref().len() 反映的是"还没被吞进缓冲的字节"，不是"这一帧消费了多少"。
        // 用它算 consumed 会让 pos 一次跳过几十条记录（实测：95 KB 的 tlog 只解析出 6 条）。
        //
        // 所以这里按帧头自己算长度——与 transport 的 replay_tlog 同一套算法。
        // header 目前用不到（tlog 的 sysid/compid 不影响解析），
        // 但 frame_layout 返回它是为了将来做"按来源过滤"，所以先算出来。
        let Some((frame_len, version, _header, msgid, payload_range)) = frame_layout(&buf[pos..])
        else {
            out.trailing_bytes = buf.len() - pos;
            break;
        };
        if pos + frame_len > buf.len() {
            out.trailing_bytes = buf.len() - pos;
            break;
        }

        let payload = &buf[pos + payload_range.0..pos + payload_range.1];
        match MavMessage::parse(version, msgid, payload) {
            Ok(msg) => {
                out.entries.push(TlogEntry {
                    time_us,
                    name: msg.message_name().to_string(),
                    fields: message_fields(&msg),
                });
                pos += frame_len;
            }
            Err(_) => {
                // 帧长度对得上但 payload 解不出（未知 msgid）：跳过这一帧继续
                pos += frame_len;
            }
        }
    }
    if pos >= buf.len() {
        out.trailing_bytes = 0;
    }
    out
}

/// 一个 MAVLink 帧的布局：`(帧总长, 版本, header, msgid, payload 相对本帧起点的 (start, end))`。
type FrameLayout = (usize, MavlinkVersion, MavHeader, u32, (usize, usize));

/// 按帧头解析出一个 MAVLink 帧的布局。
fn frame_layout(buf: &[u8]) -> Option<FrameLayout> {
    let stx = *buf.first()?;
    match stx {
        // v1: stx len seq sysid compid msgid [payload] crc16
        0xFE => {
            if buf.len() < 6 {
                return None;
            }
            let len = usize::from(buf[1]);
            let total = 1 + 5 + len + 2;
            if buf.len() < total {
                return None;
            }
            let header = MavHeader {
                system_id: u32::from(buf[3]),
                component_id: buf[4],
                sequence: buf[2],
            };
            Some((
                total,
                MavlinkVersion::V1,
                header,
                u32::from(buf[5]),
                (6, 6 + len),
            ))
        }
        // v2: stx len incompat compat seq sysid compid msgid(3) [payload] crc16 [sig 13]
        0xFD => {
            if buf.len() < 10 {
                return None;
            }
            let len = usize::from(buf[1]);
            let incompat = buf[2];
            let signed = incompat & 0x01 != 0;
            let sig = if signed { 13 } else { 0 };
            let total = 1 + 9 + len + 2 + sig;
            if buf.len() < total {
                return None;
            }
            let header = MavHeader {
                system_id: u32::from(buf[5]),
                component_id: buf[6],
                sequence: buf[4],
            };
            let msgid = u32::from_le_bytes([buf[7], buf[8], buf[9], 0]);
            Some((total, MavlinkVersion::V2, header, msgid, (10, 10 + len)))
        }
        _ => None,
    }
}

/// 把消息摊平成 `(字段名, 值字符串)`。
///
/// 与 Raw 面板同一套思路：**原始单位、原始字段名**。不做任何归一化——
/// 用户拿它去对照 MAVLink 文档，改了单位就对不上了。
fn message_fields(msg: &MavMessage) -> Vec<(String, String)> {
    let Ok(v) = serde_json::to_value(msg) else {
        return Vec::new();
    };
    let Some(obj) = v.as_object() else {
        return Vec::new();
    };
    obj.iter()
        .filter(|(k, _)| k.as_str() != "type")
        .map(|(k, val)| {
            let s = match val {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            (k.clone(), s)
        })
        .collect()
}

/// 单趟把 tlog 转成 LogFile —— **不保留中间 entries**。
///
/// 为什么值得单独写一遍：parse_bytes + to_logfile 会同时持有一份
/// Vec<TlogEntry>（每条消息一堆 String）和一份 LogFile，实测 35 MB 的 tlog
/// 峰值内存 454 MB（13 倍文件大小）。而界面只要 LogFile。
/// 单趟转换把峰值压到约 3 倍文件大小，300 MB 的 tlog 才不至于把进程打爆。
pub fn parse_to_logfile(buf: &[u8]) -> crate::parser::LogFile {
    use crate::parser::{FileKind, LogFile};

    let mut lf = LogFile::with_kind(FileKind::Tlog);
    // 名称 -> 数值字段名（按首次出现的顺序固定下来，之后每条记录按它铺开）
    let mut schemas: Vec<(String, Vec<String>)> = Vec::new();
    let mut pos = 0usize;

    while pos + 8 <= buf.len() {
        let mut t8 = [0u8; 8];
        t8.copy_from_slice(&buf[pos..pos + 8]);
        let time_us = u64::from_be_bytes(t8);
        pos += 8;
        if pos >= buf.len() {
            break;
        }
        // 与 parse_bytes 同一套帧长算法：不能用 MavlinkReader 推位置（它有 read-ahead）
        let Some((frame_len, version, _header, msgid, (ps, pe))) = frame_layout(&buf[pos..]) else {
            break;
        };
        if pos + frame_len > buf.len() {
            break;
        }
        let payload = &buf[pos + ps..pos + pe];
        if let Ok(msg) = MavMessage::parse(version, msgid, payload) {
            let name = msg.message_name();
            let sidx = match schemas.iter().position(|(n, _)| n == name) {
                Some(i) => i,
                None => {
                    let cols = numeric_columns(&msg);
                    let id = lf.formats.len() as u16;
                    lf.upsert_format(logfile_format(id, name, &cols));
                    schemas.push((name.to_string(), cols));
                    schemas.len() - 1
                }
            };
            let cols = &schemas[sidx].1;
            let vals = numeric_fields(&msg);
            let mut rec = Vec::with_capacity(cols.len() * 8);
            for c in cols {
                let v = vals
                    .iter()
                    .find(|(k, _)| k == c)
                    .map_or(f64::NAN, |(_, v)| *v);
                rec.extend_from_slice(&v.to_le_bytes());
            }
            lf.push_record(sidx as u16, time_us, &rec);
            if name == "STATUSTEXT"
                && let Some((text, level)) = statustext_of(&msg)
            {
                lf.text.push(crate::parser::TextEvent {
                    time_us,
                    level,
                    text,
                });
            }
            if name == "PARAM_VALUE"
                && let Some((pname, value)) = param_value_of(&msg)
            {
                lf.param_history.push(crate::parser::ParamSample {
                    time_us,
                    name: pname,
                    value,
                });
            }
        }
        pos += frame_len;
    }
    lf.text.sort_by_key(|x| x.time_us);
    lf
}

/// 只取数值字段（字符串/枚举拿不到数值，进不了曲线）。
fn numeric_fields(msg: &MavMessage) -> Vec<(String, f64)> {
    let Ok(v) = serde_json::to_value(msg) else {
        return Vec::new();
    };
    let Some(obj) = v.as_object() else {
        return Vec::new();
    };
    obj.iter()
        .filter(|(k, _)| k.as_str() != "type")
        .filter_map(|(k, val)| val.as_f64().map(|f| (k.clone(), f)))
        .collect()
}

fn numeric_columns(msg: &MavMessage) -> Vec<String> {
    numeric_fields(msg).into_iter().map(|(k, _)| k).collect()
}

/// 用一列数值字段名造格式定义（类型统一 F64，偏移就是载荷内偏移）。
fn logfile_format(id: u16, name: &str, cols: &[String]) -> crate::format::Format {
    use crate::format::{FieldKind, FieldLayout, Format};
    let mut offset = 0u16;
    let fields: Vec<FieldLayout> = cols
        .iter()
        .map(|c| {
            let f = FieldLayout {
                name: c.clone(),
                kind: FieldKind::F64,
                offset,
            };
            offset += 8;
            f
        })
        .collect();
    Format {
        type_id: id,
        length: offset,
        name: name.to_string(),
        format: "d".repeat(cols.len()),
        columns: cols.to_vec(),
        fields,
        computed_length: offset,
        unsupported: None,
        time_field: None,
        time_scale: 1,
    }
}

/// STATUSTEXT 的 (文本, 级别)。severity 可能是数字，也可能是枚举名。
fn statustext_of(msg: &MavMessage) -> Option<(String, crate::parser::EventLevel)> {
    let v = serde_json::to_value(msg).ok()?;
    let text = v.get("text").and_then(|x| x.as_str())?.to_string();
    let sev = v.get("severity").map_or_else(String::new, |x| {
        x.as_str().map_or_else(|| x.to_string(), str::to_string)
    });
    Some((text, statustext_level(&sev)))
}

/// 把 tlog 转成通用的 `LogFile`，让曲线/分析/UI 只有一条代码路径。
///
/// 为什么值得转换：`.tlog` 的字段是「消息名 + 字段名 → 原始值」，DataFlash 是
/// 「type + 偏移 → 值」。上层要的东西其实是同一个（消息名、字段名、时间、数值）。
/// 转换之后就**不需要**在 server / 前端各写一份 `if tlog else` 分支。
///
/// 三条取舍：
///
/// 1. **只收数值字段**。`STATUSTEXT.text` 这类字符串进不了曲线（进的是
///    `text` 事件行），留着只会让每个记录里多 50 字节的无意义宽度。
/// 2. **字段表按首次出现固定**。同一种消息的字段是固定的；某一条缺字段时
///    填 NaN（画图断开），而不是填 0 —— 0 会变成一条假的"掉到零"。
/// 3. **时间是墙钟微秒**（tlog 本来就是这个），不是开机时间。两者的
///    时长是对的，绝对零点不同，报告里要说清楚。
pub fn to_logfile(t: &Tlog, elapsed: Option<std::time::Duration>) -> crate::parser::LogFile {
    use crate::format::{FieldKind, FieldLayout, Format};
    use crate::parser::{FileKind, LogFile, TextEvent};

    let mut lf = LogFile::with_kind(FileKind::Tlog);

    // ---- 1) 消息名 → 字段表（只收数值字段，顺序按首次出现）----
    let mut schemas: Vec<(String, Vec<String>)> = Vec::new();
    for e in &t.entries {
        if schemas.iter().any(|(n, _)| n == &e.name) {
            continue;
        }
        let mut cols: Vec<String> = Vec::new();
        for (k, v) in &e.fields {
            if v.parse::<f64>().is_ok() && !cols.iter().any(|c| c == k) {
                cols.push(k.clone());
            }
        }
        schemas.push((e.name.clone(), cols));
    }

    // ---- 2) 字段表 → 格式定义（type_id 就是 schema 下标）----
    for (i, (name, cols)) in schemas.iter().enumerate() {
        let mut offset = 0u16;
        let fields: Vec<FieldLayout> = cols
            .iter()
            .map(|c| {
                let f = FieldLayout {
                    name: c.clone(),
                    kind: FieldKind::F64,
                    offset,
                };
                offset += 8;
                f
            })
            .collect();
        let _ = lf.upsert_format(Format {
            type_id: i as u16,
            // 记录长度不含头：这里的偏移就是载荷内的偏移
            length: offset,
            name: name.clone(),
            format: "d".repeat(cols.len()),
            columns: cols.clone(),
            fields,
            computed_length: offset,
            unsupported: None,
            time_field: None,
            time_scale: 1,
        });
    }

    // ---- 3) 逐条写记录 ----
    for e in &t.entries {
        let Some((i, (_, cols))) = schemas.iter().enumerate().find(|(_, (n, _))| n == &e.name)
        else {
            continue;
        };
        let mut rec = Vec::with_capacity(cols.len() * 8);
        for c in cols {
            let v = e
                .fields
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(c))
                .and_then(|(_, v)| v.parse::<f64>().ok())
                .unwrap_or(f64::NAN);
            rec.extend_from_slice(&v.to_le_bytes());
        }
        lf.push_record(i as u16, e.time_us, &rec);
    }

    // ---- 4) STATUSTEXT → 文本事件 ----
    for e in &t.entries {
        if e.name != "STATUSTEXT" {
            continue;
        }
        let Some(text) = e
            .fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("text"))
            .map(|(_, v)| v.clone())
        else {
            continue;
        };
        let sev = e
            .fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("severity"))
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        lf.text.push(TextEvent {
            time_us: e.time_us,
            level: statustext_level(&sev),
            text,
        });
    }
    lf.text.sort_by_key(|x| x.time_us);
    // ---- 4b) PARAM_VALUE → 参数样本（单趟路径不再保留消息对象，只能在这里摘）----
    // 去重交给 `params::history`（同一参数连续同值只留一条）。
    for e in &t.entries {
        if e.name != "PARAM_VALUE" {
            continue;
        }
        let get = |k: &str| {
            e.fields
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(k))
                .map(|(_, v)| v.as_str())
        };
        let Some(pname) = get("param_id").map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(value) = get("param_value").and_then(|v| v.parse::<f64>().ok()) else {
            continue;
        };
        lf.param_history.push(crate::parser::ParamSample {
            time_us: e.time_us,
            name: pname.to_string(),
            value,
        });
    }
    lf.elapsed = elapsed;
    lf
}

/// 从 `PARAM_VALUE` 消息里取（参数名, 值）。名是 `char[16]` 字段，
/// 值在 `param_value`（f32）里；取不到任何一个就返回 None。
fn param_value_of(msg: &MavMessage) -> Option<(String, f64)> {
    let v = serde_json::to_value(msg).ok()?;
    let pname = v.get("param_id")?.as_str()?.trim();
    if pname.is_empty() {
        return None;
    }
    let value = v.get("param_value")?.as_f64()?;
    Some((pname.to_string(), value))
}

/// STATUSTEXT 的 severity → 级别。
///
/// MAVLink 的 `MAV_SEVERITY`：0 EMERGENCY / 1 ALERT / 2 CRITICAL / 3 ERROR /
/// 4 WARNING / 5 NOTICE / 6 INFO / 7 DEBUG。serde 把它**可能**序列化成数字，
/// 也可能序列化成 `"MAV_SEVERITY_WARNING"` 这样的名字（取决于枚举形态），
/// 所以两条都认。
fn statustext_level(sev: &str) -> crate::parser::EventLevel {
    use crate::parser::EventLevel;
    if let Ok(n) = sev.parse::<i64>() {
        return match n {
            0..=3 => EventLevel::Error,
            4 => EventLevel::Warn,
            _ => EventLevel::Info,
        };
    }
    let up = sev.to_ascii_uppercase();
    if up.contains("EMERGENCY")
        || up.contains("ALERT")
        || up.contains("CRITICAL")
        || up.contains("ERROR")
    {
        EventLevel::Error
    } else if up.contains("WARNING") {
        EventLevel::Warn
    } else {
        EventLevel::Info
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_buffer_is_empty_tlog() {
        let t = parse_bytes(&[]);
        assert!(t.entries.is_empty());
        assert_eq!(t.trailing_bytes, 0);
    }

    #[test]
    fn garbage_before_frame_is_counted_as_trailing() {
        // 8 字节时间戳 + 垃圾：读不出帧，应记为残留而不是 panic
        let mut buf = 1234u64.to_be_bytes().to_vec();
        buf.extend_from_slice(&[0xff, 0xff, 0xff, 0xff]);
        let t = parse_bytes(&buf);
        assert!(t.entries.is_empty());
        assert!(
            t.trailing_bytes > 0,
            "trailing byte count should be recorded"
        );
    }
}
