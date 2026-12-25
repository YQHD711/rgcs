//! GUIDED 位置目标的**链路级**验证：一个假飞控 + 真实的 [`pump`]。
//!
//! 自动验证的是"帧真的出去了、字段一位不差、1 Hz 重发、离开 GUIDED 就停"。
//! 唯一无法在这里验证的是**飞机会不会真的飞过去**——那要 SITL 或真机。

use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// MAVLink 的 CRC-16/MCRF4XX（X.25），与 mavlink crate 内部同一算法。
fn x25(data: &[u8], mut crc: u16) -> u16 {
    for &b in data {
        let mut tmp = b ^ (crc & 0xFF) as u8;
        tmp ^= tmp << 4;
        crc = (crc >> 8) ^ ((tmp as u16) << 8) ^ ((tmp as u16) << 3) ^ ((tmp as u16) >> 4);
    }
    crc
}

/// 组一个 MAVLink v2 帧（无签名）。仅测试端使用。
fn mav_frame(msgid: u32, payload: &[u8], seq: u8, extra_crc: u8) -> Vec<u8> {
    let mut body = vec![
        payload.len() as u8,
        0, // incompat_flags
        0, // compat_flags
        seq,
        1, // sysid
        1, // compid
        (msgid & 0xFF) as u8,
        ((msgid >> 8) & 0xFF) as u8,
        ((msgid >> 16) & 0xFF) as u8,
    ];
    body.extend_from_slice(payload);
    let crc = x25(&[extra_crc], x25(&body, 0xFFFF));
    let mut out = vec![0xFD];
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

/// HEARTBEAT(0)：wire order 是 custom_mode(u32) 在前，其余 u8 依次排后面。
fn heartbeat(custom_mode: u32, seq: u8) -> Vec<u8> {
    let mut p = Vec::with_capacity(9);
    p.extend_from_slice(&custom_mode.to_le_bytes());
    p.extend(std::iter::once(2)); // MAV_TYPE_QUADROTOR
    p.extend(std::iter::once(3)); // MAV_AUTOPILOT_ARDUPILOTMEGA
    p.extend(std::iter::once(0)); // base_mode：未解锁
    p.extend(std::iter::once(4)); // MAV_STATE_ACTIVE
    p.extend(std::iter::once(3)); // mavlink_version
    mav_frame(0, &p, seq, 50)
}

/// 从 `SET_POSITION_TARGET_GLOBAL_INT` 里读出来的、我们真正关心的几个字段。
#[derive(Debug, Clone, Copy)]
struct GotoFrame {
    lat_int: i32,
    lon_int: i32,
    alt: f32,
    type_mask: u16,
    target_system: u8,
    coordinate_frame: u8,
}

/// 假飞控：200 ms 一帧心跳（模式由 `mode` 实时控制），并把收到的 86 帧转出去。
async fn fake_vehicle(
    sock: TcpStream,
    mode: std::sync::Arc<std::sync::atomic::AtomicU32>,
    sink: tokio::sync::mpsc::Sender<GotoFrame>,
) {
    let (mut rd, mut wr) = tokio::io::split(sock);
    tokio::spawn(async move {
        let mut seq = 0u8;
        loop {
            let mode = mode.load(std::sync::atomic::Ordering::Relaxed);
            if wr.write_all(&heartbeat(mode, seq)).await.is_err() {
                return;
            }
            seq = seq.wrapping_add(1);
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });

    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 2048];
    loop {
        let n = match rd.read(&mut tmp).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        buf.extend_from_slice(&tmp[..n]);
        // 逐个切帧：GCS 会同时发心跳、数据流请求等，全部跳过。
        loop {
            let Some(pos) = buf.iter().position(|b| *b == 0xFD || *b == 0xFE) else {
                buf.clear();
                break;
            };
            buf.drain(..pos);
            let magic = buf[0];
            let hdr = if magic == 0xFD { 9 } else { 5 };
            if buf.len() < 1 + hdr {
                break;
            }
            let plen = buf[1] as usize;
            let total = 1 + hdr + plen + 2;
            if buf.len() < total {
                break;
            }
            let msgid: u32 = if magic == 0xFD {
                u32::from(buf[7]) | (u32::from(buf[8]) << 8) | (u32::from(buf[9]) << 16)
            } else {
                u32::from(buf[5])
            };
            let payload = buf[1 + hdr..1 + hdr + plen].to_vec();
            buf.drain(..total);
            if msgid == 86 && payload.len() >= 53 {
                let g = GotoFrame {
                    lat_int: i32::from_le_bytes(payload[4..8].try_into().expect("4 bytes")),
                    lon_int: i32::from_le_bytes(payload[8..12].try_into().expect("4 bytes")),
                    alt: f32::from_le_bytes(payload[12..16].try_into().expect("4 bytes")),
                    type_mask: u16::from_le_bytes(payload[48..50].try_into().expect("2 bytes")),
                    target_system: payload[50],
                    coordinate_frame: payload[52],
                };
                if sink.send(g).await.is_err() {
                    return;
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guided_target_is_sent_at_1hz_and_stops_when_leaving_guided() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind failed");
    let addr = listener
        .local_addr()
        .expect("localhost must have an address");
    let mode = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(4)); // GUIDED
    let (tx, mut rx) = tokio::sync::mpsc::channel::<GotoFrame>(64);

    let m = mode.clone();
    tokio::spawn(async move {
        if let Ok((sock, _)) = listener.accept().await {
            fake_vehicle(sock, m, tx).await;
        }
    });

    let hub = Hub::new(64);
    let io = transport::open(&transport::Endpoint::Tcp(addr))
        .await
        .expect("failed to connect to the fake flight controller");
    let (link_tx, link_rx) = tokio::sync::mpsc::channel::<server::hub::LinkCmd>(4);
    let h = hub.clone();
    tokio::spawn(async move {
        let mut lr = link_rx;
        let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let _ = pump(
            io,
            h,
            None,
            None,
            std::env::temp_dir(),
            &mut lr,
            std::env::temp_dir(),
            shutdown_rx,
        )
        .await;
    });
    let _link_tx = link_tx; // 保持切换通道活着

    // 等心跳把 custom_mode 灌进聚合器（"点飞到此处"的模式判断就读它）
    let mut waited_ms = 0u32;
    while hub.custom_mode().await != Some(4.0) {
        tokio::time::sleep(Duration::from_millis(50)).await;
        waited_ms += 50;
        assert!(
            waited_ms < 4000,
            "did not wait for a heartbeat to populate custom_mode within 4 s"
        );
    }

    hub.submit_guided(server::guided_cmd::GotoTarget {
        lat_deg: 47.3977419,
        lon_deg: 8.5455939,
        alt_m: 15.0,
    })
    .expect("channel not connected");
    let first = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("SET_POSITION_TARGET_GLOBAL_INT not sent within 2 s")
        .expect("channel closed");
    assert_eq!(first.lat_int, 473_977_419, "lat_int is not deg*1e7");
    assert_eq!(first.lon_int, 85_455_939, "lon_int is not deg*1e7");
    assert!((first.alt - 15.0).abs() < 1e-4, "alt unit is not metres");
    assert_eq!(
        first.type_mask, 0x0DF8,
        "type_mask should be position-only 0x0DF8"
    );
    assert_eq!(
        first.coordinate_frame,
        server::guided_cmd::FRAME_GLOBAL_RELATIVE_ALT_INT,
        "frame is not GLOBAL_RELATIVE_ALT_INT"
    );
    assert_ne!(
        first.target_system, 0,
        "target_system must be the flight controller sysid"
    );

    // ArduPilot 的位置目标 3 秒超时，只发一帧飞机会半路停住 —— 必须 1 Hz 重发
    let again = tokio::time::timeout(Duration::from_millis(2500), rx.recv())
        .await
        .expect("position target was not resent at 1 Hz")
        .expect("channel closed");
    assert_eq!(again.lat_int, 473_977_419);

    // 切出 GUIDED（心跳里改成 STABILIZE=0）：重发必须停。
    mode.store(0, std::sync::atomic::Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(1600)).await;
    while rx.try_recv().is_ok() {}
    let late = tokio::time::timeout(Duration::from_millis(2500), rx.recv()).await;
    assert!(
        late.is_err(),
        "still sending position targets after leaving GUIDED: {late:?}"
    );
}
