//! 原生 USB DFU 1.1 协议层（RS232 之上的 USB 控制传输），不依赖浏览器 WebUSB。
//!
//! ## 来源与许可
//!
//! 协议常量与主机侧状态机对标 ArduPilot WebTools 的 `DFULoader/dfu.js`（上游 `6a1e594`），
//! 后者基于 [devanlai/webdfu](https://github.com/devanlai/webdfu)（**ISC** 许可，与 GPL-3.0-or-later 兼容）。
//! 本文件是 Rust 重写：没有拷贝其 JavaScript 代码，只保留协议行为；与 WebTools 的差异：
//!
//! * 所有请求显式携带 `wValue` / `wIndex`（`wValue` 对 DETACH 是超时毫秒数，对 DNLOAD/UPLOAD 是块号，
//!   对 GETSTATUS/CLRSTATUS/ABORT/GETSTATE 是 0；`wIndex` 始终是接口号）；
//! * GETSTATUS 的 6 字节应答严格校验长度并解析成 `DfuStatusResponse`；
//! * 轮询有**确定性预算**（`poll_budget` / `manifest_budget`），不会像上游 JS 那样无限等；
//! * 每个块/每次轮询前检查 `DfuCancel`，取消后返回 `DfuError::Cancelled`，不会继续写 flash；
//! * 睡眠通过可注入的 sleeper 完成，单测里不真的等待，便于覆盖超时/取消路径。
//!
//! 状态机（DFU 1.1 §5）：
//!
//! ```text
//! GETSTATUS 返回: bStatus(1) | bwPollTimeout(3, LE) | bState(1) | iString(1)
//! DNLOAD     wValue=块号  wIndex=接口  data=块（空块=结束下载/进入 manifestation）
//! UPLOAD     wValue=块号  wIndex=接口  wLength=长度
//! DETACH     wValue=超时ms wIndex=接口
//! GETSTATE   -> 1 字节 bState
//! ```
//!
//! 标准 DFU 的下载把块号从 0 递增，最后发一个空块；DfuSe 的块号固定为 2、地址由
//! `SET_ADDRESS` 命令给出，见 `dfuse.rs`。

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

// ---- DFU 1.1 类请求（bRequest）----
pub const DFU_DETACH: u8 = 0x00;
pub const DFU_DNLOAD: u8 = 0x01;
pub const DFU_UPLOAD: u8 = 0x02;
pub const DFU_GETSTATUS: u8 = 0x03;
pub const DFU_CLRSTATUS: u8 = 0x04;
pub const DFU_GETSTATE: u8 = 0x05;
pub const DFU_ABORT: u8 = 0x06;

/// USB 接口类：Application Specific（DFU 用 0xFE/0x01）。
pub const USB_CLASS_APP_SPECIFIC: u8 = 0xfe;
pub const USB_SUBCLASS_DFU: u8 = 0x01;
/// bInterfaceProtocol：1 = Runtime（运行时，只能 DETACH），2 = DFU（可下载）。
pub const USB_PROTOCOL_DFU_RUNTIME: u8 = 0x01;
pub const USB_PROTOCOL_DFU_MODE: u8 = 0x02;

/// DFU Functional Descriptor 的 bDescriptorType。
pub const DT_DFU_FUNCTIONAL: u8 = 0x21;
/// bcdDFUVersion：1.1 与 ST DfuSe 1.1a。
pub const DFU_VERSION_1_1: u16 = 0x0110;
pub const DFUSE_VERSION: u16 = 0x011a;

/// bState（DFU 1.1 表 2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DfuState(pub u8);

impl DfuState {
    pub const APP_IDLE: Self = Self(0);
    pub const APP_DETACH: Self = Self(1);
    pub const IDLE: Self = Self(2);
    pub const DNLOAD_SYNC: Self = Self(3);
    pub const DNBUSY: Self = Self(4);
    pub const DNLOAD_IDLE: Self = Self(5);
    pub const MANIFEST_SYNC: Self = Self(6);
    pub const MANIFEST: Self = Self(7);
    pub const MANIFEST_WAIT_RESET: Self = Self(8);
    pub const UPLOAD_IDLE: Self = Self(9);
    pub const ERROR: Self = Self(10);

    pub fn name(self) -> &'static str {
        match self.0 {
            0 => "appIDLE",
            1 => "appDETACH",
            2 => "dfuIDLE",
            3 => "dfuDNLOAD-SYNC",
            4 => "dfuDNBUSY",
            5 => "dfuDNLOAD-IDLE",
            6 => "dfuMANIFEST-SYNC",
            7 => "dfuMANIFEST",
            8 => "dfuMANIFEST-WAIT-RESET",
            9 => "dfuUPLOAD-IDLE",
            10 => "dfuERROR",
            _ => "unknown",
        }
    }
}

impl fmt::Display for DfuState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.name() == "unknown" {
            write!(f, "unknown({})", self.0)
        } else {
            write!(f, "{}", self.name())
        }
    }
}

/// bStatus（DFU 1.1 表 3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DfuStatus(pub u8);

impl DfuStatus {
    pub const OK: Self = Self(0);
    pub const ERR_TARGET: Self = Self(1);
    pub const ERR_FILE: Self = Self(2);
    pub const ERR_WRITE: Self = Self(3);
    pub const ERR_ERASE: Self = Self(4);
    pub const ERR_CHECK_ERASED: Self = Self(5);
    pub const ERR_PROG: Self = Self(6);
    pub const ERR_VERIFY: Self = Self(7);
    pub const ERR_ADDRESS: Self = Self(8);
    pub const ERR_NOTDONE: Self = Self(9);
    pub const ERR_FIRMWARE: Self = Self(10);
    pub const ERR_VENDOR: Self = Self(11);
    pub const ERR_USBR: Self = Self(12);
    pub const ERR_POR: Self = Self(13);
    pub const ERR_UNKNOWN: Self = Self(14);
    pub const ERR_STALLEDPKT: Self = Self(15);

    pub fn name(self) -> &'static str {
        match self.0 {
            0 => "OK",
            1 => "errTARGET",
            2 => "errFILE",
            3 => "errWRITE",
            4 => "errERASE",
            5 => "errCHECK_ERASED",
            6 => "errPROG",
            7 => "errVERIFY",
            8 => "errADDRESS",
            9 => "errNOTDONE",
            10 => "errFIRMWARE",
            11 => "errVENDOR",
            12 => "errUSBR",
            13 => "errPOR",
            14 => "errUNKNOWN",
            15 => "errSTALLEDPKT",
            _ => "unknown",
        }
    }
}

impl fmt::Display for DfuStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.name() == "unknown" {
            write!(f, "status {} (unknown)", self.0)
        } else {
            write!(f, "status {} ({})", self.0, self.name())
        }
    }
}

/// GETSTATUS 的 6 字节应答。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DfuStatusResponse {
    pub status: DfuStatus,
    pub poll_timeout_ms: u32,
    pub state: DfuState,
    pub string_index: u8,
}

impl DfuStatusResponse {
    pub fn parse(data: &[u8]) -> Result<Self, DfuError> {
        if data.len() < 6 {
            return Err(DfuError::Protocol(i18n::tr!(
                "be.fw_log.dfu.status_parse_too_short",
                "len" => data.len(),
                "data" => format!("{:02x?}", data)
            )));
        }
        Ok(Self {
            status: DfuStatus(data[0]),
            poll_timeout_ms: u32::from_le_bytes([data[1], data[2], data[3], 0]),
            state: DfuState(data[4]),
            string_index: data[5],
        })
    }
}

/// 传输层错误（USB 控制传输 / mock 注入）。与 DFU 协议/设备状态错误分开，便于上层给出
/// 「权限/驱动/断开」这类可操作提示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    /// 设备断开（manifest 复位时是正常现象）。
    Disconnected(String),
    /// 控制传输超时。
    Timeout(String),
    /// 控制传输 STALL（设备拒绝请求）。
    Stalled(String),
    /// 其它 I/O 错误（含平台驱动/权限错误）。
    Io(String),
    /// 平台不支持或缺少驱动。
    Unsupported(String),
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportError::Disconnected(m) => write!(
                f,
                "{}",
                i18n::tr!("be.fw_log.dfu.transport_disconnected", "m" => m)
            ),
            TransportError::Timeout(m) => write!(
                f,
                "{}",
                i18n::tr!("be.fw_log.dfu.transport_timeout", "m" => m)
            ),
            TransportError::Stalled(m) => write!(
                f,
                "{}",
                i18n::tr!("be.fw_log.dfu.transport_stalled", "m" => m)
            ),
            TransportError::Io(m) => write!(f, "{m}"),
            TransportError::Unsupported(m) => write!(
                f,
                "{}",
                i18n::tr!("be.fw_log.dfu.transport_unsupported", "m" => m)
            ),
        }
    }
}

impl std::error::Error for TransportError {}

/// DFU 层错误。
#[derive(Debug, Clone, thiserror::Error)]
pub enum DfuError {
    #[error("{0}")]
    Transport(#[from] TransportError),
    #[error("{}", i18n::tr!("be.fw_log.dfu.error_protocol", "detail" => .0))]
    Protocol(String),
    #[error(
        "{}",
        i18n::tr!(
            "be.fw_log.dfu.error_device_status",
            "state" => state,
            "status" => status
        )
    )]
    DeviceStatus { state: DfuState, status: DfuStatus },
    #[error(
        "{}",
        i18n::tr!(
            "be.fw_log.dfu.error_timeout",
            "expected" => expected,
            "waited_ms" => waited_ms,
            "state" => state,
            "status" => status
        )
    )]
    Timeout {
        expected: String,
        waited_ms: u64,
        state: DfuState,
        status: DfuStatus,
    },
    #[error("{}", i18n::tr!("be.fw_log.dfu.error_cancelled"))]
    Cancelled,
    #[error("{}", i18n::tr!("be.fw_log.dfu.error_busy", "id" => .0))]
    Busy(u64),
    #[error("{}", i18n::tr!("be.fw_log.dfu.error_no_device", "detail" => .0))]
    NoDevice(String),
    #[error(
        "{}",
        i18n::tr!("be.fw_log.dfu.error_runtime_mode", "detail" => .0)
    )]
    RuntimeMode(String),
    #[error("{}", i18n::tr!("be.fw_log.dfu.error_unsupported", "detail" => .0))]
    Unsupported(String),
    #[error("{}", i18n::tr!("be.fw_log.dfu.error_image", "detail" => .0))]
    Image(String),
    #[error(
        "{}",
        i18n::tr!("be.fw_log.dfu.error_address_range", "detail" => .0)
    )]
    AddressRange(String),
    #[error(
        "{}",
        i18n::tr!(
            "be.fw_log.dfu.error_verify_mismatch",
            "offset" => format!("{:x}", offset),
            "actual" => format!("{:02x}", actual),
            "expected" => format!("{:02x}", expected)
        )
    )]
    VerifyMismatch {
        offset: usize,
        expected: u8,
        actual: u8,
    },
}

/// 取消标志（与串口刷写的 `AtomicBool` 同一思路，但独立、可克隆）。
#[derive(Debug, Clone, Default)]
pub struct DfuCancel(Arc<AtomicBool>);

impl DfuCancel {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn reset(&self) {
        self.0.store(false, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    /// 已取消则返回 `DfuError::Cancelled`。
    pub fn check(&self) -> Result<(), DfuError> {
        if self.is_cancelled() {
            Err(DfuError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// 协议层选项。`poll_budget` 是**单个**等待阶段（一次 DNLOAD / 一条 DfuSe 命令）的累计睡眠上限；
/// 真实设备忙时 GETSTATUS 会带 bwPollTimeout，累计超过预算就判超时，避免无限挂起。
#[derive(Debug, Clone)]
pub struct DfuOptions {
    /// 块大小；枚举时取自 DFU Functional Descriptor 的 wTransferSize，缺省 1024。
    pub xfer_size: usize,
    /// 单次 GETSTATUS 轮询的累计睡眠预算。
    pub poll_budget: Duration,
    /// manifest（离开 DFU / 复位）阶段轮询的累计预算。
    pub manifest_budget: Duration,
    /// bwPollTimeout 为 0 时的最小睡眠，避免忙等。
    pub min_poll: Duration,
}

impl Default for DfuOptions {
    fn default() -> Self {
        Self {
            xfer_size: 1024,
            poll_budget: Duration::from_secs(15),
            manifest_budget: Duration::from_secs(5),
            min_poll: Duration::from_millis(1),
        }
    }
}

impl DfuOptions {
    pub fn with_xfer_size(mut self, xfer_size: usize) -> Self {
        self.xfer_size = xfer_size.clamp(1, 0xffff);
        self
    }
    pub fn with_poll_budget(mut self, budget: Duration) -> Self {
        self.poll_budget = budget;
        self
    }
    pub fn with_manifest_budget(mut self, budget: Duration) -> Self {
        self.manifest_budget = budget;
        self
    }
}

/// 给上层的阶段进度。`stage` 是协议层阶段名（erasing/programming/verifying/manifesting），
/// 全局 0–1 进度由 `dfu_service` 折算。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DfuProgress {
    pub stage: &'static str,
    pub done: u64,
    pub total: u64,
    pub detail: String,
}

/// manifest / 离开 DFU 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestOutcome {
    /// 设备上报进入 dfuMANIFEST。
    Manifested,
    /// 设备已回到 dfuIDLE（manifestation tolerant）。
    Idle,
    /// 设备复位/重新枚举（轮询时断开或回到 appIDLE）。
    Reset,
    /// 空块已被接受，但在预算内没等到最终状态（上游 WebDFU 同样忽略这种超时）。
    TimedOut { state: DfuState },
}

impl ManifestOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            ManifestOutcome::Manifested => "manifested",
            ManifestOutcome::Idle => "idle",
            ManifestOutcome::Reset => "reset",
            ManifestOutcome::TimedOut { .. } => "timed_out",
        }
    }
}

/// USB DFU 控制传输抽象。真实后端见 `dfu_usb.rs`（nusb）；单测用 mock 实现。
///
/// * `control_out(request, value, index, data)`：类请求 OUT（bmRequestType = 0x21，接口接收者）。
/// * `control_in(request, value, index, length)`：类请求 IN（bmRequestType = 0xA1，接口接收者）。
///
/// 对 DETACH，`value` 是 `wDetachTimeOut`（毫秒）；对 DNLOAD/UPLOAD，`value` 是块号。
/// `index` 始终是接口号。
pub trait DfuTransport {
    fn control_out(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<(), TransportError>;
    fn control_in(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        length: u16,
    ) -> Result<Vec<u8>, TransportError>;
}

type Sleeper = Box<dyn FnMut(Duration)>;

/// DFU 1.1 主机侧状态机。泛型于 `DfuTransport`，可直接在 mock 上跑完整流程。
pub struct DfuDevice<T: DfuTransport> {
    transport: T,
    interface: u16,
    opts: DfuOptions,
    sleeper: Sleeper,
}

impl<T: DfuTransport> DfuDevice<T> {
    pub fn new(transport: T, interface: u8) -> Self {
        Self {
            transport,
            interface: interface as u16,
            opts: DfuOptions::default(),
            sleeper: Box::new(std::thread::sleep),
        }
    }

    pub fn with_options(mut self, opts: DfuOptions) -> Self {
        self.opts = opts;
        self
    }

    /// 替换睡眠函数（单测用：记录请求的睡眠时长而不真的等待）。
    pub fn with_sleeper<F>(mut self, sleeper: F) -> Self
    where
        F: FnMut(Duration) + 'static,
    {
        self.sleeper = Box::new(sleeper);
        self
    }

    pub fn options(&self) -> &DfuOptions {
        &self.opts
    }

    pub fn interface(&self) -> u8 {
        self.interface as u8
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    /// 发一个类请求 OUT（接口接收者）。`bmRequestType` = 0x21 由传输层负责。
    pub fn request_out(&mut self, request: u8, value: u16, data: &[u8]) -> Result<(), DfuError> {
        self.transport
            .control_out(request, value, self.interface, data)
            .map_err(DfuError::from)
    }

    pub fn request_in(
        &mut self,
        request: u8,
        value: u16,
        length: u16,
    ) -> Result<Vec<u8>, DfuError> {
        self.transport
            .control_in(request, value, self.interface, length)
            .map_err(DfuError::from)
    }

    /// `DFU_GETSTATUS`：wValue=0，wIndex=接口，wLength=6。
    pub fn get_status(&mut self) -> Result<DfuStatusResponse, DfuError> {
        let data = self.request_in(DFU_GETSTATUS, 0, 6)?;
        DfuStatusResponse::parse(&data)
    }

    /// `DFU_GETSTATE`：wValue=0，wIndex=接口，wLength=1。
    pub fn get_state(&mut self) -> Result<DfuState, DfuError> {
        let data = self.request_in(DFU_GETSTATE, 0, 1)?;
        data.first()
            .map(|b| DfuState(*b))
            .ok_or_else(|| DfuError::Protocol(i18n::tr!("be.fw_log.dfu.getstate_empty")))
    }

    /// `DFU_CLRSTATUS`：wValue=0，wIndex=接口，无数据。
    pub fn clear_status(&mut self) -> Result<(), DfuError> {
        self.request_out(DFU_CLRSTATUS, 0, &[])
    }

    /// `DFU_ABORT`：wValue=0，wIndex=接口，无数据。
    pub fn abort(&mut self) -> Result<(), DfuError> {
        self.request_out(DFU_ABORT, 0, &[])
    }

    /// `DFU_DETACH`：wValue=超时毫秒数，wIndex=接口，无数据。仅 Runtime 接口有意义。
    pub fn detach(&mut self, timeout_ms: u16) -> Result<(), DfuError> {
        self.request_out(DFU_DETACH, timeout_ms, &[])
    }

    /// `DFU_DNLOAD`：wValue=块号，wIndex=接口。空切片 = 结束下载（进入 manifestation）。
    pub fn download(&mut self, block: u16, data: &[u8]) -> Result<(), DfuError> {
        if data.len() > u16::MAX as usize {
            return Err(DfuError::Protocol(i18n::tr!(
                "be.fw_log.dfu.dnload_too_large",
                "len" => data.len()
            )));
        }
        self.request_out(DFU_DNLOAD, block, data)
    }

    /// `DFU_UPLOAD`：wValue=块号，wIndex=接口，wLength=length。
    pub fn upload(&mut self, block: u16, length: usize) -> Result<Vec<u8>, DfuError> {
        let length = u16::try_from(length).map_err(|_| {
            DfuError::Protocol(i18n::tr!(
                "be.fw_log.dfu.upload_too_large",
                "length" => length
            ))
        })?;
        self.request_in(DFU_UPLOAD, block, length)
    }

    /// 检查 GETSTATUS 应答：`bStatus == OK` 且不处于 dfuERROR。
    pub fn ensure_ok(st: &DfuStatusResponse) -> Result<(), DfuError> {
        if st.status == DfuStatus::OK && st.state != DfuState::ERROR {
            Ok(())
        } else {
            Err(DfuError::DeviceStatus {
                state: st.state,
                status: st.status,
            })
        }
    }

    /// `ABORT` 后确认回到 dfuIDLE；若停在 dfuERROR 则先 `CLRSTATUS` 再查一次。
    /// 与 `dfu.js` 的 `abortToIdle` 同序（ABORT → GETSTATE → [ERROR: CLRSTATUS → GETSTATE] → 必须 IDLE）。
    pub fn abort_to_idle(&mut self) -> Result<(), DfuError> {
        self.abort()?;
        let mut state = self.get_state()?;
        if state == DfuState::ERROR {
            self.clear_status()?;
            state = self.get_state()?;
        }
        if state != DfuState::IDLE {
            return Err(DfuError::Protocol(i18n::tr!(
                "be.fw_log.dfu.abort_not_idle",
                "state" => state
            )));
        }
        Ok(())
    }

    /// 把设备恢复到可写状态：dfuERROR / 非 OK 状态先 CLRSTATUS，不在 IDLE 则 ABORT。
    pub fn ensure_idle(&mut self) -> Result<(), DfuError> {
        let st = self.get_status()?;
        if st.state == DfuState::ERROR || st.status != DfuStatus::OK {
            self.clear_status()?;
        }
        let state = self.get_state()?;
        if state != DfuState::IDLE {
            self.abort_to_idle()?;
        }
        Ok(())
    }

    /// 轮询 GETSTATUS，直到 `done(state)` 为真或设备进入 dfuERROR。每次睡眠前检查取消；
    /// 累计睡眠超过 `budget` 返回 `DfuError::Timeout`。
    pub fn poll_until<F>(
        &mut self,
        what: &str,
        mut done: F,
        cancel: &DfuCancel,
        budget: Duration,
    ) -> Result<DfuStatusResponse, DfuError>
    where
        F: FnMut(DfuState) -> bool,
    {
        let mut waited = Duration::ZERO;
        loop {
            cancel.check()?;
            let st = self.get_status()?;
            if done(st.state) || st.state == DfuState::ERROR {
                return Ok(st);
            }
            if st.state == DfuState::APP_IDLE {
                return Err(DfuError::Protocol(i18n::tr!(
                    "be.fw_log.dfu.unexpected_app_idle",
                    "what" => what
                )));
            }
            let mut sleep = Duration::from_millis(st.poll_timeout_ms as u64);
            if sleep < self.opts.min_poll {
                sleep = self.opts.min_poll;
            }
            if waited.saturating_add(sleep) > budget {
                return Err(DfuError::Timeout {
                    expected: what.to_string(),
                    waited_ms: waited.as_millis() as u64,
                    state: st.state,
                    status: st.status,
                });
            }
            (self.sleeper)(sleep);
            waited += sleep;
        }
    }

    /// 等设备进入 `idle` 状态并确认 `bStatus == OK`（一次 DNLOAD / 一条 DfuSe 命令之后）。
    pub fn poll_until_idle(
        &mut self,
        idle: DfuState,
        what: &str,
        cancel: &DfuCancel,
    ) -> Result<DfuStatusResponse, DfuError> {
        let budget = self.opts.poll_budget;
        let st = self.poll_until(what, |s| s == idle, cancel, budget)?;
        Self::ensure_ok(&st)?;
        Ok(st)
    }

    /// manifest / 离开 DFU 阶段：等 MANIFEST / MANIFEST_WAIT_RESET / IDLE；设备复位断开视为成功。
    /// 超时**不报错**（与上游 WebDFU 在 manifest 轮询上的宽容一致），返回 `TimedOut`；
    /// 设备明确报 ERROR 仍报错。
    pub fn poll_manifest(&mut self, cancel: &DfuCancel) -> Result<ManifestOutcome, DfuError> {
        let mut waited = Duration::ZERO;
        loop {
            cancel.check()?;
            let st = match self.get_status() {
                Ok(st) => st,
                Err(DfuError::Transport(TransportError::Disconnected(_))) => {
                    return Ok(ManifestOutcome::Reset);
                }
                Err(e) => return Err(e),
            };
            match st.state {
                DfuState::MANIFEST | DfuState::MANIFEST_WAIT_RESET => {
                    return Ok(ManifestOutcome::Manifested);
                }
                DfuState::IDLE => return Ok(ManifestOutcome::Idle),
                DfuState::APP_IDLE => return Ok(ManifestOutcome::Reset),
                DfuState::ERROR => {
                    return Err(DfuError::DeviceStatus {
                        state: st.state,
                        status: st.status,
                    });
                }
                _ => {}
            }
            let mut sleep = Duration::from_millis(st.poll_timeout_ms as u64);
            if sleep < self.opts.min_poll {
                sleep = self.opts.min_poll;
            }
            if waited.saturating_add(sleep) > self.opts.manifest_budget {
                return Ok(ManifestOutcome::TimedOut { state: st.state });
            }
            (self.sleeper)(sleep);
            waited += sleep;
        }
    }

    /// 标准 DFU 1.1 下载：块号从 0 递增，每块后等 dfuDNLOAD-IDLE；最后发空块并等 manifest。
    /// (ArduPilot 常见的 STM32 DfuSe 走 `dfuse.rs`，不走这里。)
    pub fn do_download(
        &mut self,
        data: &[u8],
        cancel: &DfuCancel,
        progress: &mut dyn FnMut(DfuProgress),
    ) -> Result<ManifestOutcome, DfuError> {
        self.write_chunks(data, cancel, progress)?;
        let next_block = Self::next_block(data.len(), self.opts.xfer_size)?;
        cancel.check()?;
        progress(DfuProgress {
            stage: "manifesting",
            done: 0,
            total: 0,
            detail: i18n::tr!("be.fw_log.dfu.stage_send_manifest"),
        });
        self.download(next_block, &[])?;
        self.poll_manifest(cancel)
    }

    /// 标准 DFU 的块写入（不发送结束块）。
    pub fn write_chunks(
        &mut self,
        data: &[u8],
        cancel: &DfuCancel,
        progress: &mut dyn FnMut(DfuProgress),
    ) -> Result<(), DfuError> {
        let xfer = self.opts.xfer_size.max(1);
        let total = data.len();
        let mut sent = 0usize;
        let mut block: u32 = 0;
        progress(DfuProgress {
            stage: "programming",
            done: 0,
            total: total as u64,
            detail: i18n::tr!(
                "be.fw_log.dfu.write_start_detail",
                "total" => total,
                "xfer" => xfer
            ),
        });
        while sent < total {
            cancel.check()?;
            if block > u16::MAX as u32 {
                return Err(DfuError::Protocol(i18n::tr!(
                    "be.fw_log.dfu.block_overflow"
                )));
            }
            let end = (sent + xfer).min(total);
            self.download(block as u16, &data[sent..end])?;
            self.poll_until_idle(DfuState::DNLOAD_IDLE, "DNLOAD", cancel)?;
            sent = end;
            block += 1;
            progress(DfuProgress {
                stage: "programming",
                done: sent as u64,
                total: total as u64,
                detail: i18n::tr!(
                    "be.fw_log.dfu.written_detail",
                    "sent" => sent,
                    "total" => total
                ),
            });
        }
        Ok(())
    }

    /// 数据写完后「结束块」的块号。
    pub fn next_block(data_len: usize, xfer_size: usize) -> Result<u16, DfuError> {
        let xfer = xfer_size.max(1);
        let n = data_len.div_ceil(xfer);
        u16::try_from(n).map_err(|_| {
            DfuError::Protocol(i18n::tr!(
                "be.fw_log.dfu.image_too_large",
                "blocks" => n
            ))
        })
    }

    /// 标准 DFU 上传：块号从 `first_block` 递增，读到 `max_size` 或短包为止；结束 ABORT 回 IDLE。
    pub fn upload_blocks(
        &mut self,
        max_size: usize,
        first_block: u16,
        cancel: &DfuCancel,
        progress: &mut dyn FnMut(DfuProgress),
    ) -> Result<Vec<u8>, DfuError> {
        let xfer = self.opts.xfer_size.max(1);
        let mut out = Vec::with_capacity(max_size.min(16 * 1024 * 1024));
        let mut block = first_block;
        progress(DfuProgress {
            stage: "verifying",
            done: 0,
            total: max_size as u64,
            detail: i18n::tr!("be.fw_log.dfu.readback_start_detail"),
        });
        while out.len() < max_size {
            cancel.check()?;
            let want = xfer.min(max_size - out.len());
            let data = self.upload(block, want)?;
            if data.is_empty() {
                break;
            }
            out.extend_from_slice(&data);
            progress(DfuProgress {
                stage: "verifying",
                done: out.len() as u64,
                total: max_size as u64,
                detail: i18n::tr!(
                    "be.fw_log.dfu.readback_detail",
                    "got" => out.len(),
                    "total" => max_size
                ),
            });
            if data.len() < want {
                break;
            }
            block = block.checked_add(1).ok_or_else(|| {
                DfuError::Protocol(i18n::tr!("be.fw_log.dfu.upload_block_overflow"))
            })?;
        }
        // 设备读完停在 UPLOAD_IDLE / DNLOAD_IDLE：ABORT 回 IDLE（上游 do_upload 同样收尾）
        let _ = self.abort_to_idle();
        Ok(out)
    }
}
