//! MAVFTP 客户端（`FILE_TRANSFER_PROTOCOL`）：按块读飞控上的文件。
//!
//! **为什么不用 LOG_REQUEST_DATA 下日志**：那条路是「发一包(90 B) → 等一包」，
//! 吞吐 = 90 B / RTT。手机上走 USB → UDP 桥接时只有 3–5 KB/s。
//!
//! **为什么用 `BurstReadFile`（opcode 15）而不是 `ReadFile`**：
//!   `ReadFile` 一次只带回几百字节，仍然是一问一答；`BurstReadFile` 是「一次请求、
//!   飞控连续灌 ⌈len/239⌉ 个包回来，最后一个带 burst_complete」，中间不需要我们应答。
//!   于是吞吐 = BURST_SIZE / RTT，而不是 239 / RTT。
//!   PX4 的 `MavlinkFTP::_workBurst`、ArduPilot 的 `BurstReadFile`、QGC 的
//!   `FTPManager::_burstReadFileWorker` 走的都是这条。
//!   （QGC 只敢一次要 91 字节，因为 SiK 电台一个包就 64 字节 —— 我们走 USB/UDP，能要 8 KB。）
//!
//! 协议要点（mavlink.io/en/services/ftp.html）：
//! * payload 固定 251 字节：`seq u16 | session u8 | opcode u8 | size u8 | req_opcode u8 |
//!   burst_complete u8 | padding u8 | offset u32 | data[239]`
//! * 应答 opcode 恒为 128(ACK)，`data[0]` 是错误码，`data[1..]` 才是数据；
//!   `OpenFileRO` 成功后 `data[1..5]` 是文件长度（u32 LE）

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use mav_core::mavlink::dialects::all::*;

pub const PACKET_LEN: usize = 251;
pub const DATA_LEN: usize = 239;

pub const OP_TERMINATE: u8 = 1;
pub const OP_RESET: u8 = 2;
pub const OP_LIST: u8 = 3;
pub const OP_OPEN_RO: u8 = 4;
pub const OP_READ: u8 = 5;
/// 删除单个文件（`MAVFTP_OP_RemoveFile`）。
pub const OP_REMOVE: u8 = 8;
/// 一次请求、连续回多个包。读大文件必须用它。
pub const OP_BURST_READ: u8 = 15;
pub const OP_ACK: u8 = 128;
/// 失败应答。**PX4 的失败一律走 NAK，不是「ACK + 错误码」** ——
/// 只认 ACK 的话，open 失败会被静默丢掉（实测表现为「下载进度永远 0，
/// 日志里连一句报错都没有」）。
pub const OP_NAK: u8 = 129;

/// PX4 的日志虚拟目录：`@MAV_LOG` 会被 `_constructPath` 映射到 `/fs/microsd/log`。
/// 直接用 `/fs/microsd/log` 也能打开，但虚拟目录是 PX4 的**公开接口**
/// （见 `mavlink_ftp.cpp` 的 `_constructPath`），不会随文件系统布局变化。
pub const PX4_LOG_DIR: &str = "@MAV_LOG";

/// 一次 `BurstReadFile` 要多少字节。
///
/// 飞控会把这一段拆成 ⌈len/239⌉ 个包**连续**发回来，中间不等我们应答，
/// 所以它基本等于「一个 RTT 里能拿多少」。32 KB ≈ 137 个包：
/// USB 全速虚拟串口 12 Mbps ≈ 1.2 MB/s，本机 UDP 桥接更不是瓶颈。
/// （QGC 只敢要 91 B，是因为它要兼容 SiK 电台一包 64 B；换成 USB 链路它一样能跑几百 KB/s。）
/// 真丢包时靠 FTP_IDLE 超时从缺口重发，代价可控。
const BURST_SIZE: u16 = 32768;

/// 一条 FTP 回复。
#[derive(Debug, Clone)]
pub struct Reply<'a> {
    pub seq: u16,
    pub session: u8,
    pub opcode: u8,
    pub req_opcode: u8,
    pub offset: u32,
    /// burst 的最后一条：收到它就可以发下一段
    pub burst_complete: bool,
    /// 错误码（0 = 成功）
    pub error: u8,
    /// 错误码之后的净数据
    pub data: &'a [u8],
}

fn read_u16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn read_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// 解析一条 `FILE_TRANSFER_PROTOCOL`。不是应答（opcode != ACK）就返回 None。
pub fn parse_reply(msg: &MavMessage) -> Option<Reply<'_>> {
    let MavMessage::FILE_TRANSFER_PROTOCOL(ft) = msg else {
        return None;
    };
    let p = &ft.payload;
    if p[3] != OP_ACK && p[3] != OP_NAK {
        return None;
    }
    let size = p[4] as usize;
    let end = (12 + size).min(PACKET_LEN);
    let raw = if end > 12 { &p[12..end] } else { &p[12..12] };
    // **ACK 与 NAK 的 data 语义完全不同**（mavlink.io/en/services/ftp.html）：
    //
    //   NAK：data[0] 是错误码，后面可能还有 errno
    //   ACK：data 就是净数据，**没有 error 前缀**
    //
    // 老代码一刀切地把 `data[0]` 当 error，于是 `BurstReadFile` 的每个数据包
    // 都被认成"错误码非 0"——数据一个字节都进不了缓冲，而 burst_pending 被清掉、
    // 上层立刻再发一个 burst 请求，飞控就从同一 offset 重发。
    // 症状：PX4 上进度永远是 0，只能靠 5 s 超时报 not_supported（实测）。
    //
    // `OpenFileRO` 的应答还多一层差异（两个固件都实现，格式不同）：
    //
    //   PX4      ：ACK + data=[size(4)]           → size 字段 = 4
    //   ArduPilot：ACK + data=[err(0), size(4)]   → size 字段 = 5
    //
    // 所以 OPEN 的长度判定留给 `on_reply`，这里只按长度把 data 交上去。
    let is_nak = p[3] == OP_NAK;
    let error = if is_nak {
        raw.first().copied().unwrap_or(1)
    } else {
        0
    };
    let data = if is_nak {
        if raw.len() > 1 { &raw[1..] } else { &raw[0..0] }
    } else {
        raw
    };
    Some(Reply {
        seq: read_u16(p, 0),
        session: p[2],
        opcode: p[3],
        req_opcode: p[5],
        offset: read_u32(p, 8),
        burst_complete: p[6] != 0,
        error,
        data,
    })
}

/// 构造一条请求。`data` 超过 239 字节会被截断。
fn encode(
    target: (u8, u8),
    seq: u16,
    session: u8,
    opcode: u8,
    req_opcode: u8,
    offset: u32,
    data: &[u8],
) -> MavMessage {
    encode_sized(
        target,
        seq,
        session,
        opcode,
        req_opcode,
        offset,
        data,
        data.len().min(DATA_LEN) as u8,
    )
}

/// 构造一条**带路径**的请求（OpenFileRO / ListDirectory / RemoveFile）。
///
/// `data` 末尾保留 NUL 终止符（两个固件都靠它找字符串结尾），但 `size` 填的是
/// **路径字节数（不含 NUL）**：
///
/// * ArduPilot `GCS_FTP.cpp` 校验 `strnlen(data) == size`，把 NUL 算进去会被回
///   `InvalidDataSize(3)` —— 打开、列目录、删除全部失败；
/// * PX4 只看 NUL 结尾并检查 `size <= 239`，这个口径同样合法；
/// * QGC 的 `_fillRequestDataWithString` 也是 `size = strnlen(...)`。
fn encode_path(
    target: (u8, u8),
    seq: u16,
    session: u8,
    opcode: u8,
    offset: u32,
    path: &str,
) -> MavMessage {
    let mut data = path.as_bytes().to_vec();
    data.push(0);
    let size = path.len().min(DATA_LEN) as u8;
    encode_sized(target, seq, session, opcode, 0, offset, &data, size)
}

/// 同 `encode`，但 `size` 字段由调用方指定。
///
/// **PX4 的 `BurstReadFile` 用 `size` 字段表示「要读多少字节」**
/// （`_workBurst` 里 `stream_size = payload->size`），而 ArduPilot 用 data 里的 u16。
/// 以前我们只按 AP 发（size=2），PX4 于是每次只回 2 字节 —— 进度几乎不动。
#[allow(clippy::too_many_arguments)]
fn encode_sized(
    target: (u8, u8),
    seq: u16,
    session: u8,
    opcode: u8,
    req_opcode: u8,
    offset: u32,
    data: &[u8],
    size: u8,
) -> MavMessage {
    let mut payload = [0u8; PACKET_LEN];
    payload[0..2].copy_from_slice(&seq.to_le_bytes());
    payload[2] = session;
    payload[3] = opcode;
    payload[4] = size;
    payload[5] = req_opcode;
    payload[8..12].copy_from_slice(&offset.to_le_bytes());
    let n = data.len().min(DATA_LEN);
    payload[12..12 + n].copy_from_slice(&data[..n]);
    MavMessage::FILE_TRANSFER_PROTOCOL(FILE_TRANSFER_PROTOCOL_DATA {
        target_network: 0,
        target_system: target.0,
        target_component: target.1,
        payload,
    })
}

/// MAVFTP 下载状态机。一次只下一个文件，由 `log_link` 驱动。
pub struct FtpDownload {
    pub path: String,
    pub size: u32,
    session: u8,
    seq: u16,
    target: (u8, u8),
    /// 已按顺序拼好的字节数
    pub ofs: u32,
    pub buf: Vec<u8>,
    /// 乱序/提前到的块：offset -> 数据（等缺口补上再拼进 buf）
    ahead: BTreeMap<u32, Vec<u8>>,
    last_rx: Instant,
    pub opened: bool,
    /// 有一段 burst 正在传输（还没收到 burst_complete）
    burst_pending: bool,
    /// 飞控最近一次 NAK 的错误码（0 = 没有）。
    /// **必须暴露出来**：PX4 的失败全走 NAK，只看 `opened` 的话
    /// 「路径不存在」和「还没回包」长得一模一样（都是超时）。
    pub last_error: Option<u8>,
    /// true = PX4 的 FTP（burst 的长度在 `size` 字段里，最多 255 字节）
    pub px4: bool,
}

impl FtpDownload {
    pub fn new(path: String, target: (u8, u8)) -> Self {
        Self {
            path,
            size: 0,
            session: 0,
            seq: 0,
            target,
            ofs: 0,
            buf: Vec::new(),
            ahead: BTreeMap::new(),
            last_rx: Instant::now(),
            opened: false,
            burst_pending: false,
            last_error: None,
            px4: false,
        }
    }

    fn next_seq(&mut self) -> u16 {
        self.seq = self.seq.wrapping_add(1);
        self.seq
    }

    /// 清掉飞控侧残留的会话（上次异常退出会留一个，导致 open 直接失败）。
    pub fn reset(&mut self) -> MavMessage {
        let seq = self.next_seq();
        encode(self.target, seq, self.session, OP_RESET, 0, 0, &[])
    }

    /// 以只读方式打开文件；应答里带文件长度。
    pub fn open(&mut self) -> MavMessage {
        let seq = self.next_seq();
        encode_path(self.target, seq, self.session, OP_OPEN_RO, 0, &self.path)
    }

    pub fn terminate(&mut self) -> MavMessage {
        let seq = self.next_seq();
        encode(self.target, seq, self.session, OP_TERMINATE, 0, 0, &[])
    }

    /// 发一段 burst 请求。[offset, offset+len) 会被飞控拆成多个包连续回。
    fn burst_read(&mut self, offset: u32, len: u16) -> MavMessage {
        let seq = self.next_seq();
        if self.px4 {
            let _ = len; // PX4 的 burst 长度由固件定，这里只发一个合法的 size=0
            // **PX4 的 `size` 字段不是"要读多少"**（`_workBurst` 里根本没读它，
            // 长度由固件按 35 KB 一段自己管），它只参与合法性检查：
            // `payload->size > kMaxDataLength(239)` → `kErrInvalidDataSize`(3)。
            //
            // 老代码填 `min(255)` 想"一次多要一点"，结果每个 burst 请求都被
            // NAK 3 弹回来，一个字节的数据都收不到 —— 实测 PX4 1.18 上，
            // 界面表现就是"进度 0、状态 running 永远不动"。
            encode_sized(
                self.target,
                seq,
                self.session,
                OP_BURST_READ,
                0,
                offset,
                &[],
                0,
            )
        } else {
            // ArduPilot：长度在 data 的 u16 里（可以要 8 KB 以上）
            encode(
                self.target,
                seq,
                self.session,
                OP_BURST_READ,
                0,
                offset,
                &len.to_le_bytes(),
            )
        }
    }

    /// 没有 burst 在途就发下一段。上层在每次收到包之后调用即可。
    pub fn pump(&mut self) -> Vec<MavMessage> {
        if !self.opened || self.burst_pending {
            return Vec::new();
        }
        let next = self.buf.len() as u32;
        if next >= self.size {
            return Vec::new();
        }
        let len = self.size.saturating_sub(next).min(u32::from(BURST_SIZE)) as u16;
        self.burst_pending = true;
        self.last_rx = Instant::now();
        vec![self.burst_read(next, len)]
    }

    /// 处理一条应答。返回 true 表示这条消息属于本下载。
    pub fn on_reply(&mut self, msg: &MavMessage) -> bool {
        if let MavMessage::FILE_TRANSFER_PROTOCOL(ft) = msg
            && ft.payload[3] == OP_NAK
        {
            self.last_error = Some(ft.payload[12]);
        }
        let Some(r) = parse_reply(msg) else {
            return false;
        };
        // **session 语义（实测 PX4 1.18 + QGC 的实现）**：
        //
        // * 请求里 session 用 0（QGC 的 open/reset 也是 `request.hdr.session = 0`）；
        // * PX4 的 open 应答把 `payload->session` 写成 0，后续 read/burst
        //   **必须**带 0，否则 `_workRead` 直接回 kErrInvalidSession。
        //
        // 老代码固定用 session=1 并且严格校验应答的 session —— 于是 open 的成功应答
        // （session=0）被当成别人的包丢掉，表现为「打开超时、进度 0」。 */
        if r.session != self.session {
            if r.req_opcode == OP_OPEN_RO {
                self.session = r.session;
            } else {
                return false;
            }
        }
        self.last_rx = Instant::now();
        match r.req_opcode {
            OP_OPEN_RO => {
                if r.error != 0 {
                    self.last_error = Some(r.error);
                    return true;
                }
                // **两个固件的 OPEN 成功应答格式不同**：
                //   PX4      : data = [size(4)]              —— 共 4 字节（失败走 NAK）
                //   ArduPilot: data = [error(=0), size(4)]   —— 共 5 字节
                // 按长度区分，不要按「data[0] 是错误码」一刀切：PX4 的 size 低字节
                // 会被当成错误码（实测 err=227/103），于是 open 永远"没成功"。
                let size = match r.data.len() {
                    4 => read_u32(r.data, 0),
                    n if n >= 5 => read_u32(r.data, 1),
                    _ => 0,
                };
                if size > 0 {
                    self.size = size;
                    // 是一次 reserve(size) 会为 300 MB 的日志直接要 300 MB 常驻：
                    // 留 8 MB 起步，其余按需增长（Vec 的摊还扩容足够快）。
                    self.buf.reserve(size.min(8 * 1024 * 1024) as usize);
                }
                self.opened = true;
                true
            }
            OP_READ | OP_BURST_READ => {
                if r.error != 0 {
                    // 出错了就把 burst 放掉，上层超时后会从缺口重发
                    self.burst_pending = false;
                    return true;
                }
                if !r.data.is_empty() {
                    self.ahead.insert(r.offset, r.data.to_vec());
                }
                // 把能按顺序拼的都拼上（burst 中间丢包时，缺口之后先留在 ahead）
                while let Some(chunk) = self.ahead.remove(&(self.buf.len() as u32)) {
                    self.buf.extend_from_slice(&chunk);
                }
                self.ofs = self.buf.len() as u32;
                if r.burst_complete {
                    self.burst_pending = false;
                }
                true
            }
            OP_RESET | OP_TERMINATE => true,
            _ => false,
        }
    }

    pub fn is_done(&self) -> bool {
        self.opened && self.size > 0 && self.buf.len() as u32 >= self.size
    }

    /// 超时：放掉在途的 burst，并清掉乱序缓冲（下次 pump 会从缺口重发）。
    pub fn on_timeout(&mut self, after: Duration) -> bool {
        if self.last_rx.elapsed() < after {
            return false;
        }
        self.burst_pending = false;
        self.ahead.clear();
        self.last_rx = Instant::now();
        true
    }
}

/// 构造一条 `ListDirectory` 请求。`offset` 是**条目序号**（不是字节偏移）。
pub fn list_request(
    path: &str,
    offset: u32,
    seq: u16,
    session: u8,
    target: (u8, u8),
) -> MavMessage {
    encode_path(target, seq, session, OP_LIST, offset, path)
}

/// 构造一条 `RemoveFile` 请求（删除飞控上的单个文件）。
///
/// 删除没有撤销：调用方必须先让用户确认，并只允许删除日志目录里的文件。
pub fn remove_request(path: &str, seq: u16, session: u8, target: (u8, u8)) -> MavMessage {
    encode_path(target, seq, session, OP_REMOVE, 0, path)
}

/// 一个目录项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub size: u32,
    pub is_dir: bool,
}

/// 目录项名字白名单：只允许 `[A-Za-z0-9._-]`，且拒绝 `.` / `..`。
///
/// 名字来自飞控的 LIST 应答（不可信）：含 `/`、`\`、`..` 等路径成分或其它字符的条目
/// 一律丢弃，后面的日志路径拼接/打开/删除只用清洗后的名字。
fn dir_name_allowed(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// 解析 LIST 的应答数据。
///
/// **两个固件的格式不一样，这里都要吃**：
///
/// * PX4（实测 1.18）：变长 —— `类型字符("D"/"F") + 名字 + "\t" + 十进制大小 + NUL`
/// * ArduPilot：定长 —— `name[32] + size(u32) + type(u8) + flags(u8)`（38 字节）
///
/// 判别方式：PX4 的第一个字节是 ASCII `'D'/'F'` 且后面紧跟名字；
/// AP 的 name 也以字母开头，但第 33..37 字节（size）会是合理的小整数、
/// 而 PX4 的 38 字节切法会立刻出现荒唐的 size（实测 8 亿）。所以：
/// **先按 PX4 解析，若一条都解不出来再按 AP 解析**。
pub fn parse_list(raw: &[u8]) -> Vec<DirEntry> {
    fn px4(raw: &[u8]) -> Option<Vec<DirEntry>> {
        let mut out = Vec::new();
        let mut i = 0usize;
        while i < raw.len() {
            let ty = raw[i] as char;
            i += 1;
            if ty != 'D' && ty != 'F' {
                return None; // 不是 PX4 格式，整体放弃
            }
            let start = i;
            while i < raw.len() && raw[i] != 0 {
                i += 1;
            }
            if i >= raw.len() {
                break;
            }
            let s = String::from_utf8_lossy(&raw[start..i]).to_string();
            i += 1;
            let (name, size) = match s.split_once('\t') {
                Some((n, sz)) => (n.to_string(), sz.parse::<u32>().unwrap_or(0)),
                None => (s, 0),
            };
            // 名字不合法只跳过这一条，不影响同目录里的其余条目
            if dir_name_allowed(&name) {
                out.push(DirEntry {
                    name,
                    size,
                    is_dir: ty == 'D',
                });
            }
        }
        Some(out)
    }

    fn apm(raw: &[u8]) -> Vec<DirEntry> {
        let mut out = Vec::new();
        for c in raw.chunks(38) {
            if c.len() < 37 {
                break;
            }
            let end = c[..32].iter().position(|b| *b == 0).unwrap_or(32);
            if end == 0 {
                continue;
            }
            let name = String::from_utf8_lossy(&c[..end]).to_string();
            if !dir_name_allowed(&name) {
                continue;
            }
            let size = u32::from_le_bytes([c[32], c[33], c[34], c[35]]);
            // AP 的 type：0=file 1=dir
            out.push(DirEntry {
                name,
                size,
                is_dir: c[36] == 1,
            });
        }
        out
    }

    if let Some(a) = px4(raw) {
        return a;
    }
    apm(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一条 ACK。**ACK 的 data 就是净数据，没有 error 前缀**（NAK 才有）。
    fn ack(
        session: u8,
        seq: u16,
        req_opcode: u8,
        offset: u32,
        body: &[u8],
        burst_complete: bool,
    ) -> MavMessage {
        let mut payload = [0u8; PACKET_LEN];
        payload[0..2].copy_from_slice(&seq.to_le_bytes());
        payload[2] = session;
        payload[3] = OP_ACK;
        payload[4] = body.len() as u8;
        payload[5] = req_opcode;
        payload[6] = u8::from(burst_complete);
        payload[8..12].copy_from_slice(&offset.to_le_bytes());
        payload[12..12 + body.len()].copy_from_slice(body);
        MavMessage::FILE_TRANSFER_PROTOCOL(FILE_TRANSFER_PROTOCOL_DATA {
            target_network: 0,
            target_system: 1,
            target_component: 1,
            payload,
        })
    }

    #[test]
    fn open_reads_file_size() {
        let mut d = FtpDownload::new("/APM/LOGS/00000001.BIN".into(), (1, 1));
        let _ = d.open();
        // ArduPilot 形式：data = [err(0), size(4)]
        let reply = ack(1, 1, OP_OPEN_RO, 0, &[0, 0, 2, 0, 0], false);
        assert!(d.on_reply(&reply));
        assert_eq!(d.size, 512);
        assert!(d.opened);
    }

    #[test]
    fn open_accepts_px4_style_size_only() {
        // PX4 形式：data = [size(4)]，没有 error 前缀
        let mut d = FtpDownload::new("@MAV_LOG/x.ulg".into(), (1, 1));
        let _ = d.open();
        let reply = ack(0, 1, OP_OPEN_RO, 0, &2854137u32.to_le_bytes(), false);
        assert!(d.on_reply(&reply));
        assert_eq!(d.size, 2854137);
        assert!(d.opened);
    }

    #[test]
    fn pump_issues_a_single_burst_request() {
        let mut d = FtpDownload::new("/x".into(), (1, 1));
        d.size = 100_000;
        d.opened = true;
        let msgs = d.pump();
        assert_eq!(msgs.len(), 1, "burst mode sends only one request at a time");
        let MavMessage::FILE_TRANSFER_PROTOCOL(ft) = &msgs[0] else {
            panic!("expected FILE_TRANSFER_PROTOCOL");
        };
        assert_eq!(ft.payload[3], OP_BURST_READ);
        // 请求长度是 BURST_SIZE
        assert_eq!(read_u16(&ft.payload[12..], 0), BURST_SIZE);
        // 在途时不再发第二个
        assert!(
            d.pump().is_empty(),
            "must not send again before the previous segment is complete"
        );
    }

    #[test]
    fn burst_stream_reassembles_and_marks_complete() {
        let mut d = FtpDownload::new("/x".into(), (1, 1));
        d.session = 1;
        d.size = 6;
        d.opened = true;
        let _ = d.pump();
        assert!(d.on_reply(&ack(1, 1, OP_BURST_READ, 0, &[1, 2, 3], false)));
        assert_eq!(d.buf, vec![1, 2, 3]);
        // 还在 burst 里：不应该发新请求
        assert!(d.pump().is_empty());
        assert!(d.on_reply(&ack(1, 2, OP_BURST_READ, 3, &[4, 5, 6], true)));
        assert_eq!(d.buf, vec![1, 2, 3, 4, 5, 6]);
        assert!(d.is_done());
    }

    #[test]
    fn out_of_order_chunk_waits_for_gap() {
        let mut d = FtpDownload::new("/x".into(), (1, 1));
        d.session = 1;
        d.size = 6;
        d.opened = true;
        let _ = d.pump();
        assert!(d.on_reply(&ack(1, 2, OP_BURST_READ, 3, &[4, 5, 6], true)));
        assert!(
            d.buf.is_empty(),
            "must not assemble until the gap is filled"
        );
        assert!(d.on_reply(&ack(1, 1, OP_BURST_READ, 0, &[1, 2, 3], false)));
        assert_eq!(d.buf, vec![1, 2, 3, 4, 5, 6]);
    }

    /// NAK 的 data[0] 才是错误码 —— 它不能进缓冲，也不该被当成数据。
    /// （反过来，ACK 的数据一个字节都不能被剥掉，这是曾经把下载拖到 0 B/s 的那个 bug。）
    #[test]
    fn nak_does_not_corrupt_buffer() {
        let mut d = FtpDownload::new("/x".into(), (1, 1));
        d.session = 1;
        d.size = 100;
        d.opened = true;
        let mut payload = [0u8; PACKET_LEN];
        payload[2] = 1;
        payload[3] = OP_NAK;
        payload[4] = 1;
        payload[5] = OP_BURST_READ;
        payload[12] = 9; // error = 9
        let msg = MavMessage::FILE_TRANSFER_PROTOCOL(FILE_TRANSFER_PROTOCOL_DATA {
            target_network: 0,
            target_system: 1,
            target_component: 1,
            payload,
        });
        assert!(d.on_reply(&msg));
        assert!(d.buf.is_empty());
        assert_eq!(d.last_error, Some(9));
    }

    /// 一整段 burst 的数据必须**逐字节**按 offset 拼回去（含首字节 0 与非 0 两种）。
    #[test]
    fn burst_payload_keeps_every_byte() {
        let mut d = FtpDownload::new("/x".into(), (1, 1));
        d.session = 1;
        d.size = 6;
        d.opened = true;
        let _ = d.pump();
        assert!(d.on_reply(&ack(1, 1, OP_BURST_READ, 0, &[0xa3, 0x95, 0x00], false)));
        assert!(d.on_reply(&ack(1, 2, OP_BURST_READ, 3, &[0xff, 0x01, 0x7f], true)));
        assert_eq!(d.buf, vec![0xa3, 0x95, 0x00, 0xff, 0x01, 0x7f]);
        assert!(d.is_done());
    }

    /// 路径类请求（Open/List/Remove）的 `size` 必须是**路径字节数，不含 NUL**。
    /// ArduPilot 会校验 `strnlen(data) == size`；多算了 NUL 就回 NAK 3。
    #[test]
    fn path_requests_size_excludes_nul_terminator() {
        let path = "/APM/LOGS/00000003.BIN";
        let msgs = [
            FtpDownload::new(path.into(), (1, 1)).open(),
            list_request(path, 0, 1, 0, (1, 1)),
            remove_request(path, 1, 0, (1, 1)),
        ];
        for m in msgs {
            let MavMessage::FILE_TRANSFER_PROTOCOL(ft) = m else {
                panic!("expected FILE_TRANSFER_PROTOCOL");
            };
            assert_eq!(usize::from(ft.payload[4]), path.len());
            assert_eq!(&ft.payload[12..12 + path.len()], path.as_bytes());
            assert_eq!(ft.payload[12 + path.len()], 0);
        }
    }

    fn px4_list(items: &[(&str, &str, u32)]) -> Vec<u8> {
        let mut raw = Vec::new();
        for (ty, name, size) in items {
            raw.push(ty.as_bytes()[0]);
            raw.extend_from_slice(name.as_bytes());
            raw.push(b'\t');
            raw.extend_from_slice(size.to_string().as_bytes());
            raw.push(0);
        }
        raw
    }

    /// 飞控 LIST 里的名字不可信：含路径分隔符、`..` 或白名单外字符的条目跳过。
    #[test]
    fn parse_list_rejects_unsafe_names_and_keeps_valid_ones() {
        let raw = px4_list(&[
            ("D", "2026-01-02", 0),
            ("F", "22_46_43.ulg", 1234),
            ("F", "../secret.ulg", 9),
            ("F", "sub/dir.ulg", 9),
            ("F", "sub\\dir.ulg", 9),
            ("F", "bad name.ulg", 9),
            ("F", "..", 0),
            ("D", ".", 0),
            ("F", "a;b.ulg", 9),
            ("F", "ok-2.bin", 42),
        ]);
        let entries = parse_list(&raw);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["2026-01-02", "22_46_43.ulg", "ok-2.bin"]);
        assert!(entries[0].is_dir);
        assert_eq!(entries[1].size, 1234);
    }

    /// 全是非法条目的 PX4 应答必须得到空列表，不能回退成 AP 定长解析造出垃圾条目。
    #[test]
    fn parse_list_all_invalid_px4_entries_yields_empty() {
        let raw = px4_list(&[("F", "../x.ulg", 1), ("D", "a/b", 0)]);
        assert!(parse_list(&raw).is_empty());
    }

    /// ArduPilot 定长格式同样过滤非法名字。
    #[test]
    fn parse_list_filters_unsafe_names_in_ardupilot_format() {
        fn apm_entry(name: &str, size: u32, is_dir: bool) -> [u8; 38] {
            let mut c = [0u8; 38];
            let n = name.len().min(32);
            c[..n].copy_from_slice(&name.as_bytes()[..n]);
            c[32..36].copy_from_slice(&size.to_le_bytes());
            c[36] = u8::from(is_dir);
            c
        }
        let mut raw = Vec::new();
        raw.extend_from_slice(&apm_entry("../evil", 5, false));
        raw.extend_from_slice(&apm_entry("12345678.BIN", 77, false));
        raw.extend_from_slice(&apm_entry("sub/dir", 0, true));
        let entries = parse_list(&raw);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "12345678.BIN");
        assert_eq!(entries[0].size, 77);
        assert!(!entries[0].is_dir);
    }
}
