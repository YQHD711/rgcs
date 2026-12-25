//! 探针：在 PX4 上用 MAVFTP 列出日志目录并**测一个真实文件的下载吞吐**。
//!
//! 背景：`log_link.rs` 的下载路径是硬编码的 `/APM/LOGS/<id>.BIN`（ArduPilot 专用），
//! 在 PX4 上 open 会超时 → 回退 `LOG_REQUEST_DATA` → PX4 也不回那个 → 进度永远是 0。
//! 所以「PX4 上的日志下载速度」这个问题，得先能真的打开一个文件才能回答。
//!
//! 实测格式（PX4 1.18 / Pixhawk 6C）：`LIST_RO` 的应答是**变长条目**：
//! `1 字节类型字符（D=目录 / F=文件） + 名字 + NUL`，**没有 size / type 字段**。
//! （ArduPilot 的 `mavlink_ftp` 返回的是 pack 过的 dirent，两者不一样。）
//!
//! ```text
//! cargo run -p gcsd --example ftp_speed -- serial:COM14:115200
//! ```

use std::time::{Duration, Instant};

use gcsd::mavftp::{DATA_LEN, FtpDownload, OP_ACK, OP_LIST, PACKET_LEN};
use mav_core::MavMessage;
use mav_core::mavlink::dialects::all as apm;

fn frame(seq: u16, opcode: u8, offset: u32, data: &[u8]) -> MavMessage {
    let mut payload = [0u8; PACKET_LEN];
    payload[0..2].copy_from_slice(&seq.to_le_bytes());
    payload[2] = 1;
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

/// 列一个目录，返回 `(类型字符, 名字)`。
async fn list(
    session: &mav_core::MavSession,
    rx: &mut tokio::sync::broadcast::Receiver<mav_core::Frame>,
    path: &str,
    seq: u16,
) -> Vec<(char, String)> {
    let mut data = path.as_bytes().to_vec();
    data.push(0);
    session.send(frame(seq, OP_LIST, 0, &data)).await;
    let mut raw: Vec<u8> = Vec::new();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_millis(1200) {
        let Ok(Ok(f)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await else {
            continue;
        };
        let MavMessage::FILE_TRANSFER_PROTOCOL(ft) = &f.msg else {
            continue;
        };
        let p = &ft.payload;
        if p[3] != OP_ACK {
            continue;
        }
        let size = p[4] as usize;
        if size > 0 {
            raw.extend_from_slice(&p[12..(12 + size).min(PACKET_LEN)]);
        }
    }
    // 变长：类型字符 + 名字 + NUL
    let mut out = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let ty = raw[i] as char;
        i += 1;
        let start = i;
        while i < raw.len() && raw[i] != 0 {
            i += 1;
        }
        if start >= raw.len() {
            break;
        }
        // PX4 的 dirent name 形如 `22_46_43.ulg\t1242215`（名字 + TAB + 字节数），
        // 直接拿来当路径会 open 失败 —— 这是实测踩到的。
        let mut name = String::from_utf8_lossy(&raw[start..i]).to_string();
        if let Some((n, _sz)) = name.split_once('\t') {
            name = n.to_string();
        }
        i += 1;
        out.push((ty, name));
    }
    out
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ep: transport::Endpoint = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "serial:COM14:115200".into())
        .parse()?;
    let io = transport::open(&ep).await?;
    let (rd, wr) = tokio::io::split(io);
    let session = mav_core::MavSession::start(rd, wr, mav_core::SessionConfig::default());
    let mut rx = session.subscribe();
    println!("connected {ep}");
    for _ in 0..40 {
        if let Ok(Ok(f)) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await
            && matches!(f.msg, MavMessage::HEARTBEAT(_))
        {
            break;
        }
    }

    let top = list(&session, &mut rx, "/fs/microsd/log", 1).await;
    println!(" /fs/microsd/log has {} entries, first 5:", top.len());
    for (t, n) in top.iter().take(5) {
        println!("   {t} {n}");
    }
    let Some((_, dir)) = top.iter().find(|(t, _)| *t == 'D') else {
        println!("no subdirectory, trying files directly");
        return Ok(());
    };
    let sub = format!("/fs/microsd/log/{dir}");
    let files = list(&session, &mut rx, &sub, 2).await;
    println!(" {sub} has {} entries, first 5:", files.len());
    let mut best: Option<(String, &str)> = None;
    for (t, n) in files.iter() {
        println!("   {t} {n}");
        if *t == 'F' && best.is_none() {
            best = Some((n.clone(), &sub));
        }
    }
    // 选最小的那个先跑通（4 MB 的在一个 RTT 窗口里会等到超时）
    if let Some((t, n)) = files.iter().find(|(t, n)| *t == 'F' && n.ends_with(".ulg")) {
        let _ = t;
        best = Some((n.clone(), &sub));
    }
    let Some((name, dirpath)) = best else {
        println!("no files found");
        return Ok(());
    };

    // ---- 真的打开并下载，计时 ----
    let path = format!("{dirpath}/{name}");
    println!("starting MAVFTP download {path}");
    let mut dl = FtpDownload::new(path.clone(), (1, 1));
    let t0 = Instant::now();
    // **RESET 与 OPEN 必须串行**：PX4 的 FTP 会话状态机不接受"连发两条"
    // （实测连发时 OPEN 回 err=103 而不是 0）。先等 RESET 的 ACK，再 OPEN。
    session.send(dl.reset()).await;
    let tr = Instant::now();
    while tr.elapsed() < Duration::from_secs(2) {
        let Ok(Ok(f)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await else {
            continue;
        };
        if let Some(r) = gcsd::mavftp::parse_reply(&f.msg)
            && r.req_opcode == 2
        {
            println!("   [reset ack] err={}", r.error);
            break;
        }
    }
    session.send(dl.open()).await;
    let mut last_report = Instant::now();
    let mut known_size = 0u32;
    while t0.elapsed() < Duration::from_secs(120) {
        let Ok(Ok(f)) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await else {
            continue;
        };
        if let Some(r) = gcsd::mavftp::parse_reply(&f.msg) {
            // 打印每一条应答的错误码：PX4 的 OPEN 失败不会明说原因
            if r.req_opcode == 4 || r.error != 0 || !dl.opened {
                println!(
                    "   [reply] req={} err={} size={} burst_done={}",
                    r.req_opcode,
                    r.error,
                    r.data.len(),
                    r.burst_complete
                );
            }
        }
        dl.on_reply(&f.msg);
        for m in dl.pump() {
            session.send(m).await;
        }
        if !dl.opened {
            continue;
        }
        if known_size == 0 {
            known_size = dl.size;
            println!(
                "  file size {} bytes ({:.0} KB)",
                dl.size,
                dl.size as f64 / 1024.0
            );
        }
        if dl.is_done() {
            break;
        }
        if last_report.elapsed() > Duration::from_millis(500) {
            last_report = Instant::now();
            println!(
                "  {:>6.0} KB / {:.1}s = {:.1} KB/s",
                dl.buf.len() as f64 / 1024.0,
                t0.elapsed().as_secs_f64(),
                dl.buf.len() as f64 / 1024.0 / t0.elapsed().as_secs_f64()
            );
        }
    }
    let sec = t0.elapsed().as_secs_f64();
    let kb = dl.buf.len() as f64 / 1024.0;
    println!(
        "result: {} bytes / {:.2} s = **{:.1} KB/s**{}",
        dl.buf.len(),
        sec,
        kb / sec,
        if dl.is_done() {
            ""
        } else {
            " (incomplete, timed out)"
        }
    );
    Ok(())
}
