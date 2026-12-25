//! logparse 的集成测试。
//!
//! 分两层：
//! 1. **人工构造的字节流**——不依赖任何外部文件，把 FMT + 记录按 2009 年的
//!    二进制布局一条条拼出来，验证"格式表建立、字段偏移、缩放、未知 type 跳过、
//!    末尾截断"这些行为。这是唯一能在 CI 上跑的真相来源。
//! 2. **真实样本**——`data/logs/sample.bin` 被 .gitignore 排除，所以文件不存在
//!    时**跳过**而不是失败；存在时必须解析出非零的 ATT/IMU/GPS/BAT 条数。

use std::path::PathBuf;

use logparse::{FieldValue, Format, parse_bytes, parse_file};

/// 拼一条 FMT 记录（89 字节：3 字节头 + 86 字节载荷）。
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
    assert_eq!(v.len(), 89, "an FMT record must be 89 bytes");
    v
}

/// 拼一条 ATT 记录：Q(TimeUS) f(DesRoll) f(Roll) f(DesPitch) f(Pitch) f(DesYaw) f(Yaw) B(AEKF)
fn att_record(
    time_us: u64,
    des_roll: f32,
    roll: f32,
    des_pitch: f32,
    pitch: f32,
    yaw: f32,
) -> Vec<u8> {
    let type_id = 0x20u8;
    let mut v = vec![0xA3, 0x95, type_id];
    v.extend_from_slice(&time_us.to_le_bytes());
    for x in [des_roll, roll, des_pitch, pitch, 0.0f32, yaw] {
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.push(1); // AEKF
    assert_eq!(v.len(), 36, "an ATT record must be 36 bytes (QffffffB)");
    v
}

fn built_log() -> Vec<u8> {
    let mut buf = Vec::new();
    // FMT 定义 FMT 自己（真实日志第一条就是它，自举）
    buf.extend(fmt_record(
        0x80,
        89,
        "FMT",
        "BBnNZ",
        "Type,Length,Name,Format,Columns",
    ));
    // FMT 定义 ATT
    buf.extend(fmt_record(
        0x20,
        36,
        "ATT",
        "QffffffB",
        "TimeUS,DesRoll,Roll,DesPitch,Pitch,DesYaw,Yaw,AEKF",
    ));
    // 两条 ATT
    buf.extend(att_record(1_000_000, 0.0, 1.5, -2.0, 2.5, 10.0));
    buf.extend(att_record(1_020_000, 0.0, -1.25, -2.0, 2.75, 11.0));
    buf
}

#[test]
fn hand_built_log_parses() {
    let buf = built_log();
    let log = parse_bytes(&buf).expect("the hand-built stream must parse");

    // FMT 表：FMT 自己 + ATT
    assert_eq!(log.formats.len(), 2);
    let att_fmt = log.format_by_name("ATT").expect("the ATT FMT must exist");
    assert_eq!(att_fmt.type_id, 0x20);
    assert_eq!(att_fmt.length, 36);
    assert_eq!(att_fmt.fields.len(), 8);
    assert!(
        att_fmt.length_is_consistent(),
        "the derived length for QffffffB should be 36"
    );
    // 字段名必须原样来自 Columns，而不是硬编码
    assert_eq!(att_fmt.fields[2].name, "Roll");
    assert_eq!(att_fmt.fields[6].name, "Yaw");

    // 记录
    assert_eq!(log.messages.len(), 2, "FMT records do not go into messages");
    assert_eq!(log.count_of("ATT"), 2);
    assert_eq!(log.stats.fmt_records, 2);
    assert_eq!(log.stats.data_records, 2);
    assert!(
        !log.has_problems(),
        "a clean stream should have no anomaly counters: {:?}",
        log.stats
    );

    // 第一条记录逐字段核对
    let m = log.messages[0];
    assert_eq!(m.time_us, 1_000_000);
    assert_eq!(m.len, 36);
    assert_eq!(log.field(&m, "TimeUS"), Some(FieldValue::I64(1_000_000)));
    assert_eq!(log.field(&m, "Roll"), Some(FieldValue::F64(1.5)));
    assert_eq!(log.field(&m, "Pitch"), Some(FieldValue::F64(2.5)));
    assert_eq!(log.field(&m, "Yaw"), Some(FieldValue::F64(10.0)));
    // 字段名大小写不敏感：真实 ATT 里是 Roll，调用方可能写成 roll
    assert_eq!(log.field(&m, "roll"), Some(FieldValue::F64(1.5)));

    // 时间序列
    let roll = log.series("ATT", "Roll");
    assert_eq!(roll, vec![(1_000_000, 1.5), (1_020_000, -1.25)]);
}

#[test]
fn unknown_type_does_not_break_stream() {
    let mut buf = built_log();
    // 插一条 type=0x55 的记录——没有 FMT 定义，长度未知。
    // 解析器只能前进 1 字节并重新对齐，后续 ATT 必须照常解析出来。
    buf.extend_from_slice(&[0xA3, 0x95, 0x55, 0xDE, 0xAD, 0xBE, 0xEF, 0x00]);
    buf.extend(att_record(1_040_000, 0.0, 3.0, 0.0, 0.0, 12.0));

    let log = parse_bytes(&buf).expect("an unknown type must not fail the whole log");
    assert_eq!(
        log.count_of("ATT"),
        3,
        "records after an unknown type must still be parsed"
    );
    assert!(log.stats.unknown_type >= 1, "unknown types must be counted");
    assert!(log.stats.resync_bytes > 0, "resync must be counted");
    // 最后一条的时间是对的，说明对齐点精确
    let last = log.series("ATT", "Roll").pop().unwrap();
    assert_eq!(last, (1_040_000, 3.0));
}

#[test]
fn truncated_tail_is_reported_not_panicked() {
    let full = built_log();
    // 砍掉最后 10 字节：末尾记录不完整
    let cut = &full[..full.len() - 10];
    let log = parse_bytes(cut).expect("a truncated log must still parse the preceding part");
    assert_eq!(log.count_of("ATT"), 1, "the complete record must be kept");
    assert_eq!(
        log.stats.truncated, 1,
        "the cut-off record must be counted as truncated"
    );
}

#[test]
fn garbage_before_first_record_is_skipped() {
    let mut buf = vec![0x00, 0xFF, 0x12, 0x34];
    buf.extend(built_log());
    let log = parse_bytes(&buf).expect("leading garbage must still parse");
    assert_eq!(log.count_of("ATT"), 2);
    assert_eq!(log.stats.resync_bytes, 4);
}

#[test]
fn not_a_dataflash_file_is_an_error() {
    let err = parse_bytes(b"this is not a dataflash log at all").unwrap_err();
    assert!(matches!(err, logparse::LogError::NotDataFlash { .. }));
}

#[test]
fn field_kind_widths_match_ardupilot() {
    use logparse::FieldKind;
    // 这些宽度来自 AP_Logger::Write_calc_msg_len，改任何一个都会让偏移错位
    assert_eq!(FieldKind::from_char('b').unwrap().size(), 1);
    assert_eq!(FieldKind::from_char('B').unwrap().size(), 1);
    assert_eq!(FieldKind::from_char('h').unwrap().size(), 2);
    assert_eq!(FieldKind::from_char('i').unwrap().size(), 4);
    assert_eq!(FieldKind::from_char('q').unwrap().size(), 8);
    assert_eq!(FieldKind::from_char('f').unwrap().size(), 4);
    assert_eq!(FieldKind::from_char('d').unwrap().size(), 8);
    assert_eq!(FieldKind::from_char('c').unwrap().size(), 2);
    assert_eq!(FieldKind::from_char('e').unwrap().size(), 4);
    assert_eq!(FieldKind::from_char('L').unwrap().size(), 4);
    assert_eq!(FieldKind::from_char('n').unwrap().size(), 4);
    assert_eq!(FieldKind::from_char('N').unwrap().size(), 16);
    // 'Z' 是 char[64]（源码 sizeof(char[64])），不是 32
    assert_eq!(FieldKind::from_char('Z').unwrap().size(), 64);
    assert_eq!(FieldKind::from_char('a').unwrap().size(), 64);
    // 'M' 存在且是 uint8 —— 漏掉它 MODE 整条消息就会降级
    assert_eq!(FieldKind::from_char('M').unwrap(), FieldKind::U8);
    // 未知字符必须返回 None，让上层"不猜"
    assert!(FieldKind::from_char('?').is_none());
}

#[test]
fn scaling_is_applied() {
    use logparse::{FieldKind, FieldValue, parse_value};
    // 'c' = int16/100（单位 cm → m 这类）
    assert_eq!(
        parse_value(FieldKind::I16Div100, &123i16.to_le_bytes()),
        FieldValue::F64(1.23)
    );
    // 'L' = int32/1e7（经纬度）
    let lat_raw: i32 = 473_977_000; // 47.3977°
    assert_eq!(
        parse_value(FieldKind::LatLon1e7, &lat_raw.to_le_bytes()),
        FieldValue::F64(47.3977)
    );
    // 'Z' 按原字节给出，as_str 截到第一个 NUL
    let z = {
        let mut v = vec![b'A', b'B', 0u8];
        v.resize(64, 0);
        parse_value(FieldKind::Char64, &v)
    };
    assert_eq!(z.as_str().as_deref(), Some("AB"));
    assert_eq!(z.as_f64(), None, "a string field has no numeric value");
}

#[test]
fn format_from_payload_rejects_short_input() {
    assert!(Format::from_fmt_payload(&[0u8; 10]).is_err());
}

#[test]
fn formats_with_unknown_char_degrade_to_skip() {
    // 格式串含 '?'：不猜宽度，字段表清空，但 length 仍可用于跳记录
    let mut buf = Vec::new();
    buf.extend(fmt_record(0x31, 12, "WEI?", "Q?B", "TimeUS,X,Y"));
    buf.extend_from_slice(&[0xA3, 0x95, 0x31, 0, 0, 0, 0, 0, 0, 0, 0, 9]);
    let log =
        parse_bytes(&buf).expect("an FMT with unknown characters must not fail the whole log");
    let f = log.format_by_name("WEI?").unwrap();
    assert_eq!(f.unsupported, Some('?'));
    assert!(f.fields.is_empty());
    assert_eq!(
        log.messages.len(),
        1,
        "the length is still usable for skipping records"
    );
}

/// 真实样本：文件不在（CI / 克隆后未拷贝）就跳过。
#[test]
fn real_sample_parses() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/logs/sample.bin");
    if !path.exists() {
        eprintln!(
            "SKIP: {} does not exist (data/logs is excluded by .gitignore)",
            path.display()
        );
        return;
    }
    let log = parse_file(&path).expect("the real sample must parse");

    println!("--- {} ---", path.display());
    println!(
        "FMT formats: {}, records: {}",
        log.formats.len(),
        log.record_count()
    );
    for (name, n) in log.message_counts().iter().take(12) {
        println!("  {name:<6} {n}");
    }

    for required in ["ATT", "IMU", "GPS", "BAT", "POS", "BARO", "RCIN"] {
        assert!(
            log.format_by_name(required).is_some(),
            "the real sample should contain an FMT for {required}"
        );
        assert!(log.count_of(required) > 0, "{required} should have records");
    }
    // 消息种类数远大于任务书点名的那 8 种，说明 FMT 表是动态建起来的
    assert!(log.formats.len() > 50);
    // 真实日志不该出现"格式串推导长度 ≠ FMT 声明长度"
    assert_eq!(
        log.stats.length_mismatch,
        0,
        "formats with inconsistent length: {:?}",
        log.formats
            .iter()
            .filter(|f| !f.length_is_consistent())
            .map(|f| &f.name)
            .collect::<Vec<_>>()
    );

    let att = log.series("ATT", "Roll");
    assert!(!att.is_empty());
    assert!(
        att[0].1.abs() < 200.0,
        "Roll should be on the scale of an angle"
    );
}

#[test]
fn roll_target_uses_radians_like_feedback() {
    let mut buf = built_log();
    buf.extend(att_record(2_000_000, 30., 30., 0., 0., 0.));
    let log = parse_bytes(&buf).unwrap();
    let target = logparse::mapping::roll_setpoint_rad(&log);
    let source = logparse::mapping::MAPPINGS
        .iter()
        .find(|m| m.target == "roll")
        .unwrap();
    let actual = logparse::mapping::series_of(&log, source.ap[0]);
    assert_eq!(target.last(), actual.last());
    assert_eq!(target.last().unwrap().1, 30_f64.to_radians());
}
