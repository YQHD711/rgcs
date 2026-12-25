//! 探针：用 MAVFTP `LIST_RO` 列目录，看 PX4 / ArduPilot 的日志目录长什么样。
//!
//! 为什么需要：`log_link.rs` 的下载路径是**硬编码 ArduPilot 的** `/APM/LOGS/<id>.BIN`，
//! 在 PX4 上必然 open 超时，然后回退到 `LOG_REQUEST_DATA` —— 而 PX4 也不回那个，
//! 于是「下载」进度永远 0。要测 PX4 上的吞吐，先得知道真实路径。
//!
//! ```text
//! cargo run -p gcsd --example ftp_probe -- serial:COM14:115200 /fs/microsd/log
//! ```

use std::time::Duration;

use gcsd::mavftp::{DATA_LEN, OP_ACK, OP_LIST, PACKET_LEN};
use mav_core::MavMessage;
use mav_core::mavlink::dialects::all as apm;

fn encode(seq: u16, session: u8, opcode: u8, offset: u32, data: &[u8]) -> MavMessage {
    let mut payload = [0u8; PACKET_LEN];
    payload[0..2].copy_from_slice(&seq.to_le_bytes());
    payload[2] = session;
    payload[3] = opcode;
    payload[4] = data.len().min(DATA_LEN) as u8;
    payload[8..12].copy_from_slice(&offset.to_le_bytes());
    let n = data.len().min(DATA_LEN);
    payload[12..12 + n].copy_from_slice(&data[..n]);
    MavMessage::FILE_TRANSFER_PROTOCOL(apm::FILE_TRANSFER_PROTOCOL_DATA {
        target_network: 0,
        target_system: 1,
        target_component: 1,
        payload,
    })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let ep: transport::Endpoint = args
        .next()
        .unwrap_or_else(|| "serial:COM14:115200".into())
        .parse()?;
    let paths: Vec<String> = args.collect();
    let paths = if paths.is_empty() {
        vec![
            "/fs/microsd/log".to_string(),
            "/fs/microsd".to_string(),
            "/".to_string(),
        ]
    } else {
        paths
    };

    let io = transport::open(&ep).await?;
    let (rd, wr) = tokio::io::split(io);
    let session = mav_core::MavSession::start(rd, wr, mav_core::SessionConfig::default());
    let mut rx = session.subscribe();
    println!("connected {ep}");

    // 等心跳
    for _ in 0..40 {
        if let Ok(Ok(f)) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await
            && matches!(f.msg, MavMessage::HEARTBEAT(_))
        {
            break;
        }
    }
    for path in &paths {
        println!("listing {path}");
        let mut data = path.as_bytes().to_vec();
        data.push(0);
        session.send(encode(1, 1, OP_LIST, 0, &data)).await;

        let t0 = std::time::Instant::now();
        let mut packets = 0usize;
        let mut entries: Vec<u8> = Vec::new();
        while t0.elapsed() < Duration::from_secs(3) {
            let Ok(Ok(f)) = tokio::time::timeout(Duration::from_millis(400), rx.recv()).await
            else {
                continue;
            };
            let MavMessage::FILE_TRANSFER_PROTOCOL(ft) = &f.msg else {
                continue;
            };
            let p = &ft.payload;
            if p[3] != OP_ACK {
                continue;
            }
            packets += 1;
            let size = p[4] as usize;
            let body = &p[12..(12 + size).min(PACKET_LEN)];
            // body[0] 是错误码，后面才是条目数据
            // 实测：PX4 的 LIST 应答里 data **直接从条目开始**（没有 error 前缀），
            // 所以这里整段收下，先按条目解析；解析不出来再当成错误码。
            println!(
                "  ACK size={size} first 8 bytes {:02x?}",
                &body[..body.len().min(8)]
            );
            entries.extend_from_slice(body);
        }

        println!(
            "received {packets} ACKs, entry data {} bytes",
            entries.len()
        );
        // **变长条目**：name 到 NUL 结尾 + size(u32) + type(u8)。
        // （按固定的 38 字节切会错位 —— 实测 PX4 的 name 是变长的）
        let mut i = 0usize;
        let mut shown = 0;
        while i < entries.len() && shown < 10 {
            let start = i;
            while i < entries.len() && entries[i] != 0 {
                i += 1;
            }
            if i >= entries.len() {
                break;
            }
            let name = String::from_utf8_lossy(&entries[start..i]).to_string();
            i += 1; // NUL
            if i + 5 > entries.len() {
                break;
            }
            let size =
                u32::from_le_bytes([entries[i], entries[i + 1], entries[i + 2], entries[i + 3]]);
            i += 4;
            let ty = entries[i];
            i += 1;
            println!("  {name:36} size={size:9} type={ty}");
            shown += 1;
        }
        if entries.len() < 38 {
            println!(
                "first 120 bytes of raw data: {:02x?}",
                &entries[..entries.len().min(120)]
            );
        }
    }
    Ok(())
}
