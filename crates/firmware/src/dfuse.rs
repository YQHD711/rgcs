//! STM32 DfuSe 扩展（DFU 1.1a）：内存映射描述符解析、按扇区擦除、`SET_ADDRESS` 地址下载、
//! 回读校验与 manifest（离开 DFU）。
//!
//! ## 来源与许可
//!
//! 行为对标 ArduPilot WebTools `DFULoader/dfuse.js`（上游 `6a1e594`，基于 devanlai/webdfu，**ISC**）。
//! 本文件是 Rust 重写，不拷贝其 JS 代码。与上游的有意差异（均记录在 `proto/firmware.md`）：
//!
//! * 擦除前先做**地址/大小校验**：起始地址必须落在可写段内，整个镜像范围必须被可写段覆盖；
//!   上游只查「起始地址在不在内存映射里」，越界要等写完才由设备报错。
//! * 擦除前先把设备恢复 IDLE（清 ERROR / ABORT），不依赖调用方。
//! * 下载完成后可选用 UPLOAD **回读校验**（上游 WebTools 不校验）；校验失败不执行 manifest。
//! * 取消/校验失败后尽力 `ABORT` 回 IDLE，且**不会**进入 manifest（避免把不完整镜像当成完成）。
//! * 所有等待有预算上限；`SET_ADDRESS` 与 `ERASE_SECTOR` 命令沿用上游的
//!   `DNLOAD(block=0, [cmd, param...])` + 「轮询到非 dfuDNBUSY」+ 状态检查。
//!
//! DfuSe 内存描述符来自接口字符串，例如：
//! `@Internal Flash  /0x08000000/04*016Kg,01*064Kg,07*128Kg`。
//! 段属性字符 a..g：bit0=readable，bit1=erasable，bit2=writable。

use serde::Serialize;

use crate::dfu::{
    DfuCancel, DfuDevice, DfuError, DfuProgress, DfuState, DfuTransport, ManifestOutcome,
};

/// DfuSe 特殊命令（也是 DNLOAD block 0 的第一个字节）。
pub const DFUSE_GET_COMMANDS: u8 = 0x00;
pub const DFUSE_SET_ADDRESS: u8 = 0x21;
pub const DFUSE_ERASE_SECTOR: u8 = 0x41;
/// DfuSe 下载/上传固定使用块号 2（地址由 SET_ADDRESS 给出）。
pub const DFUSE_BLOCK: u16 = 2;

/// 内存映射中的一段连续区域（按扇区大小划分）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemorySegment {
    pub start: u32,
    pub end: u32,
    pub sector_size: u32,
    pub sector_count: u32,
    pub readable: bool,
    pub erasable: bool,
    pub writable: bool,
}

impl MemorySegment {
    pub fn len(&self) -> u64 {
        self.end.saturating_sub(self.start) as u64
    }
    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }
}

/// 一个待擦除扇区。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct EraseSector {
    pub address: u32,
    pub size: u32,
}

/// 解析后的 DfuSe 内存映射（一个接口的某个 alternate setting 一份）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryInfo {
    pub name: String,
    pub segments: Vec<MemorySegment>,
}

impl MemoryInfo {
    pub fn total_size(&self) -> u64 {
        self.segments.iter().map(MemorySegment::len).sum()
    }

    /// 找到包含 `addr` 的段（`start <= addr < end`）。
    pub fn get_segment(&self, addr: u32) -> Option<&MemorySegment> {
        self.segments
            .iter()
            .find(|s| s.start <= addr && addr < s.end)
    }

    /// `addr` 所在扇区的起始地址。
    pub fn get_sector_start(&self, addr: u32) -> Option<u32> {
        let seg = self.get_segment(addr)?;
        let idx = (addr - seg.start) / seg.sector_size.max(1);
        Some(seg.start + idx.saturating_mul(seg.sector_size))
    }

    /// `addr` 所在扇区的结束地址（不含）。
    pub fn get_sector_end(&self, addr: u32) -> Option<u32> {
        let seg = self.get_segment(addr)?;
        let idx = (addr - seg.start) / seg.sector_size.max(1);
        Some(seg.start + (idx + 1).saturating_mul(seg.sector_size))
    }

    /// 第一个可写段（.bin 的默认起始地址）。
    pub fn first_writable_segment(&self) -> Option<&MemorySegment> {
        self.segments.iter().find(|s| s.writable && !s.is_empty())
    }

    /// 从 `start_addr` 起连续可读的字节数（跨相邻可读段累加）。
    pub fn max_read_size(&self, start_addr: u32) -> u64 {
        let mut bytes: u64 = 0;
        for seg in &self.segments {
            if seg.start <= start_addr && start_addr < seg.end {
                if seg.readable {
                    bytes += (seg.end - start_addr) as u64;
                } else {
                    return 0;
                }
            } else if seg.start as u64 == start_addr as u64 + bytes {
                if seg.readable {
                    bytes += seg.len();
                } else {
                    break;
                }
            }
        }
        bytes
    }

    /// 校验 `[start, start+len)` 全部落在可写段内；否则返回 `DfuError::AddressRange`。
    pub fn validate_write_range(&self, start: u32, len: usize) -> Result<(), DfuError> {
        if len == 0 {
            return Err(DfuError::Image(i18n::tr!("be.fw_log.dfuse.image_empty")));
        }
        let end = (start as u64).checked_add(len as u64).ok_or_else(|| {
            DfuError::AddressRange(i18n::tr!(
                "be.fw_log.dfuse.addr_overflow",
                "start" => format!("{start:08x}"),
                "len" => len
            ))
        })?;
        if end > u32::MAX as u64 + 1 {
            return Err(DfuError::AddressRange(i18n::tr!(
                "be.fw_log.dfuse.range_exceeds_32bit",
                "start" => format!("{start:08x}"),
                "end" => format!("{end:08x}")
            )));
        }
        let end = end as u32;
        let seg = self.get_segment(start).ok_or_else(|| {
            DfuError::AddressRange(i18n::tr!(
                "be.fw_log.dfuse.start_not_mapped",
                "start" => format!("{start:08x}"),
                "summary" => self.summary()
            ))
        })?;
        if !seg.writable {
            return Err(DfuError::AddressRange(i18n::tr!(
                "be.fw_log.dfuse.start_not_writable",
                "start" => format!("{start:08x}"),
                "name" => self.name
            )));
        }
        let mut cur = start;
        loop {
            let Some(s) = self.get_segment(cur) else {
                return Err(DfuError::AddressRange(i18n::tr!(
                    "be.fw_log.dfuse.range_leaves_map",
                    "start" => format!("{start:08x}"),
                    "end" => format!("{end:08x}"),
                    "cur" => format!("{cur:08x}")
                )));
            };
            if !s.writable {
                return Err(DfuError::AddressRange(i18n::tr!(
                    "be.fw_log.dfuse.range_crosses_readonly",
                    "start" => format!("{start:08x}"),
                    "end" => format!("{end:08x}"),
                    "seg_start" => format!("{:08x}", s.start),
                    "seg_end" => format!("{:08x}", s.end)
                )));
            }
            if end <= s.end {
                break;
            }
            cur = s.end;
        }
        Ok(())
    }

    /// 计算写 `[start, start+len)` 需要擦除的扇区（按扇区升序）。
    ///
    /// 对齐上游 `dfuse.js erase()`：从起始地址所在扇区的**起始**开始，到最后一个字节所在
    /// 扇区的**结束**为止；不可擦除但可写的段跳过不擦（只可能出现在混合属性映射里）。
    /// 若镜像范围本身跨出可写段 / 映射，先在这里报错，**不产生任何擦除命令**。
    pub fn erase_plan(&self, start: u32, len: usize) -> Result<Vec<EraseSector>, DfuError> {
        self.validate_write_range(start, len)?;
        let end = start as u64 + len as u64;
        let last_byte = (end - 1) as u32;
        let mut addr = self.get_sector_start(start).ok_or_else(|| {
            DfuError::AddressRange(i18n::tr!(
                "be.fw_log.dfuse.start_not_mapped_short",
                "start" => format!("{start:08x}")
            ))
        })?;
        let end_addr = self.get_sector_end(last_byte).ok_or_else(|| {
            DfuError::AddressRange(i18n::tr!(
                "be.fw_log.dfuse.last_not_mapped",
                "addr" => format!("{last_byte:08x}")
            ))
        })?;
        let mut out = Vec::new();
        while addr < end_addr {
            let Some(seg) = self.get_segment(addr) else {
                return Err(DfuError::AddressRange(i18n::tr!(
                    "be.fw_log.dfuse.erase_leaves_map",
                    "addr" => format!("{addr:08x}")
                )));
            };
            if !seg.erasable {
                addr = seg.end;
                continue;
            }
            if seg.sector_size == 0 {
                return Err(DfuError::Protocol(i18n::tr!(
                    "be.fw_log.dfuse.sector_size_zero",
                    "addr" => format!("{:08x}", seg.start)
                )));
            }
            let idx = (addr - seg.start) / seg.sector_size;
            let sector_addr = seg.start + idx * seg.sector_size;
            out.push(EraseSector {
                address: sector_addr,
                size: seg.sector_size,
            });
            addr = sector_addr.saturating_add(seg.sector_size);
        }
        Ok(out)
    }

    /// 单行摘要，用于日志/错误提示。
    pub fn summary(&self) -> String {
        let mut s = format!("{}:", self.name);
        for seg in &self.segments {
            let mut props = Vec::new();
            if seg.readable {
                props.push("R");
            }
            if seg.erasable {
                props.push("E");
            }
            if seg.writable {
                props.push("W");
            }
            s.push_str(&format!(
                " 0x{:08x}-0x{:08x} {}{}x{}",
                seg.start,
                seg.end.saturating_sub(1),
                props.join(""),
                seg.sector_count,
                human_size(seg.sector_size as u64)
            ));
        }
        s
    }
}

fn human_size(n: u64) -> String {
    if n >= 1024 * 1024 && n % (1024 * 1024) == 0 {
        format!("{}M", n / (1024 * 1024))
    } else if n >= 1024 && n % 1024 == 0 {
        format!("{}K", n / 1024)
    } else {
        format!("{n}B")
    }
}

/// 解析 DfuSe 内存描述符（接口字符串）。格式见模块头注释。
pub fn parse_memory_descriptor(desc: &str) -> Result<MemoryInfo, DfuError> {
    let raw = desc.trim();
    let bad = |msg: &str| {
        DfuError::Protocol(i18n::tr!(
            "be.fw_log.dfuse.bad_descriptor",
            "raw" => format!("{raw:?}"),
            "msg" => msg
        ))
    };
    let rest = raw
        .strip_prefix('@')
        .ok_or_else(|| bad(&i18n::tr!("be.fw_log.dfuse.desc_no_at")))?;
    let slash = rest
        .find('/')
        .ok_or_else(|| bad(&i18n::tr!("be.fw_log.dfuse.desc_no_slash")))?;
    let name = rest[..slash].trim().to_string();
    if name.is_empty() {
        return Err(bad(&i18n::tr!("be.fw_log.dfuse.desc_empty_name")));
    }
    let mut segments = Vec::new();
    let mut cur: Option<u32> = None;
    for part in rest[slash..].split('/') {
        let t = part.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            let addr = u32::from_str_radix(hex.trim(), 16).map_err(|_| {
                bad(&i18n::tr!(
                    "be.fw_log.dfuse.desc_bad_addr",
                    "addr" => format!("{t:?}")
                ))
            })?;
            cur = Some(addr);
            continue;
        }
        let mut addr =
            cur.ok_or_else(|| bad(&i18n::tr!("be.fw_log.dfuse.desc_pages_before_addr")))?;
        for item in t.split(',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let (count, sector_size, prop) = parse_segment_spec(item).ok_or_else(|| {
                bad(&i18n::tr!(
                    "be.fw_log.dfuse.desc_bad_segment",
                    "item" => format!("{item:?}")
                ))
            })?;
            if count == 0 || sector_size == 0 {
                return Err(bad(&i18n::tr!(
                    "be.fw_log.dfuse.desc_zero_segment",
                    "item" => format!("{item:?}")
                )));
            }
            let total = sector_size
                .checked_mul(count)
                .ok_or_else(|| bad(&i18n::tr!("be.fw_log.dfuse.desc_seg_size_overflow")))?;
            let end = addr
                .checked_add(total)
                .ok_or_else(|| bad(&i18n::tr!("be.fw_log.dfuse.desc_seg_end_overflow")))?;
            let bits = prop as u8 - b'a' + 1;
            segments.push(MemorySegment {
                start: addr,
                end,
                sector_size,
                sector_count: count,
                readable: bits & 0x1 != 0,
                erasable: bits & 0x2 != 0,
                writable: bits & 0x4 != 0,
            });
            addr = end;
        }
        cur = Some(addr);
    }
    if segments.is_empty() {
        return Err(bad(&i18n::tr!("be.fw_log.dfuse.desc_no_segments")));
    }
    Ok(MemoryInfo { name, segments })
}

/// `NN*SS[ BKM]p`：数量 * 单位大小 + 属性字母（a..g）。
fn parse_segment_spec(item: &str) -> Option<(u32, u32, char)> {
    let (count_s, rest) = item.split_once('*')?;
    let count: u32 = count_s.trim().parse().ok()?;
    let rest = rest.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let size: u32 = digits.parse().ok()?;
    let mut tail = rest[digits.len()..].trim_start();
    let mult: u32 = match tail.chars().next()? {
        'B' | 'b' => {
            tail = &tail[1..];
            1
        }
        'K' | 'k' => {
            tail = &tail[1..];
            1024
        }
        'M' | 'm' => {
            tail = &tail[1..];
            1024 * 1024
        }
        // 单位写成空格（上游正则的 ' ' 分支）
        _ => 1,
    };
    let prop = tail.trim_start().chars().next()?;
    if !('a'..='g').contains(&prop) && !('A'..='G').contains(&prop) {
        return None;
    }
    let prop = prop.to_ascii_lowercase();
    let tail = tail.trim_start();
    let tail = &tail[prop.len_utf8()..];
    if !tail.trim().is_empty() {
        return None;
    }
    let sector_size = size.checked_mul(mult)?;
    Some((count, sector_size, prop))
}

/// DfuSe 刷写结果摘要。
#[derive(Debug, Clone)]
pub struct DfuSeOutcome {
    pub erased_sectors: usize,
    pub erased_bytes: u64,
    pub verified: bool,
    pub manifest: Option<ManifestOutcome>,
}

enum Param {
    Word(u32),
}

/// DfuSe 主机：包一个 `DfuDevice` + 内存映射 + 起始地址。
pub struct DfuSe<T: DfuTransport> {
    dev: DfuDevice<T>,
    memory: MemoryInfo,
    start_address: u32,
}

impl<T: DfuTransport> DfuSe<T> {
    /// 默认起始地址 = 第一个可写段的起始（与上游 `getFirstWritableSegment` 一致）。
    pub fn new(dev: DfuDevice<T>, memory: MemoryInfo) -> Result<Self, DfuError> {
        let start = memory
            .first_writable_segment()
            .map(|s| s.start)
            .ok_or_else(|| {
                DfuError::AddressRange(i18n::tr!(
                    "be.fw_log.dfuse.no_writable_segment",
                    "name" => memory.name
                ))
            })?;
        Ok(Self {
            dev,
            memory,
            start_address: start,
        })
    }

    pub fn memory(&self) -> &MemoryInfo {
        &self.memory
    }

    pub fn start_address(&self) -> u32 {
        self.start_address
    }

    pub fn device(&self) -> &DfuDevice<T> {
        &self.dev
    }

    pub fn device_mut(&mut self) -> &mut DfuDevice<T> {
        &mut self.dev
    }

    /// 指定起始地址；必须在可写段内。
    pub fn set_start_address(&mut self, addr: u32) -> Result<(), DfuError> {
        let seg = self.memory.get_segment(addr).ok_or_else(|| {
            DfuError::AddressRange(i18n::tr!(
                "be.fw_log.dfuse.start_not_mapped",
                "start" => format!("{addr:08x}"),
                "summary" => self.memory.summary()
            ))
        })?;
        if !seg.writable {
            return Err(DfuError::AddressRange(i18n::tr!(
                "be.fw_log.dfuse.start_not_writable",
                "start" => format!("{addr:08x}"),
                "name" => self.memory.name
            )));
        }
        self.start_address = addr;
        Ok(())
    }

    fn dfuse_command(
        &mut self,
        command: u8,
        param: Param,
        cancel: &DfuCancel,
    ) -> Result<(), DfuError> {
        let mut payload = Vec::with_capacity(5);
        payload.push(command);
        match param {
            Param::Word(w) => payload.extend_from_slice(&w.to_le_bytes()),
        }
        self.dev.download(0, &payload)?;
        // 上游：poll_until(state != dfuDNBUSY)，再检查 bStatus == OK
        let budget = self.dev.options().poll_budget;
        let st = self.dev.poll_until(
            &i18n::tr!(
                "be.fw_log.dfuse.command_label",
                "command" => format!("{command:02x}")
            ),
            |s| s != DfuState::DNBUSY,
            cancel,
            budget,
        )?;
        DfuDevice::<T>::ensure_ok(&st)?;
        Ok(())
    }

    fn set_address(&mut self, address: u32, cancel: &DfuCancel) -> Result<(), DfuError> {
        self.dfuse_command(DFUSE_SET_ADDRESS, Param::Word(address), cancel)
    }

    /// 擦除给定扇区列表（由 `memory.erase_plan` 得出）。
    pub fn erase_sectors(
        &mut self,
        sectors: &[EraseSector],
        cancel: &DfuCancel,
        progress: &mut dyn FnMut(DfuProgress),
    ) -> Result<u64, DfuError> {
        let total: u64 = sectors.iter().map(|s| s.size as u64).sum();
        let mut done = 0u64;
        progress(DfuProgress {
            stage: "erasing",
            done: 0,
            total,
            detail: i18n::tr!(
                "be.fw_log.dfuse.erase_start_detail",
                "sectors" => sectors.len(),
                "bytes" => total
            ),
        });
        for (i, s) in sectors.iter().enumerate() {
            cancel.check()?;
            self.dfuse_command(DFUSE_ERASE_SECTOR, Param::Word(s.address), cancel)?;
            done += s.size as u64;
            progress(DfuProgress {
                stage: "erasing",
                done,
                total,
                detail: i18n::tr!(
                    "be.fw_log.dfuse.erase_sector_detail",
                    "index" => i + 1,
                    "count" => sectors.len(),
                    "addr" => format!("{:08x}", s.address),
                    "bytes" => s.size
                ),
            });
        }
        Ok(done)
    }

    /// 按 DfuSe 方式写入镜像：每块先 SET_ADDRESS(当前地址)，再 DNLOAD(block=2, chunk)，
    /// 然后轮询到 dfuDNLOAD-IDLE 并检查状态。
    fn program(
        &mut self,
        image: &[u8],
        cancel: &DfuCancel,
        progress: &mut dyn FnMut(DfuProgress),
    ) -> Result<(), DfuError> {
        let xfer = self.dev.options().xfer_size.max(1);
        let total = image.len();
        let mut sent = 0usize;
        let mut address = self.start_address;
        progress(DfuProgress {
            stage: "programming",
            done: 0,
            total: total as u64,
            detail: i18n::tr!(
                "be.fw_log.dfuse.program_start_detail",
                "address" => format!("{address:08x}"),
                "total" => total,
                "xfer" => xfer
            ),
        });
        while sent < total {
            cancel.check()?;
            let end = (sent + xfer).min(total);
            let chunk = &image[sent..end];
            self.set_address(address, cancel)?;
            self.dev.download(DFUSE_BLOCK, chunk)?;
            self.dev
                .poll_until_idle(DfuState::DNLOAD_IDLE, "DfuSe DNLOAD", cancel)?;
            sent = end;
            address = address.checked_add(chunk.len() as u32).ok_or_else(|| {
                DfuError::Protocol(i18n::tr!("be.fw_log.dfuse.write_addr_overflow"))
            })?;
            progress(DfuProgress {
                stage: "programming",
                done: sent as u64,
                total: total as u64,
                detail: i18n::tr!(
                    "be.fw_log.dfuse.programmed_detail",
                    "sent" => sent,
                    "total" => total,
                    "address" => format!("{:08x}", self.start_address)
                ),
            });
        }
        Ok(())
    }

    /// 回读校验：SET_ADDRESS(start) → ABORT 回 IDLE（地址保留，与上游 do_upload 同序）→
    /// UPLOAD(block=2,3,...) 读回并逐字节比较。任何不一致立即返回 `VerifyMismatch`。
    pub fn verify(
        &mut self,
        image: &[u8],
        cancel: &DfuCancel,
        progress: &mut dyn FnMut(DfuProgress),
    ) -> Result<(), DfuError> {
        let xfer = self.dev.options().xfer_size.max(1);
        let total = image.len();
        let start = self.start_address;
        // 进入 UPLOAD 前确保 IDLE
        let state = self.dev.get_state()?;
        if state != DfuState::IDLE {
            self.dev.abort_to_idle()?;
        }
        self.set_address(start, cancel)?;
        // 上游 DfuSe do_upload：SET_ADDRESS 之后 abortToIdle 再开始 UPLOAD（ABORT 不清地址）
        self.dev.abort_to_idle()?;
        let mut got = 0usize;
        let mut block: u16 = DFUSE_BLOCK;
        progress(DfuProgress {
            stage: "verifying",
            done: 0,
            total: total as u64,
            detail: i18n::tr!(
                "be.fw_log.dfuse.verify_start_detail",
                "start" => format!("{start:08x}"),
                "total" => total
            ),
        });
        let res = (|| -> Result<(), DfuError> {
            while got < total {
                cancel.check()?;
                let want = xfer.min(total - got);
                let data = self.dev.upload(block, want)?;
                if data.is_empty() {
                    return Err(DfuError::Protocol(i18n::tr!(
                        "be.fw_log.dfuse.verify_premature_end",
                        "offset" => format!("{got:x}")
                    )));
                }
                let n = data.len().min(want);
                for i in 0..n {
                    if data[i] != image[got + i] {
                        return Err(DfuError::VerifyMismatch {
                            offset: got + i,
                            expected: image[got + i],
                            actual: data[i],
                        });
                    }
                }
                got += n;
                progress(DfuProgress {
                    stage: "verifying",
                    done: got as u64,
                    total: total as u64,
                    detail: i18n::tr!(
                        "be.fw_log.dfuse.verify_progress_detail",
                        "got" => got,
                        "total" => total
                    ),
                });
                if n < want {
                    break;
                }
                block = block.checked_add(1).ok_or_else(|| {
                    DfuError::Protocol(i18n::tr!("be.fw_log.dfuse.verify_block_overflow"))
                })?;
            }
            if got != total {
                return Err(DfuError::Protocol(i18n::tr!(
                    "be.fw_log.dfuse.verify_short",
                    "got" => got,
                    "total" => total
                )));
            }
            Ok(())
        })();
        // 设备可能停在 UPLOAD_IDLE：无论成功失败都 ABORT 回 IDLE
        let _ = self.dev.abort_to_idle();
        res
    }

    /// 离开 DFU：SET_ADDRESS(起始地址) → DNLOAD(block=0, 空数据) → 轮询 manifest。
    /// 与上游 `dfuse.js do_download` 的结局一致（manifestation 会触发设备复位）。
    pub fn manifest(&mut self, cancel: &DfuCancel) -> Result<ManifestOutcome, DfuError> {
        self.set_address(self.start_address, cancel)?;
        self.dev.download(0, &[])?;
        self.dev.poll_manifest(cancel)
    }

    /// 完整 DfuSe 刷写：校验范围 → 恢复 IDLE → 擦除 → 写入 → [回读校验] → [manifest]。
    ///
    /// `verify` 失败或取消时不会执行 manifest，并尽力 ABORT 回 IDLE。
    pub fn flash(
        &mut self,
        image: &[u8],
        verify: bool,
        leave: bool,
        cancel: &DfuCancel,
        progress: &mut dyn FnMut(DfuProgress),
    ) -> Result<DfuSeOutcome, DfuError> {
        let res = self.flash_inner(image, verify, leave, cancel, progress);
        if res.is_err() {
            // 出错/取消：尽量让设备回到 IDLE，且绝不进入 manifestation
            let _ = self.dev.abort_to_idle();
        }
        res
    }

    fn flash_inner(
        &mut self,
        image: &[u8],
        verify: bool,
        leave: bool,
        cancel: &DfuCancel,
        progress: &mut dyn FnMut(DfuProgress),
    ) -> Result<DfuSeOutcome, DfuError> {
        cancel.check()?;
        let sectors = self.memory.erase_plan(self.start_address, image.len())?;
        self.dev.ensure_idle()?;
        let erased_bytes = self.erase_sectors(&sectors, cancel, progress)?;
        cancel.check()?;
        self.program(image, cancel, progress)?;
        if verify {
            cancel.check()?;
            self.verify(image, cancel, progress)?;
        }
        let manifest = if leave {
            cancel.check()?;
            progress(DfuProgress {
                stage: "manifesting",
                done: 0,
                total: 0,
                detail: i18n::tr!("be.fw_log.dfu_service.stage_manifesting"),
            });
            Some(self.manifest(cancel)?)
        } else {
            let _ = self.dev.abort_to_idle();
            None
        };
        Ok(DfuSeOutcome {
            erased_sectors: sectors.len(),
            erased_bytes,
            verified: verify,
            manifest,
        })
    }
}
