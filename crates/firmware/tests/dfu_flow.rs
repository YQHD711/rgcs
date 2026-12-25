//! 原生 USB DFU 协议层 + DfuSe 流程的软件/mock 验收（不碰真实 USB 设备）。
//!
//! 用 `MockDfu` 模拟一颗 STM32 DfuSe bootloader：1 MiB flash（4×16K + 1×64K + 7×128K，
//! 起始 0x08000000）、DFU 1.1 状态机（dfuIDLE/DNBUSY/DNLOAD-IDLE/MANIFEST/UPLOAD-IDLE/ERROR）、
//! DfuSe 命令（SET_ADDRESS / ERASE_SECTOR）、UPLOAD 回读、错误/忙/断开注入与取消触发。
//! 睡眠用记录式 sleeper 替代，**测试不真的等待**。
//!
//! 覆盖：描述符解析、Intel HEX、控制传输 wValue/wIndex、擦除/写入/回读校验/manifest、
//! 自定义起始地址、取消（写中/擦中/未开始）、设备错误状态、校验失败、轮询超时、
//! manifest 超时宽容、manifest 断开视为复位、verify/leave 关闭。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use firmware::dfu::{
    DFU_ABORT, DFU_CLRSTATUS, DFU_DETACH, DFU_DNLOAD, DFU_GETSTATE, DFU_GETSTATUS, DFU_UPLOAD,
    DfuCancel, DfuDevice, DfuError, DfuOptions, DfuProgress, DfuState, DfuStatus,
    DfuStatusResponse, DfuTransport, ManifestOutcome, TransportError,
};
use firmware::dfu_image::{ImageFormat, load_image, parse_intel_hex};
use firmware::dfuse::{
    DFUSE_ERASE_SECTOR, DFUSE_SET_ADDRESS, DfuSe, MemoryInfo, parse_memory_descriptor,
};

const MEM_DESC: &str = "@Internal Flash  /0x08000000/04*016Kg,01*064Kg,07*128Kg";
const BASE: u32 = 0x0800_0000;
const FLASH_LEN: usize = 1024 * 1024;
const POLL_MS: u32 = 5;

fn test_image(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| ((i * 37 + 11 + (i >> 8) * 13) % 251) as u8)
        .collect()
}

/// 虚拟 STM32 DfuSe 设备。
struct MockDfu {
    memory: MemoryInfo,
    mem: Vec<u8>,
    xfer: usize,
    state: DfuState,
    status: DfuStatus,
    busy_polls: u32,
    busy_next: DfuState,
    addr: u32,
    // ---- 注入 ----
    cancel_after_write: Option<(usize, DfuCancel)>,
    cancel_after_erase: Option<(usize, DfuCancel)>,
    fail_write_at: Option<usize>,
    corrupt_byte: Option<usize>,
    busy_forever: bool,
    stuck_in_manifest: bool,
    disconnect_on_manifest_poll: bool,
    // ---- 观测 ----
    manifest_done: bool,
    detached: Option<u16>,
    erase_log: Vec<u32>,
    write_log: Vec<(u32, usize)>,
    requests: Vec<(u8, u16, u16, usize)>,
    upload_count: usize,
    clear_status_count: usize,
    abort_count: usize,
}

impl MockDfu {
    fn new() -> Self {
        Self {
            memory: parse_memory_descriptor(MEM_DESC).unwrap(),
            // 初始 flash 不是 0xFF：擦除后才应该变成 0xFF
            mem: vec![0xA5; FLASH_LEN],
            xfer: 1024,
            state: DfuState::IDLE,
            status: DfuStatus::OK,
            busy_polls: 0,
            busy_next: DfuState::IDLE,
            addr: 0,
            cancel_after_write: None,
            cancel_after_erase: None,
            fail_write_at: None,
            corrupt_byte: None,
            busy_forever: false,
            stuck_in_manifest: false,
            disconnect_on_manifest_poll: false,
            manifest_done: false,
            detached: None,
            erase_log: Vec::new(),
            write_log: Vec::new(),
            requests: Vec::new(),
            upload_count: 0,
            clear_status_count: 0,
            abort_count: 0,
        }
    }

    fn status_bytes(&self, state: DfuState, status: DfuStatus, poll_ms: u32) -> Vec<u8> {
        let p = poll_ms.to_le_bytes();
        vec![status.0, p[0], p[1], p[2], state.0, 0]
    }

    fn begin_busy(&mut self, next: DfuState) {
        self.state = DfuState::DNBUSY;
        self.busy_next = next;
        self.busy_polls = 1;
    }

    fn handle_get_status(&mut self) -> Result<Vec<u8>, TransportError> {
        if self.busy_forever {
            return Ok(self.status_bytes(DfuState::DNBUSY, DfuStatus::OK, POLL_MS));
        }
        if self.disconnect_on_manifest_poll && self.state == DfuState::MANIFEST_SYNC {
            return Err(TransportError::Disconnected(
                "device reset, USB disconnected".into(),
            ));
        }
        let busyish = self.state == DfuState::DNBUSY || self.state == DfuState::MANIFEST_SYNC;
        if busyish && self.busy_polls > 0 {
            self.busy_polls -= 1;
            return Ok(self.status_bytes(self.state, self.status, POLL_MS));
        }
        if busyish {
            self.state = self.busy_next;
            if self.state == DfuState::MANIFEST {
                self.manifest_done = true;
            }
        }
        Ok(self.status_bytes(self.state, self.status, 0))
    }

    fn handle_dnload(&mut self, value: u16, data: &[u8]) -> Result<(), TransportError> {
        if self.state == DfuState::ERROR {
            return Err(TransportError::Stalled("device is in dfuERROR".into()));
        }
        if self.state == DfuState::MANIFEST || self.state == DfuState::MANIFEST_WAIT_RESET {
            return Err(TransportError::Stalled("device entered manifest".into()));
        }
        if value == 0 && data.is_empty() {
            // 结束下载：进入 dfuMANIFEST-SYNC（下一次 GETSTATUS 报 MANIFEST）
            self.state = DfuState::MANIFEST_SYNC;
            self.busy_next = DfuState::MANIFEST;
            self.busy_polls = if self.stuck_in_manifest { u32::MAX } else { 1 };
            if self.disconnect_on_manifest_poll {
                self.busy_polls = 0;
            }
            return Ok(());
        }
        if value == 0 {
            if data.len() != 5 {
                self.status = DfuStatus::ERR_UNKNOWN;
                self.state = DfuState::ERROR;
                return Ok(());
            }
            let arg = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
            match data[0] {
                DFUSE_SET_ADDRESS => {
                    self.addr = arg;
                    self.begin_busy(DfuState::IDLE);
                }
                DFUSE_ERASE_SECTOR => {
                    let Some(seg) = self.memory.get_segment(arg) else {
                        self.status = DfuStatus::ERR_ADDRESS;
                        self.state = DfuState::ERROR;
                        return Ok(());
                    };
                    if arg != seg.start + ((arg - seg.start) / seg.sector_size) * seg.sector_size {
                        self.status = DfuStatus::ERR_ADDRESS;
                        self.state = DfuState::ERROR;
                        return Ok(());
                    }
                    self.erase_log.push(arg);
                    let off = (arg - BASE) as usize;
                    let end = (off + seg.sector_size as usize).min(self.mem.len());
                    self.mem[off..end].fill(0xFF);
                    self.begin_busy(DfuState::IDLE);
                    if let Some((n, c)) = &self.cancel_after_erase
                        && self.erase_log.len() >= *n
                    {
                        c.cancel();
                    }
                }
                _ => {
                    self.status = DfuStatus::ERR_UNKNOWN;
                    self.state = DfuState::ERROR;
                }
            }
            return Ok(());
        }
        if value == 2 {
            // DfuSe 数据块
            if self.addr < BASE {
                self.status = DfuStatus::ERR_ADDRESS;
                self.state = DfuState::ERROR;
                return Ok(());
            }
            let off = (self.addr - BASE) as usize;
            if off + data.len() > self.mem.len() {
                self.status = DfuStatus::ERR_ADDRESS;
                self.state = DfuState::ERROR;
                return Ok(());
            }
            if self.fail_write_at == Some(off) {
                self.status = DfuStatus::ERR_WRITE;
                self.state = DfuState::ERROR;
                return Ok(());
            }
            self.write_log.push((self.addr, data.len()));
            self.mem[off..off + data.len()].copy_from_slice(data);
            self.addr = self.addr.wrapping_add(data.len() as u32);
            self.begin_busy(DfuState::DNLOAD_IDLE);
            if let Some((n, c)) = &self.cancel_after_write
                && self.write_log.len() >= *n
            {
                c.cancel();
            }
            return Ok(());
        }
        self.status = DfuStatus::ERR_UNKNOWN;
        self.state = DfuState::ERROR;
        Ok(())
    }

    fn handle_upload(&mut self, value: u16, length: u16) -> Result<Vec<u8>, TransportError> {
        if self.state == DfuState::ERROR {
            return Err(TransportError::Stalled("device is in dfuERROR".into()));
        }
        if value < 2 {
            return Err(TransportError::Stalled(
                "DfuSe upload block number must be >= 2".into(),
            ));
        }
        if self.addr < BASE {
            self.status = DfuStatus::ERR_ADDRESS;
            self.state = DfuState::ERROR;
            return Ok(Vec::new());
        }
        let off = (self.addr - BASE) as usize + (value as usize - 2) * self.xfer;
        if off >= self.mem.len() {
            self.status = DfuStatus::ERR_ADDRESS;
            self.state = DfuState::ERROR;
            return Ok(Vec::new());
        }
        let n = (length as usize).min(self.xfer).min(self.mem.len() - off);
        let mut data = self.mem[off..off + n].to_vec();
        if let Some(c) = self.corrupt_byte
            && c >= off
            && c < off + n
        {
            data[c - off] ^= 0xFF;
        }
        self.upload_count += 1;
        self.state = DfuState::UPLOAD_IDLE;
        Ok(data)
    }

    fn handle_control(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data_len: usize,
        data: Option<&[u8]>,
    ) -> Result<Vec<u8>, TransportError> {
        self.requests.push((request, value, index, data_len));
        match request {
            DFU_GETSTATUS => self.handle_get_status(),
            DFU_GETSTATE => Ok(vec![self.state.0]),
            DFU_CLRSTATUS => {
                self.clear_status_count += 1;
                self.state = DfuState::IDLE;
                self.status = DfuStatus::OK;
                self.busy_polls = 0;
                Ok(Vec::new())
            }
            DFU_ABORT => {
                self.abort_count += 1;
                // 与 DFU 1.1 一致：dfuERROR 下 ABORT 不能直接恢复，必须先 CLRSTATUS
                if self.state != DfuState::ERROR {
                    self.state = DfuState::IDLE;
                }
                Ok(Vec::new())
            }
            DFU_DETACH => {
                self.detached = Some(value);
                Ok(Vec::new())
            }
            DFU_DNLOAD => {
                self.handle_dnload(value, data.unwrap_or(&[]))?;
                Ok(Vec::new())
            }
            DFU_UPLOAD => self.handle_upload(value, data_len as u16),
            other => Err(TransportError::Stalled(format!(
                "mock does not support request 0x{other:02x}"
            ))),
        }
    }
}

impl DfuTransport for MockDfu {
    fn control_out(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<(), TransportError> {
        self.handle_control(request, value, index, data.len(), Some(data))
            .map(|_| ())
    }
    fn control_in(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        length: u16,
    ) -> Result<Vec<u8>, TransportError> {
        self.handle_control(request, value, index, length as usize, None)
    }
}

type SleepLog = Rc<RefCell<Vec<Duration>>>;

fn build(mock: MockDfu, opts: DfuOptions) -> (DfuSe<MockDfu>, SleepLog) {
    let log: SleepLog = Rc::new(RefCell::new(Vec::new()));
    let l2 = log.clone();
    let dev = DfuDevice::new(mock, 0)
        .with_options(opts)
        .with_sleeper(move |d| l2.borrow_mut().push(d));
    let memory = parse_memory_descriptor(MEM_DESC).unwrap();
    (DfuSe::new(dev, memory).unwrap(), log)
}

fn default_opts() -> DfuOptions {
    DfuOptions::default()
        .with_xfer_size(1024)
        .with_poll_budget(Duration::from_millis(1000))
        .with_manifest_budget(Duration::from_millis(500))
}

fn run_flash(
    se: &mut DfuSe<MockDfu>,
    image: &[u8],
    verify: bool,
    leave: bool,
    cancel: &DfuCancel,
) -> (
    Result<firmware::dfuse::DfuSeOutcome, DfuError>,
    Vec<DfuProgress>,
) {
    let mut events = Vec::new();
    let mut progress = |p: DfuProgress| events.push(p);
    let r = se.flash(image, verify, leave, cancel, &mut progress);
    (r, events)
}

// ======================= 内存描述符 / 擦除规划 =======================

#[test]
fn dfu_memory_descriptor_parse_matches_webdfu() {
    let m = parse_memory_descriptor(MEM_DESC).unwrap();
    assert_eq!(m.name, "Internal Flash");
    assert_eq!(m.segments.len(), 3);
    let s0 = &m.segments[0];
    assert_eq!(
        (s0.start, s0.end, s0.sector_size, s0.sector_count),
        (0x0800_0000, 0x0801_0000, 16 * 1024, 4)
    );
    assert!(s0.readable && s0.erasable && s0.writable);
    let s1 = &m.segments[1];
    assert_eq!(
        (s1.start, s1.end, s1.sector_size, s1.sector_count),
        (0x0801_0000, 0x0802_0000, 64 * 1024, 1)
    );
    let s2 = &m.segments[2];
    assert_eq!(
        (s2.start, s2.end, s2.sector_size, s2.sector_count),
        (0x0802_0000, 0x0810_0000, 128 * 1024, 7)
    );
    assert_eq!(m.total_size(), 1024 * 1024);
    // 单位/属性：a=只读，g=可读写擦（STM32F4 的 02*001Ka,06*001Kg 写法）
    let m2 = parse_memory_descriptor("@Internal Flash /0x08000000/02*001Ka,06*001Kg").unwrap();
    assert_eq!(m2.segments.len(), 2);
    assert!(m2.segments[0].readable && !m2.segments[0].erasable && !m2.segments[0].writable);
    assert_eq!(m2.segments[0].sector_size, 1024);
    assert_eq!(m2.segments[1].start, 0x0800_0800);
    assert_eq!(m2.segments[1].sector_size, 1024);
    assert_eq!(m2.segments[1].sector_count, 6);
    assert!(m2.segments[1].writable && m2.segments[1].erasable);
    // 单位 B / 空格 / M
    let m3 = parse_memory_descriptor("@Alt /0x20000000/02*128B g,01*2M g,01*512 g").unwrap();
    assert_eq!(m3.segments.len(), 3);
    assert_eq!(m3.segments[0].sector_size, 128);
    assert_eq!(m3.segments[1].sector_size, 2 * 1024 * 1024);
    assert_eq!(m3.segments[2].sector_size, 512);
    // 非法输入必须报错而不是猜
    for bad in [
        "",
        "Internal Flash /0x08000000/04*016Kg",
        "@NoAddress/04*016Kg",
        "@Name/0xZZZZ/04*016Kg",
        "@Name/0x08000000/04*016Kx",
        "@Name/0x08000000/",
    ] {
        assert!(
            parse_memory_descriptor(bad).is_err(),
            "should be rejected: {bad:?}"
        );
    }
}

#[test]
fn dfu_memory_lookup_and_sector_math() {
    let m = parse_memory_descriptor(MEM_DESC).unwrap();
    assert_eq!(m.get_segment(0x0800_0000).unwrap().sector_size, 16 * 1024);
    assert_eq!(m.get_segment(0x0802_0000).unwrap().sector_size, 128 * 1024);
    assert!(m.get_segment(0x0810_0000).is_none());
    assert_eq!(m.get_segment(0x0801_0000).unwrap().sector_size, 64 * 1024);
    assert_eq!(m.get_sector_start(0x0800_3FFF).unwrap(), 0x0800_0000);
    assert_eq!(m.get_sector_start(0x0800_4000).unwrap(), 0x0800_4000);
    assert_eq!(m.get_sector_end(0x0800_4000).unwrap(), 0x0800_8000);
    assert_eq!(m.get_sector_start(0x0802_FFFF).unwrap(), 0x0802_0000);
    assert_eq!(m.get_sector_end(0x0802_0000).unwrap(), 0x0804_0000);
    assert_eq!(m.first_writable_segment().unwrap().start, 0x0800_0000);
    assert_eq!(m.max_read_size(0x0800_0000), 1024 * 1024);
}

#[test]
fn dfu_erase_plan_covers_sectors_and_rejects_out_of_range() {
    let m = parse_memory_descriptor(MEM_DESC).unwrap();
    // 1 字节 → 1 个 16K 扇区
    let p = m.erase_plan(0x0800_0000, 1).unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!((p[0].address, p[0].size), (0x0800_0000, 16 * 1024));
    // 20000 字节跨两个 16K 扇区
    let p = m.erase_plan(0x0800_0000, 20_000).unwrap();
    assert_eq!(
        p.iter().map(|s| s.address).collect::<Vec<_>>(),
        vec![0x0800_0000, 0x0800_4000]
    );
    // 从扇区中间开始：从该扇区起始地址擦起
    let p = m.erase_plan(0x0800_0100, 16).unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].address, 0x0800_0000);
    // 70000 字节：4×16K + 1×64K（最后一字节落在 0x0801_0000 起的 64K 扇区）
    let p = m.erase_plan(0x0800_0000, 70_000).unwrap();
    assert_eq!(
        p.iter().map(|s| s.address).collect::<Vec<_>>(),
        vec![
            0x0800_0000,
            0x0800_4000,
            0x0800_8000,
            0x0800_C000,
            0x0801_0000
        ]
    );
    assert_eq!(p.iter().map(|s| s.size as u64).sum::<u64>(), 128 * 1024);
    // 越界：超过整片 flash
    let e = m.erase_plan(0x0800_0000, FLASH_LEN + 1).unwrap_err();
    assert!(matches!(e, DfuError::AddressRange(_)), "got {e:?}");
    // 起点不在映射内
    assert!(matches!(
        m.erase_plan(0x2000_0000, 16).unwrap_err(),
        DfuError::AddressRange(_)
    ));
    // 末尾刚好越过 flash
    assert!(matches!(
        m.erase_plan(0x0810_0000 - 16, 17).unwrap_err(),
        DfuError::AddressRange(_)
    ));
    // 空镜像
    assert!(matches!(
        m.erase_plan(0x0800_0000, 0).unwrap_err(),
        DfuError::Image(_)
    ));
}

#[test]
fn dfu_write_range_requires_writable_segments() {
    // 第二段只有 readable（a），不可写；第三段可写但中间隔着只读段
    let m = parse_memory_descriptor("@RO /0x08000000/01*001Ka,01*001Kg").unwrap();
    assert!(m.validate_write_range(0x0800_0400, 1024).is_ok());
    assert!(m.validate_write_range(0x0800_0000, 16).is_err());
    assert!(m.validate_write_range(0x0800_0300, 512).is_err()); // 跨只读/可写
}

// ======================= Intel HEX / 镜像加载 =======================

fn hex_record(addr: u16, rtype: u8, data: &[u8]) -> String {
    let mut bytes = vec![data.len() as u8, (addr >> 8) as u8, addr as u8, rtype];
    bytes.extend_from_slice(data);
    let sum = bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b));
    bytes.push(0u8.wrapping_sub(sum));
    let mut s = String::from(":");
    for b in bytes {
        s.push_str(&format!("{b:02X}"));
    }
    s
}

fn sample_hex(base: u16) -> String {
    let data: Vec<u8> = (0..64u8).collect();
    let mut lines = vec![hex_record(0, 0x04, &base.to_be_bytes())];
    lines.push(hex_record(0x0000, 0x00, &data[..32]));
    lines.push(hex_record(0x0020, 0x00, &data[32..]));
    lines.push(hex_record(0, 0x01, &[]));
    lines.join("\r\n")
}

#[test]
fn dfu_intel_hex_parses_data_and_extended_linear_address() {
    let h = parse_intel_hex(&sample_hex(0x0800)).unwrap();
    assert_eq!(h.start_address, 0x0800_0000);
    assert_eq!(h.data_bytes, 64);
    assert_eq!(h.bytes, (0..64u8).collect::<Vec<_>>());

    // 扩展线性地址（高 16 位）+ 数据在低地址偏移
    let text = [
        hex_record(0, 0x04, &[0x08, 0x01]),
        hex_record(0x0100, 0x00, &[0xDE, 0xAD, 0xBE, 0xEF]),
        hex_record(0, 0x01, &[]),
    ]
    .join("\n");
    let h = parse_intel_hex(&text).unwrap();
    assert_eq!(h.start_address, 0x0801_0100);
    assert_eq!(h.bytes, vec![0xDE, 0xAD, 0xBE, 0xEF]);

    // 空洞按擦除态 0xFF 填充
    let text = [
        hex_record(0, 0x04, &[0x08, 0x00]),
        hex_record(0x0000, 0x00, &[0x11, 0x22]),
        hex_record(0x0004, 0x00, &[0x33]),
        hex_record(0, 0x01, &[]),
    ]
    .join("\n");
    let h = parse_intel_hex(&text).unwrap();
    assert_eq!(h.start_address, 0x0800_0000);
    assert_eq!(h.bytes, vec![0x11, 0x22, 0xFF, 0xFF, 0x33]);
    assert_eq!(h.data_bytes, 3);
}

#[test]
fn dfu_intel_hex_rejects_bad_checksum_and_malformed_lines() {
    // 破坏校验和
    let mut lines: Vec<String> = sample_hex(0x0800).lines().map(|s| s.to_string()).collect();
    let last = lines[1].pop().unwrap();
    let flipped = if last == '0' { '1' } else { '0' };
    lines[1].push(flipped);
    let err = i18n::with_locale(i18n::Locale::En, || {
        parse_intel_hex(&lines.join("\n")).unwrap_err()
    });
    assert!(err.to_string().contains("Checksum"), "got {err}");
    // 非 ':' 开头 / 奇数长度 / 字节数不符
    assert!(parse_intel_hex("garbage").is_err());
    assert!(parse_intel_hex(":00000001F").is_err());
    assert!(parse_intel_hex(":02000000AABBCC").is_err());
    // 只有 EOF 没有数据
    assert!(parse_intel_hex(":00000001FF").is_err());
}

#[test]
fn dfu_load_image_bin_and_hex_from_disk() {
    let dir = std::env::temp_dir().join(format!("rgcs_dfu_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("bl.bin");
    std::fs::write(&bin, [1u8, 2, 3, 4]).unwrap();
    let img = load_image(&bin).unwrap();
    assert_eq!(img.format, ImageFormat::Bin);
    assert_eq!(img.start_address, None);
    assert_eq!(img.bytes, vec![1, 2, 3, 4]);
    let hex_path = dir.join("bl.hex");
    std::fs::write(&hex_path, sample_hex(0x0800)).unwrap();
    let img = load_image(&hex_path).unwrap();
    assert_eq!(img.format, ImageFormat::Hex);
    assert_eq!(img.start_address, Some(0x0800_0000));
    assert_eq!(img.bytes.len(), 64);
    // .apj / 不存在 / 空文件都要给明确错误
    let apj = dir.join("x.apj");
    std::fs::write(&apj, b"whatever").unwrap();
    let err = load_image(&apj).unwrap_err().to_string();
    assert!(err.contains(".bin / .hex"), "got {err}");
    assert!(load_image(&dir.join("nope.bin")).is_err());
    let empty = dir.join("empty.bin");
    std::fs::write(&empty, b"").unwrap();
    assert!(load_image(&empty).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

// ======================= DFU 1.1 状态 / 控制传输细节 =======================

#[test]
fn dfu_status_response_parse_and_errors() {
    let st = DfuStatusResponse::parse(&[0x00, 0x0A, 0x00, 0x00, 0x05, 0x00]).unwrap();
    assert_eq!(st.status, DfuStatus::OK);
    assert_eq!(st.poll_timeout_ms, 10);
    assert_eq!(st.state, DfuState::DNLOAD_IDLE);
    assert_eq!(st.string_index, 0);
    // bwPollTimeout 是 3 字节小端（第 4 字节不是超时的一部分）
    let st = DfuStatusResponse::parse(&[0x03, 0x40, 0x42, 0x0F, 0x04, 0x07]).unwrap();
    assert_eq!(st.poll_timeout_ms, 0x0F_4240);
    assert_eq!(st.status, DfuStatus::ERR_WRITE);
    assert_eq!(st.state, DfuState::DNBUSY);
    assert_eq!(st.string_index, 7);
    // 长度不足必须报协议错误
    let e = DfuStatusResponse::parse(&[0x00, 0x00, 0x00, 0x00, 0x02]).unwrap_err();
    assert!(matches!(e, DfuError::Protocol(_)));
    // 状态/错误码名称
    assert_eq!(DfuStatus::ERR_ERASE.name(), "errERASE");
    assert_eq!(DfuState::MANIFEST.name(), "dfuMANIFEST");
    assert!(DfuState::ERROR.to_string().contains("dfuERROR"));
}

#[test]
fn dfu_requests_use_correct_wvalue_windex_and_abort_clears_error() {
    // 直接驱动 DfuDevice：DETACH wValue=超时；GETSTATUS/CLRSTATUS/ABORT wValue=0；
    // 所有 wIndex = 接口号；abort_to_idle 在 dfuERROR 下先 CLRSTATUS。
    let mock = MockDfu::new();
    let mut dev = DfuDevice::new(mock, 3); // 用接口号 3 验证 wIndex 原样传递
    let st = dev.get_status().unwrap();
    assert_eq!((st.status, st.state), (DfuStatus::OK, DfuState::IDLE));
    dev.detach(1000).unwrap();
    {
        let t = dev.transport();
        assert_eq!(t.detached, Some(1000));
        assert_eq!(
            t.requests[0],
            (DFU_GETSTATUS, 0, 3, 6),
            "GETSTATUS: wValue=0 wIndex=interface wLength=6"
        );
        assert_eq!(
            t.requests[1],
            (DFU_DETACH, 1000, 3, 0),
            "DETACH: wValue=timeout-ms wIndex=interface no data"
        );
    }
    // 让 mock 进入 dfuERROR
    let t = dev.transport_mut();
    t.state = DfuState::ERROR;
    t.status = DfuStatus::ERR_WRITE;
    // ABORT 在 ERROR 下不恢复（mock 与规范一致）→ abort_to_idle 必须 CLRSTATUS
    dev.abort_to_idle().unwrap();
    let t = dev.transport();
    assert_eq!(t.state, DfuState::IDLE);
    assert_eq!(t.status, DfuStatus::OK);
    assert_eq!(t.clear_status_count, 1);
    assert_eq!(t.abort_count, 1);
    // 请求序列：ABORT(0) → GETSTATE(1) → CLRSTATUS(0) → GETSTATE(1)
    let tail = &t.requests[t.requests.len() - 4..];
    assert_eq!(tail[0], (DFU_ABORT, 0, 3, 0));
    assert_eq!(tail[1], (DFU_GETSTATE, 0, 3, 1));
    assert_eq!(tail[2], (DFU_CLRSTATUS, 0, 3, 0));
    assert_eq!(tail[3], (DFU_GETSTATE, 0, 3, 1));
}

// ======================= 完整流程 =======================

#[test]
fn dfu_full_flow_erases_programs_verifies_and_leaves() {
    let mock = MockDfu::new();
    let (mut se, sleeps) = build(mock, default_opts());
    let image = test_image(40_000); // 3 个 16K 扇区：0x08000000 / 0x08004000 / 0x08008000
    let cancel = DfuCancel::new();
    let (r, events) = run_flash(&mut se, &image, true, true, &cancel);
    let out = r.expect("a complete DfuSe flash should succeed");

    // ---- 擦除：按扇区，先擦后写；擦过的区域是 0xFF ----
    assert_eq!(out.erased_sectors, 3);
    assert_eq!(out.erased_bytes, 3 * 16 * 1024);
    assert!(out.verified);
    assert_eq!(out.manifest, Some(ManifestOutcome::Manifested));

    let mock = se.device().transport();
    assert_eq!(mock.erase_log, vec![0x0800_0000, 0x0800_4000, 0x0800_8000]);
    assert!(mock.manifest_done, "must complete manifest (leave DFU)");
    assert_eq!(
        mock.mem[..image.len()],
        image[..],
        "flash contents must match the image byte for byte"
    );
    // 擦除区内、镜像之后的字节应保持擦除态（不是旧数据 0xA5）
    assert!(
        mock.mem[image.len()..3 * 16 * 1024]
            .iter()
            .all(|&b| b == 0xFF)
    );
    // 擦除区之外没有被擦
    assert_eq!(mock.mem[3 * 16 * 1024], 0xA5);

    // ---- 写入：块号固定 2，每块前 SET_ADDRESS；块大小 1024、末块 64 字节 ----
    assert_eq!(mock.write_log.len(), 40);
    let mut expect_addr = 0x0800_0000u32;
    for (i, (addr, len)) in mock.write_log.iter().enumerate() {
        assert_eq!(*addr, expect_addr, "address of block {i}");
        assert_eq!(*len, if i == 39 { 40000 - 39 * 1024 } else { 1024 });
        expect_addr += *len as u32;
    }
    // SET_ADDRESS 命令（block 0，[0x21, addr LE]）确实随每块发送
    let set_addr_cmds = mock
        .requests
        .iter()
        .filter(|(req, value, _, len)| *req == DFU_DNLOAD && *value == 0 && *len == 5)
        .count();
    assert!(
        set_addr_cmds > 40,
        "SET_ADDRESS is needed before each block write, before verify, and before manifest"
    );
    // 数据块用 wValue=2（DfuSe 固定块号），而不是标准 DFU 的递增块号
    let data_blocks: Vec<_> = mock
        .requests
        .iter()
        .filter(|(req, value, _, len)| *req == DFU_DNLOAD && *value == 2 && *len > 0)
        .collect();
    assert_eq!(data_blocks.len(), 40);
    // 结束块：block=0 且空数据（manifest）
    assert!(
        mock.requests
            .iter()
            .any(|(req, value, _, len)| *req == DFU_DNLOAD && *value == 0 && *len == 0)
    );

    // ---- 回读校验：UPLOAD 块号 2 起、每块 1024，共 40 次 ----
    assert_eq!(mock.upload_count, 40);
    let uploads: Vec<_> = mock
        .requests
        .iter()
        .filter(|(req, _, _, _)| *req == DFU_UPLOAD)
        .collect();
    assert_eq!(uploads[0].1, 2, "DfuSe readback starts at block=2");
    assert_eq!(uploads[1].1, 3);
    assert_eq!(uploads[0].3, 1024);
    assert_eq!(uploads[39].3, 40000 - 39 * 1024);

    // ---- 进度：依次 erasing → programming → verifying → manifesting，且各自单调到 total ----
    let stages: Vec<&str> = events.iter().map(|e| e.stage).collect();
    let first = |s: &str| {
        stages
            .iter()
            .position(|x| *x == s)
            .unwrap_or_else(|| panic!("missing stage {s}"))
    };
    assert!(first("erasing") < first("programming"));
    assert!(first("programming") < first("verifying"));
    assert!(first("verifying") < first("manifesting"));
    let prog: Vec<_> = events.iter().filter(|e| e.stage == "programming").collect();
    assert_eq!(prog.first().unwrap().done, 0);
    assert_eq!(prog.last().unwrap().done, 40000);
    assert!(prog.windows(2).all(|w| w[0].done <= w[1].done));
    let ver: Vec<_> = events.iter().filter(|e| e.stage == "verifying").collect();
    assert_eq!(ver.last().unwrap().done, 40000);
    // 擦除进度按扇区累计
    let era: Vec<_> = events.iter().filter(|e| e.stage == "erasing").collect();
    assert_eq!(era.last().unwrap().done, 3 * 16 * 1024);

    // ---- 睡眠用的是 mock sleeper（记录且不真等）----
    let sl = sleeps.borrow();
    assert!(
        !sl.is_empty(),
        "when the bus is busy, must sleep for bwPollTimeout"
    );
    assert!(
        sl.iter()
            .all(|d| *d == Duration::from_millis(POLL_MS as u64))
    );
}

#[test]
fn dfu_can_flash_at_custom_start_address() {
    let mock = MockDfu::new();
    let (mut se, _sleeps) = build(mock, default_opts());
    // 0x08010000 是 64K 扇区的起点
    se.set_start_address(0x0801_0000).unwrap();
    let image = test_image(100);
    let cancel = DfuCancel::new();
    let (r, _events) = run_flash(&mut se, &image, true, true, &cancel);
    let out = r.unwrap();
    assert_eq!(out.erased_sectors, 1);
    assert_eq!(out.erased_bytes, 64 * 1024);
    let mock = se.device().transport();
    assert_eq!(mock.erase_log, vec![0x0801_0000]);
    let off = (0x0801_0000 - BASE) as usize;
    assert_eq!(mock.mem[off..off + 100], image[..]);
    assert_eq!(
        mock.mem[0..16],
        [0xA5; 16],
        "the low-address region must not be touched"
    );
    // 地址不在可写段 → 拒绝
    assert!(se.set_start_address(0x2000_0000).is_err());
}

#[test]
fn dfu_verify_can_be_disabled_and_leave_false_stays_idle() {
    let mock = MockDfu::new();
    let (mut se, _sleeps) = build(mock, default_opts());
    let image = test_image(3000);
    let cancel = DfuCancel::new();
    let (r, events) = run_flash(&mut se, &image, false, false, &cancel);
    let out = r.unwrap();
    assert!(!out.verified);
    assert_eq!(out.manifest, None);
    assert!(
        events
            .iter()
            .all(|e| e.stage != "verifying" && e.stage != "manifesting")
    );
    let mock = se.device().transport();
    assert_eq!(mock.upload_count, 0, "verify=false must not send UPLOAD");
    assert!(
        !mock.manifest_done,
        "leave=false must not send an empty block to enter manifest"
    );
    assert_eq!(
        mock.state,
        DfuState::IDLE,
        "ABORT at the end returns to IDLE"
    );
    assert_eq!(mock.mem[..3000], image[..]);
}

// ======================= 错误 / 超时 / 取消 =======================

#[test]
fn dfu_flash_device_error_is_reported_and_no_manifest() {
    let mut mock = MockDfu::new();
    mock.fail_write_at = Some(2 * 1024); // 第 3 块写入时设备报 errWRITE
    let (mut se, _sleeps) = build(mock, default_opts());
    let image = test_image(10_000);
    let cancel = DfuCancel::new();
    let (r, _events) = run_flash(&mut se, &image, true, true, &cancel);
    let err = r.expect_err("a device error must fail");
    match &err {
        DfuError::DeviceStatus { state, status } => {
            assert_eq!(*state, DfuState::ERROR);
            assert_eq!(*status, DfuStatus::ERR_WRITE);
        }
        other => panic!("expected DeviceStatus, got {other:?}"),
    }
    assert!(
        err.to_string().contains("errWRITE"),
        "the error message must be understandable: {err}"
    );
    let mock = se.device().transport();
    assert_eq!(
        mock.write_log.len(),
        2,
        "must not write further blocks after an error"
    );
    assert!(!mock.manifest_done, "must never manifest after a failure");
    assert_eq!(
        mock.state,
        DfuState::IDLE,
        "after a failure, should try ABORT/CLRSTATUS to return to IDLE"
    );
    assert!(
        mock.clear_status_count >= 1,
        "dfuERROR must be cleared with CLRSTATUS to recover"
    );
    // 失败点之后的内容没有被覆盖成镜像
    assert_ne!(mock.mem[2 * 1024..3 * 1024], image[2 * 1024..3 * 1024]);
}

#[test]
fn dfu_verify_mismatch_blocks_manifest_and_reports_offset() {
    let mut mock = MockDfu::new();
    mock.corrupt_byte = Some(1500);
    let (mut se, _sleeps) = build(mock, default_opts());
    let image = test_image(5000);
    let cancel = DfuCancel::new();
    let (r, _events) = run_flash(&mut se, &image, true, true, &cancel);
    let err = r.expect_err("a readback mismatch must fail");
    match err {
        DfuError::VerifyMismatch {
            offset,
            expected,
            actual,
        } => {
            assert_eq!(offset, 1500);
            assert_eq!(expected, image[1500]);
            assert_eq!(actual, image[1500] ^ 0xFF);
        }
        other => panic!("expected VerifyMismatch, got {other:?}"),
    }
    let mock = se.device().transport();
    assert!(mock.upload_count >= 2);
    assert!(
        !mock.manifest_done,
        "must not manifest after a verify failure (otherwise the device treats a bad image as complete)"
    );
    assert_eq!(
        mock.state,
        DfuState::IDLE,
        "after a verify failure, ABORT should return to IDLE"
    );
}

#[test]
fn dfu_cancel_mid_program_stops_and_never_manifests() {
    let cancel = DfuCancel::new();
    let mut mock = MockDfu::new();
    mock.cancel_after_write = Some((5, cancel.clone())); // 写满 5 块后取消
    let (mut se, _sleeps) = build(mock, default_opts());
    let image = test_image(20_000);
    let (r, _events) = run_flash(&mut se, &image, true, true, &cancel);
    assert!(matches!(r, Err(DfuError::Cancelled)), "got {:?}", r.err());
    let mock = se.device().transport();
    assert_eq!(
        mock.write_log.len(),
        5,
        "after cancellation, must not write the next block"
    );
    assert!(
        !mock.manifest_done,
        "after cancellation, must never manifest"
    );
    assert_eq!(
        mock.state,
        DfuState::IDLE,
        "after cancellation, ABORT should return to IDLE"
    );
    assert_eq!(
        mock.upload_count, 0,
        "after cancellation, must not enter verify"
    );
}

#[test]
fn dfu_cancel_during_erase_stops_immediately() {
    let cancel = DfuCancel::new();
    let mut mock = MockDfu::new();
    mock.cancel_after_erase = Some((1, cancel.clone()));
    let (mut se, _sleeps) = build(mock, default_opts());
    let image = test_image(40_000); // 需要 3 个扇区
    let (r, _events) = run_flash(&mut se, &image, true, true, &cancel);
    assert!(matches!(r, Err(DfuError::Cancelled)), "got {:?}", r.err());
    let mock = se.device().transport();
    assert_eq!(
        mock.erase_log.len(),
        1,
        "stop after the first sector is erased"
    );
    assert!(
        mock.write_log.is_empty(),
        "cancellation must not start writing"
    );
    assert!(!mock.manifest_done);
    assert_eq!(mock.state, DfuState::IDLE);
}

#[test]
fn dfu_cancel_before_start_writes_nothing() {
    let mock = MockDfu::new();
    let (mut se, _sleeps) = build(mock, default_opts());
    let image = test_image(1000);
    let cancel = DfuCancel::new();
    cancel.cancel();
    let (r, _events) = run_flash(&mut se, &image, true, true, &cancel);
    assert!(matches!(r, Err(DfuError::Cancelled)));
    let mock = se.device().transport();
    assert!(mock.erase_log.is_empty());
    assert!(mock.write_log.is_empty());
    // 已取消时不会发任何 DNLOAD（不擦不写不 manifest）；只会尽力 ABORT 收尾
    assert!(
        mock.requests
            .iter()
            .all(|(req, _, _, _)| *req == DFU_ABORT || *req == DFU_GETSTATE)
    );
}

#[test]
fn dfu_poll_timeout_when_device_stays_busy() {
    let mut mock = MockDfu::new();
    mock.busy_forever = true;
    let opts = DfuOptions::default()
        .with_xfer_size(1024)
        .with_poll_budget(Duration::from_millis(100)) // mock 每次 poll 报 5ms → 睡到超过 100ms 判超时
        .with_manifest_budget(Duration::from_millis(50));
    let (mut se, sleeps) = build(mock, opts);
    let image = test_image(2000);
    let cancel = DfuCancel::new();
    let (r, _events) = run_flash(&mut se, &image, true, true, &cancel);
    match r {
        Err(DfuError::Timeout {
            waited_ms,
            state,
            status,
            expected,
        }) => {
            assert_eq!(state, DfuState::DNBUSY);
            assert_eq!(status, DfuStatus::OK);
            assert!(expected.contains("DfuSe"), "expected {expected}");
            assert_eq!(waited_ms, 100, "timeout after the 100ms budget is spent");
        }
        other => panic!("expected Timeout, got {other:?}"),
    }
    let slept: Duration = sleeps.borrow().iter().sum();
    assert_eq!(
        slept,
        Duration::from_millis(100),
        "before timing out, sleeps only the budgeted duration (without really waiting)"
    );
    let mock = se.device().transport();
    assert!(mock.write_log.is_empty());
    assert!(!mock.manifest_done);
}

#[test]
fn dfu_manifest_timeout_is_tolerated_like_webdfu() {
    let mut mock = MockDfu::new();
    mock.stuck_in_manifest = true;
    let opts = DfuOptions::default()
        .with_xfer_size(1024)
        .with_poll_budget(Duration::from_millis(1000))
        .with_manifest_budget(Duration::from_millis(30));
    let (mut se, sleeps) = build(mock, opts);
    let image = test_image(1500);
    let cancel = DfuCancel::new();
    let (r, _events) = run_flash(&mut se, &image, false, true, &cancel);
    let out = r.expect(
        "a manifest poll timeout must not fail an already completed flash (matching upstream)",
    );
    assert_eq!(
        out.manifest,
        Some(ManifestOutcome::TimedOut {
            state: DfuState::MANIFEST_SYNC
        })
    );
    let mock = se.device().transport();
    assert_eq!(
        mock.mem[..1500],
        image[..],
        "the data has been fully written"
    );
    assert!(!mock.manifest_done);
    let sl = sleeps.borrow();
    // manifest 轮询只等 manifest_budget（30ms = 6 次 × 5ms）；之前擦/写/命令的睡眠另计
    let tail: Duration = sl.iter().rev().take(6).sum();
    assert_eq!(
        tail,
        Duration::from_millis(30),
        "manifest polling waits only manifest_budget"
    );
    assert!(sl.len() > 6);
}

#[test]
fn dfu_manifest_disconnect_is_treated_as_reset() {
    let mut mock = MockDfu::new();
    mock.disconnect_on_manifest_poll = true;
    let (mut se, _sleeps) = build(mock, default_opts());
    let image = test_image(2048);
    let cancel = DfuCancel::new();
    let (r, _events) = run_flash(&mut se, &image, true, true, &cancel);
    let out = r.expect("device reset/disconnect during manifest is normal");
    assert_eq!(out.manifest, Some(ManifestOutcome::Reset));
    let mock = se.device().transport();
    assert_eq!(mock.mem[..2048], image[..]);
    assert_eq!(mock.upload_count, 2);
}

#[test]
fn dfu_xfer_size_controls_block_count() {
    // wTransferSize 来自 functional descriptor；这里用 512 验证块大小/延迟也跟着变
    let mut mock = MockDfu::new();
    mock.xfer = 512;
    let opts = DfuOptions::default()
        .with_xfer_size(512)
        .with_poll_budget(Duration::from_millis(1000))
        .with_manifest_budget(Duration::from_millis(500));
    let (mut se, _sleeps) = build(mock, opts);
    let image = test_image(1025);
    let cancel = DfuCancel::new();
    let (r, events) = run_flash(&mut se, &image, true, true, &cancel);
    assert!(r.is_ok(), "got {:?}", r.err());
    let mock = se.device().transport();
    assert_eq!(mock.write_log.len(), 3, "1025 bytes / 512 = 3 blocks");
    assert_eq!(mock.write_log[2].1, 1);
    assert_eq!(mock.upload_count, 3);
    assert!(mock.manifest_done);
    assert!(
        events
            .iter()
            .any(|e| e.stage == "programming" && e.total == 1025)
    );
}
