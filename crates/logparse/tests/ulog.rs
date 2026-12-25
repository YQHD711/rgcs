//! ULog 解析的集成测试。
//!
//! 分两层，和 tests/parse.rs 同一个约定：
//!
//! 1. **人工拼字节** —— 不依赖任何外部文件，把 B/F/I/M/P/Q/A/D/L/C/O/S 每种记录
//!    按 ULog 的二进制布局一条条拼出来，覆盖数组展开、嵌套类型、多实例命名、
//!    padding、失步重对齐、掉电截断。这是 CI 上唯一能跑的真相来源。
//! 2. **真实样本** —— data/logs/*.ulg 被 .gitignore 排除，文件不存在时**跳过**
//!    而不是失败；存在时必须解析出几十万条记录、几百个参数，并且曲线时间戳
//!    单调不减。

use std::path::{Path, PathBuf};

use logparse::ulog::{MAGIC, parse_bytes};
use logparse::{EventLevel, FieldKind, FieldValue, FileKind, LogFile};

/// ULog 的同步序列（S 记录载荷）。
const SYNC: [u8; 8] = [0x2F, 0x73, 0x13, 0x20, 0x25, 0x0C, 0xBB, 0x12];

// ---------------------------------------------------------------- 拼字节工具

/// 一条记录：u16 LE 载荷长度 + u8 类型 + 载荷。
fn rec(msg_type: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(3 + payload.len());
    v.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    v.push(msg_type);
    v.extend_from_slice(payload);
    v
}

/// 16 字节文件头。
fn file_header(version: u8, start_us: u64) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(MAGIC);
    v.push(version);
    v.extend_from_slice(&start_us.to_le_bytes());
    assert_eq!(v.len(), 16, "the file header must be 16 bytes");
    v
}

/// B Flag Bits：compat(8) + incompat(8) + appended_offsets(3×u64)。
fn flag_bits(incompat: [u8; 8], offsets: [u64; 3]) -> Vec<u8> {
    let mut v = vec![0u8; 8];
    v.extend_from_slice(&incompat);
    for o in offsets {
        v.extend_from_slice(&o.to_le_bytes());
    }
    rec(b'B', &v)
}

/// F Format：载荷就是一整个 name:type name;type name 字符串。
fn format_msg(def: &str) -> Vec<u8> {
    rec(b'F', def.as_bytes())
}

/// I/M/P/Q 的键值结构：u8 key_len + "<type> <key>" + 值字节。
fn kv_payload(type_and_key: &str, value: &[u8]) -> Vec<u8> {
    let key = type_and_key.as_bytes();
    let mut v = vec![key.len() as u8];
    v.extend_from_slice(key);
    v.extend_from_slice(value);
    v
}

fn info_msg(type_and_key: &str, value: &[u8]) -> Vec<u8> {
    rec(b'I', &kv_payload(type_and_key, value))
}

fn param_msg(type_and_key: &str, value: &[u8]) -> Vec<u8> {
    rec(b'P', &kv_payload(type_and_key, value))
}

/// A Add Logged Message：u8 multi_id + u16 msg_id + 名字。
fn add_logged(multi_id: u8, msg_id: u16, name: &str) -> Vec<u8> {
    let mut v = vec![multi_id];
    v.extend_from_slice(&msg_id.to_le_bytes());
    v.extend_from_slice(name.as_bytes());
    rec(b'A', &v)
}

/// D Data：u16 msg_id + 载荷。
fn data_record(msg_id: u16, body: &[u8]) -> Vec<u8> {
    let mut v = msg_id.to_le_bytes().to_vec();
    v.extend_from_slice(body);
    rec(b'D', &v)
}

/// att 记录的载荷（按下面的 F 定义，最小宽度 36 字节）。
///
/// 布局：timestamp(u64,0) q[0..3](f32,8/12/16/20) sub.a(u32,24)
///       sub.b[0](f32,28) sub.b[1](f32,32) | _padding0[2](36,37)
fn att_body(time_us: u64, q: [f32; 4], nested_a: u32, nested_b: [f32; 2]) -> Vec<u8> {
    let mut v = time_us.to_le_bytes().to_vec();
    for x in q {
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.extend_from_slice(&nested_a.to_le_bytes());
    for x in nested_b {
        v.extend_from_slice(&x.to_le_bytes());
    }
    v
}

/// 合成日志：覆盖定义段与数据段的**全部**记录类型。
fn synthetic_log() -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend(file_header(1, 1_700_000_000_000_000));

    // B：未知 incompat 位不能有，追加段偏移非零（应写进 info 而不是被吞掉）
    buf.extend(flag_bits([0; 8], [0, 4096, 0]));

    // F：嵌套类型 + 主类型（含数值数组、字符串字段、尾部 padding）
    buf.extend(format_msg("inner:uint32_t a;float[2] b;"));
    buf.extend(format_msg(
        "att:uint64_t timestamp;float[4] q;inner sub;uint8_t[2] _padding0;",
    ));
    // 单实例的格式：名字必须保持原名，不能被加后缀
    buf.extend(format_msg("single:uint64_t timestamp;float x;"));
    // 自带 char[N] 字段的格式（不展开，整块 Raw）
    buf.extend(format_msg("named:uint64_t timestamp;char[6] tag;"));

    // I：字符串 / 无符号整数
    buf.extend(info_msg("char[12] sys_name", b"PX4TEST"));
    buf.extend(info_msg(
        "uint32_t ver_sw_release",
        &0x0102_03FFu32.to_le_bytes(),
    ));
    // M：multi info（is_continued 字节 + 同样的键值结构）
    let mut multi = vec![0u8];
    multi.extend(kv_payload("char[6] multi_key", b"first"));
    buf.extend(rec(b'M', &multi));
    let mut multi2 = vec![1u8];
    multi2.extend(kv_payload("char[6] multi_key", b"second"));
    buf.extend(rec(b'M', &multi2));
    // Q：参数默认值（本 crate 不区分默认值，忽略但必须不破坏流）
    let mut default_param = vec![0x01u8];
    default_param.extend(kv_payload("float MPC_XY_P", &1.25f32.to_le_bytes()));
    buf.extend(rec(b'Q', &default_param));

    // P：参数
    buf.extend(param_msg("float MPC_XY_P", &1.5f32.to_le_bytes()));
    buf.extend(param_msg("int32_t SYS_ID", &42i32.to_le_bytes()));

    // A：att 有两个实例（msg 7 / 8），single 与 named 各一个
    buf.extend(add_logged(0, 7, "att"));
    // multi_id 必须不同：同一个 multi_id 出现两次只能算一条订阅被覆盖
    buf.extend(add_logged(1, 8, "att"));
    buf.extend(add_logged(0, 9, "single"));
    buf.extend(add_logged(0, 10, "named"));

    // D：第一条带尾部 padding（38 字节 > 最小 36），第二条不带。
    // 两种写法 PX4 都真的会写，解析器必须都接受，并且把 padding 切掉。
    let mut padded = att_body(1_000_000, [1.0, 2.0, 3.0, 4.0], 7, [1.5, -2.5]);
    padded.extend_from_slice(&[0xAA, 0xBB]);
    assert_eq!(padded.len(), 38);
    buf.extend(data_record(7, &padded));
    buf.extend(data_record(
        7,
        &att_body(1_020_000, [1.5, 2.5, 3.5, 4.5], 8, [2.5, -3.5]),
    ));
    // 第二个实例（同名不同 msg_id）
    buf.extend(data_record(
        8,
        &att_body(1_040_000, [0.0, 0.0, 0.0, 1.0], 9, [0.0, 0.0]),
    ));
    // 单实例消息：两条，用来验证 series 与时间戳
    for (ts, x) in [(1_100_000u64, 10.0f32), (1_120_000, 12.5)] {
        let mut body = ts.to_le_bytes().to_vec();
        body.extend_from_slice(&x.to_le_bytes());
        buf.extend(data_record(9, &body));
    }
    // char[6] 字段：整块 Raw，按 C 字符串取
    let mut named = 1_200_000u64.to_le_bytes().to_vec();
    named.extend_from_slice(b"ab\0\0\0\0");
    buf.extend(data_record(10, &named));

    // S：同步记录（数据段里每隔一段就有一条）
    buf.extend(rec(b'S', &SYNC));

    // L：级别字符 '4' = Warn，'1' = Error
    let mut log = vec![b'4'];
    log.extend_from_slice(&1_500_000u64.to_le_bytes());
    log.extend_from_slice(b"low battery");
    buf.extend(rec(b'L', &log));

    let mut log2 = vec![b'1'];
    log2.extend_from_slice(&1_600_000u64.to_le_bytes());
    log2.extend_from_slice(b"critical");
    buf.extend(rec(b'L', &log2));

    // C：带 tag 的日志
    let mut tagged = vec![b'2'];
    tagged.extend_from_slice(&9u16.to_le_bytes());
    tagged.extend_from_slice(&1_700_000u64.to_le_bytes());
    tagged.extend_from_slice(b"tagged err");
    buf.extend(rec(b'C', &tagged));

    // O：dropout（12 ms），时间取上一条数据记录的时间
    buf.extend(rec(b'O', &12u16.to_le_bytes()));

    buf
}

// ---------------------------------------------------------------- 合成日志

#[test]
fn synthetic_log_parses_every_record_type() {
    let buf = synthetic_log();
    let lf: LogFile = parse_bytes(&buf).expect("the synthetic stream must parse");

    assert_eq!(lf.kind, FileKind::Ulog);
    assert_eq!(
        lf.stats.unknown_type, 0,
        "the synthetic stream should have no unknown types: {:?}",
        lf.stats
    );
    assert_eq!(
        lf.stats.resync_bytes, 0,
        "the synthetic stream should not lose sync: {:?}",
        lf.stats
    );
    assert_eq!(
        lf.stats.truncated, 0,
        "the synthetic stream should not be truncated: {:?}",
        lf.stats
    );
    assert_eq!(
        lf.stats.malformed_fmt, 0,
        "all synthetic stream definitions are valid"
    );

    // 格式表：att 的两个实例 + single + named。
    // inner 只是嵌套类型，没有 A 订阅，所以不该单独占一条格式。
    assert_eq!(lf.stats.fmt_records, 4, "number of F records");
    assert_eq!(
        lf.formats.len(),
        4,
        "the format table is built from subscriptions"
    );
    assert!(
        lf.format_by_name("inner").is_none(),
        "a nested type without a subscription must not appear in the format table"
    );
}

#[test]
fn arrays_are_expanded_and_nested_types_are_flattened() {
    let buf = synthetic_log();
    let lf = parse_bytes(&buf).unwrap();

    // att 有两个实例 → 都加 _<multi_id> 后缀；基础名不再存在
    assert!(
        lf.format_by_name("att").is_none(),
        "multi-instance messages must not keep the bare name"
    );
    let att = lf.format_by_name("att_0").expect("att_0 must exist");
    assert_eq!(att.type_id, 7);
    assert_eq!(att.name, "att_0");

    // 列名：timestamp + q[0..3] + 嵌套展开 sub.a / sub.b[0..1]
    assert_eq!(
        att.columns,
        vec![
            "timestamp",
            "q[0]",
            "q[1]",
            "q[2]",
            "q[3]",
            "sub.a",
            "sub.b[0]",
            "sub.b[1]",
        ],
        "arrays must be expanded, nesting flattened, and trailing padding must not enter columns"
    );

    // 偏移：timestamp(0,8) q(8,12,16,20) sub.a(24) sub.b(28,32)
    let offsets: Vec<u16> = att.fields.iter().map(|f| f.offset).collect();
    assert_eq!(offsets, vec![0, 8, 12, 16, 20, 24, 28, 32]);
    assert_eq!(att.fields[0].kind, FieldKind::U64);
    assert_eq!(att.fields[5].kind, FieldKind::U32);

    // 最小宽度 36（尾部 2 字节 _padding 不算），最大宽度 38，两者不同才说明
    // 我们真的把 padding 认出来了而不是碰巧相等
    assert_eq!(att.length, 36, "length must be the minimum width");
    assert_eq!(
        att.computed_length, att.length,
        "ULog does not declare a length"
    );
    assert_eq!(
        att.time_field,
        Some(0),
        "the time field is the top-level timestamp"
    );
    assert_eq!(att.time_scale, 1);
    assert_eq!(
        att.format,
        "uint64_t timestamp;float[4] q;inner sub;uint8_t[2] _padding0"
    );

    // 第二条记录的字段值逐条核对（数组展开后能按名字取）
    let m7 = lf
        .messages
        .iter()
        .find(|m| m.type_id == 7)
        .expect("msg 7 must have records");
    assert_eq!(
        m7.len, 36,
        "record length must equal the minimum width (padding is cut off)"
    );
    assert_eq!(m7.time_us, 1_000_000);
    assert_eq!(lf.field(m7, "timestamp"), Some(FieldValue::I64(1_000_000)));
    assert_eq!(lf.field(m7, "q[0]"), Some(FieldValue::F64(1.0)));
    assert_eq!(lf.field(m7, "q[3]"), Some(FieldValue::F64(4.0)));
    assert_eq!(
        lf.field(m7, "sub.a"),
        Some(FieldValue::I64(7)),
        "nested type fields must be retrievable by their prefixed names"
    );
    assert_eq!(lf.field(m7, "sub.b[1]"), Some(FieldValue::F64(-2.5)));
}

#[test]
fn padding_is_tolerated_and_stripped() {
    let buf = synthetic_log();
    let lf = parse_bytes(&buf).unwrap();
    let att = lf.format_by_name("att_0").unwrap();

    // 第一条带 2 字节 padding、第二条不带，两条都必须收下
    let lens: Vec<u16> = lf
        .messages
        .iter()
        .filter(|m| m.type_id == att.type_id)
        .map(|m| m.len)
        .collect();
    assert_eq!(
        lens,
        vec![36, 36],
        "padding must be cut, so both records have the same length"
    );

    // padding 不能被当成字段读出来：q[3] 之后就是 sub.a
    let m = lf.messages.iter().find(|m| m.type_id == 7).unwrap();
    assert_eq!(
        att.fields.last().unwrap().offset as usize + 4,
        36,
        "the tail of the last field must end exactly at the minimum width"
    );
    assert!(lf.field(m, "_padding0").is_none(), "padding is not a field");
}

#[test]
fn timestamp_series_is_monotonic_and_named_fields_work() {
    let buf = synthetic_log();
    let lf = parse_bytes(&buf).unwrap();

    // 单实例消息保持原名（用户认的是 single，不是 single_0）
    assert!(lf.format_by_name("single").is_some());
    let xs = lf.series("single", "x");
    assert_eq!(xs, vec![(1_100_000, 10.0), (1_120_000, 12.5)]);

    // char[6] 是整块原始字节，不是 6 个字段
    let named = lf.format_by_name("named").unwrap();
    assert_eq!(named.fields.len(), 2, "char[6] occupies only one field");
    assert_eq!(named.fields[1].kind, FieldKind::Raw(6));
    let m = lf
        .messages
        .iter()
        .find(|m| m.type_id == named.type_id)
        .unwrap();
    let tag = lf
        .field(m, "tag")
        .expect("the tag field must be retrievable");
    assert_eq!(tag.as_str().as_deref(), Some("ab"));
    assert!(matches!(tag, FieldValue::Bytes(_)), "char[N] yields Bytes");
}

#[test]
fn multi_instance_names_are_suffixed() {
    let buf = synthetic_log();
    let lf = parse_bytes(&buf).unwrap();

    let zero = lf.format_by_name("att_0").expect("att_0");
    let one = lf.format_by_name("att_1").expect("att_1");
    assert_eq!(zero.type_id, 7);
    assert_eq!(one.type_id, 8);
    // 基础名不能残留：否则 format_by_name 会命中其中一个实例，用户以为在取全部
    assert!(lf.format_by_name("att").is_none());

    // 实例 1 的曲线只有一条记录，且值对得上
    assert_eq!(lf.series("att_1", "q[0]"), vec![(1_040_000, 0.0)]);
    assert_eq!(lf.count_of("att_0"), 2);
}

#[test]
fn info_params_and_text_events_land_in_the_right_places() {
    let buf = synthetic_log();
    let lf = parse_bytes(&buf).unwrap();

    let info = |k: &str| {
        lf.info
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
    };
    // 文件头补的两条
    assert_eq!(info("ulog_version").as_deref(), Some("1"));
    assert!(
        info("ulog_start_timestamp")
            .unwrap()
            .starts_with("1700000000000000"),
        "the start timestamp must carry the raw value + unit"
    );
    // I 记录
    assert_eq!(info("sys_name").as_deref(), Some("PX4TEST"));
    assert_eq!(info("ver_sw_release").as_deref(), Some("16909311"));
    // M 记录（同名取最后一次）
    assert_eq!(info("multi_key").as_deref(), Some("second"));
    // B 记录的追加段必须留痕
    assert!(
        info("ulog_appended_offsets").is_some(),
        "the appended segment offset must be recorded in info: {:?}",
        lf.info
    );

    // 参数：Q 的默认值不进参数表，P 的进；按名字排序
    assert_eq!(
        lf.params,
        vec![("MPC_XY_P".to_string(), 1.5), ("SYS_ID".to_string(), 42.0)],
        "the parameter table must contain only the values from P records"
    );

    // 文本事件：级别 + 顺序（排序后按时间单调不减）
    let texts: Vec<(u64, EventLevel, &str)> = lf
        .text
        .iter()
        .map(|e| (e.time_us, e.level, e.text.as_str()))
        .collect();
    // dropout 自己的时间取"上一条数据记录的时间"（1_200_000），所以排最前；
    // '1' 是 Error、'4' 是 Warn、'2' 是 Error，级别的分档逐条对得上。
    assert_eq!(
        texts,
        vec![
            (1_200_000, EventLevel::Warn, "dropout 12 ms"),
            (1_500_000, EventLevel::Warn, "low battery"),
            (1_600_000, EventLevel::Error, "critical"),
            (1_700_000, EventLevel::Error, "[tag 9] tagged err"),
        ]
    );
    assert_eq!(lf.text.len(), 4);
    let times: Vec<u64> = lf.text.iter().map(|e| e.time_us).collect();
    let mut sorted = times.clone();
    sorted.sort_unstable();
    assert_eq!(times, sorted, "text must be sorted by time");
}

#[test]
fn unknown_type_resyncs_on_sync_marker() {
    let mut buf = file_header(1, 0);
    buf.extend(format_msg("single:uint64_t timestamp;float x;"));
    buf.extend(add_logged(0, 1, "single"));
    let mut body = 100u64.to_le_bytes().to_vec();
    body.extend_from_slice(&1.0f32.to_le_bytes());
    buf.extend(data_record(1, &body));

    // 一条类型未知的记录（长度未知于解析器而言，只能靠同步序列重新对齐）
    buf.extend(rec(b'X', b"junk"));
    buf.extend(rec(b'S', &SYNC));
    let mut body2 = 200u64.to_le_bytes().to_vec();
    body2.extend_from_slice(&2.0f32.to_le_bytes());
    buf.extend(data_record(1, &body2));

    let lf = parse_bytes(&buf).expect("an unknown type must not fail the whole log");
    assert!(lf.stats.unknown_type >= 1, "unknown types must be counted");
    assert!(lf.stats.resync_bytes > 0, "resync must be counted");
    assert!(lf.stats.first_desync_at.is_some());
    assert_eq!(
        lf.series("single", "x"),
        vec![(100, 1.0), (200, 2.0)],
        "records after the sync sequence must still be parsed"
    );
}

#[test]
fn corrupt_data_record_is_skipped_not_fatal() {
    let mut buf = file_header(1, 0);
    buf.extend(format_msg("single:uint64_t timestamp;float x;"));
    buf.extend(add_logged(0, 1, "single"));
    let mut good = 100u64.to_le_bytes().to_vec();
    good.extend_from_slice(&1.0f32.to_le_bytes());
    buf.extend(data_record(1, &good));
    // 比最小宽度（12）短：不可信，必须丢弃并计数
    buf.extend(data_record(1, &[0u8; 5]));
    // 未订阅的 msg_id
    buf.extend(data_record(99, &good));
    buf.extend(data_record(1, &good));

    let lf = parse_bytes(&buf).unwrap();
    assert_eq!(
        lf.count_of("single"),
        2,
        "neither malformed nor unsubscribed records may enter the series"
    );
    assert_eq!(
        lf.stats.truncated, 1,
        "records that are too short must count as truncated"
    );
    assert_eq!(
        lf.stats.unknown_type, 1,
        "an unsubscribed msg_id must count as unknown_type"
    );
}

#[test]
fn truncated_tail_returns_ok_with_stats() {
    let full = synthetic_log();
    // 砍掉最后 7 字节：最后那条 O 记录不完整
    let cut = &full[..full.len() - 7];
    let lf = parse_bytes(cut).expect("power-loss truncation is not an error");
    assert!(
        lf.stats.truncated > 0,
        "truncation must be counted: {:?}",
        lf.stats
    );
    // 前面的记录必须完好
    assert!(lf.format_by_name("single").is_some());
    assert_eq!(lf.count_of("att_0"), 2);
}

#[test]
fn unknown_incompat_flag_is_rejected() {
    let mut buf = file_header(1, 0);
    // incompat[0] 里除了"有追加数据"(0x01) 之外还有别的位 —— 后面的字节读不懂
    buf.extend(flag_bits([0x02, 0, 0, 0, 0, 0, 0, 0], [0; 3]));
    buf.extend(format_msg("single:uint64_t timestamp;float x;"));

    let err = parse_bytes(&buf).unwrap_err();
    assert!(
        matches!(err, logparse::LogError::NotUlog { .. }),
        "unknown incompat bits must be rejected: {err:?}"
    );
}

#[test]
fn recursive_type_definitions_do_not_hang() {
    let mut buf = file_header(1, 0);
    // A 里套 B、B 里又套 A：坏文件能构造出这种环
    buf.extend(format_msg("loop_a:loop_b x;"));
    buf.extend(format_msg("loop_b:loop_a y;"));
    buf.extend(add_logged(0, 1, "loop_a"));
    buf.extend(rec(b'S', &SYNC));

    let lf = parse_bytes(&buf).expect("a malformed definition must not panic");
    assert_eq!(
        lf.stats.malformed_fmt, 1,
        "excessive recursion must be recorded as a malformed definition"
    );
    assert!(lf.format_by_name("loop_a").is_none());
}

#[test]
fn malformed_format_without_colon_is_counted() {
    let mut buf = file_header(1, 0);
    buf.extend(format_msg("this-is-not-a-format-definition"));
    buf.extend(format_msg("single:uint64_t timestamp;float x;"));
    buf.extend(add_logged(0, 1, "single"));
    let mut body = 5u64.to_le_bytes().to_vec();
    body.extend_from_slice(&0.5f32.to_le_bytes());
    buf.extend(data_record(1, &body));

    let lf = parse_bytes(&buf).unwrap();
    assert_eq!(lf.stats.malformed_fmt, 1);
    assert_eq!(lf.series("single", "x"), vec![(5, 0.5)]);
}

#[test]
fn not_a_ulog_file_is_an_error() {
    let err = parse_bytes(b"this is not a ulog file at all").unwrap_err();
    assert!(matches!(err, logparse::LogError::NotUlog { .. }));
    // 魔数对但只有 8 字节（没有完整的文件头）
    let err = parse_bytes(&MAGIC[..7]).unwrap_err();
    assert!(matches!(err, logparse::LogError::NotUlog { .. }));
}

// ---------------------------------------------------------------- 真实样本

/// 一份真机日志要满足的公共断言。
fn check_real_sample(path: &Path) -> bool {
    if !path.exists() {
        eprintln!(
            "SKIP: {} does not exist (data/logs is excluded by .gitignore)",
            path.display()
        );
        return false;
    }
    let buf = std::fs::read(path).expect("read sample");
    let t0 = std::time::Instant::now();
    let lf = parse_bytes(&buf).expect("the real flight log must parse");
    let elapsed = t0.elapsed();

    println!(
        "--- {} ({:.2} MB) ---",
        path.display(),
        buf.len() as f64 / 1e6
    );
    println!(
        "time {:?} | formats {} | data records {} | total records {} | params {} | text {}",
        elapsed,
        lf.formats.len(),
        lf.stats.data_records,
        lf.stats.total_records,
        lf.params.len(),
        lf.text.len()
    );
    println!(
        "stats: resync={} unknown_type={} truncated={} malformed_fmt={} desync_at={:?}",
        lf.stats.resync_bytes,
        lf.stats.unknown_type,
        lf.stats.truncated,
        lf.stats.malformed_fmt,
        lf.stats.first_desync_at
    );
    print!("Top 8 messages (by count):");
    for (name, n) in lf.message_counts().iter().take(8) {
        print!(" {name}={n}");
    }
    println!();

    assert_eq!(lf.kind, FileKind::Ulog);
    assert_eq!(lf.kind.autopilot(), "PX4");
    assert!(
        lf.stats.data_records > 1000,
        "{} has only {} data records",
        path.display(),
        lf.stats.data_records
    );
    // 真机日志不该失步：失步说明我们算错了记录宽度
    assert_eq!(
        lf.stats.resync_bytes,
        0,
        "{} lost sync; record width is miscalculated: {:?}",
        path.display(),
        lf.stats
    );
    assert_eq!(
        lf.stats.unknown_type,
        0,
        "{} has unknown types: {:?}",
        path.display(),
        lf.stats
    );
    assert_eq!(
        lf.stats.malformed_fmt,
        0,
        "{} has malformed format definitions: {:?}",
        path.display(),
        lf.stats
    );

    // 任务点名的三个消息至少有 2 个
    let wanted = ["vehicle_attitude", "sensor_combined", "battery_status"];
    let present = wanted
        .iter()
        .filter(|n| lf.format_by_name(n).is_some() && lf.count_of(n) > 0)
        .count();
    assert!(
        present >= 2,
        "{} has only {present} of the three named messages: {:?}",
        path.display(),
        lf.message_counts().iter().take(10).collect::<Vec<_>>()
    );

    // 元信息与参数
    let info_has = |k: &str| lf.info.iter().any(|(key, _)| key == k);
    assert!(
        info_has("ver_sw") || info_has("sys_name"),
        "{} is missing ver_sw / sys_name: {:?}",
        path.display(),
        lf.info.iter().map(|(k, _)| k).collect::<Vec<_>>()
    );
    assert!(
        info_has("ver_sw") || info_has("sys_hw"),
        "{} is missing ver_sw / sys_hw",
        path.display()
    );
    assert!(
        lf.params.len() > 100,
        "{} only parsed {} parameters",
        path.display(),
        lf.params.len()
    );

    // 曲线：vehicle_attitude 的 q[0] 必须非空、时间戳单调不减
    let att = lf
        .format_by_name("vehicle_attitude")
        .expect("vehicle_attitude must exist");
    assert_eq!(
        att.name, "vehicle_attitude",
        "single-instance messages must not get a _<multi_id> suffix"
    );
    assert!(
        att.time_field.is_some(),
        "vehicle_attitude must have a timestamp"
    );
    let q0 = lf.series("vehicle_attitude", "q[0]");
    assert!(
        q0.len() > 10,
        "{} has only {} q[0] entries",
        path.display(),
        q0.len()
    );
    for pair in q0.windows(2) {
        assert!(
            pair[1].0 >= pair[0].0,
            "{} q[0] timestamps go backwards: {:?} -> {:?}",
            path.display(),
            pair[0],
            pair[1]
        );
    }
    // 姿态四元数应当归一（数量级检查：能抓住"字段偏移错位"这类错误）
    let norm = q0[0].1;
    assert!(
        norm.abs() <= 1.5,
        "{} q[0] first entry = {norm}; the field offset may be wrong",
        path.display()
    );

    // 文本事件必须存在且时间单调不减
    assert!(
        !lf.text.is_empty(),
        "{} should have at least one boot message",
        path.display()
    );
    let times: Vec<u64> = lf.text.iter().map(|e| e.time_us).collect();
    let mut sorted = times.clone();
    sorted.sort_unstable();
    assert_eq!(
        times,
        sorted,
        "{} text timestamps must be non-decreasing",
        path.display()
    );

    // 每条记录的宽度必须和格式表对得上（padding 已切掉）
    for m in &lf.messages {
        let f = lf.format_of(m).expect("every record must have a format");
        assert_eq!(
            m.len,
            f.length,
            "{}: {} record width {} does not match format {}",
            path.display(),
            f.name,
            m.len,
            f.length
        );
    }
    true
}

/// 和 pyulog 的读数交叉核对。
///
/// 这一条是「字段偏移对不对」的硬证据：偏移错一个字节，q[0] 就会变成
/// q[1] 或者一个浮点垃圾值，参数值也会整体错位。参考值取自
/// pyulog 0.9 解析同一个文件的结果。
#[test]
fn real_sample_matches_pyulog_reference_values() {
    let path = real_path("sample.ulg");
    if !path.exists() {
        eprintln!("SKIP: {} does not exist", path.display());
        return;
    }
    let lf = parse_bytes(&std::fs::read(&path).unwrap()).unwrap();
    let q0 = lf.series("vehicle_attitude", "q[0]");
    assert_eq!(
        q0[0].0, 112_574_307,
        "timestamp of the first vehicle_attitude"
    );
    assert!(
        (q0[0].1 - 0.954_590_6).abs() < 1e-6,
        "q[0] first entry = {}, pyulog has 0.9545906",
        q0[0].1
    );
    assert_eq!(q0.len(), 6461, "vehicle_attitude count matches pyulog");

    let p = lf
        .params
        .iter()
        .find(|(k, _)| k == "MPC_XY_P")
        .map(|(_, v)| *v)
        .expect("MPC_XY_P must exist");
    assert!((p - 0.95).abs() < 1e-6, "MPC_XY_P = {p}, pyulog has 0.95");

    // 另一份日志的另一个消息（换个字段顺序，防止「正好对齐」的巧合）
    let path = real_path("px4-log40.ulg");
    if !path.exists() {
        return;
    }
    let lf = parse_bytes(&std::fs::read(&path).unwrap()).unwrap();
    let gyro = lf.series("sensor_combined", "gyro_rad[0]");
    assert_eq!(gyro[0].0, 613_441_855);
    assert!(
        (gyro[0].1 - (-0.002_826_927)).abs() < 1e-7,
        "gyro_rad[0] first entry = {}, pyulog has -0.002826927",
        gyro[0].1
    );
}

#[test]
fn real_sample_ulog_parses() {
    if !check_real_sample(&real_path("sample.ulg")) {
        return;
    }
    let buf = std::fs::read(real_path("sample.ulg")).unwrap();
    let lf = parse_bytes(&buf).unwrap();
    assert_eq!(lf.kind, FileKind::Ulog);

    // 截断到 60%：掉电日志是最常见的现实样本，必须能返回 Ok 且不 panic
    let cut = &buf[..buf.len() * 6 / 10];
    let part = parse_bytes(cut).expect("a truncated sample must still return Ok");
    println!(
        "after 60% truncation: data records {} | truncated {} | unknown_type {}",
        part.stats.data_records, part.stats.truncated, part.stats.unknown_type
    );
    assert!(
        part.stats.truncated > 0 || !part.messages.is_empty(),
        "a truncated sample must parse at least the first half: {:?}",
        part.stats
    );
    assert!(part.stats.data_records > 100);
    // 截断之后仍然不能出现"宽度算错"的迹象
    assert_eq!(part.stats.resync_bytes, 0, "{:?}", part.stats);
}

#[test]
fn real_px4_logs_parse() {
    for name in ["px4-log11.ulg", "px4-log40.ulg"] {
        check_real_sample(&real_path(name));
    }
}

fn real_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../data/logs")
        .join(name)
}

#[test]
fn roll_target_reads_quaternion_and_legacy_scalar() {
    let topic = "vehicle_attitude_setpoint";
    for (fields, values) in [
        ("float[4] q_d;", vec![1_f32, 1., 0., 0.]),
        ("float roll_body;", vec![std::f32::consts::FRAC_PI_2]),
        (
            "float[4] q_d;float roll_body;",
            vec![0., 0., 0., 0., std::f32::consts::FRAC_PI_2],
        ),
    ] {
        let mut bytes = file_header(1, 0);
        bytes.extend(format_msg(&format!("{topic}:uint64_t timestamp;{fields}")));
        bytes.extend(add_logged(0, 1, topic));
        let mut body = 123_u64.to_le_bytes().to_vec();
        body.extend(values.into_iter().flat_map(f32::to_le_bytes));
        bytes.extend(data_record(1, &body));
        let log = parse_bytes(&bytes).unwrap();
        let target = logparse::mapping::roll_setpoint_rad(&log);
        assert_eq!(target[0].0, 123);
        assert!((target[0].1 - std::f64::consts::FRAC_PI_2).abs() < 1e-6);
    }
}
