//! 真实 USB 后端（`feature = "usb"`，默认开启）：基于纯 Rust 的 [nusb](https://crates.io/crates/nusb)
//! 枚举 / 打开 / claim DFU 接口，并把控制传输接到 `DfuTransport`。
//!
//! 不依赖 libusb / WebUSB / 浏览器；Windows 走 WinUSB，Linux 走 usbfs。
//!
//! ## 平台要求（失败时会给可操作的提示）
//!
//! * **Windows**：DFU 接口必须绑定 **WinUSB** 驱动（常见做法：Zadig → Options → List All Devices
//!   → 选 `STM32 BOOTLOADER` → Install/Replace Driver）。没绑 WinUSB 时 nusb 能枚举到设备但打不开；
//!   错误信息会明确提示。同时只能有一个程序占用接口。
//! * **Linux**：当前用户需要 `/dev/bus/usb/XXX/YYY` 写权限（udev 规则 / `plugdev`/`dialout` 组）。
//! * 设备必须处于 **DFU 模式**（接口协议 0x02）。处于 Runtime 模式（0x01）时只列出、不刷写，
//!   并提示用户重新上电进 DFU。
//!
//! ## 枚举
//!
//! 找出所有 class=0xFE / subclass=0x01 / protocol∈{0x01 Runtime, 0x02 DFU} 的接口（与 dfu.js 的
//! `findDeviceDfuInterfaces` 一致），接口字符串以 `@` 开头且可解析时视为 DfuSe 内存映射。
//! 打开时再读一次配置描述符拿 DFU Functional Descriptor（wTransferSize / bcdDFUVersion / 能力位），
//! 失败则退回默认：块大小 1024、版本未知、按接口字符串是否可解析判断 DfuSe。

use std::num::NonZeroU8;
use std::time::Duration;

use nusb::MaybeFuture;
use nusb::transfer::{ControlIn, ControlOut, ControlType, Recipient, TransferError};
use serde::Serialize;

use crate::dfu::{
    DFU_VERSION_1_1, DFUSE_VERSION, DT_DFU_FUNCTIONAL, DfuError, DfuTransport, TransportError,
    USB_CLASS_APP_SPECIFIC, USB_PROTOCOL_DFU_MODE, USB_PROTOCOL_DFU_RUNTIME, USB_SUBCLASS_DFU,
};
use crate::dfuse::{MemoryInfo, parse_memory_descriptor};

/// 枚举出的一个 DFU-capable 接口。直接序列化给 `GET /firmware/dfu/devices`。
#[derive(Debug, Clone, Serialize)]
pub struct DfuDeviceInfo {
    /// 不透明选择器，传给 `POST /firmware/dfu/flash` 的 `device_id`。
    pub id: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub manufacturer: String,
    pub product: String,
    pub serial: String,
    pub bus_id: String,
    pub interface_number: u8,
    pub alternate_setting: u8,
    /// `dfu` = 可直接刷写；`runtime` = 只能 DETACH，需要重新上电进 DFU。
    pub mode: &'static str,
    pub protocol: u8,
    pub interface_name: String,
    /// 接口字符串是合法 DfuSe 内存描述符时为 true（ArduPilot 的 STM32 bootloader）。
    pub dfuse: bool,
    pub memory: Option<MemoryInfo>,
    pub memory_summary: String,
}

/// DFU Functional Descriptor（bDescriptorType = 0x21，9 字节）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DfuFunctional {
    pub will_detach: bool,
    pub manifestation_tolerant: bool,
    pub can_upload: bool,
    pub can_download: bool,
    pub detach_timeout_ms: u16,
    pub transfer_size: u16,
    pub dfu_version: u16,
}

impl DfuFunctional {
    /// 实际使用的块大小：wTransferSize 为 0 时退回 1024（上游默认值）。
    pub fn xfer_size(&self) -> usize {
        if self.transfer_size == 0 {
            1024
        } else {
            self.transfer_size as usize
        }
    }
    /// bcdDFUVersion == 0x011a → ST DfuSe。
    pub fn is_dfuse(&self) -> bool {
        self.dfu_version == DFUSE_VERSION
    }
    pub fn version_text(&self) -> String {
        format!(
            "{}.{:02x}",
            (self.dfu_version >> 8) & 0xff,
            self.dfu_version & 0xff
        )
    }
}

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const DESC_TIMEOUT: Duration = Duration::from_millis(1500);

fn platform_open_hint() -> String {
    #[cfg(target_os = "windows")]
    {
        i18n::tr!("be.fw_log.dfu_usb.platform_hint_windows")
    }
    #[cfg(target_os = "linux")]
    {
        i18n::tr!("be.fw_log.dfu_usb.platform_hint_linux")
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        i18n::tr!("be.fw_log.dfu_usb.platform_hint_other")
    }
}

fn open_err(e: &nusb::Error, vid: u16, pid: u16) -> DfuError {
    use nusb::ErrorKind;
    let tag = i18n::tr!(
        "be.fw_log.dfu_usb.usb_device",
        "vid" => format!("{vid:04x}"),
        "pid" => format!("{pid:04x}")
    );
    match e.kind() {
        ErrorKind::PermissionDenied => DfuError::Transport(TransportError::Io(i18n::tr!(
            "be.fw_log.dfu_usb.open_permission_denied",
            "tag" => tag,
            "e" => e,
            "hint" => platform_open_hint()
        ))),
        ErrorKind::Busy => DfuError::Transport(TransportError::Io(i18n::tr!(
            "be.fw_log.dfu_usb.open_busy",
            "tag" => tag,
            "e" => e
        ))),
        ErrorKind::Unsupported => DfuError::Transport(TransportError::Io(i18n::tr!(
            "be.fw_log.dfu_usb.open_unsupported",
            "tag" => tag,
            "e" => e,
            "hint" => platform_open_hint()
        ))),
        ErrorKind::Disconnected => DfuError::Transport(TransportError::Disconnected(i18n::tr!(
            "be.fw_log.dfu_usb.open_disconnected",
            "tag" => tag,
            "e" => e
        ))),
        _ => DfuError::Transport(TransportError::Io(i18n::tr!(
            "be.fw_log.dfu_usb.open_failed",
            "tag" => tag,
            "e" => e,
            "hint" => platform_open_hint()
        ))),
    }
}

fn map_transfer_error(e: TransferError) -> TransportError {
    match e {
        TransferError::Stall => {
            TransportError::Stalled(i18n::tr!("be.fw_log.dfu_usb.transfer_stalled"))
        }
        TransferError::Disconnected => {
            TransportError::Disconnected(i18n::tr!("be.fw_log.dfu_usb.transfer_disconnected"))
        }
        TransferError::Cancelled => {
            TransportError::Timeout(i18n::tr!("be.fw_log.dfu_usb.transfer_cancelled"))
        }
        other => TransportError::Io(i18n::tr!(
            "be.fw_log.dfu_usb.transfer_io_failed",
            "other" => other
        )),
    }
}

fn make_id(
    vid: u16,
    pid: u16,
    serial: &str,
    bus_id: &str,
    interface_number: u8,
    alt: u8,
) -> String {
    let key = if !serial.is_empty() {
        serial
    } else if !bus_id.is_empty() {
        bus_id
    } else {
        "-"
    };
    format!("{vid:04x}:{pid:04x}:{key}:{interface_number}:{alt}")
}

fn string_or_fetch(
    cached: Option<&str>,
    fetch: impl FnOnce() -> Result<Option<String>, nusb::Error>,
) -> String {
    if let Some(s) = cached {
        if !s.is_empty() {
            return s.to_string();
        }
    }
    fetch().ok().flatten().unwrap_or_default()
}

/// 枚举当前在线的 USB DFU 接口（Runtime 与 DFU 模式都列出，用 `mode` 区分）。
/// 没有任何 DFU 接口时返回空 Vec（不是错误）；枚举本身失败才返回 Err。
pub fn list_dfu_devices() -> Result<Vec<DfuDeviceInfo>, DfuError> {
    let devices: Vec<nusb::DeviceInfo> = nusb::list_devices()
        .wait()
        .map_err(|e| {
            DfuError::Unsupported(i18n::tr!(
                "be.fw_log.dfu_usb.enumerate_failed",
                "e" => e
            ))
        })?
        .collect();
    let mut out = Vec::new();
    for dev in devices {
        let is_dfu = dev.interfaces().any(|i| {
            i.class() == USB_CLASS_APP_SPECIFIC
                && i.subclass() == USB_SUBCLASS_DFU
                && (i.protocol() == USB_PROTOCOL_DFU_MODE
                    || i.protocol() == USB_PROTOCOL_DFU_RUNTIME)
        });
        if !is_dfu {
            continue;
        }
        let vid = dev.vendor_id();
        let pid = dev.product_id();
        let manufacturer = string_or_fetch(dev.manufacturer_string(), || {
            dev.get_manufacturer_string().wait()
        });
        let product = string_or_fetch(dev.product_string(), || dev.get_product_string().wait());
        let serial = string_or_fetch(dev.serial_number(), || {
            dev.get_serial_number_string().wait()
        });
        let bus_id = dev.bus_id().to_string();
        for iface in dev.interfaces() {
            if iface.class() != USB_CLASS_APP_SPECIFIC || iface.subclass() != USB_SUBCLASS_DFU {
                continue;
            }
            let protocol = iface.protocol();
            if protocol != USB_PROTOCOL_DFU_MODE && protocol != USB_PROTOCOL_DFU_RUNTIME {
                continue;
            }
            let iface_no = iface.interface_number();
            let mut name = string_or_fetch(iface.interface_string(), || {
                iface.get_interface_string().wait()
            });
            // 枚举阶段拿不到接口字符串时（个别平台需打开设备才能读）先留空；open 时会重读
            if name.is_empty() {
                name = String::new();
            }
            let memory = if name.starts_with('@') {
                parse_memory_descriptor(&name).ok()
            } else {
                None
            };
            let mode = if protocol == USB_PROTOCOL_DFU_MODE {
                "dfu"
            } else {
                "runtime"
            };
            let memory_summary = memory
                .as_ref()
                .map(|m| m.summary())
                .unwrap_or_else(|| i18n::tr!("be.fw_log.dfu_usb.memory_absent"));
            out.push(DfuDeviceInfo {
                id: make_id(vid, pid, &serial, &bus_id, iface_no, 0),
                vendor_id: vid,
                product_id: pid,
                manufacturer: manufacturer.clone(),
                product: product.clone(),
                serial: serial.clone(),
                bus_id: bus_id.clone(),
                interface_number: iface_no,
                alternate_setting: 0,
                mode,
                protocol,
                interface_name: name,
                dfuse: memory.is_some(),
                memory,
                memory_summary,
            });
        }
    }
    Ok(out)
}

#[derive(Default)]
struct ParsedConfig {
    functional: Option<DfuFunctional>,
    interface_string_index: Option<u8>,
}

/// 从原始配置描述符里找目标接口（alt 0）的 DFU Functional Descriptor 与 iInterface。
fn parse_config_descriptor(raw: &[u8], interface_number: u8) -> ParsedConfig {
    let mut out = ParsedConfig::default();
    let mut i = 0usize;
    let mut in_iface = false;
    while i + 2 <= raw.len() {
        let len = raw[i] as usize;
        if len < 2 || i + len > raw.len() {
            break;
        }
        let ty = raw[i + 1];
        if ty == 4 && len >= 9 {
            let num = raw[i + 2];
            let alt = raw[i + 3];
            let class = raw[i + 5];
            let sub = raw[i + 6];
            let proto = raw[i + 7];
            let istr = raw[i + 8];
            in_iface = num == interface_number
                && alt == 0
                && class == USB_CLASS_APP_SPECIFIC
                && sub == USB_SUBCLASS_DFU
                && (proto == USB_PROTOCOL_DFU_MODE || proto == USB_PROTOCOL_DFU_RUNTIME);
            if in_iface && istr != 0 {
                out.interface_string_index = Some(istr);
            }
        } else if in_iface && ty == DT_DFU_FUNCTIONAL && len >= 9 {
            let attrs = raw[i + 2];
            let detach = u16::from_le_bytes([raw[i + 3], raw[i + 4]]);
            let xfer = u16::from_le_bytes([raw[i + 5], raw[i + 6]]);
            let ver = u16::from_le_bytes([raw[i + 7], raw[i + 8]]);
            out.functional = Some(DfuFunctional {
                will_detach: attrs & 0x08 != 0,
                manifestation_tolerant: attrs & 0x04 != 0,
                can_upload: attrs & 0x02 != 0,
                can_download: attrs & 0x01 != 0,
                detach_timeout_ms: detach,
                transfer_size: xfer,
                dfu_version: ver,
            });
        }
        i += len;
    }
    out
}

/// 已打开的 DFU 设备（USB 句柄 + 信息 + 功能描述符）。
pub struct DfuUsbTransport {
    interface: nusb::Interface,
    info: DfuDeviceInfo,
    functional: DfuFunctional,
    timeout: Duration,
}

impl DfuUsbTransport {
    pub fn info(&self) -> &DfuDeviceInfo {
        &self.info
    }

    pub fn functional(&self) -> DfuFunctional {
        self.functional
    }

    pub fn memory(&self) -> Option<&MemoryInfo> {
        self.info.memory.as_ref()
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }
}

/// 枚举并打开一个 DFU 设备（`device_id = None` 时取第一个 DFU 模式的设备）。
///
/// 找不到设备返回 `DfuError::NoDevice`；只找到 Runtime 接口返回 `DfuError::RuntimeMode`；
/// 权限/驱动问题返回带平台提示的 `DfuError::Transport(Io)`。
pub fn open_dfu_device(device_id: Option<&str>) -> Result<DfuUsbTransport, DfuError> {
    let devices: Vec<nusb::DeviceInfo> = nusb::list_devices()
        .wait()
        .map_err(|e| {
            DfuError::Unsupported(i18n::tr!(
                "be.fw_log.dfu_usb.enumerate_failed",
                "e" => e
            ))
        })?
        .collect();
    let mut saw_runtime: Option<(u16, u16, u8)> = None;
    for dev in devices {
        let vid = dev.vendor_id();
        let pid = dev.product_id();
        let is_dfu = dev.interfaces().any(|i| {
            i.class() == USB_CLASS_APP_SPECIFIC
                && i.subclass() == USB_SUBCLASS_DFU
                && (i.protocol() == USB_PROTOCOL_DFU_MODE
                    || i.protocol() == USB_PROTOCOL_DFU_RUNTIME)
        });
        if !is_dfu {
            continue;
        }
        let serial = string_or_fetch(dev.serial_number(), || {
            dev.get_serial_number_string().wait()
        });
        let bus_id = dev.bus_id().to_string();
        let candidates: Vec<(u8, u8)> = dev
            .interfaces()
            .filter(|i| {
                i.class() == USB_CLASS_APP_SPECIFIC
                    && i.subclass() == USB_SUBCLASS_DFU
                    && (i.protocol() == USB_PROTOCOL_DFU_MODE
                        || i.protocol() == USB_PROTOCOL_DFU_RUNTIME)
            })
            .map(|i| (i.interface_number(), i.protocol()))
            .collect();
        for (iface_no, protocol) in candidates {
            let id = make_id(vid, pid, &serial, &bus_id, iface_no, 0);
            let selected = match device_id {
                Some(want) => want == id,
                None => protocol == USB_PROTOCOL_DFU_MODE,
            };
            if !selected {
                if device_id.is_none() && protocol == USB_PROTOCOL_DFU_RUNTIME {
                    saw_runtime.get_or_insert((vid, pid, iface_no));
                }
                continue;
            }
            if protocol == USB_PROTOCOL_DFU_RUNTIME {
                return Err(DfuError::RuntimeMode(i18n::tr!(
                    "be.fw_log.dfu_usb.runtime_mode",
                    "vid" => format!("{vid:04x}"),
                    "pid" => format!("{pid:04x}"),
                    "iface" => iface_no
                )));
            }
            let cached_name = dev
                .interfaces()
                .find(|i| i.interface_number() == iface_no)
                .map(|i| string_or_fetch(i.interface_string(), || i.get_interface_string().wait()))
                .unwrap_or_default();
            let product = string_or_fetch(dev.product_string(), || dev.get_product_string().wait());
            let manufacturer = string_or_fetch(dev.manufacturer_string(), || {
                dev.get_manufacturer_string().wait()
            });
            // ---- 打开 + claim ----
            let dev = dev.open().wait().map_err(|e| open_err(&e, vid, pid))?;
            let interface = dev.claim_interface(iface_no).wait().map_err(|e| {
                DfuError::Transport(TransportError::Io(i18n::tr!(
                    "be.fw_log.dfu_usb.claim_failed",
                    "iface" => iface_no,
                    "e" => e,
                    "hint" => platform_open_hint()
                )))
            })?;
            // alt 0 通常是默认设置；重复 SET_INTERFACE(0) 在部分 WinUSB 实现上会失败，忽略即可
            if let Err(e) = interface.set_alt_setting(0).wait() {
                tracing::debug!(
                    error = %e,
                    "SET_INTERFACE(alt=0) failed (ignored; continuing with the current alt)"
                );
            }
            // ---- 读配置描述符（Functional Descriptor + 接口字符串）----
            let parsed = match dev.get_descriptor(2, 0, 0, DESC_TIMEOUT).wait() {
                Ok(raw) => parse_config_descriptor(&raw, iface_no),
                Err(e) => {
                    tracing::debug!(
                        error = %e,
                        "failed to read the configuration descriptor; using default DFU parameters"
                    );
                    ParsedConfig::default()
                }
            };
            let mut interface_name = cached_name;
            if interface_name.is_empty()
                && let Some(idx) = parsed.interface_string_index
                && let Some(nz) = NonZeroU8::new(idx)
                && let Ok(s) = dev.get_string_descriptor(nz, 0x0409, DESC_TIMEOUT).wait()
            {
                interface_name = s;
            }
            let functional = parsed.functional.unwrap_or(DfuFunctional {
                // 读不到 functional descriptor：按标准 DFU 1.1 默认值，DfuSe 仅靠接口字符串判断
                will_detach: false,
                manifestation_tolerant: true,
                can_upload: true,
                can_download: true,
                detach_timeout_ms: 1000,
                transfer_size: 1024,
                dfu_version: DFU_VERSION_1_1,
            });
            let memory = if interface_name.starts_with('@') {
                parse_memory_descriptor(&interface_name).ok()
            } else {
                None
            };
            let dfuse = memory.is_some();
            let memory_summary = memory
                .as_ref()
                .map(|m| m.summary())
                .unwrap_or_else(|| i18n::tr!("be.fw_log.dfu_usb.memory_absent"));
            let info = DfuDeviceInfo {
                id,
                vendor_id: vid,
                product_id: pid,
                manufacturer,
                product,
                serial,
                bus_id,
                interface_number: iface_no,
                alternate_setting: 0,
                mode: "dfu",
                protocol,
                interface_name,
                dfuse,
                memory,
                memory_summary,
            };
            return Ok(DfuUsbTransport {
                interface,
                info,
                functional,
                timeout: DEFAULT_TIMEOUT,
            });
        }
    }
    if let Some(want) = device_id {
        if let Some((vid, pid, iface_no)) = saw_runtime {
            return Err(DfuError::RuntimeMode(i18n::tr!(
                "be.fw_log.dfu_usb.runtime_mode_short",
                "vid" => format!("{vid:04x}"),
                "pid" => format!("{pid:04x}"),
                "iface" => iface_no
            )));
        }
        return Err(DfuError::NoDevice(i18n::tr!(
            "be.fw_log.dfu_usb.device_absent",
            "want" => want
        )));
    }
    if let Some((vid, pid, iface_no)) = saw_runtime {
        return Err(DfuError::RuntimeMode(i18n::tr!(
            "be.fw_log.dfu_usb.runtime_only",
            "vid" => format!("{vid:04x}"),
            "pid" => format!("{pid:04x}"),
            "iface" => iface_no
        )));
    }
    Err(DfuError::NoDevice(i18n::tr!("be.fw_log.dfu_usb.no_device")))
}

impl DfuTransport for DfuUsbTransport {
    fn control_out(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<(), TransportError> {
        self.interface
            .control_out(
                ControlOut {
                    control_type: ControlType::Class,
                    recipient: Recipient::Interface,
                    request,
                    value,
                    index,
                    data,
                },
                self.timeout,
            )
            .wait()
            .map_err(map_transfer_error)
    }

    fn control_in(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        length: u16,
    ) -> Result<Vec<u8>, TransportError> {
        self.interface
            .control_in(
                ControlIn {
                    control_type: ControlType::Class,
                    recipient: Recipient::Interface,
                    request,
                    value,
                    index,
                    length,
                },
                self.timeout,
            )
            .wait()
            .map_err(map_transfer_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一份配置描述符：config → interface(0, alt 0, FE/01/02) → functional → interface(1, HID)。
    fn sample_config(functional: Option<[u8; 9]>) -> Vec<u8> {
        let mut raw = Vec::new();
        // configuration: bLength=9, type=2, wTotalLength, bNumInterfaces=2, bConfigurationValue=1
        raw.extend_from_slice(&[9, 2, 0, 0, 2, 1, 0, 0x80, 50]);
        // interface 0: alt 0, 0 endpoints, class FE, subclass 01, protocol 02, iInterface=4
        raw.extend_from_slice(&[9, 4, 0, 0, 0, 0xFE, 0x01, 0x02, 4]);
        if let Some(f) = functional {
            raw.extend_from_slice(&f);
        }
        // interface 1：无关接口（HID），其后的 functional 不应被当成接口 0 的
        raw.extend_from_slice(&[9, 4, 1, 0, 1, 0x03, 0x00, 0x00, 0]);
        raw.extend_from_slice(&[9, 0x21, 0x01, 0, 0, 0, 0, 0, 0]);
        raw
    }

    fn functional_desc(attrs: u8, detach: u16, xfer: u16, ver: u16) -> [u8; 9] {
        let d = detach.to_le_bytes();
        let x = xfer.to_le_bytes();
        let v = ver.to_le_bytes();
        [9, 0x21, attrs, d[0], d[1], x[0], x[1], v[0], v[1]]
    }

    #[test]
    fn dfu_usb_parse_functional_descriptor_fields() {
        // attrs: WillDetach(0x08) | ManifestationTolerant(0x04) | CanUpload(0x02) | CanDnload(0x01)
        let raw = sample_config(Some(functional_desc(0x0F, 1000, 2048, 0x011A)));
        let p = parse_config_descriptor(&raw, 0);
        assert_eq!(p.interface_string_index, Some(4));
        let f = p
            .functional
            .expect("should parse the DFU Functional Descriptor");
        assert!(f.will_detach && f.manifestation_tolerant && f.can_upload && f.can_download);
        assert_eq!(f.detach_timeout_ms, 1000);
        assert_eq!(f.transfer_size, 2048);
        assert_eq!(f.xfer_size(), 2048);
        assert_eq!(f.dfu_version, 0x011A);
        assert!(f.is_dfuse());
        assert_eq!(f.version_text(), "1.1a");
        // 目标接口 1（HID）：不解析出 DFU functional
        let p1 = parse_config_descriptor(&raw, 1);
        assert!(p1.functional.is_none());
        assert_eq!(p1.interface_string_index, None);
    }

    #[test]
    fn dfu_usb_functional_defaults_and_capability_bits() {
        let raw = sample_config(Some(functional_desc(0x01, 0, 0, 0x0110)));
        let f = parse_config_descriptor(&raw, 0).functional.unwrap();
        assert!(!f.will_detach && !f.manifestation_tolerant && !f.can_upload && f.can_download);
        assert_eq!(f.xfer_size(), 1024, "wTransferSize=0 falls back to 1024");
        assert!(!f.is_dfuse());
        assert_eq!(f.version_text(), "1.10");
        // 没有 functional descriptor（配置描述符读失败/设备省略）→ None，由调用方用默认值
        let raw = sample_config(None);
        let p = parse_config_descriptor(&raw, 0);
        assert!(p.functional.is_none());
        assert_eq!(p.interface_string_index, Some(4));
        // 截断/畸形数据不能 panic
        assert!(parse_config_descriptor(&[], 0).functional.is_none());
        assert!(parse_config_descriptor(&[9, 4, 0], 0).functional.is_none());
        assert!(parse_config_descriptor(&[0, 0, 0], 0).functional.is_none());
    }

    #[test]
    fn dfu_usb_dfuse_memory_descriptor_is_recognized_from_interface_string() {
        let desc = "@Internal Flash  /0x08000000/04*016Kg,01*064Kg,07*128Kg";
        let m = parse_memory_descriptor(desc).unwrap();
        assert_eq!(m.segments.len(), 3);
        assert!(m.first_writable_segment().is_some());
        // 不是 DfuSe 描述的普通接口字符串不应被误判
        assert!(parse_memory_descriptor("STM32 BOOTLOADER").is_err());
    }

    #[test]
    fn dfu_usb_device_id_is_stable_and_prefers_serial() {
        assert_eq!(
            make_id(0x0483, 0xdf11, "ABC123", "1-2", 0, 0),
            "0483:df11:ABC123:0:0"
        );
        assert_eq!(
            make_id(0x0483, 0xdf11, "", "1-2", 0, 0),
            "0483:df11:1-2:0:0"
        );
        assert_eq!(make_id(0x0483, 0xdf11, "", "", 0, 0), "0483:df11:-:0:0");
    }
}
