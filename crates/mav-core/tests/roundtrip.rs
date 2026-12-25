//! T0-002 验收：v1 帧与 v2 帧都能被解出来，且版本被正确识别。

use std::time::Duration;

use mav_core::MavSession;
use mav_core::mavlink::Message as _;
use mav_core::mavlink::dialects::all::*;
use tokio::io::AsyncWriteExt;

fn header() -> mav_core::mavlink::MavHeader {
    mav_core::mavlink::MavHeader {
        system_id: 1,
        component_id: 1,
        sequence: 0,
    }
}

fn attitude() -> MavMessage {
    MavMessage::ATTITUDE(ATTITUDE_DATA {
        time_boot_ms: 1234,
        roll: 0.25,
        pitch: -0.5,
        yaw: 1.5,
        rollspeed: 0.01,
        pitchspeed: 0.02,
        yawspeed: 0.03,
    })
}

fn heartbeat() -> MavMessage {
    MavMessage::HEARTBEAT(HEARTBEAT_DATA {
        custom_mode: 5,
        mavtype: MavType::MAV_TYPE_QUADROTOR,
        autopilot: MavAutopilot::MAV_AUTOPILOT_ARDUPILOTMEGA,
        base_mode: MavModeFlag::MAV_MODE_FLAG_SAFETY_ARMED,
        system_status: MavState::MAV_STATE_ACTIVE,
        mavlink_version: 3,
    })
}

/// 建一条内存链路：我们往里写（feed），会话从另一头读；会话的写端连到 sink。
fn make_session() -> (MavSession, tokio::io::DuplexStream, tokio::io::DuplexStream) {
    let (feed, sess_rd) = tokio::io::duplex(64 * 1024);
    let (sess_wr, sink) = tokio::io::duplex(64 * 1024);
    let session = MavSession::start(
        sess_rd,
        sess_wr,
        mav_core::SessionConfig {
            // 心跳拉到 100ms 只为让测试快，不改变 1 Hz 的生产约定
            heartbeat_period: Duration::from_millis(100),
            request_streams: false,
            ..Default::default()
        },
    );
    (session, feed, sink)
}

#[tokio::test]
async fn decodes_v1_frame() {
    let (session, mut feed, _sink) = make_session();
    let mut rx = session.subscribe();

    let mut buf = Vec::new();
    mav_core::mavlink::write_v1_msg(&mut buf, header(), &attitude()).expect("serialize v1");
    assert_eq!(buf[0], 0xFE, "v1 start marker");
    feed.write_all(&buf).await.unwrap();

    let frame = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timeout")
        .expect("frame");
    assert_eq!(frame.version, mav_core::MavlinkVersion::V1);
    match frame.msg {
        MavMessage::ATTITUDE(d) => assert!((d.roll - 0.25).abs() < 1e-6),
        other => panic!("expected ATTITUDE, got {}", other.message_name()),
    }
}

#[tokio::test]
async fn decodes_v2_frame_and_tracks_version() {
    let (session, mut feed, _sink) = make_session();
    let mut rx = session.subscribe();

    let mut buf = Vec::new();
    mav_core::mavlink::write_v2_msg(&mut buf, header(), &heartbeat()).expect("serialize v2");
    assert_eq!(buf[0], 0xFD, "v2 start marker");
    feed.write_all(&buf).await.unwrap();

    let frame = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timeout")
        .expect("frame");
    assert_eq!(frame.version, mav_core::MavlinkVersion::V2);
    match frame.msg {
        MavMessage::HEARTBEAT(d) => {
            assert!(
                d.base_mode
                    .contains(MavModeFlag::MAV_MODE_FLAG_SAFETY_ARMED)
            );
            assert_eq!(d.custom_mode, 5);
        }
        other => panic!("expected HEARTBEAT, got {}", other.message_name()),
    }
}

#[tokio::test]
async fn mixed_v1_v2_in_one_stream() {
    let (session, mut feed, _sink) = make_session();
    let mut rx = session.subscribe();

    let mut v1 = Vec::new();
    mav_core::mavlink::write_v1_msg(&mut v1, header(), &attitude()).unwrap();
    let mut v2 = Vec::new();
    mav_core::mavlink::write_v2_msg(&mut v2, header(), &heartbeat()).unwrap();
    // 故意把两帧拼在一个 write 里：模拟 TCP 粘包
    let mut all = v1.clone();
    all.extend_from_slice(&v2);
    feed.write_all(&all).await.unwrap();

    let a = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let b = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a.version, mav_core::MavlinkVersion::V1);
    assert_eq!(b.version, mav_core::MavlinkVersion::V2);
}

#[tokio::test]
async fn sends_heartbeat_periodically() {
    let (_session, _feed, mut sink) = make_session();
    // 会话自己会发心跳；100ms 周期下 350ms 内至少应收到 2 帧
    let mut bytes = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(350);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let mut chunk = [0u8; 512];
        match tokio::time::timeout(
            remaining,
            tokio::io::AsyncReadExt::read(&mut sink, &mut chunk),
        )
        .await
        {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Ok(n)) => bytes.extend_from_slice(&chunk[..n]),
            Ok(Err(_)) => break,
        }
    }
    let stx = bytes.iter().filter(|&&b| b == 0xFE || b == 0xFD).count();
    assert!(
        stx >= 2,
        "expected at least 2 heartbeat frames, got {} start markers",
        stx
    );
}

#[tokio::test]
async fn rx_byte_counter_uses_actual_v1_and_v2_wire_lengths() {
    let (session, mut feed, _sink) = make_session();
    let counters = session.counters();
    let mut rx = session.subscribe();

    let mut v1 = Vec::new();
    mav_core::mavlink::write_v1_msg(&mut v1, header(), &attitude()).unwrap();
    let mut v2 = Vec::new();
    mav_core::mavlink::write_v2_msg(&mut v2, header(), &heartbeat()).unwrap();
    let expect = (v1.len() + v2.len()) as u64;
    feed.write_all(&v1).await.unwrap();
    feed.write_all(&v2).await.unwrap();
    rx.recv().await.unwrap();
    rx.recv().await.unwrap();

    // v1 的线缆长度比 v2 短 4 字节；修复前按 payload+12 会多算 v1 的字节。
    assert_eq!(
        counters.rx_msgs.load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    assert_eq!(
        counters.rx_bytes.load(std::sync::atomic::Ordering::Relaxed),
        expect
    );
}

#[tokio::test]
async fn tx_byte_counter_matches_serialized_heartbeat_frame() {
    let (session, _feed, _sink) = make_session();
    let counters = session.counters();
    let mut expected = Vec::new();
    mav_core::mavlink::write_v2_msg(
        &mut expected,
        mav_core::mavlink::MavHeader {
            system_id: u32::from(mav_core::GCS_SYSID),
            component_id: mav_core::GCS_COMPID,
            sequence: 0,
        },
        &mav_core::heartbeat::heartbeat_message(0),
    )
    .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let n = counters.tx_msgs.load(std::sync::atomic::Ordering::Relaxed);
        if n >= 2 {
            assert_eq!(
                counters.tx_bytes.load(std::sync::atomic::Ordering::Relaxed),
                n * expected.len() as u64
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "did not send 2 heartbeats within 2 seconds"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
