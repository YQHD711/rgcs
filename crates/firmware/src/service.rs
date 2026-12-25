//! 刷写编排：把「下载 / 进 BL / 擦 / 写 / 校验 / 重启」串成一次可观察、可取消的任务。
//!
//! ## 两个关键决定
//!
//! 1. **刷写全程是同步 I/O + `spawn_blocking`**。原因见 `bl.rs` 头注释：
//!    tokio-serial 在 Windows 上的一次往返是 30 ms，而阻塞读是 1.0 ms；
//!    同一个固件：uploader.py 21.9 s，异步实现 205 s。刷写是独占串口的批处理，
//!    异步在这里只收税不办事。
//! 2. **重试粒度是整轮**（重新擦除 + 从 0 写）。bootloader 的写地址只前进，
//!    没有回退命令；块级重发会把后面写错位。
//!
//! 对外仍然是 async 接口（`flash()` / `download()`），因为调用方是 axum handler。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::broadcast;
use tracing::{info, warn};

use crate::apj::Apj;
use crate::bl::{BlError, BlInfo, Bootloader};
use crate::crc::flash_crc;
use crate::port;
use crate::source::{DlError, Downloaded, Downloader};

/// 刷写阶段。字符串是**对外契约**（`firmware.progress` 的 `stage`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlashStage {
    Idle,
    Downloading,
    Preparing,
    EnterBootloader,
    Identifying,
    Erasing,
    Programming,
    Verifying,
    Rebooting,
    Done,
    Failed,
    Cancelled,
}

impl FlashStage {
    pub fn as_str(self) -> &'static str {
        match self {
            FlashStage::Idle => "idle",
            FlashStage::Downloading => "downloading",
            FlashStage::Preparing => "preparing",
            FlashStage::EnterBootloader => "enter_bootloader",
            FlashStage::Identifying => "identifying",
            FlashStage::Erasing => "erasing",
            FlashStage::Programming => "programming",
            FlashStage::Verifying => "verifying",
            FlashStage::Rebooting => "rebooting",
            FlashStage::Done => "done",
            FlashStage::Failed => "failed",
            FlashStage::Cancelled => "cancelled",
        }
    }

    pub fn base(self) -> f64 {
        match self {
            FlashStage::Idle => 0.0,
            FlashStage::Downloading => 0.0,
            FlashStage::Preparing => 0.15,
            FlashStage::EnterBootloader => 0.20,
            FlashStage::Identifying => 0.23,
            FlashStage::Erasing => 0.28,
            FlashStage::Programming => 0.45,
            FlashStage::Verifying => 0.92,
            FlashStage::Rebooting => 0.98,
            FlashStage::Done => 1.0,
            FlashStage::Failed => 1.0,
            FlashStage::Cancelled => 1.0,
        }
    }

    pub fn span(self) -> f64 {
        match self {
            FlashStage::Downloading => 0.15,
            FlashStage::Erasing => 0.17,
            FlashStage::Programming => 0.47,
            FlashStage::Verifying => 0.06,
            FlashStage::Preparing => 0.05,
            _ => 0.02,
        }
    }
}

/// 一帧进度。序列化后进 `firmware.progress` 的 `data`。
#[derive(Debug, Clone, Serialize)]
pub struct StageEvent {
    pub execution: u64,
    pub stage: &'static str,
    pub progress: f64,
    pub detail: String,
    pub bytes: u64,
    pub total: u64,
}

#[derive(Debug, Clone)]
pub struct FlashRequest {
    pub port: String,
    pub baud: u32,
    pub file: PathBuf,
    pub board_id: Option<u32>,
    pub force: bool,
    pub full_erase: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlashReport {
    pub ok: bool,
    pub port: String,
    pub board_id: u32,
    pub bl_rev: u8,
    pub board_rev: u32,
    pub flash_size: u32,
    pub image_bytes: usize,
    pub crc: u32,
    pub elapsed_ms: u64,
    pub erased_full: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum FlashError {
    #[error("{0}")]
    Bl(#[from] BlError),
    #[error("{0}")]
    Dl(#[from] DlError),
    #[error("{}", i18n::tr!("be.fw_log.service.err_no_file", "detail" => .0))]
    NoFile(String),
    #[error("{}", i18n::tr!("be.fw_log.service.err_apj", "detail" => .0))]
    Apj(String),
    #[error(
        "{}",
        i18n::tr!("be.fw_log.service.err_port", "port" => port, "msg" => msg)
    )]
    Port { port: String, msg: String },
    #[error("{}", i18n::tr!("be.fw_log.service.err_busy", "id" => .0))]
    Busy(u64),
    #[error("{}", i18n::tr!("be.fw_log.service.err_unknown_board"))]
    UnknownBoard,
}

struct Inner {
    stage: FlashStage,
    execution: u64,
    detail: String,
    progress: f64,
    last_report: Option<FlashReport>,
}

pub struct FirmwareService {
    dl: Downloader,
    inner: std::sync::Mutex<Inner>,
    cancel: AtomicBool,
    busy: AtomicBool,
    events: broadcast::Sender<StageEvent>,
}

impl FirmwareService {
    pub fn new(dl: Downloader) -> Arc<Self> {
        let (events, _) = broadcast::channel(256);
        Arc::new(Self {
            dl,
            inner: std::sync::Mutex::new(Inner {
                stage: FlashStage::Idle,
                execution: 0,
                detail: String::new(),
                progress: 0.0,
                last_report: None,
            }),
            cancel: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            events,
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<StageEvent> {
        self.events.subscribe()
    }

    pub fn downloader(&self) -> &Downloader {
        &self.dl
    }

    pub fn status_json(&self) -> serde_json::Value {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::json!({
            "execution": g.execution,
            "stage": g.stage.as_str(),
            "progress": g.progress,
            "detail": g.detail,
            "busy": self.busy.load(Ordering::Relaxed),
            "cancel_requested": self.cancel.load(Ordering::Relaxed),
            "last_report": g.last_report,
            "cache_dir": self.dl.cache_dir().display().to_string(),
            "mirrors": self.dl.cfg().mirrors.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            "concurrency": self.dl.cfg().concurrency,
        })
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn emit(&self, execution: u64, stage: FlashStage, progress: f64, detail: String) {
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
            stage: stage.as_str(),
            progress,
            detail,
            bytes: 0,
            total: 0,
        });
    }

    fn emit_bytes(&self, execution: u64, stage: FlashStage, done: u64, total: u64, detail: String) {
        let frac = if total == 0 {
            0.0
        } else {
            done as f64 / total as f64
        };
        let progress = (stage.base() + stage.span() * frac).clamp(0.0, 1.0);
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.stage = stage;
            g.execution = execution;
            g.progress = progress;
            g.detail = detail.clone();
        }
        let _ = self.events.send(StageEvent {
            execution,
            stage: stage.as_str(),
            progress,
            detail,
            bytes: done,
            total,
        });
    }

    /// 下载固件到缓存（同步下载器跑在 spawn_blocking 上）。
    pub async fn download(self: &Arc<Self>, url: &str) -> Result<Downloaded, FlashError> {
        if self.busy.swap(true, Ordering::SeqCst) {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            return Err(FlashError::Busy(g.execution));
        }
        self.cancel.store(false, Ordering::Relaxed);
        let exec = crate::next_execution();
        self.emit(
            exec,
            FlashStage::Downloading,
            0.0,
            i18n::tr!("be.fw_log.service.stage_download_start"),
        );

        let me = self.clone();
        let url_s = url.to_string();
        let out = tokio::task::spawn_blocking(move || {
            let mut last = Instant::now();
            let mut last_pct = -1i64;
            let worker = me.clone();
            let mut progress = move |done: u64, total: u64| {
                if last.elapsed() < Duration::from_millis(80) {
                    return;
                }
                last = Instant::now();
                let pct = done.saturating_mul(100).checked_div(total).unwrap_or(0) as i64;
                if pct == last_pct {
                    return;
                }
                last_pct = pct;
                worker.emit_bytes(
                    exec,
                    FlashStage::Downloading,
                    done,
                    total,
                    if total == 0 {
                        i18n::tr!("be.fw_log.service.downloaded", "bytes" => human(done))
                    } else {
                        format!("{}/{}", human(done), human(total))
                    },
                );
            };
            let cancel_guard = || me.cancelled();
            me.dl.fetch(&url_s, &mut progress, &cancel_guard)
        })
        .await;

        self.busy.store(false, Ordering::SeqCst);
        match out {
            Ok(Ok(d)) => {
                let msg = if d.from_cache {
                    i18n::tr!(
                        "be.fw_log.service.cache_hit",
                        "path" => short_path(&d.path),
                        "size" => human(d.bytes)
                    )
                } else {
                    i18n::tr!(
                        "be.fw_log.service.download_done",
                        "path" => short_path(&d.path),
                        "size" => human(d.bytes),
                        "speed" => format!(
                            "{:.0}",
                            d.bytes as f64 / 1024.0 / (d.elapsed_ms.max(1) as f64 / 1000.0)
                        ),
                        "source" => d.source
                    )
                };
                self.emit(exec, FlashStage::Idle, 1.0, msg);
                Ok(d)
            }
            Ok(Err(e)) => {
                self.emit(
                    exec,
                    FlashStage::Failed,
                    1.0,
                    i18n::tr!("be.fw_log.service.download_failed", "e" => e),
                );
                Err(FlashError::Dl(e))
            }
            Err(e) => {
                let msg = i18n::tr!("be.fw_log.service.download_task_failed", "e" => e);
                self.emit(exec, FlashStage::Failed, 1.0, msg.clone());
                Err(FlashError::Dl(DlError::Io(msg)))
            }
        }
    }

    /// 刷写。**调用方负责先停掉 MAVLink 链路、释放串口**（server 层做）。
    pub async fn flash(self: &Arc<Self>, req: FlashRequest) -> Result<FlashReport, FlashError> {
        if self.busy.swap(true, Ordering::SeqCst) {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            return Err(FlashError::Busy(g.execution));
        }
        self.cancel.store(false, Ordering::Relaxed);
        let exec = crate::next_execution();
        let me = self.clone();
        let out = tokio::task::spawn_blocking(move || me.flash_sync(exec, &req)).await;
        self.busy.store(false, Ordering::SeqCst);
        let r = match out {
            Ok(r) => r,
            Err(e) => Err(FlashError::Port {
                port: String::new(),
                msg: i18n::tr!("be.fw_log.service.flash_thread_failed", "e" => e),
            }),
        };
        match &r {
            Ok(rep) => {
                self.emit(
                    exec,
                    FlashStage::Done,
                    1.0,
                    i18n::tr!(
                        "be.fw_log.service.flash_ok",
                        "board" => rep.board_id,
                        "size" => human(rep.image_bytes as u64),
                        "crc" => format!("{:08x}", rep.crc),
                        "secs" => format!("{:.1}", rep.elapsed_ms as f64 / 1000.0)
                    ),
                );
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.last_report = Some(rep.clone());
            }
            Err(FlashError::Bl(BlError::Cancelled)) => {
                self.emit(
                    exec,
                    FlashStage::Cancelled,
                    1.0,
                    i18n::tr!("be.fw_log.service.cancelled"),
                );
            }
            Err(e) => self.emit(
                exec,
                FlashStage::Failed,
                1.0,
                i18n::tr!("be.fw_log.service.flash_failed", "e" => e),
            ),
        }
        r
    }

    /// 同步刷写（跑在 spawn_blocking 线程）。
    fn flash_sync(&self, exec: u64, req: &FlashRequest) -> Result<FlashReport, FlashError> {
        let t0 = Instant::now();
        // ---- 1. 读固件 ----
        self.emit(
            exec,
            FlashStage::Preparing,
            FlashStage::Preparing.base(),
            i18n::tr!("be.fw_log.service.stage_read_firmware"),
        );
        let path = &req.file;
        if !path.is_file() {
            return Err(FlashError::NoFile(path.display().to_string()));
        }
        let ext = path
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let bytes = std::fs::read(path)
            .map_err(|e| FlashError::NoFile(format!("{}: {e}", path.display())))?;
        let (image, file_board) = if ext == "apj" || ext == "px4" || looks_like_json(&bytes) {
            let a = Apj::parse(&bytes).map_err(|e| FlashError::Apj(e.to_string()))?;
            let bid = a.board_id();
            (a.image, bid)
        } else if ext == "bin" || ext == "hex" {
            (bytes, None)
        } else {
            return Err(FlashError::Apj(i18n::tr!(
                "be.fw_log.service.unknown_ext",
                "ext" => ext
            )));
        };
        if image.is_empty() {
            return Err(FlashError::Apj(i18n::tr!("be.fw_log.service.image_empty")));
        }
        let expect_board = req.board_id.or(file_board);

        // ---- 2-3. 找 bootloader 并握手 ----
        let before: Vec<String> = transport::list_serial_ports()
            .into_iter()
            .filter(|p| p.kind == "usb")
            .map(|p| p.name)
            .collect();
        let (mut bl, used_port) = self.open_bootloader(exec, req, &before)?;

        // ---- 4. 识别 ----
        self.emit(
            exec,
            FlashStage::Identifying,
            FlashStage::Identifying.base(),
            i18n::tr!("be.fw_log.service.stage_read_bl_info"),
        );
        let info: BlInfo = bl.identify()?;
        info!(
            board_id = info.board_id,
            bl_rev = info.bl_rev,
            flash = info.flash_size,
            "Bootloader identified"
        );

        // ---- 5. 校验型号（擦除之前）----
        validate_board(&info, expect_board, req.force)?;
        if image.len() as u32 > info.flash_size {
            return Err(FlashError::Bl(BlError::TooLarge {
                image: image.len(),
                flash: info.flash_size,
            }));
        }

        // ---- 6-8. 擦 → 写 → 校验：整轮重试 2 次 ----
        let expect_crc = flash_crc(&image, info.flash_size);
        let total = image.len();
        let mut last_err: Option<FlashError> = None;
        for round in 1..=2u32 {
            if self.cancelled() {
                return Err(FlashError::Bl(BlError::Cancelled));
            }
            self.emit(
                exec,
                FlashStage::Erasing,
                FlashStage::Erasing.base(),
                if round == 1 {
                    i18n::tr!("be.fw_log.service.stage_erase")
                } else {
                    i18n::tr!(
                        "be.fw_log.service.erase_retry",
                        "round" => round,
                        "prev" => last_err.as_ref().map(|e| e.to_string()).unwrap_or_default()
                    )
                },
            );
            if let Err(e) = bl.erase(req.full_erase) {
                last_err = Some(FlashError::Bl(e));
                continue;
            }
            self.emit(
                exec,
                FlashStage::Erasing,
                FlashStage::Erasing.base() + FlashStage::Erasing.span(),
                i18n::tr!("be.fw_log.service.erase_done"),
            );

            let mut last = Instant::now();
            let mut last_bytes = 0usize;
            let mut cb = |done: usize, _t: usize| {
                if done < total
                    && last.elapsed() < Duration::from_millis(80)
                    && done - last_bytes < 32 * 1024
                {
                    return;
                }
                last = Instant::now();
                last_bytes = done;
                self.emit_bytes(
                    exec,
                    FlashStage::Programming,
                    done as u64,
                    total as u64,
                    i18n::tr!(
                        "be.fw_log.service.programming",
                        "done" => human(done as u64),
                        "total" => human(total as u64)
                    ),
                );
            };
            let mut cancel = || self.cancelled();
            let r = bl.program(&image, &mut cb, &mut cancel);
            drop(cb);
            if let Err(e) = r {
                last_err = Some(FlashError::Bl(e));
                continue;
            }

            self.emit(
                exec,
                FlashStage::Verifying,
                FlashStage::Verifying.base(),
                i18n::tr!(
                    "be.fw_log.service.verifying_crc",
                    "crc" => format!("{expect_crc:08x}")
                ),
            );
            match bl.verify(expect_crc, Duration::from_secs(30)) {
                Ok(_) => {
                    last_err = None;
                    break;
                }
                Err(e) => last_err = Some(FlashError::Bl(e)),
            }
        }
        if let Some(e) = last_err {
            return Err(e);
        }

        // ---- 9. 重启 ----
        self.emit(
            exec,
            FlashStage::Rebooting,
            FlashStage::Rebooting.base(),
            i18n::tr!("be.fw_log.service.stage_rebooting"),
        );
        let _ = bl.boot();
        drop(bl);

        Ok(FlashReport {
            ok: true,
            port: used_port,
            board_id: info.board_id,
            bl_rev: info.bl_rev,
            board_rev: info.board_rev,
            flash_size: info.flash_size,
            image_bytes: image.len(),
            crc: expect_crc,
            elapsed_ms: t0.elapsed().as_millis() as u64,
            erased_full: req.full_erase,
        })
    }

    /// 找 bootloader：轮询候选端口，直到某个口 `GET_SYNC` 成功。
    fn open_bootloader(
        &self,
        exec: u64,
        req: &FlashRequest,
        before: &[String],
    ) -> Result<(Bootloader<Box<dyn port::Port>>, String), FlashError> {
        // 20 轮 × 0.5 s ≈ 10 s：实测从发 246 到 bootloader 重新枚举不到 1 s
        const ROUNDS: u32 = 20;
        for round in 1..=ROUNDS {
            if self.cancelled() {
                return Err(FlashError::Bl(BlError::Cancelled));
            }
            let mut cands: Vec<String> = vec![req.port.clone()];
            let mut usb: Vec<String> = transport::list_serial_ports()
                .into_iter()
                // 只要 USB：Windows 上蓝牙 SPP 口报的是 "unknown"，把它们放进候选
                // 会让每轮都去开 7 个蓝牙口（每个 3–5 s），一轮就 20 s 以上。
                .filter(|p| p.kind == "usb")
                .map(|p| p.name)
                .collect();
            usb.sort_by_key(|n| u8::from(before.contains(n)));
            for n in usb {
                if !cands.contains(&n) {
                    cands.push(n);
                }
            }
            for c in &cands {
                let Ok(io) = port::open(c, req.baud) else {
                    continue;
                };
                let mut bl = Bootloader::new(io);
                if bl.sync(2).is_ok() {
                    info!(port = %c, round, "Bootloader handshake complete");
                    self.emit(
                        exec,
                        FlashStage::EnterBootloader,
                        FlashStage::EnterBootloader.base() + 0.02,
                        i18n::tr!("be.fw_log.service.connected_to_bl", "port" => c),
                    );
                    return Ok((bl, c.clone()));
                }
            }
            self.emit_bytes(
                exec,
                FlashStage::EnterBootloader,
                round as u64,
                ROUNDS as u64,
                i18n::tr!(
                    "be.fw_log.service.waiting_bl",
                    "round" => round,
                    "count" => cands.len()
                ),
            );
            std::thread::sleep(Duration::from_millis(500));
        }
        Err(FlashError::Port {
            port: req.port.clone(),
            msg: i18n::tr!(
                "be.fw_log.service.bl_not_found",
                "secs" => ROUNDS / 2
            ),
        })
    }
}

fn validate_board(info: &BlInfo, expect: Option<u32>, force: bool) -> Result<(), FlashError> {
    match (expect, force) {
        (Some(e), _) if e == info.board_id => Ok(()),
        (Some(e), true) => {
            warn!(
                expect = e,
                actual = info.board_id,
                "Board ID mismatch, but the user requested a forced flash"
            );
            Ok(())
        }
        (Some(e), false) => Err(FlashError::Bl(BlError::BoardMismatch {
            actual: info.board_id,
            expected: e,
        })),
        (None, true) => Ok(()),
        (None, false) => Err(FlashError::UnknownBoard),
    }
}

fn looks_like_json(b: &[u8]) -> bool {
    let head: Vec<u8> = b
        .iter()
        .copied()
        .skip_while(|c| c.is_ascii_whitespace())
        .take(4)
        .collect();
    String::from_utf8_lossy(&head).starts_with('{')
}

pub fn human(n: u64) -> String {
    if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / 1024.0 / 1024.0)
    } else if n >= 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

fn short_path(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| p.display().to_string())
}

/// 固件子系统在 server / gcsd 之间共享的那一份：服务 + 索引缓存。
pub struct FirmwareState {
    pub service: Arc<FirmwareService>,
    manifest: std::sync::Mutex<Option<crate::manifest::Manifest>>,
    pub manifest_path: PathBuf,
    pub manifest_url: String,
}

impl std::fmt::Debug for FirmwareState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FirmwareState")
            .field("manifest_path", &self.manifest_path)
            .field("manifest_url", &self.manifest_url)
            .finish_non_exhaustive()
    }
}

impl FirmwareState {
    pub const DEFAULT_MANIFEST_URL: &'static str =
        "https://firmware.ardupilot.org/manifest.json.gz";

    pub fn new(
        service: Arc<FirmwareService>,
        manifest_path: PathBuf,
        manifest_url: Option<String>,
    ) -> Arc<Self> {
        let st = Arc::new(Self {
            service,
            manifest: std::sync::Mutex::new(None),
            manifest_path,
            manifest_url: manifest_url.unwrap_or_else(|| Self::DEFAULT_MANIFEST_URL.to_string()),
        });
        if let Ok(m) = crate::manifest::Manifest::from_path(&st.manifest_path) {
            info!(entries = m.len(), path = %st.manifest_path.display(), "Firmware manifest cache loaded");
            *st.manifest.lock().unwrap_or_else(|e| e.into_inner()) = Some(m);
        }
        st
    }

    pub fn manifest(&self) -> Option<crate::manifest::Manifest> {
        self.manifest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_manifest(&self, m: crate::manifest::Manifest) {
        if let Err(e) = std::fs::write(
            &self.manifest_path,
            serde_json::to_vec(&m.to_json()).unwrap_or_default(),
        ) {
            warn!(error = %e, path = %self.manifest_path.display(), "Failed to write the firmware manifest to disk (still usable in memory)");
        }
        *self.manifest.lock().unwrap_or_else(|e| e.into_inner()) = Some(m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{MockCfg, spawn};
    use std::sync::atomic::Ordering;

    /// 端到端：mock bootloader 上跑完 擦→写→CRC→重启。
    #[test]
    fn full_flash_against_mock_bootloader() {
        let cfg = MockCfg {
            board_id: 9,
            bl_rev: 5,
            flash_size: 4096,
            boot_noise: 128,
            fail_prog_at: 0,
        };
        let (host, stats, flash) = spawn(cfg);
        let mut bl = Bootloader::new(host);
        bl.sync(20).expect("sync must swallow power-on noise");
        let info = bl.identify().unwrap();
        assert_eq!(info.board_id, 9);
        assert_eq!(info.flash_size, 4096);
        bl.erase(false).unwrap();
        let image: Vec<u8> = (0..3000u32).map(|i| (i % 251) as u8).collect();
        let mut last = 0usize;
        let mut no_cancel = || false;
        bl.program(&image, &mut |d, _t| last = d, &mut no_cancel)
            .unwrap();
        assert_eq!(last, image.len());
        let expect = flash_crc(&image, info.flash_size);
        assert_eq!(bl.verify(expect, Duration::from_secs(5)).unwrap(), expect);
        bl.boot().unwrap();
        let flash = flash.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(stats.erased.load(Ordering::Relaxed));
        assert!(stats.booted.load(Ordering::Relaxed));
        assert_eq!(&flash[..image.len()], &image[..]);
        assert!(flash[image.len()..].iter().all(|b| *b == 0xFF));
    }

    /// **单块失败必须立刻返回**；「整轮重来」能恢复。
    #[test]
    fn prog_failure_fails_fast_and_round_restart_recovers() {
        let image = vec![0x5Au8; 1024];
        let cfg = MockCfg {
            board_id: 9,
            bl_rev: 5,
            flash_size: 2048,
            boot_noise: 0,
            fail_prog_at: 3,
        };
        let (host, _stats, _flash) = spawn(cfg);
        let mut bl = Bootloader::new(host);
        bl.sync(10).unwrap();
        bl.erase(false).unwrap();
        let mut no_cancel = || false;
        let err = bl
            .program(&image, &mut |_, _| {}, &mut no_cancel)
            .expect_err("a block failure must be returned verbatim");
        assert!(
            matches!(err, BlError::Rejected { .. }),
            "expected Rejected: {err:?}"
        );

        // 第二轮：新的设备（模拟重新枚举）→ 擦 → 从头写 → CRC 必须匹配
        let cfg = MockCfg {
            board_id: 9,
            bl_rev: 5,
            flash_size: 2048,
            boot_noise: 0,
            fail_prog_at: 0,
        };
        let (host, _stats, flash) = spawn(cfg);
        let mut bl = Bootloader::new(host);
        bl.sync(10).unwrap();
        bl.erase(false).unwrap();
        bl.program(&image, &mut |_, _| {}, &mut no_cancel).unwrap();
        let expect = flash_crc(&image, 2048);
        assert_eq!(bl.read_crc(Duration::from_secs(5)).unwrap(), expect);
        drop(bl);
        let copy = flash.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(&copy[..image.len()], &image[..]);
    }

    #[test]
    fn board_mismatch_rejected_without_force() {
        let info = BlInfo {
            bl_rev: 5,
            board_id: 9,
            board_rev: 0,
            flash_size: 2048,
        };
        assert!(validate_board(&info, Some(9), false).is_ok());
        assert!(validate_board(&info, Some(10), false).is_err());
        assert!(validate_board(&info, Some(10), true).is_ok());
        assert!(validate_board(&info, None, false).is_err());
        assert!(validate_board(&info, None, true).is_ok());
    }

    #[test]
    fn stage_progress_is_monotonic() {
        let order = [
            FlashStage::Preparing,
            FlashStage::EnterBootloader,
            FlashStage::Identifying,
            FlashStage::Erasing,
            FlashStage::Programming,
            FlashStage::Verifying,
            FlashStage::Rebooting,
        ];
        let mut prev = -1.0;
        for s in order {
            assert!(
                s.base() > prev,
                "progress for {} did not increase",
                s.as_str()
            );
            prev = s.base();
        }
        assert!((FlashStage::Done.base() - 1.0).abs() < 1e-9);
    }
}
