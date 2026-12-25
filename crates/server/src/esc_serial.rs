//! 独立串口 BLHeli 4way（本地 COM/tty 直接连接电调配置接口）。
//!
//! 与 `gcsd::blheli_link` 是同一套 4way 线缆帧（请求 `/`(0x2F)、回复 `.`(0x2E)、
//! XMODEM CRC16），但不经过飞控 MAVLink 链路：由 server 直接打开本机串口收发。
//!
//! 为什么用阻塞 `serialport` + 独立线程而不是 `transport::serial`（tokio-serial）：
//! Windows 上 tokio-serial 的最小往返实测约 30 ms（见 docs/PITFALLS.md E7、固件刷写
//! `crates/firmware/src/port.rs`），而 4way 是严格一问一答，一次配置读写有几十次往返，
//! 30 ms 会被放大成几十秒；阻塞读只有约 1 ms。
//!
//! 适用场景：
//! - USB 转串口适配器 / 飞控串口运行 4way 接口（ArduPilot `SERVO_BLH_PORT` 直连、
//!   Betaflight/INAV 4way 串口、PX4 `esc_4way start -d` 或 `SYS_USB_AUTO=1` 的 USB 服务端）；
//! - 不需要也不占用当前 MAVLink 链路，回放/离线状态下同样可用（只要 WS 连着 gcsd）。

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tracing::{info, warn};

use crate::hub::Hub;

pub const DEFAULT_BAUD: u32 = 115_200;
pub const MIN_BAUD: u32 = 1_200;
pub const MAX_BAUD: u32 = 12_000_000;
pub const DEFAULT_TIMEOUT_MS: u64 = 1_000;
pub const MAX_TIMEOUT_MS: u64 = 10_000;

const ESCAPE_REQUEST: u8 = 0x2F;
const ESCAPE_REPLY: u8 = 0x2E;
const ACK_OK: u8 = 0x00;
const MAX_PAYLOAD: usize = 256;

/// CRC-16/XMODEM（初值 0，多项式 0x1021），覆盖从转义字节到 CRC 之前的全部字节。
pub fn crc16_xmodem(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// 编码一条 4way 请求。空 payload 按线缆约定补一个 0x00 占位字节（LEN=1）。
pub fn encode_request(cmd: u8, address: u16, payload: &[u8]) -> Result<Vec<u8>, String> {
    let wire: &[u8] = if payload.is_empty() { &[0u8] } else { payload };
    if wire.len() > MAX_PAYLOAD {
        return Err(i18n::tr!("be.srv_http.esc.wire_too_large"));
    }
    let len_byte = (wire.len() & 0xFF) as u8; // 256 -> 0
    let mut frame = Vec::with_capacity(wire.len() + 8);
    frame.push(ESCAPE_REQUEST);
    frame.push(cmd);
    frame.extend_from_slice(&address.to_be_bytes());
    frame.push(len_byte);
    frame.extend_from_slice(wire);
    let crc = crc16_xmodem(&frame);
    frame.extend_from_slice(&crc.to_be_bytes());
    Ok(frame)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub cmd: u8,
    pub address: u16,
    pub payload: Vec<u8>,
    pub ack: u8,
}

/// 增量回复解析器：容忍字节流切分、旧数据噪声与坏 CRC。
#[derive(Default)]
pub struct ReplyParser {
    buf: Vec<u8>,
}

impl ReplyParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Reply> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            match self.buf.iter().position(|&b| b == ESCAPE_REPLY) {
                Some(0) => {}
                Some(pos) => {
                    self.buf.drain(..pos);
                }
                None => {
                    self.buf.clear();
                    break;
                }
            }
            if self.buf.len() < 5 {
                break;
            }
            let plen = if self.buf[4] == 0 {
                256
            } else {
                usize::from(self.buf[4])
            };
            let total = plen + 8; // escape+cmd+addr2+len + payload + ack + crc2
            if self.buf.len() < total {
                break;
            }
            let crc_off = 6 + plen;
            let want = u16::from_be_bytes([self.buf[crc_off], self.buf[crc_off + 1]]);
            let got = crc16_xmodem(&self.buf[..crc_off]);
            if want != got {
                self.buf.drain(..1);
                continue;
            }
            let reply = Reply {
                cmd: self.buf[1],
                address: u16::from_be_bytes([self.buf[2], self.buf[3]]),
                payload: self.buf[5..5 + plen].to_vec(),
                ack: self.buf[5 + plen],
            };
            self.buf.drain(..total);
            out.push(reply);
        }
        if self.buf.len() > 4096 {
            let keep = self.buf.len() - 1024;
            self.buf.drain(..keep);
        }
        out
    }
}

fn ack_text(ack: u8) -> String {
    match ack {
        0x00 => "OK".to_string(),
        0x02 => i18n::tr!("be.srv_http.esc.ack_illegal_cmd"),
        0x03 => i18n::tr!("be.srv_http.esc.ack_crc_error"),
        0x04 => i18n::tr!("be.srv_http.esc.ack_verify_error"),
        0x08 => i18n::tr!("be.srv_http.esc.ack_illegal_channel"),
        0x09 => i18n::tr!("be.srv_http.esc.ack_illegal_param"),
        0x0F => i18n::tr!("be.srv_http.esc.ack_general_error"),
        0xC0 => i18n::tr!("be.srv_http.esc.ack_verify_failed"),
        0xC1 => i18n::tr!("be.srv_http.esc.ack_cmd_error"),
        0xC2 => i18n::tr!("be.srv_http.esc.ack_crc_from_esc"),
        _ => i18n::tr!("be.srv_http.esc.ack_unknown"),
    }
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[usize::from(b >> 4)] as char);
        s.push(HEX[usize::from(b & 0x0F)] as char);
    }
    s
}

// ============================================================================
// 会话线程
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct PendingInfo {
    id: u64,
    cmd: u8,
    address: u16,
}

#[derive(Debug, Clone, Default)]
struct Snapshot {
    open: bool,
    port: String,
    baud: u32,
    pending: Option<PendingInfo>,
    error: String,
}

impl From<PendingInfo> for Value {
    fn from(p: PendingInfo) -> Self {
        json!({"id": p.id, "cmd": p.cmd, "address": p.address})
    }
}

fn snapshot_json(s: &Snapshot) -> Value {
    json!({
        "type": "blheli.serial.state",
        "open": s.open,
        "port": s.port,
        "baud": s.baud,
        "pending": s.pending.map(Value::from),
        "error": s.error,
    })
}

fn error_json(id: u64, code: &str, message: impl Into<String>) -> Value {
    json!({
        "type": "blheli.error",
        "source": "serial",
        "id": id,
        "code": code,
        "message": message.into(),
    })
}

fn reply_json(id: u64, reply: &Reply) -> Value {
    json!({
        "type": "blheli.reply",
        "source": "serial",
        "id": id,
        "cmd": reply.cmd,
        "address": reply.address,
        "payloadHex": to_hex(&reply.payload),
        "ack": reply.ack,
        "ackText": ack_text(reply.ack),
        "ok": reply.ack == ACK_OK,
    })
}

/// 提交给独立串口线程的请求。
pub struct Request {
    pub id: u64,
    pub cmd: u8,
    pub address: u16,
    pub payload: Vec<u8>,
    pub timeout_ms: u64,
}

enum Cmd {
    Open {
        port: String,
        baud: u32,
        dtr_reset: bool,
    },
    Close,
    Get,
    Request(Request),
}

/// 独立串口 4way 会话管理器。命令通过无界通道交给工作线程，状态快照加锁共享。
pub struct EscSerialManager {
    tx: UnboundedSender<Cmd>,
    snapshot: Arc<Mutex<Snapshot>>,
}

impl EscSerialManager {
    pub fn new(hub: Arc<Hub>) -> Self {
        let (tx, rx) = unbounded_channel::<Cmd>();
        let snapshot = Arc::new(Mutex::new(Snapshot::default()));
        let snap = snapshot.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("esc-serial".into())
            .spawn(move || worker(hub, rx, snap))
        {
            warn!(error = %e, "failed to start dedicated serial 4way thread");
        }
        Self { tx, snapshot }
    }

    pub fn state_json(&self) -> Value {
        let s = self
            .snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        snapshot_json(&s)
    }

    pub fn open(&self, port: String, baud: u32, dtr_reset: bool) -> Result<(), String> {
        if port.trim().is_empty() {
            return Err(i18n::tr!("be.srv_http.esc.port_empty"));
        }
        if port.len() > 260 {
            return Err(i18n::tr!("be.srv_http.esc.port_too_long"));
        }
        if !(MIN_BAUD..=MAX_BAUD).contains(&baud) {
            return Err(i18n::tr!(
                "be.srv_http.esc.baud_out_of_range",
                "min" => MIN_BAUD,
                "max" => MAX_BAUD
            ));
        }
        self.tx
            .send(Cmd::Open {
                port,
                baud,
                dtr_reset,
            })
            .map_err(|_| i18n::tr!("be.srv_http.esc.worker_not_running"))
    }

    pub fn close(&self) -> Result<(), String> {
        self.tx
            .send(Cmd::Close)
            .map_err(|_| i18n::tr!("be.srv_http.esc.worker_not_running"))
    }

    pub fn get(&self) -> Result<(), String> {
        self.tx
            .send(Cmd::Get)
            .map_err(|_| i18n::tr!("be.srv_http.esc.worker_not_running"))
    }

    pub fn submit(&self, req: Request) -> Result<(), String> {
        if req.payload.len() > MAX_PAYLOAD {
            return Err(i18n::tr!("be.srv_http.esc.payload_too_large"));
        }
        self.tx
            .send(Cmd::Request(req))
            .map_err(|_| i18n::tr!("be.srv_http.esc.worker_not_running"))
    }
}

struct Session {
    port: Box<dyn serialport::SerialPort>,
    parser: ReplyParser,
}

fn lock_snapshot(snap: &Mutex<Snapshot>) -> std::sync::MutexGuard<'_, Snapshot> {
    snap.lock().unwrap_or_else(|e| e.into_inner())
}

fn broadcast_state(hub: &Hub, snap: &Mutex<Snapshot>) {
    let s = lock_snapshot(snap).clone();
    hub.broadcast_control(snapshot_json(&s).to_string());
}

fn set_snapshot(snap: &Mutex<Snapshot>, f: impl FnOnce(&mut Snapshot)) {
    let mut s = lock_snapshot(snap);
    f(&mut s);
}

fn open_port(
    port: &str,
    baud: u32,
    dtr_reset: bool,
) -> Result<Box<dyn serialport::SerialPort>, String> {
    let name = transport::serial::normalize_port(port);
    let mut p = serialport::new(&name, baud)
        .timeout(Duration::from_millis(10))
        .open()
        .map_err(|e| {
            i18n::tr!(
                "be.srv_http.esc.open_port_failed",
                "port" => port,
                "error" => e
            )
        })?;
    // 置高 DTR/RTS：多数 USB CDC（含 PX4 esc_4way 服务端）把 DTR 当作主机已连接的标志；
    // 置高对普通 USB 转串口适配器无副作用。
    let _ = p.write_data_terminal_ready(true);
    let _ = p.write_request_to_send(true);
    if dtr_reset {
        // 可选：部分 4way 适配器/飞控串口需要一次 DTR 低脉冲复位。
        let _ = p.write_data_terminal_ready(false);
        std::thread::sleep(Duration::from_millis(120));
        let _ = p.write_data_terminal_ready(true);
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = p.clear(serialport::ClearBuffer::Input);
    Ok(p)
}

fn worker(hub: Arc<Hub>, mut rx: UnboundedReceiver<Cmd>, snap: Arc<Mutex<Snapshot>>) {
    let mut session: Option<Session> = None;
    loop {
        if session.is_none() {
            let Some(cmd) = rx.blocking_recv() else { break };
            match cmd {
                Cmd::Open {
                    port,
                    baud,
                    dtr_reset,
                } => match open_port(&port, baud, dtr_reset) {
                    Ok(handle) => {
                        set_snapshot(&snap, |s| {
                            s.open = true;
                            s.port = port.clone();
                            s.baud = baud;
                            s.pending = None;
                            s.error.clear();
                        });
                        broadcast_state(&hub, &snap);
                        info!(port = %port, baud, "dedicated serial 4way opened");
                        session = Some(Session {
                            port: handle,
                            parser: ReplyParser::new(),
                        });
                    }
                    Err(msg) => {
                        set_snapshot(&snap, |s| {
                            s.open = false;
                            s.port = port.clone();
                            s.baud = baud;
                            s.pending = None;
                            s.error = msg.clone();
                        });
                        broadcast_state(&hub, &snap);
                        warn!(port = %port, error = %msg, "failed to open dedicated serial port");
                    }
                },
                Cmd::Close => {
                    set_snapshot(&snap, |s| {
                        s.open = false;
                        s.pending = None;
                        s.error.clear();
                    });
                    broadcast_state(&hub, &snap);
                }
                Cmd::Get => broadcast_state(&hub, &snap),
                Cmd::Request(req) => {
                    hub.broadcast_control(
                        error_json(req.id, "not_open", i18n::tr!("be.srv_http.esc.not_open"))
                            .to_string(),
                    );
                }
            }
            continue;
        }

        // 会话已打开：等待下一条命令（空闲时不轮询串口，4way 是严格一问一答）
        let Some(cmd) = rx.blocking_recv() else { break };
        match cmd {
            Cmd::Close => {
                session = None;
                set_snapshot(&snap, |s| {
                    s.open = false;
                    s.pending = None;
                    s.error.clear();
                });
                broadcast_state(&hub, &snap);
                info!("dedicated serial 4way closed");
            }
            Cmd::Get => broadcast_state(&hub, &snap),
            Cmd::Open { .. } => {
                hub.broadcast_control(
                    error_json(0, "busy", i18n::tr!("be.srv_http.esc.port_already_open"))
                        .to_string(),
                );
            }
            Cmd::Request(req) => {
                let keep = handle_request(&hub, &snap, &mut rx, session.as_mut().unwrap(), req);
                if !keep {
                    session = None;
                }
            }
        }
    }
}

/// 处理一条请求 → 等待匹配回复。返回 true 表示串口会话仍可用。
fn handle_request(
    hub: &Hub,
    snap: &Mutex<Snapshot>,
    rx: &mut UnboundedReceiver<Cmd>,
    session: &mut Session,
    req: Request,
) -> bool {
    let timeout_ms = if req.timeout_ms == 0 {
        DEFAULT_TIMEOUT_MS
    } else {
        req.timeout_ms.min(MAX_TIMEOUT_MS)
    };
    let frame = match encode_request(req.cmd, req.address, &req.payload) {
        Ok(f) => f,
        Err(msg) => {
            hub.broadcast_control(error_json(req.id, "bad_request", msg).to_string());
            return true;
        }
    };
    session.parser = ReplyParser::new();
    if let Err(e) = session
        .port
        .write_all(&frame)
        .and_then(|_| session.port.flush())
    {
        let msg = i18n::tr!("be.srv_http.esc.write_failed", "error" => e);
        set_snapshot(snap, |s| {
            s.open = false;
            s.pending = None;
            s.error = msg.clone();
        });
        hub.broadcast_control(error_json(req.id, "link_down", msg).to_string());
        broadcast_state(hub, snap);
        return false;
    }
    set_snapshot(snap, |s| {
        s.pending = Some(PendingInfo {
            id: req.id,
            cmd: req.cmd,
            address: req.address,
        });
        s.error.clear();
    });
    broadcast_state(hub, snap);

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut buf = [0u8; 512];
    loop {
        // 等待回复期间仍要响应关闭/查询；新的请求立即按 busy 拒绝。
        loop {
            match rx.try_recv() {
                Ok(Cmd::Close) => {
                    set_snapshot(snap, |s| {
                        s.open = false;
                        s.pending = None;
                        s.error.clear();
                    });
                    hub.broadcast_control(
                        error_json(req.id, "closed", i18n::tr!("be.srv_http.esc.port_closed"))
                            .to_string(),
                    );
                    broadcast_state(hub, snap);
                    return false;
                }
                Ok(Cmd::Request(other)) => {
                    hub.broadcast_control(
                        error_json(
                            other.id,
                            "busy",
                            i18n::tr!("be.srv_http.esc.request_pending"),
                        )
                        .to_string(),
                    );
                }
                Ok(Cmd::Open { .. }) => {
                    hub.broadcast_control(
                        error_json(0, "busy", i18n::tr!("be.srv_http.esc.port_already_open"))
                            .to_string(),
                    );
                }
                Ok(Cmd::Get) => broadcast_state(hub, snap),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return true,
            }
        }

        match session.port.read(&mut buf) {
            Ok(n) if n > 0 => {
                for reply in session.parser.feed(&buf[..n]) {
                    if reply.cmd == req.cmd && reply.address == req.address {
                        hub.broadcast_control(reply_json(req.id, &reply).to_string());
                        set_snapshot(snap, |s| {
                            s.pending = None;
                            s.error.clear();
                        });
                        broadcast_state(hub, snap);
                        return true;
                    }
                }
            }
            Ok(_) => {}
            Err(e)
                if e.kind() == std::io::ErrorKind::TimedOut
                    || e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => {
                let msg = i18n::tr!("be.srv_http.esc.read_failed", "error" => e);
                set_snapshot(snap, |s| {
                    s.open = false;
                    s.pending = None;
                    s.error = msg.clone();
                });
                hub.broadcast_control(error_json(req.id, "link_down", msg).to_string());
                broadcast_state(hub, snap);
                return false;
            }
        }
        if Instant::now() >= deadline {
            // 超时信息同时写进快照并随状态帧广播：前端以状态帧里的 error 为准同步提示，
            // 下一条请求开始 / 收到回复 / 关闭时服务端清空 error，前端随之清除，不会滞留。
            let msg = i18n::tr!(
                "be.srv_http.esc.reply_timeout",
                "timeout_ms" => timeout_ms,
                "cmd" => format!("{:02X}", req.cmd)
            );
            hub.broadcast_control(error_json(req.id, "timeout", msg.clone()).to_string());
            set_snapshot(snap, |s| {
                s.pending = None;
                s.error = msg;
            });
            broadcast_state(hub, snap);
            return true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply_frame(cmd: u8, address: u16, payload: &[u8], ack: u8) -> Vec<u8> {
        let mut f = vec![ESCAPE_REPLY, cmd];
        f.extend_from_slice(&address.to_be_bytes());
        f.push((payload.len() & 0xFF) as u8);
        f.extend_from_slice(payload);
        f.push(ack);
        let crc = crc16_xmodem(&f);
        f.extend_from_slice(&crc.to_be_bytes());
        f
    }

    #[test]
    fn crc_known_vector() {
        assert_eq!(crc16_xmodem(b"123456789"), 0x31C3);
    }

    #[test]
    fn encode_zero_payload_has_dummy_byte_and_be_crc() {
        let f = encode_request(0x30, 0, &[]).unwrap();
        assert_eq!(f[0], ESCAPE_REQUEST);
        assert_eq!(f[1], 0x30);
        assert_eq!(&f[2..5], &[0, 0, 1]);
        assert_eq!(f[5], 0);
        let crc = crc16_xmodem(&f[..6]);
        assert_eq!(&f[6..], crc.to_be_bytes());
    }

    #[test]
    fn encode_rejects_oversize_and_uses_zero_len_for_256() {
        assert!(encode_request(0x3B, 0, &[0u8; 257]).is_err());
        let f = encode_request(0x3B, 0x1234, &[1u8; 256]).unwrap();
        assert_eq!(&f[2..5], &[0x12, 0x34, 0]);
        assert_eq!(f.len(), 256 + 7);
    }

    #[test]
    fn parse_reply_with_noise_and_split() {
        let mut stream = vec![0xFD, 0x12, 0x00];
        stream.extend(reply_frame(0x37, 0, &[0xE8, 0xB1, 0, 0], 0));
        stream.extend(reply_frame(0x32, 1, b"ARDUP", 0));
        let mut p = ReplyParser::new();
        let mut got = Vec::new();
        for byte in stream {
            got.extend(p.feed(&[byte]));
        }
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].cmd, 0x37);
        assert_eq!(got[0].payload, vec![0xE8, 0xB1, 0, 0]);
        assert_eq!(got[1].address, 1);
        assert_eq!(got[1].payload, b"ARDUP");
    }

    #[test]
    fn bad_crc_resyncs_to_next_frame() {
        let mut bad = reply_frame(0x31, 0, &[107], 0);
        *bad.last_mut().unwrap() ^= 0xFF;
        bad.extend(reply_frame(0x31, 0, &[107], 0));
        let got = ReplyParser::new().feed(&bad);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].payload, vec![107]);
    }

    #[test]
    fn snapshot_json_shape() {
        let s = Snapshot {
            open: true,
            port: "COM3".into(),
            baud: 115200,
            pending: Some(PendingInfo {
                id: 7,
                cmd: 0x37,
                address: 0,
            }),
            error: String::new(),
        };
        let v = snapshot_json(&s);
        assert_eq!(v["type"], "blheli.serial.state");
        assert_eq!(v["open"], true);
        assert_eq!(v["port"], "COM3");
        assert_eq!(v["baud"], 115200);
        assert_eq!(v["pending"]["id"], 7);
        assert_eq!(v["pending"]["cmd"], 0x37);
    }

    #[test]
    fn reply_json_carries_source_and_ack_text() {
        let r = Reply {
            cmd: 0x37,
            address: 0,
            payload: vec![0xE8, 0xB1, 0x02, 0x01],
            ack: 0x00,
        };
        let v = reply_json(9, &r);
        assert_eq!(v["type"], "blheli.reply");
        assert_eq!(v["source"], "serial");
        assert_eq!(v["id"], 9);
        assert_eq!(v["payloadHex"], "e8b10201");
        assert_eq!(v["ackText"], "OK");
        assert_eq!(v["ok"], true);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn manager_get_and_not_open_error() {
        let hub = Hub::new(64);
        let mut ctl = hub.subscribe_control();
        let mgr = EscSerialManager::new(hub.clone());
        mgr.get().unwrap();
        mgr.submit(Request {
            id: 4,
            cmd: 0x31,
            address: 0,
            payload: vec![],
            timeout_ms: 500,
        })
        .unwrap();
        let mut saw_state = false;
        let mut saw_err = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while (!saw_state || !saw_err) && tokio::time::Instant::now() < deadline {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let raw = tokio::time::timeout(left, ctl.recv())
                .await
                .expect("timed out waiting for control frame broadcast")
                .expect("broadcast channel closed");
            let v: Value = serde_json::from_str(&raw).unwrap();
            if v["type"] == "blheli.serial.state" && v["open"] == false {
                assert_eq!(v["pending"], Value::Null);
                saw_state = true;
            }
            if v["type"] == "blheli.error" && v["id"] == 4 {
                assert_eq!(v["source"], "serial");
                assert_eq!(v["code"], "not_open");
                saw_err = true;
            }
        }
        assert!(
            saw_state && saw_err,
            "when not open, get returns the state snapshot and request returns not_open"
        );
        // 参数校验在提交阶段就拒绝
        assert!(mgr.open("  ".into(), 115200, false).is_err());
        assert!(mgr.open("COM1".into(), 100, false).is_err());
        assert!(mgr.open("COM1".into(), 20_000_000, false).is_err());
    }
}
