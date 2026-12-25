//! MAVLink Console：`SERIAL_CONTROL` (#126) 的透传终端。
//!
//! ## 定位
//!
//! 控制台不做命令白名单，也不做黑名单：用户输入什么，就原样分片发给飞控的
//! nsh/shell —— 与 QGC / Mission Planner 的 MAVLink Console 一样。只读诊断命令、
//! `param set`、`reboot`、`format`、带 `;` `|` `>` 的组合命令、多行输入都放行。
//!
//! 仅有的两条限制与“命令是什么”无关：
//!   * 空命令不发；
//!   * 待发送队列有字节上限（[`MAX_PENDING`]），避免单连接堆积无界数据。
//!
//! ## 风险提示
//!
//! `SERIAL_CONTROL` 是**直通飞控 nsh/shell 的原始通道**，没有语义、没有回执、
//! 没有撤销。一条 `param set` 能改掉解锁检查，一条 `reboot` 能让飞机在空中重启，
//! 一条 `format` 能抹掉存储里的全部日志。界面会提示这些风险，但服务端不再拦截。
//!
//! ## 分片
//!
//! `SERIAL_CONTROL` 每帧最多 70 字节，且要求**每帧带 `count`**（本帧有效字节数）。
//! 输出按到达分片累积，`Console::on_rx` 负责拼回去并剥离 ANSI 转义序列。

use std::collections::VecDeque;

/// `SERIAL_CONTROL` 的 data 字段长度
pub const CHUNK: usize = 70;

/// 待发送队列的字节上限。只限制积压量（发送节奏是每 100 ms 一片），
/// 与命令内容无关；超限时拒绝新命令，等队列消化后即可再发。
pub const MAX_PENDING: usize = 4096;

/// 保留的输出字节数。够看几百行，又不至于把内存吃满。
pub const MAX_OUTPUT: usize = 32 * 1024;

/// 一条待发送的命令被切成若干帧
pub fn chunks(cmd: &str) -> Vec<Vec<u8>> {
    let mut bytes = cmd.trim().as_bytes().to_vec();
    bytes.push(b'\n'); // nsh 需要行尾才执行
    bytes.chunks(CHUNK).map(|c| c.to_vec()).collect()
}

/// 控制台会话：发送队列 + 输出缓冲。
pub struct Console {
    /// 待发送字节（可能跨多条命令）
    pending: VecDeque<u8>,
    /// 收到的输出（已剥掉 CR 与不可打印字符）
    output: String,
    /// 因为超上限被丢掉的字节数，用来告诉用户"上面被截断了"
    dropped: usize,
    /// 已发送的命令条数（用于 UI 显示与"到底发出去没有"的判断）
    sent: u64,
    /// ANSI 转义序列的解析状态（0 正常 / 1 刚收到 ESC / 2 在 CSI 参数段）。
    /// 跨帧保持：输出是分片到达的，序列可能被切在帧边界上。
    esc: u8,
}

impl Console {
    pub fn new() -> Self {
        Self {
            pending: VecDeque::new(),
            output: String::new(),
            dropped: 0,
            sent: 0,
            esc: 0,
        }
    }

    /// 提交一条命令：不分类、不筛选，原样排队。
    ///
    /// 只拒绝两种与命令内容无关的情况：空命令、待发送队列已满。
    pub fn submit(&mut self, cmd: &str) -> Result<usize, String> {
        let t = cmd.trim();
        if t.is_empty() {
            return Err(i18n::tr!("be.gcsd.console_link.empty_command"));
        }
        let parts = chunks(t);
        let add: usize = parts.iter().map(Vec::len).sum();
        if self.pending.len() + add > MAX_PENDING {
            return Err(i18n::tr!("be.gcsd.console_link.queue_full_console"));
        }
        for b in parts.iter().flatten() {
            self.pending.push_back(*b);
        }
        self.sent += 1;
        Ok(parts.len())
    }

    /// 取下一帧。返回 `(data, count)`，没有待发数据时返回 `None`。
    /// `count` 必须逐帧给出：飞控按它决定有效字节数，给错会发出半条命令。
    pub fn next_chunk(&mut self) -> Option<(Vec<u8>, u8)> {
        if self.pending.is_empty() {
            return None;
        }
        let n = CHUNK.min(self.pending.len());
        let data: Vec<u8> = (0..n).filter_map(|_| self.pending.pop_front()).collect();
        Some((data, n as u8))
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn sent(&self) -> u64 {
        self.sent
    }

    /// 消化飞控回显的输出，返回本次新增的可打印文本。
    ///
    /// 剥掉 `\r`（nsh 用 `\r\n`，不剥会在界面上留下一堆空行）与不可打印字符
    /// （`\x1b[2J` 这类 ANSI 序列会把界面刷成空白）。
    pub fn on_rx(&mut self, data: &[u8]) -> String {
        let mut added = String::new();
        for &b in data {
            // 终端转义序列要整段跳过，不能只丢 ESC：`\x1b[2J` 丢掉 ESC 之后
            // 会留下 `[2J` 三个可打印字符，界面上就是一堆乱码。
            // CSI 序列以 ESC 开头、以 0x40..=0x7e 的终止字节结束。
            match self.esc {
                // 刚收到 ESC：`[` 表示 CSI 参数段开始，其它是单字符转义（ESC c 之类），直接吞掉
                1 => {
                    self.esc = if b == b'[' { 2 } else { 0 };
                    continue;
                }
                // CSI 参数段：终止字节是 0x40..=0x7e（`[2J` 的 `J`、`[1;31m` 的 `m`）
                2 => {
                    if (0x40..=0x7e).contains(&b) {
                        self.esc = 0;
                    }
                    continue;
                }
                _ => {}
            }
            if b == 0x1b {
                self.esc = 1;
                continue;
            }
            // 只收可打印 ASCII 与换行
            if b == b'\n' || (0x20..0x7f).contains(&b) {
                added.push(b as char);
            }
        }
        if added.is_empty() {
            return added;
        }
        self.output.push_str(&added);
        if self.output.len() > MAX_OUTPUT {
            // 保留尾部：用户关心的是刚发生的事，不是十分钟前的启动日志。
            let cut = self.output.len() - MAX_OUTPUT;
            let cut = (0..=cut)
                .rev()
                .find(|i| self.output.is_char_boundary(*i))
                .unwrap_or(0);
            self.output.drain(..cut);
            self.dropped += cut;
        }
        added
    }

    pub fn output(&self) -> &str {
        &self.output
    }

    pub fn dropped(&self) -> usize {
        self.dropped
    }

    pub fn clear(&mut self) {
        self.output.clear();
        self.dropped = 0;
    }

    /// 断开链路时调用：丢弃未发送的命令。
    ///
    /// **不清输出**：重连后用户还要看断之前飞控说了什么，那是排障的主要线索。
    pub fn on_link_down(&mut self) {
        self.pending.clear();
    }
}

impl Default for Console {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 把队列里所有分片拼回一条完整字节流（含末尾的换行）。
    fn drain(c: &mut Console) -> Vec<u8> {
        let mut out = Vec::new();
        while let Some((data, n)) = c.next_chunk() {
            assert_eq!(data.len(), usize::from(n));
            assert!(data.len() <= CHUNK);
            out.extend_from_slice(&data);
        }
        out
    }

    #[test]
    fn every_command_is_passed_through_verbatim() {
        // 不做白名单：只读诊断、改状态、未知命令、元字符组合、多行输入都放行。
        let cases = [
            "status",
            "param set ARMING_CHECK 0",
            "reboot",
            "format",
            "erase",
            "script foo.lua",
            "nsh",
            "foo bar",
            "status; param set ARMING_CHECK 0",
            "status && reboot",
            "param show * > /fs/microsd/x",
            "`reboot`",
            "echo $(reboot) | grep x",
            "param set A 1\nparam set B 2",
        ];
        for cmd in cases {
            let mut c = Console::new();
            assert_eq!(c.submit(cmd).unwrap(), chunks(cmd).len(), "{cmd}");
            assert_eq!(
                drain(&mut c),
                format!("{}\n", cmd.trim()).into_bytes(),
                "{cmd}"
            );
            assert_eq!(c.sent(), 1);
            assert!(!c.has_pending());
        }
    }

    #[test]
    fn empty_command_is_rejected_without_queuing() {
        let mut c = Console::new();
        assert!(c.submit("").is_err());
        assert!(c.submit("   \t\r\n ").is_err());
        assert!(!c.has_pending());
        assert_eq!(c.sent(), 0);
    }

    #[test]
    fn chunks_split_at_70_bytes_and_keep_count() {
        let long = "param set LONG_NAME ".to_string() + &"A".repeat(150);
        let parts = chunks(&long);
        assert!(parts.len() >= 2);
        assert!(parts[0].len() <= CHUNK);
        // 拼回去必须与原文一致（末尾多一个 \n）
        let joined: Vec<u8> = parts.iter().flatten().copied().collect();
        assert_eq!(joined, format!("{long}\n").into_bytes());
    }

    #[test]
    fn console_queues_and_drains() {
        let mut c = Console::new();
        assert_eq!(c.submit("status").unwrap(), 1);
        assert!(c.has_pending());
        let (data, n) = c.next_chunk().unwrap();
        assert_eq!(data, b"status\n");
        assert_eq!(n, 7);
        assert!(!c.has_pending());
        assert_eq!(c.sent(), 1);
    }

    #[test]
    fn pending_queue_is_bounded_but_not_by_command_kind() {
        let mut c = Console::new();
        // 恰好填满队列：允许
        let full = "x".repeat(MAX_PENDING - 1);
        assert!(c.submit(&full).is_ok());
        // 队列已满：再发任意命令都被拒，且不影响已排队的内容
        assert!(c.submit("status").is_err());
        let queued = drain(&mut c);
        assert_eq!(queued.len(), MAX_PENDING);
        // 队列消化后恢复
        assert!(c.submit("reboot").is_ok());
        assert_eq!(drain(&mut c), b"reboot\n");
    }

    #[test]
    fn rx_strips_cr_and_escapes() {
        let mut c = Console::new();
        let added = c.on_rx(b"hello\r\n\x1b[2Jworld\r\n");
        assert_eq!(
            added, "hello\nworld\n",
            "both CR and ANSI sequences must be stripped"
        );
        assert_eq!(c.output(), "hello\nworld\n");
    }

    #[test]
    fn output_is_capped_keeping_the_tail() {
        let mut c = Console::new();
        let line = "x".repeat(1000) + "\n";
        for _ in 0..(MAX_OUTPUT / line.len() + 10) {
            c.on_rx(line.as_bytes());
        }
        assert!(c.output().len() <= MAX_OUTPUT);
        assert!(c.dropped() > 0, "the truncated part must be reported");
    }

    #[test]
    fn link_down_drops_queue_but_keeps_output() {
        let mut c = Console::new();
        c.on_rx(b"boot ok\n");
        c.submit("status").unwrap();
        c.on_link_down();
        assert!(
            !c.has_pending(),
            "unsent commands must be dropped on link down"
        );
        assert_eq!(
            c.output(),
            "boot ok\n",
            "output is a troubleshooting clue and must survive link down"
        );
    }
}

// ============================================================================
// 串口直通（SERIAL_CONTROL 通用设备，GAP 5.15）
// ============================================================================

/// 串口直通允许的设备号（MAVLink `SERIAL_CONTROL_DEV` 的线缆值）。
/// ArduPilot `GCS_serial_control.cpp` 实际处理：TELEM1(0)、TELEM2(1)、GPS1(2)、GPS2(3)、
/// SERIAL0..SERIAL9(100..=109)。SHELL(10) 走 MAVLink Console，ESC0..7 走 BLHeli 原始直通。
pub const PASSTHROUGH_DEVICES: &[u16] =
    &[0, 1, 2, 3, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109];

/// 一条待发送的 SERIAL_CONTROL 帧描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialChunk {
    pub device: u16,
    pub data: Vec<u8>,
    pub count: u8,
    pub baudrate: u32,
    pub timeout: u16,
    pub respond: bool,
    pub multi: bool,
    pub exclusive: bool,
}

/// 串口直通会话：只保存排队字节与计数，帧的构造/发送由 gcsd 的 pump 做。
pub struct SerialPassthrough {
    open: bool,
    device: u16,
    baud: u32,
    timeout: u16,
    exclusive: bool,
    pending: VecDeque<u8>,
    first_frame: bool,
    tx_bytes: u64,
    rx_bytes: u64,
    rx_frames: u64,
}

impl Default for SerialPassthrough {
    fn default() -> Self {
        Self::new()
    }
}

impl SerialPassthrough {
    pub fn new() -> Self {
        Self {
            open: false,
            device: 0,
            baud: 0,
            timeout: 0,
            exclusive: false,
            pending: VecDeque::new(),
            first_frame: false,
            tx_bytes: 0,
            rx_bytes: 0,
            rx_frames: 0,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn device(&self) -> u16 {
        self.device
    }

    pub fn baud(&self) -> u32 {
        self.baud
    }

    pub fn timeout(&self) -> u16 {
        self.timeout
    }

    pub fn exclusive(&self) -> bool {
        self.exclusive
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn stats(&self) -> (u64, u64, u64) {
        (self.tx_bytes, self.rx_bytes, self.rx_frames)
    }

    /// 打开一个串口直通目标。设备号/波特率不合法或已有会话时返回原因。
    pub fn open(
        &mut self,
        device: u16,
        baud: u32,
        timeout: u16,
        exclusive: bool,
    ) -> Result<(), String> {
        if self.open {
            return Err(i18n::tr!("be.gcsd.console_link.already_open"));
        }
        if !PASSTHROUGH_DEVICES.contains(&device) {
            return Err(i18n::tr!("be.gcsd.console_link.unsupported_device"));
        }
        if baud != 0 && !(1200..=12_000_000).contains(&baud) {
            return Err(i18n::tr!("be.gcsd.console_link.baud_out_of_range"));
        }
        self.open = true;
        self.device = device;
        self.baud = baud;
        self.timeout = timeout;
        self.exclusive = exclusive;
        self.pending.clear();
        self.first_frame = true;
        self.tx_bytes = 0;
        self.rx_bytes = 0;
        self.rx_frames = 0;
        Ok(())
    }

    pub fn close(&mut self) {
        self.open = false;
        self.pending.clear();
        self.first_frame = false;
    }

    /// 只清待发队列与统计，保持会话打开。
    pub fn clear(&mut self) {
        self.pending.clear();
        self.tx_bytes = 0;
        self.rx_bytes = 0;
        self.rx_frames = 0;
    }

    /// 提交要原样发出的字节（不追加换行、不做编码）。
    pub fn submit(&mut self, bytes: &[u8]) -> Result<usize, String> {
        if !self.open {
            return Err(i18n::tr!("be.gcsd.console_link.not_open"));
        }
        if bytes.is_empty() {
            return Err(i18n::tr!("be.gcsd.console_link.empty_data"));
        }
        if self.pending.len() + bytes.len() > MAX_PENDING {
            return Err(i18n::tr!("be.gcsd.console_link.queue_full_serial"));
        }
        self.pending.extend(bytes);
        Ok(bytes.len().div_ceil(CHUNK))
    }

    /// 取下一帧：有排队数据时发数据片（带配置的 timeout 与 RESPOND|MULTI|EXCLUSIVE），
    /// 否则在 `poll_due` 周期发一帧零长度轮询（timeout=0），把飞控缓冲区里的数据读回来。
    /// 打开后的第一帧携带配置波特率，之后为 0（ArduPilot：0 表示不改）。
    pub fn next_chunk(&mut self, poll_due: bool) -> Option<SerialChunk> {
        if !self.open {
            return None;
        }
        if !self.pending.is_empty() {
            let n = CHUNK.min(self.pending.len());
            let data: Vec<u8> = (0..n).filter_map(|_| self.pending.pop_front()).collect();
            let baudrate = if self.first_frame { self.baud } else { 0 };
            self.first_frame = false;
            self.tx_bytes += n as u64;
            return Some(SerialChunk {
                device: self.device,
                count: n as u8,
                data,
                baudrate,
                timeout: self.timeout,
                respond: true,
                multi: true,
                exclusive: self.exclusive,
            });
        }
        if poll_due {
            let baudrate = if self.first_frame { self.baud } else { 0 };
            self.first_frame = false;
            return Some(SerialChunk {
                device: self.device,
                data: Vec::new(),
                count: 0,
                baudrate,
                timeout: 0,
                respond: true,
                multi: true,
                exclusive: self.exclusive,
            });
        }
        None
    }

    /// 记录收到的回包字节，返回本次新增字节数。
    pub fn on_rx(&mut self, bytes: &[u8]) -> usize {
        self.rx_bytes += bytes.len() as u64;
        self.rx_frames += 1;
        bytes.len()
    }

    pub fn on_link_down(&mut self) {
        self.open = false;
        self.pending.clear();
        self.first_frame = false;
    }
}

#[cfg(test)]
mod serial_passthrough_tests {
    use super::*;

    #[test]
    fn open_validates_device_and_baud() {
        let mut p = SerialPassthrough::new();
        assert!(
            p.open(10, 0, 0, false).is_err(),
            "SHELL does not use serial passthrough"
        );
        assert!(
            p.open(20, 0, 0, false).is_err(),
            "ESC uses BLHeli raw passthrough"
        );
        assert!(
            p.open(4, 0, 0, false).is_err(),
            "TELEM3 is not in the ArduPilot support table"
        );
        assert!(p.open(100, 999, 0, false).is_err());
        assert!(p.open(100, 115200, 10, true).is_ok());
        assert!(
            p.open(101, 0, 0, false).is_err(),
            "duplicate open is rejected"
        );
    }

    #[test]
    fn data_is_chunked_and_first_frame_carries_baud() {
        let mut p = SerialPassthrough::new();
        p.open(101, 115200, 25, true).unwrap();
        let data = vec![0xAAu8; 150];
        assert_eq!(p.submit(&data).unwrap(), 3);
        let c1 = p.next_chunk(false).unwrap();
        assert_eq!(c1.count, 70);
        assert_eq!(c1.data.len(), 70);
        assert_eq!(c1.baudrate, 115200);
        assert_eq!(c1.timeout, 25);
        assert!(c1.respond && c1.multi && c1.exclusive);
        let c2 = p.next_chunk(false).unwrap();
        assert_eq!(c2.count, 70);
        assert_eq!(c2.baudrate, 0);
        let c3 = p.next_chunk(false).unwrap();
        assert_eq!(c3.count, 10);
        assert_eq!(c3.data, vec![0xAAu8; 10]);
        assert!(p.next_chunk(false).is_none());
        assert_eq!(p.stats().0, 150);
    }

    #[test]
    fn poll_frame_is_zero_length_without_timeout() {
        let mut p = SerialPassthrough::new();
        p.open(0, 0, 500, false).unwrap();
        assert!(p.next_chunk(false).is_none());
        let c = p.next_chunk(true).unwrap();
        assert_eq!(c.count, 0);
        assert!(c.data.is_empty());
        assert_eq!(c.timeout, 0);
        assert!(c.respond && c.multi && !c.exclusive);
    }

    #[test]
    fn queue_is_bounded_and_close_drops_pending() {
        let mut p = SerialPassthrough::new();
        p.open(100, 0, 0, false).unwrap();
        assert!(p.submit(&[1u8; MAX_PENDING]).is_ok());
        assert!(p.submit(&[1]).is_err());
        p.close();
        assert!(p.next_chunk(true).is_none());
        assert!(p.submit(b"x").is_err());
        // 关闭后可重新打开
        p.open(102, 9600, 0, false).unwrap();
        assert_eq!(p.submit(b"x").unwrap(), 1);
    }

    #[test]
    fn rx_counts_bytes_and_frames() {
        let mut p = SerialPassthrough::new();
        assert_eq!(p.on_rx(b"$GNGGA"), 6);
        assert_eq!(p.on_rx(b"abc"), 3);
        assert_eq!(p.stats(), (0, 9, 2));
    }
}
