//! 端到端：真的写文件 → 真的用 mcap 读回来。
//!
//! 这里故意不用 foxglove SDK 自己的 reader，而是用 `mcap` crate 直接解析文件，
//! 因为要验证的是"外部工具（Foxglove Studio / python mcap）眼中的文件"，
//! 不能让生产者自说自话。

use recorder::{
    MESSAGE_ENCODING, Recorder, RecorderConfig, SCHEMA_ENCODING, TOPIC_STATUS, TOPIC_TELEMETRY,
};
use std::collections::BTreeSet;

fn read_back(path: &std::path::Path) -> Vec<mcap::Message<'static>> {
    let buf = std::fs::read(path).expect("failed to read file");
    let stream =
        mcap::MessageStream::new(&buf).expect("failed to parse MCAP (the file may be corrupt)");
    stream
        .map(|m| m.expect("failed to parse message"))
        .collect()
}

#[test]
fn writes_100_telemetry_messages_and_reads_them_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("telemetry.mcap");

    let rec = Recorder::create(RecorderConfig::new(&path).with_source("tcp:127.0.0.1:5760"))
        .expect("failed to create recorder");
    let h = rec.handle();

    // 用 1e9 起步的假时间戳，确保是"真实量级"的 UTC 纳秒
    let t0 = 1_766_000_000_000_000_000u64;
    for i in 0..100u32 {
        let ts = t0 + u64::from(i) * 100_000_000; // 10 Hz
        h.record_telemetry(ts, &[(1, i as f32 * 0.5), (21, 12.34)]);
    }
    let stats = rec.finish().expect("finish failed");

    assert_eq!(stats.written, 100, "should write 100 records");
    assert_eq!(stats.telemetry_messages, 100);
    assert_eq!(stats.status_messages, 0);
    assert_eq!(stats.dropped, 0);
    assert_eq!(stats.clamped_timestamps, 0);
    assert!(stats.file_bytes > 0, "file must not be 0 bytes");
    assert_eq!(stats.first_log_time_ns, Some(t0));
    assert_eq!(stats.last_log_time_ns, Some(t0 + 99 * 100_000_000));

    let msgs = read_back(&path);
    assert_eq!(
        msgs.len(),
        100,
        "read-back count must match the written count"
    );

    // 通道名 / 编码
    for m in &msgs {
        assert_eq!(m.channel.topic, TOPIC_TELEMETRY);
        assert_eq!(m.channel.message_encoding, MESSAGE_ENCODING);
        let schema = m
            .channel
            .schema
            .as_ref()
            .expect("telemetry channel must carry a schema");
        assert_eq!(schema.encoding, SCHEMA_ENCODING);
    }

    // 时间戳单调 + publish_time == log_time
    let mut prev = 0u64;
    for (i, m) in msgs.iter().enumerate() {
        assert!(
            m.log_time > prev || i == 0,
            "log_time must be strictly increasing"
        );
        prev = m.log_time;
        assert_eq!(
            m.publish_time, m.log_time,
            "publish_time should equal log_time"
        );
    }

    // 字段值（用字段名，不是 id）
    let first: serde_json::Value = serde_json::from_slice(&msgs[0].data).unwrap();
    assert_eq!(first["roll"], 0.0);
    assert_eq!(first["battery_voltage"], 12.34);
    let last: serde_json::Value = serde_json::from_slice(&msgs[99].data).unwrap();
    assert_eq!(last["roll"], 49.5);
}

#[test]
fn status_channel_records_link_events() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("status.mcap");

    let rec = Recorder::create(RecorderConfig::new(&path)).unwrap();
    let h = rec.handle();
    let t0 = 1_766_000_000_000_000_000u64;

    h.record_status(t0, "connecting", "tcp:127.0.0.1:5760");
    h.record_status(t0 + 1, "connected", "tcp:127.0.0.1:5760");
    h.record_status(t0 + 2, "disconnected", "tcp:127.0.0.1:5760");
    let stats = rec.finish().unwrap();
    assert_eq!(stats.status_messages, 3);

    let msgs = read_back(&path);
    assert_eq!(msgs.len(), 3);
    assert!(msgs.iter().all(|m| m.channel.topic == TOPIC_STATUS));

    let v: serde_json::Value = serde_json::from_slice(&msgs[1].data).unwrap();
    assert_eq!(v["link"], "connected");
    assert_eq!(v["endpoint"], "tcp:127.0.0.1:5760");
    assert_eq!(v["mavlink_version"], 2);
}

#[test]
fn control_frames_are_filtered_to_status_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.mcap");
    let rec = Recorder::create(RecorderConfig::new(&path)).unwrap();
    let h = rec.handle();

    // server 会广播 stats / error 等帧，只有 status 该进录制
    h.record_control(
        1,
        r#"{"type":"status","link":"connected","endpoint":"udp:1.2.3.4:14550"}"#,
    );
    h.record_control(2, r#"{"type":"stats","rx_msgs":10}"#);
    h.record_control(3, "not json at all");
    let stats = rec.finish().unwrap();

    assert_eq!(stats.status_messages, 1, "only status frames are recorded");
    assert_eq!(stats.telemetry_messages, 0);
}

#[test]
fn mcap_has_profile_schema_and_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("meta.mcap");
    let rec =
        Recorder::create(RecorderConfig::new(&path).with_source("tcp:127.0.0.1:5760")).unwrap();
    rec.handle()
        .record_telemetry(1_766_000_000_000_000_000, &[(1, 0.1)]);
    // 通道/schema 是在**第一条消息**落盘时才被写进文件的，
    // 所以想让 status 通道出现，必须先给它一条消息。
    rec.handle()
        .record_status(1_766_000_000_100_000_000, "connected", "tcp:127.0.0.1:5760");
    rec.finish().unwrap();

    let buf = std::fs::read(&path).unwrap();
    let summary = mcap::Summary::read(&buf)
        .unwrap()
        .expect("summary missing: was the file finished?");

    // 两个通道 + 两条 schema（jsonschema）
    let topics: BTreeSet<_> = summary
        .channels
        .values()
        .map(|c| c.topic.as_str())
        .collect();
    assert_eq!(
        topics.len(),
        2,
        "should have two channels: telemetry + status"
    );
    assert!(topics.contains(TOPIC_TELEMETRY));
    assert!(topics.contains(TOPIC_STATUS));
    assert_eq!(summary.schemas.len(), 2);
    assert!(
        summary
            .schemas
            .values()
            .all(|s| s.encoding == SCHEMA_ENCODING)
    );

    // metadata 记录（rgcs 产物标记 + 字段字典）
    assert!(
        !summary.metadata_indexes.is_empty(),
        "missing metadata record"
    );
    let idx = &summary.metadata_indexes[0];
    let md = mcap::read::metadata(&buf, idx).unwrap();
    assert_eq!(md.name, "rgcs");
    assert_eq!(md.metadata.get("profile").map(String::as_str), Some("rgcs"));
    assert_eq!(
        md.metadata.get("source").map(String::as_str),
        Some("tcp:127.0.0.1:5760")
    );
    let dict = md.metadata.get("field_dict").expect("missing field_dict");
    assert!(
        dict.contains("1=roll(rad)"),
        "field dictionary should carry id=name(unit)"
    );
    assert!(dict.contains("21=battery_voltage(V)"));
}

#[test]
fn drop_without_finish_still_writes_a_readable_file() {
    // gcsd 被 Ctrl+C 直接杀掉 / 忘了调 finish 时，文件也不能是坏的。
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dropped.mcap");
    {
        let rec = Recorder::create(RecorderConfig::new(&path)).unwrap();
        rec.handle()
            .record_telemetry(1_766_000_000_000_000_000, &[(1, 1.0)]);
        // 故意不调 finish，靠 Drop 收尾
    }
    let msgs = read_back(&path);
    assert_eq!(msgs.len(), 1, "Drop must also finish the file");
}
