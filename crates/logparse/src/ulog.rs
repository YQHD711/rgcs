//! PX4 ULog（.ulg）解析。
//!
//! ## 这个文件负责什么
//!
//! 把 PX4 飞控自己写的 ULog 字节流解析成 **和 DataFlash 完全同一个**
//! LogFile 结构：上层的曲线/分析/界面只走一条代码路径，不需要知道日志来自
//! ArduPilot 还是 PX4。
//!
//! ## 格式要点（逐条对着 pyulog/core.py 与三个真机样本核对过）
//!
//! * 16 字节文件头：魔数(7) + version(1) + 起始时间戳(8)；
//! * 记录 = 3 字节头（size: u16 LE + type: u8）+ size 字节载荷；
//! * 定义段有 B/F/I/M/P/Q，第一条 A/L/C 之前都算定义段；
//! * 数据段有 A/D/L/C/O/S，F/I/P 也允许中途再来一遍。
//!
//! ## 踩过的坑（都写在代码旁边）
//!
//! 1. **F 记录的载荷里没有 msg_size 字段**。老文档写的是 name:size:fields，
//!    现在的实现是 name:type name;type name —— 按老文档解析会多切一段，
//!    字段全部错位。
//! 2. **_padding 是字段，但不是数据**。PX4 的 uORB 结构体里对齐空隙会写成
//!    显式的 uint8_t[6] _padding0 字段，所以它出现在格式串里、也计入载荷宽度；
//!    但写日志时**尾部** padding 经常不写（三个真机样本里两种写法都有：
//!    sample.ulg 全部不带尾部 padding，px4-log40.ulg 有 3 条带了 3 字节）。
//!    pyulog 的处理是「最小宽度 = 去掉尾部 padding，最大宽度 = 含 padding」，
//!    中间区间都算合法，多出来的字节直接丢掉。本文件照这个来。
//! 3. **char[N] 不展开成 N 个字段**。数值数组 float[4] q 要展开成 q[0..3]
//!    （上层要按 q[0] 取曲线），字符串 char[12] 只占一个字段、类型是
//!    FieldKind::Raw，展开成 12 个 int8 没有意义。
//! 4. **嵌套类型要扁平化**。字段类型可能不是基本类型，而是另一个 F 定义的名字；
//!    pyulog 用「前缀名 + .」递归展开，数组形式的嵌套再加 [i]。
//!    坏文件可以构造出 A→B→A 的环，所以递归必须有深度上限。
//! 5. **多实例命名**。同一个消息名有多个 A 订阅（4 个 sensor_accel）时，
//!    pyulog 用 multi_id 区分；本 crate 的 Format 只有名字，所以有多个实例
//!    才加 _<multi_id> 后缀，**只有一个实例时保持原名** —— 用户认的是
//!    vehicle_attitude，不是 vehicle_attitude_0。
//! 6. **时间戳只认顶层 timestamp**。pyulog 的 timestamp_offset 是按字段宽度
//!    累加出来的偏移，不是「猜一个 TimeUS」；找不到就是 0，不要拿别的字段顶替
//!    —— 顶替出来的曲线时间轴会整体偏移，比没有时间轴更难发现。

use std::collections::{BTreeMap, HashMap};

use crate::error::{LogError, Result};
use crate::format::{FieldKind, FieldLayout, Format, parse_value};
use crate::parser::{EventLevel, FileKind, LogFile, TextEvent};

/// ULog 文件头 7 字节魔数：U L o g + 0x01 0x12 0x35。
pub const MAGIC: &[u8; 7] = b"ULog\x01\x12\x35";

/// 文件头总长：魔数(7) + version(1) + 起始时间戳(8)。
const FILE_HEADER_LEN: usize = 16;

/// 记录头长度：msg_size(u16) + msg_type(u8)。
const REC_HEADER_LEN: usize = 3;

/// S（同步）记录的载荷，用来在坏数据里重新对齐。
const SYNC_PAYLOAD: [u8; 8] = [0x2F, 0x73, 0x13, 0x20, 0x25, 0x0C, 0xBB, 0x12];

/// 嵌套类型展开的深度上限。正常日志最多两层；上限是为了让坏文件
/// （A 引用 B、B 又引用 A）停下来而不是把栈打穿。
const MAX_NEST_DEPTH: u8 = 8;

/// 单条记录的长度上限。pyulog 用它判定「记录头本身就是垃圾」：
/// 真实的 ULog 消息最大也就几百字节，一个 60 KB 的 size 一定是错位读到的字节。
const MAX_RECORD_SIZE: usize = 10_000;

/// F 记录里的一列：type_token（可能带 [N]）+ 字段名。
#[derive(Debug, Clone)]
struct RawField {
    type_token: String,
    name: String,
}

/// 格式名 → 原始字段列。
type Definitions = HashMap<String, Vec<RawField>>;

/// 一个 A 订阅：msg_id → 用哪个格式、多实例号、合法载荷宽度区间。
#[derive(Debug, Clone)]
struct Subscription {
    /// 最小载荷宽度：去掉尾部 _padding 之后的字段宽度和。
    min_len: u16,
    /// 最大载荷宽度：含尾部 _padding。PX4 有时写这些字节、有时不写。
    max_len: u16,
}

/// I/M/P/Q 的键值该往哪儿放。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KvSink {
    /// 放进 lf.info（值统一转字符串）。
    Info,
    /// 放进 lf.params（只要数值；转不成 f64 就丢）。
    Param,
    /// 解析出来但不用（Q 参数默认值：本 crate 不区分默认值与当前值）。
    Ignore,
}

/// 一个 I/M/P/Q 记录解析出来的键值。
struct KvEntry {
    key: String,
    /// 给人看的字符串形态。
    value: String,
    /// 数值形态；字符串/原始字节时为 None。
    num: Option<f64>,
}

/// 解析过程中的全部可变状态。
struct Parser {
    lf: LogFile,
    defs: Definitions,
    subs: HashMap<u16, Subscription>,
    /// msg_id → lf.formats 下标。
    positions: HashMap<u16, usize>,
    /// 基础消息名 → 已订阅的 (msg_id, multi_id)。用来在最后统一决定要不要加后缀。
    names: HashMap<String, Vec<(u16, u8)>>,
    params: BTreeMap<String, f64>,
    /// 最后一条数据记录的时间戳。O（dropout）记录本身不带时间，pyulog 用这个。
    last_time_us: u64,
}

impl Parser {
    fn new() -> Self {
        Self {
            lf: LogFile::with_kind(FileKind::Ulog),
            defs: HashMap::new(),
            subs: HashMap::new(),
            positions: HashMap::new(),
            names: HashMap::new(),
            params: BTreeMap::new(),
            last_time_us: 0,
        }
    }

    /// 记一次失步位置。只记第一次：后面的失步都是它的余波。
    fn note_desync(&mut self, at: usize) {
        if self.lf.stats.first_desync_at.is_none() {
            self.lf.stats.first_desync_at = Some(at as u64);
        }
    }

    /// 同名元信息取最后一次（和 pyulog 用 dict 的语义一致：后写的覆盖先写的）。
    fn push_info(&mut self, key: String, value: String) {
        if let Some(slot) = self.lf.info.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value;
        } else {
            self.lf.info.push((key, value));
        }
    }

    /// B Flag Bits：compat(8) + incompat(8) + appended_offsets(u64 LE × N)。
    ///
    /// 未知的 incompat 位意味着「后面的字节我读不懂」，继续解析只会产出看起来
    /// 正常、其实全错的数据，所以这里必须整份文件失败。
    ///
    /// 错误类型借用了 LogError::NotUlog：error.rs 不在本任务可改范围内，
    /// 而现有变体里只有它带「这份文件本解析器读不了」这一语义。
    fn handle_flags(&mut self, payload: &[u8], file_len: usize) -> Result<()> {
        let Some(incompat) = payload.get(8..16) else {
            // 连 16 字节都没有：定义不完整，按坏定义记一笔，继续（不猜）。
            self.lf.stats.malformed_fmt += 1;
            return Ok(());
        };
        let unknown = incompat[0] & !0x01 != 0 || incompat[1..].iter().any(|&b| b != 0);
        if unknown {
            return Err(LogError::NotUlog { scanned: file_len });
        }

        // 追加段（appended offsets）只有「数据被追加到文件尾部」时才非零。
        // 本 crate 不做分段拼接，但必须在 info 里留痕 —— 否则用户会以为日志
        // 只有前半段，而后半段的曲线「莫名消失」。
        let offsets: Vec<u64> = payload
            .get(16..)
            .unwrap_or(&[])
            .chunks_exact(8)
            .filter_map(le_u64)
            .filter(|&o| o != 0)
            .collect();
        if !offsets.is_empty() {
            let list = offsets
                .iter()
                .map(|o| o.to_string())
                .collect::<Vec<_>>()
                .join(",");
            self.push_info(
                "ulog_appended_offsets".to_string(),
                i18n::tr!(
                    "be.fw_log.ulog.appended_offsets_unparsed",
                    "list" => list
                ),
            );
        }
        Ok(())
    }

    /// F Format：载荷是一整个 NUL 结尾字符串 name:type name;type name;。
    ///
    /// 载荷里**没有** msg_size 字段（老文档有，pyulog 现在的实现没有）；
    /// 记录长度用不上它 —— 真实宽度是从格式串里逐字段算出来的。
    fn handle_format(&mut self, payload: &[u8]) {
        let text = cstr_lossy(payload);
        let Some((name, rest)) = text.split_once(':') else {
            // 没有 : 就不知道这串字节在说什么，记一笔然后跳过。
            self.lf.stats.malformed_fmt += 1;
            return;
        };
        let name = name.trim();
        if name.is_empty() {
            self.lf.stats.malformed_fmt += 1;
            return;
        }
        let mut fields = Vec::new();
        for part in rest.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let mut toks = part.split_whitespace();
            let (Some(type_token), Some(field_name)) = (toks.next(), toks.next()) else {
                // 只有类型没有名字的列是坏定义：猜名字没意义，而且整条格式的
                // 偏移都会因此不可信，直接丢弃这条 F。
                self.lf.stats.malformed_fmt += 1;
                return;
            };
            fields.push(RawField {
                type_token: type_token.to_string(),
                name: field_name.to_string(),
            });
        }
        if fields.is_empty() {
            self.lf.stats.malformed_fmt += 1;
            return;
        }
        self.defs.insert(name.to_string(), fields);
        self.lf.stats.fmt_records += 1;
        self.lf.stats.total_records += 1;
    }

    /// I/M/P/Q 共用的键值解析。base 是键值结构的起点
    /// （M 前面多一个 is_continued 字节，Q 前面多一个 default_types 字节）。
    ///
    /// M（multi info）的 is_continued 标记的是「同一条元信息被拆成了多段」。
    /// 本 crate 不拼接：info 是给排查用的键值表，同名取最后一次足够定位
    /// （pyulog 那边是 list-of-list，本 crate 的 info 是 Vec<(String,String)>，
    /// 硬塞进去只会让键重复、上层还得自己去重）。
    fn handle_kv(&mut self, payload: &[u8], base: usize, sink: KvSink) {
        let Some(entry) = read_key_value(payload, base) else {
            return;
        };
        match sink {
            KvSink::Info => {
                self.lf.stats.total_records += 1;
                self.push_info(entry.key, entry.value);
            }
            KvSink::Param => {
                self.lf.stats.total_records += 1;
                if let Some(v) = entry.num {
                    // 参数值转不成数值就没有「参数」语义，直接跳过（不要塞个 0 进去）。
                    self.params.insert(entry.key, v);
                }
            }
            KvSink::Ignore => {}
        }
    }

    /// A Add Logged Message：建立 msg_id → (格式名, multi_id) 的订阅。
    fn handle_add_logged(&mut self, payload: &[u8]) {
        let Some(&multi_id) = payload.first() else {
            return;
        };
        let Some(msg_id) = le_u16(payload.get(1..).unwrap_or(&[])) else {
            return;
        };
        let name = cstr_lossy(payload.get(3..).unwrap_or(&[]));
        if name.is_empty() {
            return;
        }
        let Some((fields, min_len, max_len, format_str)) = self.build_format(&name) else {
            // 引用了一个从未（或没能）定义的名字：没有字段布局就当没有这条订阅，
            // 之后该 msg_id 的数据记录会落进 unknown_type，报告里能看见。
            self.lf.stats.malformed_fmt += 1;
            return;
        };

        // 时间字段只认顶层 timestamp（展开后的名字里不含 .）。找不到就是 None ——
        // 上层拿到的 time_us 会是 0，这是「没有时间轴」，不是「时间是 0 点」。
        let time_field = fields.iter().position(|f| f.name == "timestamp");
        let columns = fields.iter().map(|f| f.name.clone()).collect();

        let fmt = Format {
            type_id: msg_id,
            // ULog 没有「声明长度」这一说：最小宽度就是记录宽度，两者必须相等。
            length: min_len,
            name: name.clone(),
            format: format_str,
            columns,
            fields,
            computed_length: min_len,
            unsupported: None,
            time_field,
            time_scale: 1,
        };
        let pos = self.lf.upsert_format(fmt);
        self.positions.insert(msg_id, pos);
        self.subs.insert(msg_id, Subscription { min_len, max_len });

        let list = self.names.entry(name).or_default();
        // 同一个 msg_id 被重新订阅（换名字或换实例）时，旧记录要摘掉，
        // 否则最后统一改名时会把它算成「两个实例」。
        list.retain(|(m, _)| *m != msg_id);
        list.push((msg_id, multi_id));
    }

    /// 把格式名展开成字段布局。返回 (字段, 最小宽度, 最大宽度, 还原格式串)。
    /// 返回 None 表示有未知字段类型 / 递归过深 / 宽度溢出 u16。
    fn build_format(&self, name: &str) -> Option<(Vec<FieldLayout>, u16, u16, String)> {
        let raw = self.defs.get(name)?;
        let mut flat: Vec<(String, FieldKind)> = Vec::new();
        if !flatten(&self.defs, name, "", &mut flat, 0) {
            return None;
        }

        let mut total: u32 = 0;
        for (_, kind) in &flat {
            total += u32::from(kind.size());
            if total > u32::from(u16::MAX) {
                // 字段宽度和超出 u16：FieldLayout.offset 是 u16，再算下去会截断。
                return None;
            }
        }

        // 尾部 _padding 是「可能存在的字节」，不是数据：从尾部往前剥。
        // 剥掉的部分仍留在 total 里，于是「最小宽度 < 记录宽度 <= 最大宽度」，
        // 中间这段就是合法 padding 区间。中间的 _padding 不能动 —— 它占的字节
        // 真实存在，后面的字段偏移全靠它对齐。
        let mut end = flat.len();
        while end > 0 && is_padding_field(&flat[end - 1].0) {
            end -= 1;
        }

        let mut fields = Vec::with_capacity(end);
        let mut offset: u16 = 0;
        for (field_name, kind) in &flat[..end] {
            fields.push(FieldLayout {
                name: field_name.clone(),
                kind: *kind,
                offset,
            });
            offset += kind.size();
        }

        let format_str = raw
            .iter()
            .map(|f| format!("{} {}", f.type_token, f.name))
            .collect::<Vec<_>>()
            .join(";");

        Some((fields, offset, total as u16, format_str))
    }

    /// D Data：u16 msg_id + 载荷。载荷末尾可能有 _padding，只保留最小宽度。
    fn handle_data(&mut self, payload: &[u8]) {
        let Some(msg_id) = le_u16(payload) else {
            self.lf.stats.truncated += 1;
            return;
        };
        let Some(sub) = self.subs.get(&msg_id).cloned() else {
            // 没订阅的 msg_id：整条记录的长度和字段都无从判断，只能记一笔跳过。
            self.lf.stats.unknown_type += 1;
            return;
        };
        let body = &payload[2..];
        if body.len() < sub.min_len as usize || body.len() > sub.max_len as usize {
            // 比最小宽度还短 / 比含 padding 还长：这条记录已经不可信。
            // 不能「尽量解析」—— 偏移一旦错位，曲线会画成噪声而用户看不出来。
            self.lf.stats.truncated += 1;
            return;
        }

        let time_us = self.timestamp_of(msg_id, body);
        if time_us > self.last_time_us {
            self.last_time_us = time_us;
        }
        // 尾部 padding 直接切掉：Message.len 必须等于 Format.length，
        // 否则上层按偏移取字段会读到 padding 里。
        let rec = &body[..sub.min_len as usize];
        self.lf.push_record(msg_id, time_us, rec);
    }

    /// 按订阅的 timestamp 字段偏移取 u64 时间戳。找不到就是 0。
    fn timestamp_of(&self, msg_id: u16, body: &[u8]) -> u64 {
        let Some(&pos) = self.positions.get(&msg_id) else {
            return 0;
        };
        let Some(fmt) = self.lf.formats.get(pos) else {
            return 0;
        };
        let Some(ti) = fmt.time_field else {
            return 0;
        };
        let Some(layout) = fmt.fields.get(ti) else {
            return 0;
        };
        le_u64(body.get(layout.offset as usize..).unwrap_or(&[])).unwrap_or(0)
    }

    /// L Logging：u8 level + u64 timestamp + 文本。
    fn handle_logging(&mut self, payload: &[u8]) {
        let (Some(&level), Some(ts)) = (payload.first(), le_u64(payload.get(1..).unwrap_or(&[])))
        else {
            return;
        };
        let text = cstr_lossy(payload.get(9..).unwrap_or(&[]));
        self.push_text(ts, level_of(level), text);
    }

    /// C Logging Tagged：u8 level + u16 tag + u64 timestamp + 文本。
    fn handle_logging_tagged(&mut self, payload: &[u8]) {
        let (Some(&level), Some(tag), Some(ts)) = (
            payload.first(),
            le_u16(payload.get(1..).unwrap_or(&[])),
            le_u64(payload.get(3..).unwrap_or(&[])),
        ) else {
            return;
        };
        let text = cstr_lossy(payload.get(11..).unwrap_or(&[]));
        // tag 拼在前部：同一段固件日志按 tag 分组，长文本里没 tag 根本认不出是谁说的。
        self.push_text(ts, level_of(level), format!("[tag {tag}] {text}"));
    }

    /// O Dropout：u16 duration_ms，没有自己的时间戳 —— 用上一条数据记录的时间。
    fn handle_dropout(&mut self, payload: &[u8]) {
        let Some(duration_ms) = le_u16(payload) else {
            return;
        };
        self.push_text(
            self.last_time_us,
            EventLevel::Warn,
            format!("dropout {duration_ms} ms"),
        );
    }

    /// R Remove Logged Message：u16 msg_id，摘掉订阅（之后的 D 会进 unknown_type）。
    fn handle_remove_logged(&mut self, payload: &[u8]) {
        let Some(msg_id) = le_u16(payload) else {
            return;
        };
        self.subs.remove(&msg_id);
        self.lf.stats.total_records += 1;
    }

    fn push_text(&mut self, time_us: u64, level: EventLevel, text: String) {
        self.lf.stats.total_records += 1;
        self.lf.text.push(TextEvent {
            time_us,
            level,
            text,
        });
    }

    /// 收尾：多实例改名、文本排序、参数落位。
    fn finish(mut self) -> LogFile {
        // 多实例命名放在最后统一做：A 记录是一条条来的，第一条来的时候
        // 还不知道后面有没有第二个实例，边读边定名一定会错。
        let names: Vec<(String, Vec<(u16, u8)>)> = self.names.drain().collect();
        for (base, list) in names {
            let multi = list.len() > 1;
            for (msg_id, multi_id) in list {
                if let Some(&pos) = self.positions.get(&msg_id)
                    && let Some(fmt) = self.lf.formats.get_mut(pos)
                {
                    fmt.name = if multi {
                        format!("{base}_{multi_id}")
                    } else {
                        base.clone()
                    };
                }
            }
        }

        // 文本按时间排序（稳定排序：同一时刻保持写入顺序）。
        self.lf.text.sort_by_key(|e| e.time_us);
        self.lf.params = std::mem::take(&mut self.params).into_iter().collect();
        self.lf
    }
}

/// 递归展开一个类型。prefix 是嵌套前缀（例如 sub. 或 sub[2].）。
///
/// 返回 false 表示遇到未知类型或递归过深，调用方必须丢弃整条格式：
/// 「部分展开」会让后面的字段偏移全部错位。
fn flatten(
    defs: &Definitions,
    type_name: &str,
    prefix: &str,
    out: &mut Vec<(String, FieldKind)>,
    depth: u8,
) -> bool {
    if depth > MAX_NEST_DEPTH {
        return false;
    }
    let Some(raw) = defs.get(type_name) else {
        return false;
    };
    for field in raw {
        let Some((base, count)) = split_array(&field.type_token) else {
            return false;
        };
        let full_name = format!("{prefix}{}", field.name);
        if base == "char" {
            // 字符串整块保留：展开成 N 个 int8 既没人用，还会把 columns 撑爆。
            if count > u16::MAX as u32 {
                return false;
            }
            out.push((full_name, FieldKind::Raw(count as u16)));
            continue;
        }
        if let Some(kind) = prim_kind(base) {
            if count == 1 {
                out.push((full_name, kind));
            } else {
                // 数值数组展开成 q[0] q[1] ...：上层按名字取曲线，数组名没有
                // 数值语义，只有展开之后 series("vehicle_attitude", "q[0]") 才成立。
                for i in 0..count {
                    out.push((format!("{full_name}[{i}]"), kind));
                }
            }
            continue;
        }
        // 嵌套类型：加一级前缀继续展开。
        if count == 1 {
            if !flatten(defs, base, &format!("{full_name}."), out, depth + 1) {
                return false;
            }
        } else {
            for i in 0..count {
                if !flatten(defs, base, &format!("{full_name}[{i}]."), out, depth + 1) {
                    return false;
                }
            }
        }
    }
    true
}

/// 把 float[4] 拆成 (float, 4)；没有数组后缀时 count = 1。
fn split_array(token: &str) -> Option<(&str, u32)> {
    let Some(open) = token.find('[') else {
        return Some((token, 1));
    };
    let rest = token.get(open + 1..)?;
    let close = rest.find(']')?;
    let count: u32 = rest.get(..close)?.trim().parse().ok()?;
    Some((token.get(..open)?, count))
}

/// ULog 的基本类型 → FieldKind。
///
/// bool 在 PX4 里就是 1 字节，和 uint8_t 同宽；char 单独出现（非数组）时
/// 也是 1 字节。返回 None 表示这不是基本类型 —— 调用方要按「嵌套类型」再试一次。
fn prim_kind(token: &str) -> Option<FieldKind> {
    Some(match token {
        "int8_t" => FieldKind::I8,
        "uint8_t" => FieldKind::U8,
        "int16_t" => FieldKind::I16,
        "uint16_t" => FieldKind::U16,
        "int32_t" => FieldKind::I32,
        "uint32_t" => FieldKind::U32,
        "int64_t" => FieldKind::I64,
        "uint64_t" => FieldKind::U64,
        "float" => FieldKind::F32,
        "double" => FieldKind::F64,
        "bool" | "char" => FieldKind::U8,
        _ => return None,
    })
}

/// 这个展开后的字段是不是 _padding。
///
/// 只看最后一段（. 之后）：嵌套类型内部的 padding 展开名是 sub._padding0[3]，
/// 它不是「本条消息的尾部 padding」，不能剥。
fn is_padding_field(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name);
    last.starts_with("_padding")
}

/// 解析一条 I/M/P/Q 的键值结构。
///
/// 结构：u8 key_len + "<type> <key>" + 值字节。值按类型解释：
/// char[N] 是字符串；基本类型读一个标量；其它（数组/未知）留原始字节。
fn read_key_value(payload: &[u8], base: usize) -> Option<KvEntry> {
    let key_len = usize::from(*payload.get(base)?);
    let key_start = base + 1;
    let key_end = key_start.checked_add(key_len)?;
    let key_raw = payload.get(key_start..key_end)?;
    let key_desc = String::from_utf8_lossy(key_raw);
    let mut toks = key_desc.split_whitespace();
    let type_token = toks.next()?;
    let key = toks.next()?.to_string();
    let val = payload.get(key_end..).unwrap_or(&[]);

    if type_token.starts_with("char[") {
        return Some(KvEntry {
            key,
            value: cstr_lossy(val),
            num: None,
        });
    }
    if let Some(kind) = prim_kind(type_token) {
        let need = kind.size() as usize;
        let rec = val.get(..need)?;
        let value = parse_value(kind, rec);
        let num = value.as_f64()?;
        return Some(KvEntry {
            key,
            value: number_to_string(num),
            num: Some(num),
        });
    }
    // 数组 / 未知类型：给十六进制。原始字节直接当字符串会产出乱码，
    // 而这里的目的只是「别丢信息，能人工核对」。
    Some(KvEntry {
        key,
        value: hex(val),
        num: None,
    })
}

/// 数值转字符串：整数不带 .0（参数表、版本号要能一眼看懂）。
fn number_to_string(v: f64) -> String {
    if v.is_finite() && v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// '0'..='7' → 级别。'0'..='3' 是错误，'4' 是告警，其余算信息。
fn level_of(level: u8) -> EventLevel {
    match level {
        b'0'..=b'3' => EventLevel::Error,
        b'4' => EventLevel::Warn,
        _ => EventLevel::Info,
    }
}

/// NUL 结尾字符串（也可以没有 NUL）。先截到第一个 NUL，再宽松解码。
fn cstr_lossy(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).trim_end().to_string()
}

fn le_u16(b: &[u8]) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(..2)?.try_into().ok()?))
}

fn le_u64(b: &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(..8)?.try_into().ok()?))
}

/// 从 from 开始找同步序列，返回它的起点。
fn find_sync(buf: &[u8], from: usize) -> Option<usize> {
    let tail = buf.get(from..)?;
    let needle = SYNC_PAYLOAD.as_slice();
    tail.windows(needle.len())
        .position(|w| w == needle)
        .map(|p| from + p)
}

/// 从内存缓冲区解析一份 ULog。
///
/// 与 DataFlash 的 parse_bytes 严格对称：坏数据只记统计，
/// 只有「文件头都不是 ULog」才返回 Err。
pub fn parse_bytes(buf: &[u8]) -> Result<LogFile> {
    if !buf.starts_with(MAGIC) || buf.len() < FILE_HEADER_LEN {
        return Err(LogError::NotUlog { scanned: buf.len() });
    }
    let version = buf[7];
    let start_timestamp = le_u64(&buf[8..FILE_HEADER_LEN]).unwrap_or(0);

    let mut p = Parser::new();
    p.push_info("ulog_version".to_string(), version.to_string());
    // 原值直接给，并注明单位：ULog 头里的起始时间是**微秒**的 unix 时间，
    // 有的固件写 0。上层要用它对齐真实墙钟时间，不能当秒用。
    p.push_info(
        "ulog_start_timestamp".to_string(),
        format!("{start_timestamp} us"),
    );

    let mut i = FILE_HEADER_LEN;
    let mut in_definitions = true;

    while i + REC_HEADER_LEN <= buf.len() {
        let Some(size) = le_u16(&buf[i..]) else {
            break;
        };
        let size = size as usize;
        let msg_type = buf[i + 2];
        let start = i + REC_HEADER_LEN;

        if size > MAX_RECORD_SIZE {
            // 记录头本身不可信（60 KB 的消息不存在）。当坏数据，靠同步序列重新对齐。
            p.lf.stats.unknown_type += 1;
            p.note_desync(i);
            let next = find_sync(buf, i + 1).map_or(i + 1, |pos| pos + SYNC_PAYLOAD.len());
            p.lf.stats.resync_bytes += (next - i) as u64;
            i = next;
            continue;
        }
        if start + size > buf.len() {
            // 掉电截断：尾部那条记录不完整。这是现实里最常见的情况，不是错误。
            p.lf.stats.truncated += 1;
            p.note_desync(i);
            break;
        }
        let payload = &buf[start..start + size];

        if in_definitions {
            match msg_type {
                b'B' => {
                    p.handle_flags(payload, buf.len())?;
                    i = start + size;
                    continue;
                }
                b'F' => {
                    p.handle_format(payload);
                    i = start + size;
                    continue;
                }
                b'I' => {
                    p.handle_kv(payload, 0, KvSink::Info);
                    i = start + size;
                    continue;
                }
                b'M' => {
                    p.handle_kv(payload, 1, KvSink::Info);
                    i = start + size;
                    continue;
                }
                b'P' => {
                    p.handle_kv(payload, 0, KvSink::Param);
                    i = start + size;
                    continue;
                }
                b'Q' => {
                    p.handle_kv(payload, 1, KvSink::Ignore);
                    i = start + size;
                    continue;
                }
                // 定义段的同步记录：跳过（它只对文件级对齐有意义）。
                b'S' => {
                    i = start + size;
                    continue;
                }
                // 定义段到此结束。**不前进**：这条记录本身是数据段内容，
                // 交给下面的数据段分支重新读，否则第一条 A 订阅会被吞掉。
                b'A' | b'L' | b'C' => {
                    in_definitions = false;
                    continue;
                }
                _ => {
                    // 定义段里的未知类型只跳过记录（长度是记录头给的，可信）。
                    // 这里不做同步扫描：一来长度可信，二来扫描会把后面的定义打散。
                    p.lf.stats.unknown_type += 1;
                    i = start + size;
                    continue;
                }
            }
        }

        match msg_type {
            b'D' => p.handle_data(payload),
            b'A' => p.handle_add_logged(payload),
            b'F' => p.handle_format(payload),
            b'I' => p.handle_kv(payload, 0, KvSink::Info),
            b'M' => p.handle_kv(payload, 1, KvSink::Info),
            b'P' => p.handle_kv(payload, 0, KvSink::Param),
            b'Q' => p.handle_kv(payload, 1, KvSink::Ignore),
            b'L' => p.handle_logging(payload),
            b'C' => p.handle_logging_tagged(payload),
            b'O' => p.handle_dropout(payload),
            // S 只是对齐标记，内容已经用来对齐了，本身不产出任何东西。
            b'S' => {}
            // 数据段里再出现 flag bits 没有意义（pyulog 也忽略它）。
            b'B' => {}
            // R Remove Logged Message：长度由记录头给出，只摘掉订阅即可。
            b'R' => p.handle_remove_logged(payload),
            _ => {
                // 未知 msg_type：记录头不可信，先扫同步序列，扫不到才一字节一字节退。
                p.lf.stats.unknown_type += 1;
                p.note_desync(i);
                let next = match find_sync(buf, i + 1) {
                    Some(pos) => pos + SYNC_PAYLOAD.len(),
                    None => i + 1,
                };
                p.lf.stats.resync_bytes += (next - i) as u64;
                i = next;
                continue;
            }
        }
        i = start + size;
    }

    // 末尾剩 1~2 字节（连记录头都不够）：同样是掉电截断，不是错误。
    if i < buf.len() {
        p.lf.stats.truncated += 1;
        p.note_desync(i);
    }

    Ok(p.finish())
}
