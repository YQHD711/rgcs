//! MAVLink v2 消息签名（GAP 5.10）会话级集成测试：覆盖 MavSession 的签名写路径、
//! 验签/拒收分类计数、未签名放行、v1 语义、流内防重放、时间戳水位与跨会话递增。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use mav_core::mavlink::consts::v2::IFLAG_SIGNED;
use mav_core::mavlink::dialects::all::*;
use mav_core::mavlink::{
    self, AsyncMavlinkReader, MAVLinkMessageRaw, MAVLinkV2MessageRaw, SigningConfig, SigningData,
};
use mav_core::signing::timestamp_now;
use mav_core::{MavSession, MavlinkVersion, SessionConfig, SigningOptions};
use tokio::io::{AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};

const KEY_A: [u8; 32] = [0xA5; 32];
const KEY_B: [u8; 32] = [0x5A; 32];
const LINK_ID: u8 = 7;

fn attitude(time_boot_ms: u32) -> MavMessage {
    MavMessage::ATTITUDE(ATTITUDE_DATA {
        time_boot_ms,
        roll: 0.25,
        pitch: -0.5,
        yaw: 1.5,
        rollspeed: 0.01,
        pitchspeed: 0.02,
        yawspeed: 0.03,
    })
}

fn px_header() -> mavlink::MavHeader {
    mavlink::MavHeader {
        system_id: 1,
        component_id: 1,
        sequence: 0,
    }
}

/// 用 crate 的 SigningData::sign_message（真实签名 API）封一帧，模拟对端飞控。
fn signed_frame(signer: &SigningData, msg: &MavMessage) -> Vec<u8> {
    let mut frame = MAVLinkV2MessageRaw::new();
    frame.serialize_message_for_signing(px_header(), msg);
    signer.sign_message(&mut frame);
    frame.raw_bytes().to_vec()
}

fn unsigned_frame(version: MavlinkVersion, msg: &MavMessage) -> Vec<u8> {
    let mut buf = Vec::new();
    match version {
        MavlinkVersion::V1 => {
            mavlink::write_v1_msg(&mut buf, px_header(), msg).expect("serialize v1");
        }
        MavlinkVersion::V2 => {
            mavlink::write_v2_msg(&mut buf, px_header(), msg).expect("serialize v2");
        }
    }
    buf
}

fn cfg() -> SessionConfig {
    SessionConfig {
        heartbeat_period: Duration::from_millis(60),
        request_streams: false,
        ..Default::default()
    }
}

fn opts(enabled: bool, key: [u8; 32], allow_unsigned: bool) -> SigningOptions {
    SigningOptions {
        enabled,
        key,
        link_id: LINK_ID,
        allow_unsigned,
        min_timestamp: 0,
        timestamp: None,
    }
}

struct RxHarness {
    session: MavSession,
    rx: tokio::sync::broadcast::Receiver<mav_core::Frame>,
    peer_wr: WriteHalf<DuplexStream>,
    _peer_rd: ReadHalf<DuplexStream>,
}

fn start_rx(signing: Option<SigningOptions>) -> RxHarness {
    let (sess, peer) = tokio::io::duplex(256 * 1024);
    let (sess_rd, sess_wr) = tokio::io::split(sess);
    let session = MavSession::start_with_signing(sess_rd, sess_wr, cfg(), signing);
    let rx = session.subscribe();
    let (peer_rd, peer_wr) = tokio::io::split(peer);
    RxHarness {
        session,
        rx,
        peer_wr,
        _peer_rd: peer_rd,
    }
}

async fn recv_frame(rx: &mut tokio::sync::broadcast::Receiver<mav_core::Frame>) -> mav_core::Frame {
    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timed out waiting for a frame")
        .expect("broadcast closed")
}

async fn wait_until<F: Fn() -> bool>(what: &str, f: F) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for condition: {what}");
}

#[tokio::test]
async fn signed_frame_is_accepted_and_counted() {
    let mut h = start_rx(Some(opts(true, KEY_A, false)));
    let signer = SigningData::from_config(SigningConfig::new(KEY_A, LINK_ID, true, false));
    let frame = signed_frame(&signer, &attitude(11));
    assert_eq!(frame[0], 0xFD, "signed frames must be MAVLink v2");
    h.peer_wr.write_all(&frame).await.unwrap();
    let got = recv_frame(&mut h.rx).await;
    assert!(matches!(got.msg, MavMessage::ATTITUDE(ref d) if d.time_boot_ms == 11));
    assert_eq!(got.version, MavlinkVersion::V2);
    let s = h.session.signing_counters().snapshot();
    assert_eq!(s.rx_signed, 1);
    assert_eq!(s.rx_unsigned, 0);
    assert_eq!(s.rx_bad, 0);
    assert_eq!(s.rx_rejected, 0);
    assert!(h.session.signing_enabled());
    assert_eq!(
        h.session.signing_counters().snapshot().state(true),
        "signed"
    );
}

#[tokio::test]
async fn strict_mode_rejects_unsigned_v1_wrong_key_tamper_and_replay_then_keeps_reading() {
    let mut h = start_rx(Some(opts(true, KEY_A, false)));
    let good = SigningData::from_config(SigningConfig::new(KEY_A, LINK_ID, true, false));
    let wrong = SigningData::from_config(SigningConfig::new(KEY_B, LINK_ID, true, false));
    let f1 = signed_frame(&good, &attitude(1));
    let f2 = signed_frame(&good, &attitude(2));

    // 1) 未签名 v2：严格模式拒收。
    h.peer_wr
        .write_all(&unsigned_frame(MavlinkVersion::V2, &attitude(90)))
        .await
        .unwrap();
    // 2) MAVLink v1：按 crate 语义等同未签名，拒收。
    h.peer_wr
        .write_all(&unsigned_frame(MavlinkVersion::V1, &attitude(91)))
        .await
        .unwrap();
    // 3) 错误密钥签名：验签失败。
    h.peer_wr
        .write_all(&signed_frame(&wrong, &attitude(92)))
        .await
        .unwrap();
    // 4) 合法签名帧被改动签名值（CRC 仍有效）：验签失败。
    let mut tampered = f1.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0xFF;
    h.peer_wr.write_all(&tampered).await.unwrap();

    let c = h.session.signing_counters();
    wait_until("all four bad-frame classes are counted", || {
        let s = c.snapshot();
        s.rx_bad == 2 && s.rx_rejected == 4 && s.rx_unsigned == 0 && s.rx_signed == 0
    })
    .await;
    assert!(matches!(
        h.rx.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    // 5) 坏帧之后合法帧正常通过：证明读循环没有被坏帧打死。
    h.peer_wr.write_all(&f1).await.unwrap();
    let got = recv_frame(&mut h.rx).await;
    assert!(matches!(got.msg, MavMessage::ATTITUDE(ref d) if d.time_boot_ms == 1));
    assert_eq!(c.snapshot().rx_signed, 1);
    assert_eq!(c.snapshot().state(true), "signed");

    // 6) 原样重放 f1：同一 (link_id, sysid, compid) 流内时间戳不递增 → 拒绝。
    h.peer_wr.write_all(&f1).await.unwrap();
    wait_until("the replayed frame is counted as a bad signature", || {
        c.snapshot().rx_bad == 3 && c.snapshot().rx_rejected == 5
    })
    .await;
    assert!(matches!(
        h.rx.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    // 7) 下一枚新时间戳的合法帧仍然通过。
    h.peer_wr.write_all(&f2).await.unwrap();
    let got = recv_frame(&mut h.rx).await;
    assert!(matches!(got.msg, MavMessage::ATTITUDE(ref d) if d.time_boot_ms == 2));
    let s = c.snapshot();
    assert_eq!(s.rx_signed, 2);
    assert_eq!(s.rx_unsigned, 0);
    assert_eq!(s.rx_bad, 3);
    assert_eq!(s.rx_rejected, 5);
}

#[tokio::test]
async fn allow_unsigned_accepts_unsigned_v2_and_v1_but_still_counts_them() {
    let mut h = start_rx(Some(opts(true, KEY_A, true)));
    let good = SigningData::from_config(SigningConfig::new(KEY_A, LINK_ID, true, false));
    h.peer_wr
        .write_all(&unsigned_frame(MavlinkVersion::V2, &attitude(21)))
        .await
        .unwrap();
    h.peer_wr
        .write_all(&unsigned_frame(MavlinkVersion::V1, &attitude(22)))
        .await
        .unwrap();
    h.peer_wr
        .write_all(&signed_frame(&good, &attitude(23)))
        .await
        .unwrap();
    let a = recv_frame(&mut h.rx).await;
    let b = recv_frame(&mut h.rx).await;
    let c = recv_frame(&mut h.rx).await;
    assert!(matches!(a.msg, MavMessage::ATTITUDE(ref d) if d.time_boot_ms == 21));
    assert_eq!(a.version, MavlinkVersion::V2);
    assert!(matches!(b.msg, MavMessage::ATTITUDE(ref d) if d.time_boot_ms == 22));
    assert_eq!(b.version, MavlinkVersion::V1);
    assert!(matches!(c.msg, MavMessage::ATTITUDE(ref d) if d.time_boot_ms == 23));
    let s = h.session.signing_counters().snapshot();
    assert_eq!(s.rx_unsigned, 2);
    assert_eq!(s.rx_signed, 1);
    assert_eq!(s.rx_bad, 0);
    assert_eq!(s.rx_rejected, 0);
}

#[tokio::test]
async fn disabled_signing_keeps_legacy_behaviour_for_signed_unsigned_and_v1_frames() {
    // enabled=false 的 Some(...) 也必须等价于未启用。
    let mut h = start_rx(Some(opts(false, KEY_A, false)));
    let signer = SigningData::from_config(SigningConfig::new(KEY_A, LINK_ID, true, false));
    h.peer_wr
        .write_all(&unsigned_frame(MavlinkVersion::V2, &attitude(31)))
        .await
        .unwrap();
    h.peer_wr
        .write_all(&signed_frame(&signer, &attitude(32)))
        .await
        .unwrap();
    h.peer_wr
        .write_all(&unsigned_frame(MavlinkVersion::V1, &attitude(33)))
        .await
        .unwrap();
    let a = recv_frame(&mut h.rx).await;
    let b = recv_frame(&mut h.rx).await;
    let c = recv_frame(&mut h.rx).await;
    assert!(matches!(a.msg, MavMessage::ATTITUDE(ref d) if d.time_boot_ms == 31));
    assert!(matches!(b.msg, MavMessage::ATTITUDE(ref d) if d.time_boot_ms == 32));
    assert!(matches!(c.msg, MavMessage::ATTITUDE(ref d) if d.time_boot_ms == 33));
    let s = h.session.signing_counters().snapshot();
    assert_eq!(s, mav_core::SigningStats::default());
    assert!(!h.session.signing_enabled());
    assert_eq!(h.session.latest_signing_timestamp(), None);
}

#[tokio::test]
async fn outgoing_frames_are_v2_signed_with_monotonic_timestamps_and_survive_restart_floor() {
    let future = timestamp_now() + 10 * mav_core::signing::TIMESTAMP_TICKS_PER_SEC;
    let watermark = Arc::new(AtomicU64::new(0));
    let mut o = opts(true, KEY_A, false);
    o.min_timestamp = future;
    o.timestamp = Some(watermark.clone());

    let (sess, peer) = tokio::io::duplex(256 * 1024);
    let (sess_rd, sess_wr) = tokio::io::split(sess);
    let session = MavSession::start_with_signing(sess_rd, sess_wr, cfg(), Some(o));
    let (peer_rd, _peer_wr) = tokio::io::split(peer);
    let mut reader = AsyncMavlinkReader::new(peer_rd);

    let mut ts_seen = Vec::new();
    let verify = SigningData::from_config(SigningConfig::new(KEY_A, LINK_ID, true, false));
    let wrong_key = SigningData::from_config(SigningConfig::new(KEY_B, LINK_ID, true, false));
    for i in 0..2 {
        let raw = tokio::time::timeout(
            Duration::from_secs(2),
            reader.read_any_raw_message::<MavMessage>(),
        )
        .await
        .expect("timed out waiting for an outbound frame")
        .expect("failed to read outbound frame");
        let MAVLinkMessageRaw::V2(ref m) = raw else {
            panic!("outbound frames must be v2 once signing is enabled");
        };
        assert_eq!(
            m.incompatibility_flags() & IFLAG_SIGNED,
            IFLAG_SIGNED,
            "signed flag"
        );
        assert_eq!(
            m.signature_link_id(),
            LINK_ID,
            "link id comes from the config"
        );
        assert!(
            matches!(m.message_id(), 0),
            "the session automatic heartbeat is HEARTBEAT(0)"
        );
        let ts = m.signature_timestamp();
        assert_eq!(
            ts,
            future + 1 + i,
            "strictly increments above the persisted watermark"
        );
        if i == 0 {
            assert!(
                !wrong_key.verify_signature(m),
                "verification must fail with the wrong key"
            );
        }
        assert!(
            verify.verify_signature(m),
            "verification succeeds with the right key (crate verifier)"
        );
        ts_seen.push(ts);
    }
    assert!(ts_seen[1] > ts_seen[0]);
    let last_emitted = *ts_seen.last().unwrap();
    assert!(watermark.load(Ordering::Acquire) >= last_emitted);
    assert!(session.latest_signing_timestamp().unwrap() >= last_emitted);
    let s = session.signing_counters().snapshot();
    assert!(s.tx_signed >= 2, "signed outbound frames are counted");
    assert_eq!(session.version(), MavlinkVersion::V2);
    drop(session);
    drop(reader);

    // 模拟 gcsd：把水位落盘，重启后从磁盘值恢复；时钟回退也不能回到旧值。
    let persisted = watermark.load(Ordering::Acquire);
    let dir = std::env::temp_dir().join(format!("rgcs-signing-sess-{}", std::process::id()));
    let path = dir.join("signing-state.json");
    mav_core::signing::save_signing_timestamp(&path, persisted).unwrap();
    let restored = mav_core::signing::load_signing_timestamp(&path).unwrap();
    assert_eq!(restored, persisted);

    let wm2 = Arc::new(AtomicU64::new(0));
    let mut o2 = opts(true, KEY_A, false);
    o2.min_timestamp = restored;
    o2.timestamp = Some(wm2.clone());
    let (sess2, peer2) = tokio::io::duplex(256 * 1024);
    let (rd2, wr2) = tokio::io::split(sess2);
    let session2 = MavSession::start_with_signing(rd2, wr2, cfg(), Some(o2));
    let (peer_rd2, _peer_wr2) = tokio::io::split(peer2);
    let mut reader2 = AsyncMavlinkReader::new(peer_rd2);
    let raw2 = tokio::time::timeout(
        Duration::from_secs(2),
        reader2.read_any_raw_message::<MavMessage>(),
    )
    .await
    .expect("timed out waiting for an outbound frame after restart")
    .expect("failed to read outbound frame");
    let MAVLinkMessageRaw::V2(ref m2) = raw2 else {
        panic!("frames must still be signed v2 after restart");
    };
    assert!(
        m2.signature_timestamp() > restored,
        "strictly greater than the last persisted timestamp across restarts"
    );
    assert_eq!(m2.signature_timestamp(), restored + 1);
    assert!(verify.verify_signature(m2));
    drop(session2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn two_signed_sessions_loopback_exchange_signed_heartbeats() {
    let (a_io, b_io) = tokio::io::duplex(256 * 1024);
    let (a_rd, a_wr) = tokio::io::split(a_io);
    let (b_rd, b_wr) = tokio::io::split(b_io);
    let mut oa = opts(true, KEY_A, false);
    oa.link_id = 1;
    let mut ob = opts(true, KEY_A, false);
    ob.link_id = 2;
    let a = MavSession::start_with_signing(a_rd, a_wr, cfg(), Some(oa));
    let b = MavSession::start_with_signing(b_rd, b_wr, cfg(), Some(ob));
    let mut ra = a.subscribe();
    let mut rb = b.subscribe();
    let fa = recv_frame(&mut ra).await;
    let fb = recv_frame(&mut rb).await;
    assert!(matches!(fa.msg, MavMessage::HEARTBEAT(_)));
    assert!(matches!(fb.msg, MavMessage::HEARTBEAT(_)));
    wait_until("A receives B's signed frame", || {
        a.signing_counters().snapshot().rx_signed >= 1
    })
    .await;
    wait_until("B receives A's signed frame", || {
        b.signing_counters().snapshot().rx_signed >= 1
    })
    .await;
    for s in [
        a.signing_counters().snapshot(),
        b.signing_counters().snapshot(),
    ] {
        assert_eq!(s.rx_bad, 0);
        assert_eq!(s.rx_rejected, 0);
        assert!(s.tx_signed >= 1);
    }
}
