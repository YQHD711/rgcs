//! BLHeli 4way / BLHeli_S / BLHeli_32 / AM32 直通协议（ArduPilot `AP_BLHeli` 的线缆协议）。
//!
//! 这不是 DShot 飞行控制帧：ArduPilot 在启用了 `SERVO_BLH_AUTO` 或 `SERVO_BLH_MASK` 的
//! MAVLink 串口（`SERVO_BLH_PORT`，默认 USB 控制台）上安装了替代协议处理器，GCS 直接向
//! 该串口写原始字节即可与电调 bootloader 对话。请求帧以 `/`(0x2F) 开头，回复帧以 `.`(0x2E)
//! 开头：`ESC CMD ADDR_HI ADDR_LO LEN [PAYLOAD] CRC16_HI CRC16_LO`；回复在 PAYLOAD 之后、
//! CRC 之前多一个 ACK 字节。CRC 为 XMODEM（初值 0，多项式 0x1021），覆盖从转义字节到 CRC 之前
//! 的全部字节。LEN=0 表示 256 字节，因此零参数请求在线上必须带一个占位 0x00 字节。

pub const ESCAPE_REQUEST: u8 = 0x2F;
pub const ESCAPE_REPLY: u8 = 0x2E;

pub const CMD_INTERFACE_TEST_ALIVE: u8 = 0x30;
pub const CMD_PROTOCOL_GET_VERSION: u8 = 0x31;
pub const CMD_INTERFACE_GET_NAME: u8 = 0x32;
pub const CMD_INTERFACE_GET_VERSION: u8 = 0x33;
pub const CMD_INTERFACE_EXIT: u8 = 0x34;
pub const CMD_DEVICE_RESET: u8 = 0x35;
pub const CMD_DEVICE_INIT_FLASH: u8 = 0x37;
pub const CMD_DEVICE_ERASE_ALL: u8 = 0x38;
pub const CMD_DEVICE_PAGE_ERASE: u8 = 0x39;
pub const CMD_DEVICE_READ: u8 = 0x3A;
pub const CMD_DEVICE_WRITE: u8 = 0x3B;
pub const CMD_DEVICE_READ_EEPROM: u8 = 0x3D;
pub const CMD_DEVICE_WRITE_EEPROM: u8 = 0x3E;
pub const CMD_INTERFACE_SET_MODE: u8 = 0x3F;
pub const CMD_DEVICE_VERIFY: u8 = 0x40;

/// 协议 ACK（`Reply::ack`）
pub const ACK_OK: u8 = 0x00;

/// 请求帧的最大参数长度（协议 LEN 字节 0 表示 256）。
pub const MAX_PAYLOAD: usize = 256;

/// CRC-16/XMODEM。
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

/// 编码一条请求帧。`payload` 为空时按线缆约定补一个 0x00 占位字节（LEN=1）。
pub fn encode_request(cmd: u8, address: u16, payload: &[u8]) -> Result<Vec<u8>, String> {
    let wire: &[u8] = if payload.is_empty() { &[0u8] } else { payload };
    if wire.len() > MAX_PAYLOAD {
        return Err(i18n::tr!("be.gcsd.blheli_link.payload_too_large_frame"));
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

/// 解析出的一条 4way 回复。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub cmd: u8,
    pub address: u16,
    pub payload: Vec<u8>,
    pub ack: u8,
}

/// 增量回复解析器：字节流可能被任意切分，也可能混入切换瞬间的旧 MAVLink 字节。
#[derive(Default)]
pub struct ReplyParser {
    buf: Vec<u8>,
}

impl ReplyParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// 喂入新字节，返回本次能完整解析并通过 CRC 的回复。无效字节会被丢弃并重新同步到下一个 0x2E。
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Reply> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            // 同步到回复转义字节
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
                // CRC 不对：丢掉这个转义字节重新同步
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
        // 防御：一直无法同步时不让缓冲无限增长
        if self.buf.len() > 4096 {
            let keep = self.buf.len() - 1024;
            self.buf.drain(..keep);
        }
        out
    }

    pub fn pending_len(&self) -> usize {
        self.buf.len()
    }
}

/// 把 ACK 字节转成可读说明。
pub fn ack_text(ack: u8) -> String {
    match ack {
        0x00 => i18n::tr!("be.gcsd.blheli_link.ack_ok"),
        0x02 => i18n::tr!("be.gcsd.blheli_link.ack_invalid_command"),
        0x03 => i18n::tr!("be.gcsd.blheli_link.ack_crc_error"),
        0x04 => i18n::tr!("be.gcsd.blheli_link.ack_verify_error"),
        0x08 => i18n::tr!("be.gcsd.blheli_link.ack_invalid_channel"),
        0x09 => i18n::tr!("be.gcsd.blheli_link.ack_invalid_parameter"),
        0x0F => i18n::tr!("be.gcsd.blheli_link.ack_general_error"),
        0xC0 => i18n::tr!("be.gcsd.blheli_link.ack_verify_error_esc"),
        0xC1 => i18n::tr!("be.gcsd.blheli_link.ack_command_error"),
        0xC2 => i18n::tr!("be.gcsd.blheli_link.ack_crc_error_esc"),
        _ => i18n::tr!("be.gcsd.blheli_link.ack_unknown"),
    }
}

// ============================================================================
// 运行时：请求-应答（同一时刻只有一条在途）与事件产出
// ============================================================================

use std::time::{Duration, Instant};

use mav_core::MavSession;
use serde_json::{Value, json};

/// 直通会话空闲多久后自动发 InterfaceExit 并退出原始模式，避免忘记断开把链路一直占着。
pub const IDLE_AUTO_CLOSE: Duration = Duration::from_secs(120);
pub const DEFAULT_TIMEOUT_MS: u64 = 1000;
pub const MAX_TIMEOUT_MS: u64 = 10_000;

#[derive(Debug, Clone)]
pub struct Pending {
    pub id: u64,
    pub cmd: u8,
    pub address: u16,
    pub timeout_ms: u64,
    pub sent_at: Instant,
}

pub struct BlheliRuntime {
    open: bool,
    parser: ReplyParser,
    pending: Option<Pending>,
    last_activity: Instant,
}

impl Default for BlheliRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl BlheliRuntime {
    pub fn new() -> Self {
        Self {
            open: false,
            parser: ReplyParser::new(),
            pending: None,
            last_activity: Instant::now(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn state_json(&self, reason: Option<&str>) -> Value {
        let mut v = json!({
            "type": "blheli.state",
            "open": self.open,
            "pending": self.pending.as_ref().map(|p| json!({"id": p.id, "cmd": p.cmd, "address": p.address})),
        });
        if let Some(r) = reason {
            v["reason"] = json!(r);
        }
        v
    }

    /// 进入原始直通模式：此后该链路出站只发原始字节，读取侧由 RawTap 改道到本运行时。
    pub fn open(&mut self, session: &MavSession) -> Result<(), String> {
        if self.open {
            return Err(i18n::tr!("be.gcsd.blheli_link.already_open"));
        }
        self.open = true;
        self.parser = ReplyParser::new();
        self.pending = None;
        self.last_activity = Instant::now();
        session.set_raw_mode(true);
        Ok(())
    }

    /// 退出原始直通模式。`graceful` 时先尽力发一条 InterfaceExit（0x34）。
    pub fn close(&mut self, session: &MavSession, graceful: bool) -> bool {
        if !self.open {
            return false;
        }
        if graceful && let Ok(frame) = encode_request(CMD_INTERFACE_EXIT, 0, &[]) {
            let _ = session.raw_sender().send(frame);
        }
        self.open = false;
        self.pending = None;
        self.parser = ReplyParser::new();
        session.set_raw_mode(false);
        true
    }

    /// 发送一条请求；有在途请求时返回 busy。
    pub fn request(
        &mut self,
        session: &MavSession,
        id: u64,
        cmd: u8,
        address: u16,
        payload: &[u8],
        timeout_ms: u64,
    ) -> Result<(), (&'static str, String)> {
        if !self.open {
            return Err(("not_open", i18n::tr!("be.gcsd.blheli_link.not_open")));
        }
        if let Some(p) = &self.pending {
            return Err((
                "busy",
                i18n::tr!(
                    "be.gcsd.blheli_link.request_busy",
                    "id" => p.id,
                    "cmd" => format!("{:02X}", p.cmd)
                ),
            ));
        }
        if payload.len() > MAX_PAYLOAD {
            return Err((
                "bad_request",
                i18n::tr!("be.gcsd.blheli_link.payload_too_large_request"),
            ));
        }
        let frame =
            encode_request(cmd, address, payload).map_err(|e| ("bad_request", e.to_string()))?;
        let timeout_ms = if timeout_ms == 0 {
            DEFAULT_TIMEOUT_MS
        } else {
            timeout_ms.min(MAX_TIMEOUT_MS)
        };
        session.raw_sender().send(frame).map_err(|_| {
            (
                "link_down",
                i18n::tr!("be.gcsd.blheli_link.link_down_write_queue"),
            )
        })?;
        self.pending = Some(Pending {
            id,
            cmd,
            address,
            timeout_ms,
            sent_at: Instant::now(),
        });
        self.last_activity = Instant::now();
        Ok(())
    }

    /// 喂入原始读取字节，匹配到在途请求的回复时产出 `blheli.reply` 事件。
    pub fn on_bytes(&mut self, bytes: &[u8]) -> Vec<Value> {
        if !self.open {
            return Vec::new();
        }
        let mut events = Vec::new();
        for reply in self.parser.feed(bytes) {
            let Some(p) = self.pending.clone() else {
                continue;
            };
            if reply.cmd != p.cmd || reply.address != p.address {
                continue;
            }
            self.pending = None;
            self.last_activity = Instant::now();
            events.push(json!({
                "type": "blheli.reply",
                "id": p.id,
                "cmd": reply.cmd,
                "address": reply.address,
                "payloadHex": to_hex(&reply.payload),
                "ack": reply.ack,
                "ackText": ack_text(reply.ack),
                "ok": reply.ack == ACK_OK,
            }));
        }
        events
    }

    /// 超时检测与空闲自动退出；由 pump 的 100 ms 定时器驱动。
    pub fn tick(&mut self, session: &MavSession, now: Instant) -> Vec<Value> {
        if !self.open {
            return Vec::new();
        }
        let mut events = Vec::new();
        if let Some(p) = &self.pending {
            let limit = Duration::from_millis(p.timeout_ms);
            if now.saturating_duration_since(p.sent_at) >= limit {
                events.push(json!({
                    "type": "blheli.error",
                    "id": p.id,
                    "code": "timeout",
                    "message": i18n::tr!(
                        "be.gcsd.blheli_link.reply_timeout",
                        "timeout_ms" => p.timeout_ms,
                        "cmd" => format!("{:02X}", p.cmd)
                    ),
                }));
                self.pending = None;
                self.last_activity = now;
            }
        }
        if self.open
            && self.pending.is_none()
            && now.saturating_duration_since(self.last_activity) >= IDLE_AUTO_CLOSE
        {
            self.close(session, true);
            events.push(json!({"type":"blheli.state","open":false,"reason":"idle_timeout"}));
        }
        events
    }

    /// 链路断开：不发任何字节，只清本地状态。
    pub fn on_link_down(&mut self) -> bool {
        let was = self.open;
        self.open = false;
        self.pending = None;
        self.parser = ReplyParser::new();
        was
    }
}

pub fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[usize::from(b >> 4)] as char);
        s.push(HEX[usize::from(b & 0x0F)] as char);
    }
    s
}

pub fn from_hex(s: &str) -> Result<Vec<u8>, String> {
    let cleaned: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if cleaned.len() % 2 != 0 {
        return Err(i18n::tr!("be.gcsd.blheli_link.hex_odd_length"));
    }
    let mut out = Vec::with_capacity(cleaned.len() / 2);
    let val = |c: u8| -> Result<u8, String> {
        match c {
            b'0'..=b'9' => Ok(c - b'0'),
            b'a'..=b'f' => Ok(c - b'a' + 10),
            b'A'..=b'F' => Ok(c - b'A' + 10),
            _ => Err(i18n::tr!("be.gcsd.blheli_link.hex_invalid_char")),
        }
    };
    for pair in cleaned.chunks(2) {
        out.push((val(pair[0])? << 4) | val(pair[1])?);
    }
    Ok(out)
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
        let f = encode_request(CMD_INTERFACE_TEST_ALIVE, 0, &[]).unwrap();
        assert_eq!(f[0], ESCAPE_REQUEST);
        assert_eq!(f[1], CMD_INTERFACE_TEST_ALIVE);
        assert_eq!(&f[2..5], &[0, 0, 1]);
        assert_eq!(f[5], 0);
        let crc = crc16_xmodem(&f[..6]);
        assert_eq!(&f[6..], crc.to_be_bytes());
    }

    #[test]
    fn encode_rejects_oversize_and_uses_zero_len_for_256() {
        assert!(encode_request(CMD_DEVICE_WRITE, 0, &[0u8; 257]).is_err());
        let f = encode_request(CMD_DEVICE_WRITE, 0x1234, &[1u8; 256]).unwrap();
        assert_eq!(&f[2..5], &[0x12, 0x34, 0]);
        assert_eq!(f.len(), 256 + 7); // escape+cmd+addr2+len + payload + crc2
    }

    #[test]
    fn parse_reply_byte_by_byte_with_noise() {
        let mut stream = vec![0xFD, 0x12, 0x00]; // 旧 MAVLink 噪声
        stream.extend(reply_frame(0x37, 0x0000, &[0xE8, 0xB1, 0x00, 0x00], 0x00));
        stream.extend(reply_frame(0x32, 0x0001, b"ARDUP", 0x00));
        let mut p = ReplyParser::new();
        let mut got = Vec::new();
        for byte in stream {
            got.extend(p.feed(&[byte]));
        }
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].cmd, 0x37);
        assert_eq!(got[0].payload, vec![0xE8, 0xB1, 0, 0]);
        assert_eq!(got[0].ack, ACK_OK);
        assert_eq!(got[1].cmd, 0x32);
        assert_eq!(got[1].address, 1);
        assert_eq!(got[1].payload, b"ARDUP");
        assert_eq!(p.pending_len(), 0);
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
    fn ack_error_is_preserved() {
        let f = reply_frame(0x37, 0, &[9, 0, 0, 0], 0x08);
        let got = ReplyParser::new().feed(&f);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].ack, 0x08);
        assert_eq!(
            ack_text(0x08),
            i18n::tr!("be.gcsd.blheli_link.ack_invalid_channel")
        );
    }
}
