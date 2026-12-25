//! USB DFU 刷写任务编排：把「读镜像 → 枚举/打开 USB DFU 设备 → 擦除 → 写入 → [回读校验] →
//! [manifest 离开 DFU]」串成一次可观察、可取消的任务，供 server 的 `/firmware/dfu/*` 使用。
//!
//! ## 与串口刷写（`service.rs`）的关系
//!
//! * **共用**：`StageEvent` 帧结构、全局 `execution` 计数器（`next_execution`）与
//!   `firmware.progress` 广播（前端只认最新一个任务，DFS 与串口任务不会互相覆盖）。
//! * **独立**：`DfuManager` 有自己的 busy / cancel / 状态；`/firmware/cancel` 只取消串口任务，
//!   DFU 任务用 `/firmware/dfu/cancel`。
//! * 不主动断开 MAVLink 链路：DFU 走 USB 控制传输，不占串口。
//!
//! ## 结果帧
//!
//! 成功：`firmware.result {ok:true, report:{transport:"dfu", …DfuReport}}`；
//! 失败：`firmware.result {ok:false, code:"dfu_failed"|"dfu_cancelled", message:"…"}`。
//! （复用现有 `firmware.result` / `firmware.progress`，因此无需改 `decode.ts` 的帧解析。）

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(all(feature = "usb", not(target_os = "android")))]
use std::time::Instant;

use serde::Serialize;
use tokio::sync::broadcast;

#[cfg(all(feature = "usb", not(target_os = "android")))]
use crate::dfu::DfuProgress;
use crate::dfu::{DfuCancel, DfuError};
#[cfg(all(feature = "usb", not(target_os = "android")))]
use crate::dfu_image::{ImageFormat, load_image};
use crate::service::StageEvent;

/// 结果帧里识别「这是 DFU 任务」的标记（`report.transport`）。
pub const DFU_TRANSPORT: &str = "dfu";

/// `POST /firmware/dfu/flash` 的请求（与 HTTP 的 JSON 解耦，方便测试/复用）。
#[derive(Debug, Clone)]
pub struct DfuFlashRequest {
    /// bootloader 镜像：`.bin` 或 `.hex`（可以是 `/firmware/upload` 返回的缓存路径）。
    pub file: PathBuf,
    /// `GET /firmware/dfu/devices` 返回的 `id`；缺省 = 第一个 DFU 模式设备。
    pub device_id: Option<String>,
    /// DfuSe 起始地址覆盖；缺省：HEX 自带地址（合法时）或第一个可写段。
    pub start_address: Option<u32>,
    /// 写完后 UPLOAD 回读逐字节校验（DfuSe）；标准 DFU 仅在设备 CanUpload 时做。
    pub verify: bool,
    /// 写完后发送 manifest 离开 DFU（设备复位）；false = 留在 DFU 空闲态。
    pub leave: bool,
}

impl DfuFlashRequest {
    pub fn new(file: impl Into<PathBuf>) -> Self {
        Self {
            file: file.into(),
            device_id: None,
            start_address: None,
            verify: true,
            leave: true,
        }
    }
}

/// 一次成功 DFU 刷写的报告（进 `firmware.result.report`）。
#[derive(Debug, Clone, Serialize)]
pub struct DfuReport {
    /// 固定为 `"dfu"`：前端据此把它与串口刷写结果区分开。
    pub transport: &'static str,
    pub device_id: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub product: String,
    pub serial: String,
    pub interface_number: u8,
    pub interface_name: String,
    /// `"dfuse"`（STM32 DfuSe）或 `"standard"`（DFU 1.1）。
    pub mode: &'static str,
    pub dfu_version: String,
    pub transfer_size: usize,
    pub image_file: String,
    pub image_format: &'static str,
    pub image_bytes: usize,
    /// AP_Math `crc32_small`（初值 0，不取反）——仅作镜像指纹/界面展示，不用于设备比对。
    pub image_crc32: u32,
    pub start_address: u32,
    /// `"override"` | `"hex"` | `"first_writable"` | `"standard"`
    pub start_source: &'static str,
    pub erased_sectors: usize,
    pub erased_bytes: u64,
    pub verified: bool,
    /// 非空 = 本次没有做回读校验及原因（如设备不支持 UPLOAD）。
    pub verify_skipped: Option<String>,
    pub manifest: bool,
    /// `"manifested"` | `"idle"` | `"reset"` | `"timed_out"` | `"skipped"`
    pub manifest_outcome: &'static str,
    pub elapsed_ms: u64,
}

struct Inner {
    stage: &'static str,
    execution: u64,
    detail: String,
    progress: f64,
    last_report: Option<DfuReport>,
}

/// DFU 任务管理器：busy 互斥、取消标志、状态快照与进度广播。
pub struct DfuManager {
    inner: Mutex<Inner>,
    cancel: DfuCancel,
    busy: AtomicBool,
    events: broadcast::Sender<StageEvent>,
}

impl DfuManager {
    pub fn new() -> Arc<Self> {
        let (events, _) = broadcast::channel(256);
        Arc::new(Self {
            inner: Mutex::new(Inner {
                stage: "idle",
                execution: 0,
                detail: String::new(),
                progress: 0.0,
                last_report: None,
            }),
            cancel: DfuCancel::new(),
            busy: AtomicBool::new(false),
            events,
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<StageEvent> {
        self.events.subscribe()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// 置取消位；在下一个扇区 / 块边界生效。取消后不会执行 manifest。
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub fn status_json(&self) -> serde_json::Value {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::json!({
            "transport": DFU_TRANSPORT,
            "usb_available": usb_available(),
            "execution": g.execution,
            "stage": g.stage,
            "progress": g.progress,
            "detail": g.detail,
            "busy": self.busy.load(Ordering::Relaxed),
            "cancel_requested": self.cancel.is_cancelled(),
            "last_report": g.last_report,
        })
    }

    fn emit(&self, execution: u64, stage: &'static str, progress: f64, detail: String) {
        let progress = progress.clamp(0.0, 1.0);
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.stage = stage;
            g.execution = execution;
            g.progress = progress;
            g.detail = detail.clone();
        }
        let _ = self.events.send(StageEvent {
            execution,
            stage,
            progress,
            detail,
            bytes: 0,
            total: 0,
        });
    }

    #[cfg(all(feature = "usb", not(target_os = "android")))]
    fn emit_bytes(
        &self,
        execution: u64,
        stage: &'static str,
        progress: f64,
        bytes: u64,
        total: u64,
        detail: String,
    ) {
        let progress = progress.clamp(0.0, 1.0);
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.stage = stage;
            g.execution = execution;
            g.progress = progress;
            g.detail = detail.clone();
        }
        let _ = self.events.send(StageEvent {
            execution,
            stage,
            progress,
            detail,
            bytes,
            total,
        });
    }

    /// 协议层阶段 → 全局 0–1 进度。
    #[cfg(all(feature = "usb", not(target_os = "android")))]
    fn emit_progress(&self, execution: u64, p: DfuProgress) {
        let (base, span): (f64, f64) = match p.stage {
            "erasing" => (0.08, 0.22),
            "programming" => (0.30, 0.60),
            "verifying" => (0.90, 0.07),
            "manifesting" => (0.97, 0.03),
            _ => (0.0, 0.0),
        };
        let frac = if p.total == 0 {
            0.0
        } else {
            (p.done as f64 / p.total as f64).clamp(0.0, 1.0)
        };
        let progress = if p.stage == "manifesting" {
            0.985
        } else {
            (base + span * frac).clamp(0.0, 1.0)
        };
        self.emit_bytes(execution, p.stage, progress, p.done, p.total, p.detail);
    }

    /// 执行一次 DFU 刷写（阻塞 I/O 在 `spawn_blocking` 线程）。可取消；同一时刻只允许一个任务。
    pub async fn flash(self: &Arc<Self>, req: DfuFlashRequest) -> Result<DfuReport, DfuError> {
        if self.busy.swap(true, Ordering::SeqCst) {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            return Err(DfuError::Busy(g.execution));
        }
        self.cancel.reset();
        let exec = crate::next_execution();
        let me = self.clone();
        let out = tokio::task::spawn_blocking(move || me.flash_sync(exec, &req)).await;
        self.busy.store(false, Ordering::SeqCst);
        let r = match out {
            Ok(r) => r,
            Err(e) => Err(DfuError::Protocol(i18n::tr!(
                "be.fw_log.dfu_service.thread_failed",
                "e" => e
            ))),
        };
        match &r {
            Ok(rep) => {
                let verify = if rep.verified {
                    i18n::tr!("be.fw_log.dfu_service.verify_done")
                } else {
                    i18n::tr!("be.fw_log.dfu_service.verify_not_done")
                };
                let msg = i18n::tr!(
                    "be.fw_log.dfu_service.flash_done",
                    "mode" => rep.mode,
                    "verify" => verify,
                    "bytes" => rep.image_bytes,
                    "secs" => format!("{:.1}", rep.elapsed_ms as f64 / 1000.0)
                );
                self.emit(exec, "done", 1.0, msg);
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.last_report = Some(rep.clone());
            }
            Err(DfuError::Cancelled) => {
                self.emit(
                    exec,
                    "cancelled",
                    1.0,
                    i18n::tr!("be.fw_log.dfu_service.cancelled_incomplete"),
                );
            }
            Err(e) => self.emit(
                exec,
                "failed",
                1.0,
                i18n::tr!("be.fw_log.dfu_service.flash_failed", "e" => e),
            ),
        }
        r
    }

    #[cfg(all(feature = "usb", not(target_os = "android")))]
    fn flash_sync(
        self: &Arc<Self>,
        exec: u64,
        req: &DfuFlashRequest,
    ) -> Result<DfuReport, DfuError> {
        use crate::dfu::DfuDevice;
        use crate::dfuse::DfuSe;

        let t0 = Instant::now();
        // ---- 1. 读镜像并做本地校验（还没碰设备）----
        self.emit(
            exec,
            "preparing",
            0.01,
            i18n::tr!("be.fw_log.dfu_service.stage_read_file"),
        );
        let image = load_image(&req.file)?;
        let image_crc32 = crate::crc::crc32(&image.bytes, 0);
        validation_warn(&image);
        self.emit(
            exec,
            "preparing",
            0.02,
            i18n::tr!(
                "be.fw_log.dfu_service.image_info",
                "name" => image.name,
                "bytes" => image.bytes.len(),
                "format" => image.format.as_str()
            ),
        );
        // ---- 2. 打开 USB DFU 设备 ----
        self.emit(
            exec,
            "opening",
            0.04,
            i18n::tr!("be.fw_log.dfu_service.stage_opening_device"),
        );
        let usb = crate::dfu_usb::open_dfu_device(req.device_id.as_deref())?;
        let info = usb.info().clone();
        let functional = usb.functional();
        let xfer = functional.xfer_size().clamp(1, 0xffff);
        let interface = info.interface_number;
        let memory = usb.memory().cloned();
        let options = crate::dfu::DfuOptions::default().with_xfer_size(xfer);
        if !functional.can_download {
            return Err(DfuError::Unsupported(i18n::tr!(
                "be.fw_log.dfu_service.cannot_download",
                "version" => functional.version_text()
            )));
        }
        let image_bytes = image.bytes.len();
        let image_format = image.format.as_str();
        let file_for_msg = req.file.display().to_string();

        if let Some(memory) = memory {
            // ================= DfuSe（STM32 / ArduPilot bootloader 主路径）=================
            let mut se = DfuSe::new(DfuDevice::new(usb, interface).with_options(options), memory)?;
            // 起始地址优先级：显式 override > HEX 自带地址（合法时）> 第一个可写段
            let mut start_source: &'static str = "first_writable";
            if let Some(addr) = req.start_address {
                se.set_start_address(addr).map_err(|e| {
                    DfuError::AddressRange(i18n::tr!(
                        "be.fw_log.dfu_service.invalid_start_override",
                        "e" => e
                    ))
                })?;
                start_source = "override";
            } else if image.format == ImageFormat::Hex
                && let Some(addr) = image.start_address
            {
                let writable = se
                    .memory()
                    .get_segment(addr)
                    .map(|s| s.writable)
                    .unwrap_or(false);
                if writable {
                    se.set_start_address(addr)?;
                    start_source = "hex";
                } else if addr == 0 {
                    // 无基址 HEX：落到第一个可写段（与上游 WebTools 行为一致）
                    start_source = "first_writable";
                } else {
                    return Err(DfuError::AddressRange(i18n::tr!(
                        "be.fw_log.dfu_service.hex_start_not_writable",
                        "addr" => format!("{addr:08x}"),
                        "summary" => se.memory().summary()
                    )));
                }
            }
            let start_address = se.start_address();
            // 设备声明 CanUpload=false 时无法回读：跳过校验并在报告里写明（不冒充已验证）
            let verify_skipped = if req.verify && !functional.can_upload {
                Some(i18n::tr!(
                    "be.fw_log.dfu_service.verify_skipped_no_upload_descriptor"
                ))
            } else {
                None
            };
            let do_verify = req.verify && functional.can_upload;
            let me = self.clone();
            let mut progress = move |p: DfuProgress| me.emit_progress(exec, p);
            let out = se.flash(
                &image.bytes,
                do_verify,
                req.leave,
                &self.cancel,
                &mut progress,
            )?;
            let elapsed_ms = t0.elapsed().as_millis() as u64;
            Ok(DfuReport {
                transport: DFU_TRANSPORT,
                device_id: info.id,
                vendor_id: info.vendor_id,
                product_id: info.product_id,
                product: info.product,
                serial: info.serial,
                interface_number: info.interface_number,
                interface_name: info.interface_name,
                mode: "dfuse",
                dfu_version: functional.version_text(),
                transfer_size: xfer,
                image_file: file_for_msg,
                image_format,
                image_bytes,
                image_crc32,
                start_address,
                start_source,
                erased_sectors: out.erased_sectors,
                erased_bytes: out.erased_bytes,
                verified: out.verified,
                verify_skipped,
                manifest: out.manifest.is_some(),
                manifest_outcome: out.manifest.map(|m| m.as_str()).unwrap_or("skipped"),
                elapsed_ms,
            })
        } else {
            // ================= 标准 DFU 1.1（非 DfuSe 设备，尽力支持）=================
            let mut dev = DfuDevice::new(usb, interface).with_options(options);
            let me = self.clone();
            let mut progress = move |p: DfuProgress| me.emit_progress(exec, p);
            let run = flash_standard(
                &mut dev,
                &image.bytes,
                functional.can_upload,
                req,
                &self.cancel,
                &mut progress,
            );
            let (verified, verify_skipped, manifest) = match run {
                Ok(v) => v,
                Err(e) => {
                    let _ = dev.abort_to_idle();
                    return Err(e);
                }
            };
            let elapsed_ms = t0.elapsed().as_millis() as u64;
            Ok(DfuReport {
                transport: DFU_TRANSPORT,
                device_id: info.id,
                vendor_id: info.vendor_id,
                product_id: info.product_id,
                product: info.product,
                serial: info.serial,
                interface_number: info.interface_number,
                interface_name: info.interface_name,
                mode: "standard",
                dfu_version: functional.version_text(),
                transfer_size: xfer,
                image_file: file_for_msg,
                image_format,
                image_bytes,
                image_crc32,
                start_address: 0,
                start_source: "standard",
                erased_sectors: 0,
                erased_bytes: 0,
                verified,
                verify_skipped,
                manifest: manifest.is_some(),
                manifest_outcome: manifest.map(|m| m.as_str()).unwrap_or("skipped"),
                elapsed_ms,
            })
        }
    }

    #[cfg(not(all(feature = "usb", not(target_os = "android"))))]
    fn flash_sync(
        self: &Arc<Self>,
        exec: u64,
        _req: &DfuFlashRequest,
    ) -> Result<DfuReport, DfuError> {
        self.emit(
            exec,
            "failed",
            1.0,
            i18n::tr!("be.fw_log.dfu_service.usb_backend_disabled"),
        );
        Err(DfuError::Unsupported(i18n::tr!(
            "be.fw_log.dfu_service.usb_backend_disabled_protocol"
        )))
    }
}

/// 标准 DFU 1.1 的写入/校验/离开。出错时由调用方 ABORT 回 IDLE。
#[cfg(all(feature = "usb", not(target_os = "android")))]
fn flash_standard(
    dev: &mut crate::dfu::DfuDevice<crate::dfu_usb::DfuUsbTransport>,
    image: &[u8],
    can_upload: bool,
    req: &DfuFlashRequest,
    cancel: &DfuCancel,
    progress: &mut dyn FnMut(DfuProgress),
) -> Result<(bool, Option<String>, Option<crate::dfu::ManifestOutcome>), DfuError> {
    dev.ensure_idle()?;
    dev.write_chunks(image, cancel, progress)?;
    let mut verified = false;
    let mut verify_skipped = None;
    if req.verify {
        if can_upload {
            cancel.check()?;
            let _ = dev.abort_to_idle();
            let got = dev.upload_blocks(image.len(), 0, cancel, progress)?;
            for (i, (&want, &have)) in image.iter().zip(got.iter()).enumerate() {
                if want != have {
                    return Err(DfuError::VerifyMismatch {
                        offset: i,
                        expected: want,
                        actual: have,
                    });
                }
            }
            if got.len() != image.len() {
                return Err(DfuError::Protocol(i18n::tr!(
                    "be.fw_log.dfu_service.readback_short",
                    "got" => got.len(),
                    "want" => image.len()
                )));
            }
            verified = true;
        } else {
            verify_skipped = Some(i18n::tr!("be.fw_log.dfu_service.verify_skipped_no_upload"));
        }
    }
    let manifest = if req.leave {
        cancel.check()?;
        let next_block = crate::dfu::DfuDevice::<crate::dfu_usb::DfuUsbTransport>::next_block(
            image.len(),
            dev.options().xfer_size,
        )?;
        progress(DfuProgress {
            stage: "manifesting",
            done: 0,
            total: 0,
            detail: i18n::tr!("be.fw_log.dfu_service.stage_manifesting"),
        });
        dev.download(next_block, &[])?;
        Some(dev.poll_manifest(cancel)?)
    } else {
        let _ = dev.abort_to_idle();
        None
    };
    Ok((verified, verify_skipped, manifest))
}

/// `.bin` 镜像大小与常见 STM32 bootloader 区域差异的提示（只 log，不拦截）。
#[cfg(all(feature = "usb", not(target_os = "android")))]
fn validation_warn(image: &crate::dfu_image::FirmwareImage) {
    if image.bytes.len() > 128 * 1024 {
        tracing::warn!(
            bytes = image.bytes.len(),
            name = %image.name,
            "DFU image is larger than 128 KiB: make sure a bootloader, not the main firmware, is selected"
        );
    }
}

/// 是否编译进了真实 USB 后端（`usb` feature）。
pub fn usb_available() -> bool {
    cfg!(all(feature = "usb", not(target_os = "android")))
}

/// 列出当前在线 USB DFU 接口（JSON 形式，直接进 `GET /firmware/dfu/devices` 的 `devices`）。
/// 没有 DFU 接口时返回空 Vec（成功）；USB 后端未编译或枚举失败时返回 Err。
pub fn list_dfu_devices() -> Result<Vec<serde_json::Value>, DfuError> {
    #[cfg(all(feature = "usb", not(target_os = "android")))]
    {
        let list = crate::dfu_usb::list_dfu_devices()?;
        Ok(list
            .into_iter()
            .filter_map(|d| serde_json::to_value(d).ok())
            .collect())
    }
    #[cfg(not(all(feature = "usb", not(target_os = "android"))))]
    {
        Err(DfuError::Unsupported(i18n::tr!(
            "be.fw_log.dfu_service.usb_backend_disabled"
        )))
    }
}
