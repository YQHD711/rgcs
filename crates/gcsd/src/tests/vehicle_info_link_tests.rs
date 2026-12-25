//! 飞控身份识别的**链路级**验证：假飞控 + 真实 [`pump`]。
//!
//! 自动验证四件事：
//! 1. 建链后地面站**主动**发 `MAV_CMD_REQUEST_MESSAGE`(512)，`param1` 是 148；
//! 2. 收到 `AUTOPILOT_VERSION` 后按 `autopilot` 选对版本解码布局（ArduPilot / PX4 各一条）；
//! 3. 广播的 `vehicle.info` 帧字段齐全、uid 是 `0x…` 十六进制；
//! 4. 拿到版本后**停止**请求（不会 1 Hz 反复问）。
//!
//! 唯一验证不到的：真飞控的 `flight_sw_version` 是不是真按这两套编码填的——
//! 那需要对着真实固件源码或真机核对，测试里只能钉住"我们怎么解"。

use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// MAVLink 的 CRC-16/MCRF4XX（X.25），和 mavlink crate 内部同一算法。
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
fn heartbeat(autopilot: u8, mavtype: u8, seq: u8) -> Vec<u8> {
    let mut p = Vec::with_capacity(9);
    p.extend_from_slice(&0u32.to_le_bytes()); // custom_mode
    p.push(mavtype);
    p.push(autopilot);
    p.push(0); // base_mode：未解锁
    p.push(4); // MAV_STATE_ACTIVE
    p.push(3); // mavlink_version
    mav_frame(0, &p, seq, 50)
}

/// 收到的一次 COMMAND_LONG，只看我们关心的字段。
#[derive(Debug, Clone, Copy)]
struct VersionReq {
    command: u16,
    param1: f32,
    target_system: u8,
}

/// 假飞控：200 ms 心跳（autopilot/mavtype 固定），收到 512/148 请求就回一帧
/// `AUTOPILOT_VERSION`，并把看到的命令转出去。
async fn fake_vehicle(
    sock: TcpStream,
    autopilot: u8,
    mavtype: u8,
    version: mav_core::mavlink::dialects::all::AUTOPILOT_VERSION_DATA,
    sink: tokio::sync::mpsc::Sender<VersionReq>,
) {
    // 写端只有一个任务持有（tokio::io::split 的两半不能两处同时用），
    // 心跳任务与应答都往这个 channel 里塞字节。
    let (mut rd, mut wr) = tokio::io::split(sock);
    let (otx, mut orx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
    tokio::spawn(async move {
        while let Some(bytes) = orx.recv().await {
            if wr.write_all(&bytes).await.is_err() {
                return;
            }
        }
    });
    let hb_tx = otx.clone();
    tokio::spawn(async move {
        let mut seq = 0u8;
        loop {
            if hb_tx
                .send(heartbeat(autopilot, mavtype, seq))
                .await
                .is_err()
            {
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
        loop {
            let Some(pos) = buf.iter().position(|b| *b == 0xFD || *b == 0xFE) else {
                buf.clear();
                break;
            };
            buf.drain(..pos);
            let hdr = if buf[0] == 0xFD { 9 } else { 5 };
            if buf.len() < 1 + hdr {
                break;
            }
            let plen = buf[1] as usize;
            let total = 1 + hdr + plen + 2;
            if buf.len() < total {
                break;
            }
            let msgid: u32 = if buf[0] == 0xFD {
                u32::from(buf[7]) | (u32::from(buf[8]) << 8) | (u32::from(buf[9]) << 16)
            } else {
                u32::from(buf[5])
            };
            let payload = buf[1 + hdr..1 + hdr + plen].to_vec();
            buf.drain(..total);
            // COMMAND_LONG(76)：param1..7 是 7 个 f32，然后 command(u16)、
            // target_system、target_component、confirmation。
            //
            // **长度不是固定的 33**：MAVLink v2 会把 payload 尾部的 0 截掉
            // (PITFALLS A5)，我们的帧 target_component/confirmation 都是 0，
            // 实测只剩 31 字节。所以按"字段偏移存在就取，不存在当 0"来读。
            if msgid != 76 || payload.len() < 30 {
                continue;
            }
            let req = VersionReq {
                param1: f32::from_le_bytes(payload[0..4].try_into().expect("4 bytes")),
                command: u16::from_le_bytes(payload[28..30].try_into().expect("2 bytes")),
                target_system: payload.get(30).copied().unwrap_or(0),
            };
            if sink.send(req).await.is_err() {
                return;
            }
            // 只有"要 AUTOPILOT_VERSION"才应答；其余命令（流率设置等）不管。
            if req.command == server::vehicle_info::CMD_REQUEST_MESSAGE
                && (req.param1 - server::vehicle_info::AUTOPILOT_VERSION_MSGID as f32).abs() < 0.5
            {
                let msg = mav_core::MavMessage::AUTOPILOT_VERSION(version.clone());
                let mut bytes: Vec<u8> = Vec::new();
                if mav_core::mavlink::write_versioned_msg(
                    &mut bytes,
                    mav_core::MavlinkVersion::V2,
                    mav_core::mavlink::MavHeader {
                        system_id: 1,
                        component_id: 1,
                        sequence: 0,
                    },
                    &msg,
                )
                .is_err()
                {
                    return;
                }
                if otx.send(bytes).await.is_err() {
                    return;
                }
            }
        }
    }
}

type CtlRx = tokio::sync::broadcast::Receiver<std::sync::Arc<String>>;

/// 启动"假飞控 + pump"，返回 (hub, 命令接收端, 控制帧订阅端)。
async fn start_link(
    autopilot: u8,
    mavtype: u8,
    version: mav_core::mavlink::dialects::all::AUTOPILOT_VERSION_DATA,
) -> (
    std::sync::Arc<Hub>,
    tokio::sync::mpsc::Receiver<VersionReq>,
    CtlRx,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind failed");
    let addr = listener
        .local_addr()
        .expect("localhost always has an address");
    let (tx, rx) = tokio::sync::mpsc::channel::<VersionReq>(64);
    tokio::spawn(async move {
        if let Ok((sock, _)) = listener.accept().await {
            fake_vehicle(sock, autopilot, mavtype, version, tx).await;
        }
    });

    let hub = Hub::new(64);
    let ctl = hub.subscribe_control();
    let io = transport::open(&transport::Endpoint::Tcp(addr))
        .await
        .expect("cannot connect to the fake FC");
    let (link_tx, link_rx) = tokio::sync::mpsc::channel::<server::hub::LinkCmd>(4);
    let h = hub.clone();
    // 切换通道要活到 pump 结束：提前 drop 会让它立刻以为"收到切换请求"而退出。
    tokio::spawn(async move {
        let mut lr = link_rx;
        let keep = link_tx;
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
        drop(keep);
    });
    (hub, rx, ctl)
}

/// 等一帧 **512（请求消息）** 的 COMMAND_LONG。
///
/// 必须过滤：链路建立时 session 自己会先发一批 511（SET_MESSAGE_INTERVAL）
/// 请求数据流，它们同样走 COMMAND_LONG，混在这里会误导断言。
async fn wait_version_request(
    reqs: &mut tokio::sync::mpsc::Receiver<VersionReq>,
    timeout: Duration,
) -> VersionReq {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let left = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .expect("timed out without sending an AUTOPILOT_VERSION request");
        let req = tokio::time::timeout(left, reqs.recv())
            .await
            .expect("timed out without sending an AUTOPILOT_VERSION request")
            .expect("request channel closed");
        if req.command == server::vehicle_info::CMD_REQUEST_MESSAGE {
            return req;
        }
    }
}

/// 从控制帧流里等一条 [`vehicle.info`]。
async fn wait_vehicle_info(ctl: &mut CtlRx, timeout: Duration) -> serde_json::Value {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let left = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .expect("timed out without receiving vehicle.info");
        let txt = tokio::time::timeout(left, ctl.recv())
            .await
            .expect("timed out without receiving vehicle.info")
            .expect("control frame channel closed");
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt)
            && v.get("type").and_then(|x| x.as_str()) == Some("vehicle.info")
        {
            return v;
        }
    }
}

/// ArduPilot 排布：0xFF|04|05|07 → 4.5.7
fn ardu_version() -> mav_core::mavlink::dialects::all::AUTOPILOT_VERSION_DATA {
    mav_core::mavlink::dialects::all::AUTOPILOT_VERSION_DATA {
        // 排布：major<<24 | minor<<16 | patch<<8 | type（两族一致；
        // 早先"类型在高字节"是错的，见 server::vehicle_info::layout_of 的注释）
        flight_sw_version: u32::from_be_bytes([4, 5, 7, 0xFF]),
        middleware_sw_version: u32::from_be_bytes([4, 5, 7, 0xFF]),
        os_sw_version: u32::from_be_bytes([4, 5, 7, 0xFF]),
        board_version: 0x35,
        vendor_id: 0x1209,
        product_id: 0x5741,
        uid: 0x0033_0047_3830_510C,
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_version_and_broadcasts_vehicle_info_for_ardupilot() {
    // MAV_AUTOPILOT_ARDUPILOTMEGA = 3，MAV_TYPE_QUADROTOR = 2
    let (_hub, mut reqs, mut ctl) = start_link(3, 2, ardu_version()).await;

    // 1) 主动请求：建链约 1 s 后发一帧 512/param1=148，目标是飞控 sysid
    let req = wait_version_request(&mut reqs, Duration::from_secs(4)).await;
    assert_eq!(
        req.command,
        server::vehicle_info::CMD_REQUEST_MESSAGE,
        "the request command id should be MAV_CMD_REQUEST_MESSAGE(512)"
    );
    assert!(
        (req.param1 - 148.0).abs() < 0.5,
        "param1 must be 148 (the AUTOPILOT_VERSION msgid), got {}",
        req.param1
    );
    assert_eq!(
        req.target_system, 1,
        "the target should be the FC sysid learned from the heartbeat"
    );

    // 2) 版本解码 + 帧内容
    let info = wait_vehicle_info(&mut ctl, Duration::from_secs(4)).await;
    assert_eq!(info["autopilot"], 3);
    assert_eq!(info["autopilot_name"], "ArduPilot");
    assert_eq!(info["vehicle_type"], 2);
    assert_eq!(info["vehicle_type_name"], "Quadrotor");
    assert_eq!(info["fw_name"], "ArduCopter");
    assert_eq!(
        info["fw_version"], "4.5.7",
        "ArduPilot layout decoded incorrectly: {info}"
    );
    assert_eq!(
        info["fw_version_raw"],
        i64::from(u32::from_be_bytes([4, 5, 7, 0xFF]))
    );
    assert_eq!(info["uid"], "0x003300473830510C");
    assert_eq!(info["board_version"], 0x35);
    assert_eq!(info["vendor_id"], 0x1209);
    assert_eq!(info["product_id"], 0x5741);
    assert!(
        info["label"]
            .as_str()
            .unwrap_or("")
            .starts_with("ArduCopter 4.5.7 · uid 0x"),
        "status bar text is wrong: {}",
        info["label"]
    );
    assert!(
        info["capabilities"].is_number(),
        "capabilities must be a number"
    );

    // 3) 已经存进 hub（后连的客户端靠它拿，见 hub::vehicle_info）
    assert!(
        _hub.vehicle_info().is_some(),
        "the hub did not keep vehicle.info; late clients would never see the FC identity"
    );

    // 4) 拿到版本后停止请求：再等 4 秒不该再有 512 请求
    //    （511 数据流请求是链路建立时的一次性动作，允许它还在管道里）
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while let Some(left) = deadline.checked_duration_since(tokio::time::Instant::now()) {
        match tokio::time::timeout(left, reqs.recv()).await {
            Ok(Some(r)) => assert_ne!(
                r.command,
                server::vehicle_info::CMD_REQUEST_MESSAGE,
                "still requesting after AUTOPILOT_VERSION was received"
            ),
            _ => break,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decodes_px4_layout_by_autopilot_field() {
    // MAV_AUTOPILOT_PX4 = 12；同样的原始字段在 PX4 布局下才是 1.14.0
    let mut d = ardu_version();
    // PX4 1.14.0 正式版：主版本在最高字节，类型在最低字节
    d.flight_sw_version = u32::from_be_bytes([1, 14, 0, 0xFF]);
    d.middleware_sw_version = u32::from_be_bytes([1, 14, 0, 0xFF]);
    d.os_sw_version = u32::from_be_bytes([1, 14, 0, 0xFF]);
    let (_hub, _reqs, mut ctl) = start_link(12, 2, d).await;

    let info = wait_vehicle_info(&mut ctl, Duration::from_secs(6)).await;
    assert_eq!(info["autopilot"], 12);
    assert_eq!(info["autopilot_name"], "PX4");
    assert_eq!(info["fw_name"], "PX4");
    assert_eq!(
        info["fw_version"], "1.14.0",
        "PX4 layout decoded incorrectly: {info}"
    );
    assert_eq!(
        info["fw_version_raw"],
        i64::from(u32::from_be_bytes([1, 14, 0, 0xFF]))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hello_carries_vehicle_info_for_late_clients() {
    let (hub, _reqs, mut ctl) = start_link(3, 2, ardu_version()).await;
    // 等身份识别完再起服务：模拟"页面在链路建立之后才打开"
    let info = wait_vehicle_info(&mut ctl, Duration::from_secs(4)).await;
    assert_eq!(info["fw_version"], "4.5.7");

    let http = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("HTTP bind failed");
    let http_addr = http.local_addr().expect("has an address");
    let h2 = hub.clone();
    tokio::spawn(async move {
        let cfg = server::ServerConfig {
            listen: http_addr,
            token: None,
            tiles: None,
            web_dir: None,
            push_hz: 20.0,
            params: None,
            log_dir: None,
            data_dir: None,
            shutdown: None,
            #[cfg(feature = "domain-firmware")]
            firmware: None,
            // 测试只关心 WS/参数，这两项留空（agent 会让 serve 尝试启动 MCP）
            #[cfg(feature = "domain-ai")]
            agent: None,
            settings_path: None,
        };
        let _ = server::serve_on(cfg, h2, http).await;
    });

    let mut ws = super::guided_ws_tests::WsClient::connect(http_addr.port()).await;
    let hello = ws
        .recv_until("\"hello\"", Duration::from_secs(3))
        .await
        .expect("did not receive hello");
    assert!(
        hello.contains("\"vehicle\""),
        "hello has no vehicle field (late clients would not see the FC identity): {hello}"
    );
    assert!(hello.contains("ArduCopter 4.5.7"), "{hello}");
}
