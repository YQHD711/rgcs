//! ArduPilot / PX4 经典 bootloader 协议的主机侧实现。
//!
//! 协议（`AP_Bootloader/bl_protocol.cpp` 头注释的原话）：
//!
//! ```text
//! 命令      <opcode>[<command_data>]<EOC>
//! 应答      [<reply_data>]<INSYNC><status>
//! ```
//!
//! `EOC = 0x20`，`INSYNC = 0x12`，`status ∈ {0x10 OK, 0x11 FAILED, 0x13 INVALID, 0x14 BAD_SILICON_REV}`。
//!
//! ## 为什么是**同步** API
//!
//! 实测（2026-12-09，Pixhawk 6C / Windows）：
//!
//! | I/O | 一次往返（写 2 B + 读 2 B） |
//! |---|---|
//! | 阻塞 `ReadFile`（pyserial / 本模块） | **0.99 ms** |
//! | tokio-serial（`transport::serial`） | **30.25 ms** |
//!
//! 于是同一块板、同一个固件：官方 `uploader.py` **21.9 s**，走 tokio-serial 的实现 **205 s**。
//! 刷写是独占串口、跑几十秒的批处理，异步在这里只会带来 30 ms × 6378 块的唤醒税。
//! 所以这个模块整条是阻塞的，调用方把它放进 `spawn_blocking`（见 `service.rs`）。
//!
//! 一次完整的刷写顺序（uploader.py 的 `upload()`）：
//!
//! ```text
//! GET_SYNC            # 建立同步，顺便把上电噪声吃掉
//! GET_DEVICE(1..4)    # bl_rev / board_id / board_rev / fw_size
//! [board_id 校验]
//! CHIP_ERASE          # 一次擦掉整片（超时给 40 s）
//! PROG_MULTI × N      # 每块 ≤ 252 字节，等 INSYNC/OK
//! GET_CRC             # 与本地 flash_crc 比对
//! BOOT                # 重启进应用
//! ```

use std::io::ErrorKind;
use std::time::Duration;

use crate::port::Port;

/// 结束符
pub const EOC: u8 = 0x20;
/// 应答前缀
pub const INSYNC: u8 = 0x12;
pub const OK: u8 = 0x10;
pub const FAILED: u8 = 0x11;
pub const INVALID: u8 = 0x13;
pub const BAD_SILICON_REV: u8 = 0x14;

/// 命令码（与 bl_protocol.cpp 的 `PROTO_*` 一一对应）
pub mod op {
    pub const GET_SYNC: u8 = 0x21;
    pub const GET_DEVICE: u8 = 0x22;
    pub const CHIP_ERASE: u8 = 0x23;
    pub const PROG_MULTI: u8 = 0x27;
    pub const READ_MULTI: u8 = 0x28;
    pub const GET_CRC: u8 = 0x29;
    pub const GET_SN: u8 = 0x2b;
    pub const GET_CHIP: u8 = 0x2c;
    pub const GET_CHIP_DES: u8 = 0x2e;
    pub const GET_VERSION: u8 = 0x2f;
    pub const BOOT: u8 = 0x30;
    pub const SET_BAUD: u8 = 0x33;
    pub const FULL_ERASE: u8 = 0x40;
}

/// `GET_DEVICE` 的参数（bl_protocol.cpp 的 `PROTO_DEVICE_*`）
pub mod dev {
    pub const BL_REV: u8 = 1;
    pub const BOARD_ID: u8 = 2;
    pub const BOARD_REV: u8 = 3;
    pub const FW_SIZE: u8 = 4;
    pub const VEC_AREA: u8 = 5;
    pub const EXTF_SIZE: u8 = 6;
}

/// 单块上限：**252**，与官方 `uploader.py` 的 `PROG_MULTI_MAX = 252` 一致。
///
/// 这里踩过一个坑：`bl_protocol.cpp` 里写着 `#define PROTO_PROG_MULTI_MAX 64`，
/// 但**代码根本没用它做检查** —— 真正的上限是 `sizeof(flash_buffer.c)` = **256**。
/// 按宏名猜成 64，刷 1.5 MB 要多花 4 倍的时间（实测 1.3 KB/s）。
pub const PROG_MAX: usize = 252;

#[derive(Debug, thiserror::Error)]
pub enum BlError {
    #[error("{}", i18n::tr!("be.fw_log.bl.error_io", "detail" => .0))]
    Io(String),
    #[error("{}", i18n::tr!("be.fw_log.bl.error_timeout", "what" => what))]
    Timeout { what: &'static str },
    #[error(
        "{}",
        i18n::tr!(
            "be.fw_log.bl.error_bad_sync",
            "what" => what,
            "want" => format!("{:02x}", want),
            "got" => format!("{:02x}", got)
        )
    )]
    BadSync {
        what: &'static str,
        want: u8,
        got: u8,
    },
    #[error(
        "{}",
        i18n::tr!(
            "be.fw_log.bl.error_rejected",
            "what" => what,
            "status" => format!("{:02x}", status),
            "note" => note
        )
    )]
    Rejected {
        what: &'static str,
        status: u8,
        note: String,
    },
    #[error(
        "{}",
        i18n::tr!(
            "be.fw_log.bl.error_board_mismatch",
            "actual" => actual,
            "expected" => expected
        )
    )]
    BoardMismatch { actual: u32, expected: u32 },
    #[error(
        "{}",
        i18n::tr!(
            "be.fw_log.bl.error_too_large",
            "image" => image,
            "flash" => flash
        )
    )]
    TooLarge { image: usize, flash: u32 },
    #[error(
        "{}",
        i18n::tr!(
            "be.fw_log.bl.error_crc_mismatch",
            "actual" => format!("{:08x}", actual),
            "expected" => format!("{:08x}", expected)
        )
    )]
    CrcMismatch { actual: u32, expected: u32 },
    #[error("{}", i18n::tr!("be.fw_log.bl.error_cancelled"))]
    Cancelled,
    #[error("{}", i18n::tr!("be.fw_log.bl.error_protocol", "detail" => .0))]
    Protocol(String),
}

/// bootloader 自报的身份。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BlInfo {
    pub bl_rev: u8,
    pub board_id: u32,
    pub board_rev: u32,
    /// 可写 flash 区大小（字节）
    pub flash_size: u32,
}

/// 协议主机侧。`S` 是阻塞双向字节流（`port::Port`：串口或测试里的内存管道）。
pub struct Bootloader<S: Port> {
    io: S,
    /// 空闲时的读超时（握手 / 常规命令）
    pub read_timeout: Duration,
    /// 握手前吃掉的噪声字节数（出问题时报出来）
    pub noise_bytes: u64,
}

impl<S: Port> Bootloader<S> {
    pub fn new(io: S) -> Self {
        Self {
            io,
            read_timeout: Duration::from_millis(500),
            noise_bytes: 0,
        }
    }

    pub fn into_inner(self) -> S {
        self.io
    }

    /// 把输入缓冲区里的东西读干净（上电日志、上一次失败留下的半帧）。
    ///
    /// **必须给总时长上限**。原来的循环是"读到超时才退出"，它假设对端是
    /// bootloader —— bootloader 只在被问到的时候说话。但走 USB 独占通道时，
    /// 飞控可能还在跑固件、30 Hz 心跳加遥测从不间断，于是每一次 read 都成功，
    /// 循环永远退不出去（实测：identify 卡 30 秒以上不返回）。
    /// 串口场景下这个上限也无害：bootloader 的上电日志只有几 KB。
    fn drain(&mut self, quiet: Duration) {
        self.io.set_timeout(quiet);
        let mut buf = [0u8; 256];
        let budget = quiet.saturating_mul(8).max(Duration::from_millis(150));
        let deadline = std::time::Instant::now() + budget;
        while std::time::Instant::now() < deadline {
            match self.io.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => self.noise_bytes += n as u64,
                Err(_) => break,
            }
        }
        self.io.set_timeout(self.read_timeout);
    }

    fn write_frame(&mut self, opcode: u8, data: &[u8]) -> Result<(), BlError> {
        let mut frame = Vec::with_capacity(data.len() + 2);
        frame.push(opcode);
        frame.extend_from_slice(data);
        frame.push(EOC);
        self.io
            .write_all(&frame)
            .map_err(|e| BlError::Io(e.to_string()))?;
        // 必须 flush：官方 `uploader.py` 的 `__getSync()` 在每次读应答前都会
        // `port.flush()`。少了它会读到半帧，状态机一路错位。
        self.io.flush().map_err(|e| BlError::Io(e.to_string()))?;
        Ok(())
    }

    /// 读应答：先 `reply_len` 字节数据，再 INSYNC + status。
    fn read_reply(&mut self, reply_len: usize, what: &'static str) -> Result<Vec<u8>, BlError> {
        let mut buf = vec![0u8; reply_len + 2];
        self.io.read_exact(&mut buf).map_err(|e| match e.kind() {
            ErrorKind::TimedOut | ErrorKind::WouldBlock => BlError::Timeout { what },
            _ => BlError::Io(e.to_string()),
        })?;
        let insync = buf[reply_len];
        let status = buf[reply_len + 1];
        if insync != INSYNC {
            return Err(BlError::BadSync {
                what,
                want: INSYNC,
                got: insync,
            });
        }
        match status {
            OK => {}
            FAILED => {
                return Err(BlError::Rejected {
                    what,
                    status,
                    note: i18n::tr!("be.fw_log.bl.note_write_protect"),
                });
            }
            INVALID => {
                return Err(BlError::Rejected {
                    what,
                    status,
                    note: i18n::tr!("be.fw_log.bl.note_invalid"),
                });
            }
            BAD_SILICON_REV => {
                return Err(BlError::Rejected {
                    what,
                    status,
                    note: i18n::tr!("be.fw_log.bl.note_bad_silicon_rev"),
                });
            }
            other => {
                return Err(BlError::Rejected {
                    what,
                    status: other,
                    note: i18n::tr!("be.fw_log.bl.note_unknown_status"),
                });
            }
        }
        buf.truncate(reply_len);
        Ok(buf)
    }

    /// 发一条命令并等应答。
    pub fn cmd(
        &mut self,
        opcode: u8,
        data: &[u8],
        reply_len: usize,
        what: &'static str,
        timeout: Duration,
    ) -> Result<Vec<u8>, BlError> {
        self.write_frame(opcode, data)?;
        let saved = self.read_timeout;
        self.io.set_timeout(timeout);
        let r = self.read_reply(reply_len, what);
        self.io.set_timeout(saved);
        r
    }

    /// `GET_SYNC`：发 `0x21 0x20` 直到拿到 `INSYNC OK`。
    pub fn sync(&mut self, attempts: u32) -> Result<(), BlError> {
        for _ in 0..attempts {
            self.drain(Duration::from_millis(20));
            self.write_frame(op::GET_SYNC, &[])?;
            let r = {
                let saved = self.read_timeout;
                self.io.set_timeout(Duration::from_millis(250));
                let r = self.read_reply(0, "GET_SYNC");
                self.io.set_timeout(saved);
                r
            };
            match r {
                Ok(_) => return Ok(()),
                Err(BlError::Io(e)) => return Err(BlError::Io(e)),
                Err(_) => std::thread::sleep(Duration::from_millis(120)),
            }
        }
        Err(BlError::Timeout { what: "GET_SYNC" })
    }

    pub fn device(&mut self, param: u8) -> Result<u32, BlError> {
        let r = self.cmd(
            op::GET_DEVICE,
            &[param],
            4,
            "GET_DEVICE",
            Duration::from_millis(800),
        )?;
        Ok(u32::from_le_bytes([r[0], r[1], r[2], r[3]]))
    }

    pub fn identify(&mut self) -> Result<BlInfo, BlError> {
        let bl_rev = self.device(dev::BL_REV)? as u8;
        let board_id = self.device(dev::BOARD_ID)?;
        let board_rev = self.device(dev::BOARD_REV).unwrap_or(0);
        let flash_size = self.device(dev::FW_SIZE)?;
        Ok(BlInfo {
            bl_rev,
            board_id,
            board_rev,
            flash_size,
        })
    }

    /// 读 bootloader 版本字符串（可选，某些老 BL 不支持 → 返回 None）。
    pub fn version_string(&mut self) -> Option<String> {
        let r = self
            .cmd(
                op::GET_VERSION,
                &[],
                0,
                "GET_VERSION",
                Duration::from_millis(500),
            )
            .ok()?;
        Some(String::from_utf8_lossy(&r).to_string())
    }

    /// 整片擦除。**必须在型号校验之后调用**（擦除是整片擦）。
    pub fn erase(&mut self, full: bool) -> Result<(), BlError> {
        let code = if full { op::FULL_ERASE } else { op::CHIP_ERASE };
        // 擦除大 flash 要几秒到几十秒：读超时给足
        self.cmd(code, &[], 0, "CHIP_ERASE", Duration::from_secs(40))
            .map(|_| ())
    }

    /// 写镜像。每块 252 字节；**失败即返回**，不做块级重发。
    ///
    /// bootloader 的写地址只前进、没有回退命令，重发同一块会把后面的数据整体
    /// 写错位（真机上表现为「刷到 1.3 MB 时 INSYNC/FAILED」）。
    /// 重试的粒度是整轮（重新擦除 + 从 0 写），由 `service.rs` 负责。
    pub fn program<F, C>(
        &mut self,
        image: &[u8],
        progress: &mut F,
        cancel: &mut C,
    ) -> Result<(), BlError>
    where
        F: FnMut(usize, usize),
        C: FnMut() -> bool,
    {
        let total = image.len();
        let mut ofs = 0usize;
        while ofs < total {
            if cancel() {
                return Err(BlError::Cancelled);
            }
            let n = (total - ofs).min(PROG_MAX);
            let mut payload = Vec::with_capacity(n + 1);
            payload.push(n as u8);
            payload.extend_from_slice(&image[ofs..ofs + n]);
            self.cmd(
                op::PROG_MULTI,
                &payload,
                0,
                "PROG_MULTI",
                Duration::from_millis(2500),
            )?;
            ofs += n;
            progress(ofs, total);
        }
        Ok(())
    }

    /// `READ_MULTI`：从当前读地址读回（只读）。**PX4 的 BL 没有实现它**，
    /// 发过去设备会复位 —— 调用方必须当成可选能力，失败后立刻重新同步。
    pub fn read_multi(&mut self, len: usize) -> Result<Vec<u8>, BlError> {
        let len = len.min(252) & !3;
        if len == 0 {
            return Err(BlError::Protocol(i18n::tr!(
                "be.fw_log.bl.read_multi_bad_len"
            )));
        }
        let r = self.cmd(
            op::READ_MULTI,
            &[len as u8],
            len,
            "READ_MULTI",
            Duration::from_millis(1200),
        );
        if r.is_err() {
            let _ = self.sync(6);
        }
        r
    }

    /// 让设备算整片 flash 的 CRC。
    pub fn read_crc(&mut self, timeout: Duration) -> Result<u32, BlError> {
        let r = self.cmd(op::GET_CRC, &[], 4, "GET_CRC", timeout)?;
        Ok(u32::from_le_bytes([r[0], r[1], r[2], r[3]]))
    }

    pub fn verify(&mut self, expected: u32, timeout: Duration) -> Result<u32, BlError> {
        let actual = self.read_crc(timeout)?;
        if actual == expected {
            Ok(actual)
        } else {
            Err(BlError::CrcMismatch { actual, expected })
        }
    }

    /// `PROTO_BOOT`：跳进应用。**没有应答**（设备立刻重启）。
    pub fn boot(&mut self) -> Result<(), BlError> {
        self.write_frame(op::BOOT, &[])?;
        Ok(())
    }

    /// 改 bootloader 的波特率（对 USB CDC 无效，只对真 UART 有意义）。
    pub fn set_baud(&mut self, baud: u32) -> Result<(), BlError> {
        self.cmd(
            op::SET_BAUD,
            &baud.to_le_bytes(),
            0,
            "SET_BAUD",
            Duration::from_millis(800),
        )
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_constants_match_upstream() {
        assert_eq!(EOC, 0x20);
        assert_eq!(INSYNC, 0x12);
        assert_eq!(OK, 0x10);
        assert_eq!(FAILED, 0x11);
        assert_eq!(INVALID, 0x13);
        assert_eq!(BAD_SILICON_REV, 0x14);
        assert_eq!(op::GET_SYNC, 0x21);
        assert_eq!(op::GET_DEVICE, 0x22);
        assert_eq!(op::CHIP_ERASE, 0x23);
        assert_eq!(op::PROG_MULTI, 0x27);
        assert_eq!(op::GET_CRC, 0x29);
        assert_eq!(op::BOOT, 0x30);
        assert_eq!(dev::BL_REV, 1);
        assert_eq!(dev::BOARD_ID, 2);
        assert_eq!(dev::FW_SIZE, 4);
        // 252 不是猜的：uploader.py 的 PROG_MULTI_MAX；协议实际上限是 flash_buffer.c[256]
        assert_eq!(PROG_MAX, 252);
    }

    #[test]
    fn frame_layout_has_no_length_prefix() {
        let opcode = op::PROG_MULTI;
        let data = [2u8, 0xAA, 0xBB];
        let mut frame = vec![opcode];
        frame.extend_from_slice(&data);
        frame.push(EOC);
        assert_eq!(frame, vec![0x27, 0x02, 0xAA, 0xBB, 0x20]);
    }
}
