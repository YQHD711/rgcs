//! 内存里的 bootloader —— 用来**真的跑一遍** `bl.rs` 的协议状态机。
//!
//! ## 为什么不是「一个线程 + 两条管道」
//!
//! 第一版是那样写的，结果是：线程一旦提前退出，通道就断开，
//! 而 `read` 把「通道断开」翻译成 `TimedOut` —— 测试报的错是
//! 「GET_SYNC 超时」，真正的原因（mock 线程退出了）被完全掩盖。
//!
//! 现在改成**单线程、纯状态机**：`Write` 把字节追加进解析缓冲并立即处理
//! 能识别的完整命令，把应答塞进读缓冲；`Read` 从读缓冲取。没有并发，
//! 失败就是失败，不会有"看起来像超时"的二义性。
//!
//! 它**不能**验证：真实 USB 时序、擦除耗时、供电、bootloader 版本差异。

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use crate::bl::{EOC, FAILED, INSYNC, OK, op};
use crate::crc::flash_crc;
use crate::port::Port;

#[derive(Debug, Clone)]
pub struct MockCfg {
    pub board_id: u32,
    pub bl_rev: u8,
    pub flash_size: u32,
    /// 上电时先吐多少字节垃圾（模拟 bootloader 的启动日志）
    pub boot_noise: usize,
    /// 让第 N 个 PROG_MULTI 失败一次（0 = 不注入故障）
    pub fail_prog_at: u32,
}

impl Default for MockCfg {
    fn default() -> Self {
        Self {
            board_id: 9,
            bl_rev: 5,
            flash_size: 4096,
            boot_noise: 0,
            fail_prog_at: 0,
        }
    }
}

#[derive(Debug, Default)]
pub struct MockStats {
    pub erased: AtomicBool,
    pub prog_blocks: AtomicU32,
    pub booted: AtomicBool,
    pub bytes_written: AtomicU64,
}

/// mock 设备：写入即解析，应答进读缓冲。
pub struct MockLink {
    cfg: MockCfg,
    stats: Arc<MockStats>,
    flash: Arc<Mutex<Vec<u8>>>,
    /// 待解析的入站字节
    parse: VecDeque<u8>,
    /// 已经产生、待读走的应答字节
    answer: VecDeque<u8>,
    timeout: Duration,
    prog_at: usize,
    prog_count: u32,
    booted: bool,
}

impl Port for MockLink {
    fn set_timeout(&mut self, d: Duration) {
        self.timeout = d;
    }
}

impl Write for MockLink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.parse.extend(buf.iter().copied());
        self.process();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Read for MockLink {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let mut n = 0;
        while n < out.len() {
            match self.answer.pop_front() {
                Some(b) => {
                    out[n] = b;
                    n += 1;
                }
                None => break,
            }
        }
        if n > 0 {
            return Ok(n);
        }
        if self.booted {
            // 重启之后设备不再说话：交给上层按 EOF 处理
            return Ok(0);
        }
        Err(std::io::Error::new(
            ErrorKind::TimedOut,
            i18n::tr!("be.fw_log.mock.no_reply"),
        ))
    }
}

impl MockLink {
    fn push(&mut self, bytes: &[u8]) {
        self.answer.extend(bytes.iter().copied());
    }

    /// 解析并执行所有能识别的完整命令。
    fn process(&mut self) {
        loop {
            let Some(&opcode) = self.parse.front() else {
                return;
            };
            let need = match opcode {
                op::GET_SYNC
                | op::CHIP_ERASE
                | op::FULL_ERASE
                | op::GET_CRC
                | op::BOOT
                | op::GET_VERSION => 2, // opcode + EOC
                op::GET_DEVICE | op::READ_MULTI => 3,
                op::PROG_MULTI => {
                    // opcode + len + data + EOC
                    let Some(&len) = self.parse.get(1) else {
                        return;
                    };
                    3 + len as usize
                }
                _ => 2,
            };
            if self.parse.len() < need {
                return;
            }
            let frame: Vec<u8> = self.parse.drain(..need).collect();
            self.handle(&frame);
        }
    }

    fn handle(&mut self, f: &[u8]) {
        let opcode = f[0];
        match opcode {
            op::GET_SYNC => {
                if f[1] == EOC {
                    self.push(&[INSYNC, OK]);
                } else {
                    self.push(&[INSYNC, FAILED]);
                }
            }
            op::GET_DEVICE => {
                let arg = f[1];
                let v: u32 = match arg {
                    crate::bl::dev::BL_REV => self.cfg.bl_rev as u32,
                    crate::bl::dev::BOARD_ID => self.cfg.board_id,
                    crate::bl::dev::BOARD_REV => 0,
                    crate::bl::dev::FW_SIZE => self.cfg.flash_size,
                    _ => {
                        self.push(&[INSYNC, 0x13]);
                        return;
                    }
                };
                let mut out = v.to_le_bytes().to_vec();
                out.extend_from_slice(&[INSYNC, OK]);
                self.push(&out);
            }
            op::CHIP_ERASE | op::FULL_ERASE => {
                let mut flash = self.flash.lock().unwrap_or_else(|e| e.into_inner());
                flash.fill(0xFF);
                drop(flash);
                self.prog_at = 0;
                self.stats.erased.store(true, Ordering::Relaxed);
                self.push(&[INSYNC, OK]);
            }
            op::PROG_MULTI => {
                let len = f[1] as usize;
                let data = &f[2..2 + len];
                self.prog_count += 1;
                if self.cfg.fail_prog_at != 0 && self.prog_count == self.cfg.fail_prog_at {
                    self.push(&[INSYNC, FAILED]);
                    return;
                }
                let mut flash = self.flash.lock().unwrap_or_else(|e| e.into_inner());
                if self.prog_at + len > flash.len() {
                    drop(flash);
                    self.push(&[INSYNC, FAILED]);
                    return;
                }
                flash[self.prog_at..self.prog_at + len].copy_from_slice(data);
                drop(flash);
                self.prog_at += len;
                self.stats.prog_blocks.fetch_add(1, Ordering::Relaxed);
                self.stats
                    .bytes_written
                    .fetch_add(len as u64, Ordering::Relaxed);
                self.push(&[INSYNC, OK]);
            }
            op::GET_CRC => {
                let flash = self.flash.lock().unwrap_or_else(|e| e.into_inner());
                let c = flash_crc(&flash, flash.len() as u32);
                drop(flash);
                let mut out = c.to_le_bytes().to_vec();
                out.extend_from_slice(&[INSYNC, OK]);
                self.push(&out);
            }
            op::BOOT => {
                self.booted = true;
                self.stats.booted.store(true, Ordering::Relaxed);
            }
            _ => self.push(&[INSYNC, 0x13]),
        }
    }
}

/// 建一个 mock 设备，返回 (主机侧, 统计, flash 内容句柄)。
pub fn spawn(cfg: MockCfg) -> (MockLink, Arc<MockStats>, Arc<Mutex<Vec<u8>>>) {
    let stats = Arc::new(MockStats::default());
    let flash = Arc::new(Mutex::new(vec![0xFFu8; cfg.flash_size as usize]));
    let mut link = MockLink {
        cfg: cfg.clone(),
        stats: stats.clone(),
        flash: flash.clone(),
        parse: VecDeque::new(),
        answer: VecDeque::new(),
        timeout: Duration::from_millis(500),
        prog_at: 0,
        prog_count: 0,
        booted: false,
    };
    if cfg.boot_noise > 0 {
        let noise: Vec<u8> = (0..cfg.boot_noise).map(|i| b'A' + (i % 26) as u8).collect();
        link.push(&noise);
    }
    (link, stats, flash)
}
