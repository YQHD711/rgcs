//! 机载日志下载：MAVLink 的 LOG_REQUEST_LIST / LOG_ENTRY / LOG_REQUEST_DATA / LOG_DATA。
//!
//! ## 为什么用这套协议而不是厂商私有通道
//!
//! ArduPilot 与 PX4 **都实现**这套 LOG_* 传输协议（PX4 的 .ulg 也是这么传下来的，
//! QGC 和 Mission Planner 都走它）。所以一份实现同时覆盖两个固件，而且下载到的
//! 字节与 MP/QGC 下载到的**逐字节一致**（不解压、不转换、不改名）。
//!
//! ## 一条下载的生命周期
//!
//! 1. LOG_REQUEST_LIST(0, 0xffff) -> 飞控逐条回 LOG_ENTRY（id/size/time_utc/num_logs）；
//!    收齐 num_logs 条或静默 2 秒就收工（超时要报"列表不完整"，不能假装完整）。
//! 2. 用户选一条 -> LOG_REQUEST_DATA(id, ofs, 90)，飞控回 LOG_DATA（最多 90 字节）；
//!    收到就请求下一段，**一次只允许一段在飞**。
//! 3. 同一段 400 ms 没回 -> 重发（最多 8 次），仍不回就报超时并放弃。
//! 4. 落盘扩展名由**首包魔数**决定（ULog / DataFlash），不靠飞控自报。
//!
//! ## 踩过的坑（写在这里比写在 commit 里有用）
//!
//! * LOG_DATA 的 count 是 u8（最多 90），LOG_REQUEST_DATA 的 count 是 u32。
//!   请求里写 255 时，固件是截到 90 还是照给 255，版本之间不一致。
//! * ofs 必须**连续**。重传会让同一条 LOG_DATA 来两次；直接 append 会让文件里
//!   出现重复字节，总长度对不上 size，解析时报"末尾截断"（一个假故障）。
//! * size 是飞控的估计值，可能差几字节。所以用 ofs >= size 结束，而不是等
//!   count == 0（两者谁先到取决于固件）。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mav_core::MavMessage;
use mav_core::mavlink::dialects::all::*;
use server::frames::{Frame, LogEntry};
use server::hub::Hub;
use server::log_remote::LogRemoteCmd;
use tracing::{debug, info, warn};

/// 一次请求/响应的载荷长度。LOG_DATA.data 是 [u8; 90]，所以 90 是硬上限。
const CHUNK: u32 = 90;
/// 列表阶段的静默超时：飞控这么久不回新条目就收工。
const LIST_TIMEOUT: Duration = Duration::from_secs(2);
/// 单段重传超时。400 ms 是 MP 的取值量级；再短会在低速数传上疯狂重传。
const CHUNK_TIMEOUT: Duration = Duration::from_millis(400);

/// 给 MAVFTP 的开门时间：到点还没 open 成功就回退 LOG_REQUEST_DATA。
/// 飞控不支持 MAVFTP（或被别的 GCS 占着会话）时不会回 ACK，只能靠超时。
const FTP_TRY: Duration = Duration::from_millis(5000);

/// MAVFTP 的空闲超时：这么久没收到任何回包就重发当前这一段。
/// 一个 burst 是 8 KB（≈34 个包），USB 上几十毫秒就能传完；
/// 但走 SiK 电台排队会到秒级（QGC 用的是 3 s），取 1.5 s 折中。
const FTP_IDLE: Duration = Duration::from_millis(1500);
/// 同一段最多重发几次。8 次 × 400 ms ≈ 3.2 秒，够一次丢包恢复。
const MAX_RETRY: u32 = 8;
/// 单份日志的体积上限（先收在内存里再落盘）。
const MAX_LOG_BYTES: u32 = 300 * 1024 * 1024;
/// 进度帧的最小间隔：每 90 字节发一帧会把 WS 打满。
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

/// 一次 `RemoveFile` 等应答的超时（QGC 的 ack 超时是 1 s，这里略放宽）。
const ERASE_TIMEOUT: Duration = Duration::from_millis(1500);
/// 删除请求最多重发几次。重发用**同一个 seq**：ArduPilot 对重复的
/// (seq, session) 会把上一条应答原样重发，不会把删除做两遍。
const ERASE_MAX_RETRY: u32 = 3;
/// 删除请求的 seq（固定值即可：同一时刻只有一个删除在途，重发也复用它）。
const ERASE_SEQ: u16 = 1;

/// 单页 LIST 等待时间，超时后重发同一请求。
const LIST_DEADLINE: Duration = Duration::from_millis(800);

/// 每包打一条 hex 日志（诊断用）。
///
/// **只在启动时读一次环境变量**：老写法在 `on_message` 里对每个包调
/// `std::env::var`（加锁 + 分配 String），而下载一个 3 MB 日志要过一万多个包。
fn ftp_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("RGCS_FTP_DEBUG").is_ok())
}

/// 飞控报的一条日志。
#[derive(Debug, Clone, Copy)]
struct Entry {
    id: u16,
    size: u32,
    time_utc: u32,
    last: bool,
}

struct Listing {
    last_msg: Instant,
    got: Vec<Entry>,
    /// 飞控在 LOG_ENTRY 里报的总条数（num_logs）。None = 还一条都没收到。
    expected: Option<u16>,
}

struct Download {
    id: u16,
    size: u32,
    time_utc: u32,
    /// 下一段要请求的偏移，也等于已收到的字节数。
    ofs: u32,
    buf: Vec<u8>,
    retries: u32,
    last_req: Instant,
    last_progress: Instant,
}

/// 机载日志传输状态机。由链路任务独占持有（不需要锁）。
pub struct LogTransfer {
    out: tokio::sync::mpsc::Sender<MavMessage>,
    hub: Arc<Hub>,
    dir: PathBuf,
    sysid: u8,
    entries: Vec<Entry>,
    listing: Option<Listing>,
    download: Option<Download>,
    /// MAVFTP 下载。**优先于** LOG_REQUEST_DATA：同一条链路上快一个数量级。
    ftp: Option<crate::mavftp::FtpDownload>,
    /// 正在试 MAVFTP 的那条日志的元数据（回退时要用来建 legacy 状态）
    ftp_meta: Option<(u16, u32, u32)>,
    /// 正在下载的 MAVFTP 路径。
    /// **报错时要说真话**：PX4 的路径是 `@MAV_LOG/<日期>/<文件>.ulg`，
    /// 老代码把它硬编码成 `/APM/LOGS/<id>.BIN` 写进错误消息，会把人带偏。
    ftp_path: Option<String>,
    /// 是否在等 RESET 的应答（到了才发 OPEN —— PX4 不接受连发两条）
    ftp_need_open: bool,
    /// MAVFTP 的打开超时点：到点还没 open 成功就回退
    ftp_deadline: Option<Instant>,
    ftp_last_progress: Instant,
    /// 下载开始时刻（用来在结束时打印实测吞吐，现场判断快慢用）
    ftp_started: Instant,
    /// PX4 的「按 size 找路径」状态（ArduPilot 不需要，直接 /APM/LOGS/<id>.BIN）
    resolve: Option<Resolve>,
    /// PX4 的 id → 真实路径。**PX4 的 LOG_ENTRY.size 与 dirent 的 size 对不上**
    /// （实测 890360 vs 574861），所以只能靠 MAVFTP 遍历目录拿到真实路径，
    /// 再按遍历顺序编号 —— 下载时直接查这张表。
    px4_paths: std::collections::HashMap<u16, String>,
    /// 正在进行的机载日志删除（MAVFTP RemoveFile）。同一时刻只允许一个。
    erase: Option<Erase>,
}

/// 一次 `RemoveFile` 请求的状态：路径 + 超时重传。
struct Erase {
    id: u16,
    path: String,
    sent_at: Instant,
    retries: u32,
}

/// PX4 的日志文件名是时间（`22_46_43.ulg`），与 `LOG_ENTRY.id` **没有对应关系**，
/// 所以只能列目录、按大小匹配。`LOG_ENTRY` 里给了 size，而目录项里也带 size ——
/// 用 size 匹配是唯一稳的判据（文件名对不上、顺序也不保证）。
struct Resolve {
    /// true = 这次遍历是为了**生成列表**；false = 为了给某条日志找路径
    for_list: bool,
    want_size: u32,
    seq: u16,
    raw: Vec<u8>,
    deadline: Instant,
    offset: u32,
    retries: u8,
    /// 待遍历的日期目录（`@MAV_LOG` 下的子目录名）
    dirs: Vec<String>,
    idx: usize,
    /// 0 = 刚列完根目录；1 = 正在逐个日期目录找文件
    stage: u8,
    /// 见过的文件大小（报错时带出来，省得再猜一轮）
    seen: Vec<u32>,
    /// 列表模式下收集到的文件：(完整路径, 字节数)
    files: Vec<(String, u32)>,
}

impl LogTransfer {
    pub fn new(out: tokio::sync::mpsc::Sender<MavMessage>, hub: Arc<Hub>, dir: PathBuf) -> Self {
        Self {
            out,
            hub,
            dir,
            sysid: 1,
            entries: Vec::new(),
            listing: None,
            download: None,
            ftp: None,
            ftp_meta: None,
            ftp_path: None,
            ftp_need_open: false,
            ftp_deadline: None,
            ftp_last_progress: Instant::now(),
            ftp_started: Instant::now(),
            resolve: None,
            px4_paths: std::collections::HashMap::new(),
            erase: None,
        }
    }

    /// 从 HEARTBEAT 学目标 sysid（与 command_link 同一套约定）。
    pub fn set_sysid(&mut self, id: u8) {
        self.sysid = id;
    }

    /// 处理一条来自 server 的命令。
    pub async fn submit(&mut self, cmd: LogRemoteCmd) {
        match cmd {
            LogRemoteCmd::List => {
                if self.download.is_some() || self.ftp.is_some() || self.resolve.is_some() {
                    self.log_error("busy", &i18n::tr!("be.gcsd.log_link.busy_downloading"));
                    return;
                }
                if self.erase.is_some() {
                    self.log_error("busy", &i18n::tr!("be.gcsd.log_link.busy_erasing_for_list"));
                    return;
                }
                self.entries.clear();
                if self.hub.vehicle_autopilot() == Some(12) {
                    // PX4：LOG_REQUEST_LIST 的 size 与真实文件大小对不上，
                    // 列表直接用 MAVFTP 遍历 @MAV_LOG，路径一并拿到。
                    self.px4_paths.clear();
                    self.start_px4_list().await;
                    return;
                }
                self.listing = Some(Listing {
                    last_msg: Instant::now(),
                    got: Vec::new(),
                    expected: None,
                });
                let req = LOG_REQUEST_LIST_DATA {
                    start: 0,
                    end: 0xffff,
                    target_system: self.sysid,
                    target_component: 0,
                };
                let _ = self.out.send(MavMessage::LOG_REQUEST_LIST(req)).await;
                info!("Requesting onboard log list");
            }
            LogRemoteCmd::Download { id } => {
                if self.download.is_some() || self.ftp.is_some() || self.resolve.is_some() {
                    self.log_error(
                        "busy",
                        &i18n::tr!("be.gcsd.log_link.busy_already_downloading"),
                    );
                    return;
                }
                if self.erase.is_some() {
                    self.log_error(
                        "busy",
                        &i18n::tr!("be.gcsd.log_link.busy_erasing_for_download"),
                    );
                    return;
                }
                let Some(e) = self.entries.iter().find(|x| x.id == id).copied() else {
                    self.log_error("not_found", &i18n::tr!("be.gcsd.log_link.id_not_found"));
                    return;
                };
                if e.size == 0 {
                    self.log_error("not_found", &i18n::tr!("be.gcsd.log_link.log_empty"));
                    return;
                }
                if e.size > MAX_LOG_BYTES {
                    self.log_error(
                        "not_supported",
                        &i18n::tr!("be.gcsd.log_link.log_too_large"),
                    );
                    return;
                }
                self.listing = None;
                // **先试 MAVFTP**：LOG_REQUEST_DATA 是「发 90 B 等 90 B」，
                // 吞吐 = 90 B / RTT；MAVFTP 每包 239 B 而且能预发一整窗请求，
                // 同一条 USB 桥接链路上实测快一个数量级。
                //
                // ArduPilot 的日志文件就是 /APM/LOGS/<id 补 8 位>.BIN，与 LOG_ENTRY.id 一一对应。
                // PX4 的日志编号与路径对不上，open 会超时，1.5 s 后自动回退老路 ——
                // 所以这里不需要先判断固件类型。
                // **按固件选路径**：ArduPilot 的日志名就是 id（/APM/LOGS/<id>.BIN），
                // PX4 的文件名是时间（22_46_43.ulg），与 id 无关 —— 直接猜必失败
                // （实测：open 回 NAK，而旧代码只认 ACK，于是连报错都没有，进度永远 0）。
                let is_px4 = self.hub.vehicle_autopilot() == Some(12);
                if is_px4 {
                    let Some(path) = self.px4_paths.get(&id).cloned() else {
                        self.log_error(
                            "not_found",
                            &i18n::tr!("be.gcsd.log_link.px4_path_not_ready_list"),
                        );
                        return;
                    };
                    self.begin_ftp(id, e.size, e.time_utc, path).await;
                    return;
                }
                self.begin_ftp(id, e.size, e.time_utc, format!("/APM/LOGS/{id:08}.BIN"))
                    .await;
            }
            LogRemoteCmd::Cancel => {
                // 正在「按大小找路径」的 PX4 下载要一并清掉
                self.resolve = None;
                // MAVFTP 也要收尾：不清的话飞控那边会留着会话，下次 open 直接失败
                if let Some(ftp) = self.ftp.as_mut() {
                    let end = ftp.terminate();
                    let _ = self.out.try_send(end);
                }
                if let Some((id, _, _)) = self.ftp_meta.take() {
                    self.ftp = None;
                    self.ftp_deadline = None;
                    self.ftp_path = None;
                    self.ftp_need_open = false;
                    self.emit_progress(id, 0, 0, "cancelled", String::new(), String::new());
                    return;
                }
                if let Some(d) = self.download.take() {
                    // 告诉飞控别再发了。不发也能停（不请求就没有数据），
                    // 但飞控端可能还排着一段，主动收尾更干净。
                    let end = LOG_REQUEST_END_DATA {
                        target_system: self.sysid,
                        target_component: 0,
                    };
                    let _ = self.out.send(MavMessage::LOG_REQUEST_END(end)).await;
                    info!(id = d.id, received = d.ofs, "Download cancelled");
                    self.emit_progress(
                        d.id,
                        d.ofs,
                        d.size,
                        "cancelled",
                        String::new(),
                        String::new(),
                    );
                } else if self.listing.take().is_some() {
                    self.emit_progress(0, 0, 0, "cancelled", String::new(), String::new());
                }
            }
            LogRemoteCmd::Erase { id } => {
                // 删除走 MAVFTP 的一问一答，但它与下载共用同一条
                // FILE_TRANSFER_PROTOCOL 收包路径：任何传输在途都不能开始，
                // 否则应答会被 FTP/列表状态机当成自己的包吃掉。
                if self.erase.is_some() {
                    self.log_error("busy", &i18n::tr!("be.gcsd.log_link.busy_already_erasing"));
                    return;
                }
                if self.download.is_some()
                    || self.ftp.is_some()
                    || self.resolve.is_some()
                    || self.listing.is_some()
                {
                    self.log_error("busy", &i18n::tr!("be.gcsd.log_link.busy_transferring"));
                    return;
                }
                let Some(e) = self.entries.iter().find(|x| x.id == id).copied() else {
                    self.log_error("not_found", &i18n::tr!("be.gcsd.log_link.id_not_found"));
                    return;
                };
                let is_px4 = self.hub.vehicle_autopilot() == Some(12);
                let path = if is_px4 {
                    let Some(p) = self.px4_paths.get(&id).cloned() else {
                        self.log_error(
                            "not_found",
                            &i18n::tr!("be.gcsd.log_link.px4_path_not_ready"),
                        );
                        return;
                    };
                    p
                } else {
                    format!("/APM/LOGS/{id:08}.BIN")
                };
                // 纵深防御：路径只能落在日志目录里，且只认日志后缀。
                // 路径不是用户直接给的（AP 按 id 拼、PX4 查列表表），但删文件
                // 没有撤销，宁可多一道闸。
                if !erase_path_allowed(&path, is_px4) {
                    self.log_error(
                        "denied",
                        &i18n::tr!("be.gcsd.log_link.erase_path_denied", "path" => path),
                    );
                    return;
                }
                let req = crate::mavftp::remove_request(&path, ERASE_SEQ, 0, (self.sysid, 1));
                let _ = self.out.send(req).await;
                info!(id, size = e.size, path = %path, "Requesting onboard log deletion (MAVFTP RemoveFile)");
                self.erase = Some(Erase {
                    id,
                    path,
                    sent_at: Instant::now(),
                    retries: 0,
                });
            }
        }
    }

    /// 消费一条入站消息。返回 true 表示这条消息属于日志传输。
    ///
    /// `source_sysid` / `source_compid` 是帧头来源。只接受来自本飞控
    /// `(self.sysid, 1)` 的日志与 MAVFTP 应答，其他系统/组件的同名帧直接忽略。
    pub async fn on_message(
        &mut self,
        msg: &MavMessage,
        source_sysid: u8,
        source_compid: u8,
    ) -> bool {
        if source_sysid != self.sysid || source_compid != 1 {
            return false;
        }
        // 删除应答必须最先认领：它也是 FILE_TRANSFER_PROTOCOL，若落在 FTP 下载
        // 状态机或被别的分支吃掉，界面就永远等不到「删没删掉」。
        if self.erase.is_some() && self.on_erase_reply(msg) {
            return true;
        }
        // PX4 的「按大小找路径」阶段：先把 LIST 的应答吃掉
        if self.resolve.is_some() && self.on_resolve_reply(msg).await {
            return true;
        }
        // MAVFTP 优先：它一包 239 B 而且预发整窗，比 LOG_DATA 那条路快得多
        if self.ftp.is_some() {
            if ftp_debug()
                && let Some(r) = crate::mavftp::parse_reply(msg)
            {
                let hex: Vec<String> = if let MavMessage::FILE_TRANSFER_PROTOCOL(ft) = msg {
                    ft.payload[..20]
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect()
                } else {
                    Vec::new()
                };
                info!(
                    req = r.req_opcode,
                    err = r.error,
                    len = r.data.len(),
                    session = r.session,
                    raw = %hex.join(" "),
                    "ftp reply"
                );
            }
            // **RESET 与 OPEN 必须串行**：PX4 的 FTP 会话状态机不接受连发两条
            // （实测连发时 OPEN 回 103 = kErrInvalidSession）。所以这里等 RESET 的
            // 应答到了才发 OPEN。
            let reset_ack = self.ftp_need_open
                && crate::mavftp::parse_reply(msg)
                    .is_some_and(|r| r.req_opcode == crate::mavftp::OP_RESET);
            let mut handled = false;
            let mut done = false;
            let mut out = Vec::new();
            let mut need_open = self.ftp_need_open;
            if let Some(ftp) = self.ftp.as_mut()
                && ftp.on_reply(msg)
            {
                handled = true;
                if ftp.is_done() {
                    done = true;
                } else if reset_ack {
                    need_open = false;
                    out.push(ftp.open());
                } else if ftp.opened {
                    out = ftp.pump();
                }
            }
            self.ftp_need_open = need_open;
            if handled {
                for m in out {
                    let _ = self.out.send(m).await;
                }
                if done {
                    self.finish_ftp();
                } else {
                    self.maybe_ftp_progress();
                }
                return true;
            }
        }
        match msg {
            MavMessage::LOG_ENTRY(d) => {
                let Some(l) = self.listing.as_mut() else {
                    return false;
                };
                l.last_msg = Instant::now();
                l.expected = Some(d.num_logs);
                let e = Entry {
                    id: d.id,
                    size: d.size,
                    time_utc: d.time_utc,
                    last: d.id == d.last_log_num,
                };
                match l.got.iter_mut().find(|x| x.id == e.id) {
                    Some(slot) => *slot = e,
                    None => l.got.push(e),
                }
                // 收齐了就不用等超时
                if l.expected == Some(l.got.len() as u16) {
                    self.finish_listing(true);
                }
                true
            }
            MavMessage::LOG_DATA(d) => {
                let Some(dl) = self.download.as_mut() else {
                    return false;
                };
                if d.id != dl.id {
                    return false;
                }
                let n = u32::from(d.count).min(CHUNK);
                // ---- 偏移必须连续 ----
                if d.ofs < dl.ofs {
                    // 重传导致的重复包：丢掉。append 会让文件里出现重复字节，
                    // 总长度对不上 size，解析时表现成"末尾截断"这种假故障。
                    debug!(ofs = d.ofs, expected = dl.ofs, "Duplicate LOG_DATA ignored");
                    return true;
                }
                if d.ofs > dl.ofs {
                    // 中间丢了：按飞控给的偏移对齐（比我们自己猜更可信），
                    // 并把多出来的缓冲截掉，避免文件里出现空洞。
                    warn!(
                        ofs = d.ofs,
                        expected = dl.ofs,
                        "LOG_DATA offset jumped; aligning to the flight controller offset"
                    );
                    dl.buf.truncate(d.ofs as usize);
                    dl.ofs = d.ofs;
                }
                let remaining = dl.size.saturating_sub(dl.ofs);
                let take = n.min(remaining) as usize;
                let take = take.min(d.data.len());
                dl.buf.extend_from_slice(&d.data[..take]);
                dl.ofs += take as u32;
                dl.retries = 0;

                if dl.ofs >= dl.size || n == 0 {
                    self.finish_download();
                    return true;
                }
                self.maybe_progress();
                self.request_chunk().await;
                true
            }
            _ => false,
        }
    }

    /// 1 Hz 心跳式超时检查（链路的 sec tick 调用）。
    pub async fn tick(&mut self) {
        // ---- MAVFTP 删除（单发单收，独立于下载状态机）----
        let erase_due = self
            .erase
            .as_ref()
            .is_some_and(|er| er.sent_at.elapsed() >= ERASE_TIMEOUT);
        if erase_due {
            let exhausted = self
                .erase
                .as_ref()
                .is_some_and(|er| er.retries >= ERASE_MAX_RETRY);
            if exhausted {
                let er = self.erase.take().expect("Some was just checked above");
                warn!(id = er.id, path = %er.path, "Onboard log deletion timed out: no ACK/NAK from the flight controller");
                self.emit_erased(
                    er.id,
                    er.path,
                    false,
                    i18n::tr!("be.gcsd.log_link.erase_timeout"),
                );
            } else {
                let (id, retries, path) = {
                    let er = self.erase.as_mut().expect("Some was just checked above");
                    er.retries += 1;
                    er.sent_at = Instant::now();
                    (er.id, er.retries, er.path.clone())
                };
                let req = crate::mavftp::remove_request(&path, ERASE_SEQ, 0, (self.sysid, 1));
                let _ = self.out.send(req).await;
                debug!(id, retry = retries, "Resending RemoveFile");
            }
            return;
        }
        if let Some(res) = self.resolve.as_mut() {
            if Instant::now() >= res.deadline {
                if res.retries >= 2 {
                    self.resolve = None;
                    self.log_error("timeout", &i18n::tr!("be.gcsd.log_link.px4_list_timeout"));
                } else {
                    res.retries += 1;
                    self.send_dir_list().await;
                }
            }
            return;
        }
        // ---- MAVFTP ----
        if let Some(ftp) = self.ftp.as_ref() {
            let opened = ftp.opened;
            let overdue = self.ftp_deadline.is_some_and(|d| Instant::now() >= d);
            // PX4 的失败是 NAK（立刻知道原因），不必等超时；而且 PX4 不支持
            // LOG_REQUEST_DATA 那条老路，回退过去只会卡在那里 —— 实测就是这个
            // 造成了「进度永远 0、状态一直 busy」。
            if let Some(code) = ftp.last_error {
                let path = self.ftp_path.as_deref().unwrap_or_default();
                self.fail_ftp(&i18n::tr!(
                    "be.gcsd.log_link.ftp_download_failed",
                    "code" => code,
                    "path" => path
                ));
                return;
            }
            if !opened && overdue {
                let px4 = self.hub.vehicle_autopilot() == Some(12);
                if px4 {
                    let path = self.ftp_path.as_deref().unwrap_or_default();
                    self.fail_ftp(&i18n::tr!(
                        "be.gcsd.log_link.px4_ftp_open_timeout",
                        "path" => path
                    ));
                    return;
                }
                warn!(
                    "MAVFTP open timed out (unsupported by the flight controller, or wrong path); falling back to LOG_REQUEST_DATA"
                );
                self.ftp = None;
                self.ftp_deadline = None;
                self.start_legacy().await;
                return;
            }
        }
        if self.ftp.is_some() {
            let mut out = Vec::new();
            if let Some(ftp) = self.ftp.as_mut()
                && ftp.on_timeout(FTP_IDLE)
            {
                out = ftp.pump();
            }
            for m in out {
                let _ = self.out.send(m).await;
            }
            return;
        }
        if let Some(l) = self.listing.as_ref()
            && l.last_msg.elapsed() >= LIST_TIMEOUT
        {
            let complete = l.expected == Some(l.got.len() as u16);
            self.finish_listing(complete);
            return;
        }
        let Some(dl) = self.download.as_ref() else {
            return;
        };
        if dl.last_req.elapsed() < CHUNK_TIMEOUT {
            return;
        }
        if dl.retries >= MAX_RETRY {
            let (id, ofs, size) = (dl.id, dl.ofs, dl.size);
            self.download = None;
            warn!(id, ofs, "Onboard log download timed out");
            let end = LOG_REQUEST_END_DATA {
                target_system: self.sysid,
                target_component: 0,
            };
            let _ = self.out.send(MavMessage::LOG_REQUEST_END(end)).await;
            self.emit_progress(
                id,
                ofs,
                size,
                "error",
                String::new(),
                i18n::tr!("be.gcsd.log_link.no_data_timeout"),
            );
            return;
        }
        if let Some(dl) = self.download.as_mut() {
            dl.retries += 1;
            let (id, ofs, n) = (dl.id, dl.ofs, (dl.size - dl.ofs).min(CHUNK));
            dl.last_req = Instant::now();
            debug!(id, ofs, retry = dl.retries, "Resending LOG_REQUEST_DATA");
            let req = LOG_REQUEST_DATA_DATA {
                ofs,
                count: n,
                id,
                target_system: self.sysid,
                target_component: 0,
            };
            let _ = self.out.send(MavMessage::LOG_REQUEST_DATA(req)).await;
        }
    }

    // ---- 内部 ----

    /// MAVFTP 走不通（飞控不认这个路径 / 不支持 FTP）时，回退到 LOG_REQUEST_DATA。
    async fn start_legacy(&mut self) {
        let Some((id, size, time_utc)) = self.ftp_meta.take() else {
            return;
        };
        self.download = Some(Download {
            id,
            size,
            time_utc,
            ofs: 0,
            buf: Vec::with_capacity(size as usize),
            retries: 0,
            last_req: Instant::now(),
            last_progress: Instant::now(),
        });
        self.emit_progress(id, 0, size, "starting", String::new(), String::new());
        self.request_chunk().await;
        info!(id, size, "Falling back to LOG_REQUEST_DATA download");
    }

    fn maybe_ftp_progress(&mut self) {
        if self.ftp_last_progress.elapsed() < PROGRESS_INTERVAL {
            return;
        }
        self.ftp_last_progress = Instant::now();
        let Some((id, size, _)) = self.ftp_meta else {
            return;
        };
        let got = self.ftp.as_ref().map(|f| f.buf.len() as u32).unwrap_or(0);
        let total = self
            .ftp
            .as_ref()
            .map(|f| f.size)
            .filter(|s| *s > 0)
            .unwrap_or(size);
        self.emit_progress(id, got, total, "running", String::new(), String::new());
    }

    fn finish_ftp(&mut self) {
        // 先给飞控收尾。这里不能 await（在消息处理路径里），用 try_send。
        if let Some(ftp) = self.ftp.as_mut() {
            let end = ftp.terminate();
            let _ = self.out.try_send(end);
        }
        let Some(ftp) = self.ftp.take() else {
            return;
        };
        let Some((id, size_hint, time_utc)) = self.ftp_meta.take() else {
            return;
        };
        self.ftp_deadline = None;
        self.ftp_path = None;
        self.ftp_need_open = false;
        let size = if ftp.size > 0 { ftp.size } else { size_hint };
        // 实测吞吐：现场判断「是链路慢还是我们的策略慢」全靠这一行
        let secs = self.ftp_started.elapsed().as_secs_f64().max(0.001);
        let kbps = (ftp.buf.len() as f64 / 1024.0) / secs;
        eprintln!(
            "[gcsd] MAVFTP download complete: {} KB / {:.1} s = {:.1} KB/s",
            ftp.buf.len() / 1024,
            secs,
            kbps
        );
        let buf = ftp.buf;
        let ext = sniff_ext(&buf);
        let stamp = stamp_from_unix(if time_utc == 0 {
            unix_now()
        } else {
            u64::from(time_utc)
        });
        let name = format!("remote-{stamp}-{id}.{ext}");
        let path = self.dir.join(&name);
        match std::fs::write(&path, &buf) {
            Ok(()) => {
                info!(name = %name, bytes = buf.len(), "Onboard log saved to disk (MAVFTP)");
                self.emit_progress(id, buf.len() as u32, size, "done", name, String::new());
            }
            Err(e) => {
                warn!(error = %e, path = %path.display(), "Failed to write onboard log to disk");
                self.emit_progress(
                    id,
                    buf.len() as u32,
                    size,
                    "error",
                    String::new(),
                    i18n::tr!("be.gcsd.log_link.write_failed", "error" => e),
                );
            }
        }
    }

    async fn request_chunk(&mut self) {
        let Some(dl) = self.download.as_mut() else {
            return;
        };
        let n = (dl.size - dl.ofs).min(CHUNK);
        dl.last_req = Instant::now();
        let req = LOG_REQUEST_DATA_DATA {
            ofs: dl.ofs,
            count: n,
            id: dl.id,
            target_system: self.sysid,
            target_component: 0,
        };
        let _ = self.out.send(MavMessage::LOG_REQUEST_DATA(req)).await;
    }

    fn maybe_progress(&mut self) {
        let Some(dl) = self.download.as_mut() else {
            return;
        };
        if dl.last_progress.elapsed() < PROGRESS_INTERVAL {
            return;
        }
        dl.last_progress = Instant::now();
        let (id, received, total) = (dl.id, dl.ofs, dl.size);
        self.emit_progress(id, received, total, "running", String::new(), String::new());
    }

    fn finish_listing(&mut self, complete: bool) {
        // 两条来源：
        //   * ArduPilot：LOG_ENTRY 一条条收进 `listing.got`
        //   * PX4：MAVFTP 遍历的产物**已经写在 self.entries 里**（含 id→路径表），
        //     这里只负责广播 —— 第一版忘了这一支，于是「列表在内存里生成了、
        //     客户端却一帧都收不到」，表现就是前端干等、看起来像卡死。
        let mut got = match self.listing.take() {
            Some(l) => l.got,
            None => {
                if self.entries.is_empty() {
                    return;
                }
                self.entries.clone()
            }
        };
        // 新的在前：用户想下的几乎总是最后那次飞行。
        // PX4 的 id 是按路径排序后自增的，反序即最新在前，两种来源语义一致。
        got.sort_by_key(|a| std::cmp::Reverse(a.id));
        self.entries = got.clone();
        let entries: Vec<LogEntry> = got
            .into_iter()
            .map(|e| LogEntry {
                id: e.id,
                size: e.size,
                time_utc: e.time_utc,
                last: e.last,
            })
            .collect();
        info!(n = entries.len(), complete, "Onboard log list");
        self.hub
            .broadcast_control(Frame::LogRemoteEntries { entries, complete }.to_text());
    }

    fn finish_download(&mut self) {
        let Some(dl) = self.download.take() else {
            return;
        };
        let ext = sniff_ext(&dl.buf);
        let stamp = stamp_from_unix(if dl.time_utc == 0 {
            unix_now()
        } else {
            u64::from(dl.time_utc)
        });
        let name = format!("remote-{stamp}-{}.{ext}", dl.id);
        let path = self.dir.join(&name);
        match std::fs::write(&path, &dl.buf) {
            Ok(()) => {
                info!(name = %name, bytes = dl.buf.len(), "Onboard log saved to disk");
                self.emit_progress(dl.id, dl.ofs, dl.size, "done", name, String::new());
            }
            Err(e) => {
                warn!(error = %e, path = %path.display(), "Failed to write onboard log to disk");
                self.emit_progress(
                    dl.id,
                    dl.ofs,
                    dl.size,
                    "error",
                    String::new(),
                    i18n::tr!("be.gcsd.log_link.write_failed", "error" => e),
                );
            }
        }
    }

    /// 开始一次 MAVFTP 下载（路径已确定）。
    async fn begin_ftp(&mut self, id: u16, size: u32, time_utc: u32, path: String) {
        let mut ftp = crate::mavftp::FtpDownload::new(path.clone(), (self.sysid, 1));
        // PX4 的 burst 长度在 size 字段（≤255 字节），AP 在 data 的 u16 —— 两套都要支持
        ftp.px4 = self.hub.vehicle_autopilot() == Some(12);
        let reset = ftp.reset();
        self.ftp = Some(ftp);
        self.ftp_meta = Some((id, size, time_utc));
        self.ftp_path = Some(path.clone());
        // RESET → 等应答 → OPEN。连发会在 PX4 上拿到 103（会话未就绪）。
        self.ftp_need_open = true;
        self.ftp_deadline = Some(Instant::now() + FTP_TRY);
        self.ftp_last_progress = Instant::now();
        self.ftp_started = Instant::now();
        let _ = self.out.send(reset).await;
        info!(id, size, path = %path, "Starting onboard log download (MAVFTP)");
    }

    /// PX4：遍历 `@MAV_LOG` 生成列表（顺带把真实路径记下来）。
    async fn start_px4_list(&mut self) {
        info!("PX4: building the log list by walking @MAV_LOG over MAVFTP");
        self.start_resolve(0, true).await;
    }

    /// PX4：列 `@MAV_LOG`，再逐个日期目录列。
    async fn start_resolve(&mut self, want_size: u32, for_list: bool) {
        self.resolve = Some(Resolve {
            for_list,
            want_size,
            seq: 1,
            raw: Vec::new(),
            deadline: Instant::now() + LIST_DEADLINE,
            offset: 0,
            retries: 0,
            dirs: Vec::new(),
            idx: 0,
            stage: 0,
            seen: Vec::new(),
            files: Vec::new(),
        });
        self.send_dir_list().await;
    }

    async fn on_resolve_reply(&mut self, msg: &MavMessage) -> bool {
        use crate::mavftp::{OP_ACK, OP_LIST, OP_NAK, parse_reply};
        let Some(reply) = parse_reply(msg) else {
            return false;
        };
        let Some(res) = self.resolve.as_mut() else {
            return false;
        };
        if reply.req_opcode != OP_LIST || reply.seq != res.seq.wrapping_add(1) {
            return false;
        }
        if reply.opcode == OP_NAK && reply.error != 6 {
            self.resolve = None;
            self.log_error(
                "not_supported",
                &i18n::tr!(
                    "be.gcsd.log_link.px4_list_read_failed",
                    "error" => reply.error
                ),
            );
            return true;
        }
        res.seq = res.seq.wrapping_add(2);
        res.retries = 0;
        if reply.opcode == OP_ACK && !reply.data.is_empty() {
            // PX4 的 offset 按目录项计数，S 也占一项，但不参与路径拼接。
            if reply.data.last() != Some(&0) {
                self.resolve = None;
                self.log_error(
                    "invalid",
                    &i18n::tr!("be.gcsd.log_link.px4_list_entry_incomplete"),
                );
                return true;
            }
            for entry in reply.data.split_inclusive(|b| *b == 0) {
                res.offset += 1;
                if entry.starts_with(b"D") || entry.starts_with(b"F") {
                    res.raw.extend_from_slice(entry);
                }
            }
            self.send_dir_list().await;
        } else {
            res.offset = 0;
            self.advance_resolve().await;
        }
        true
    }

    async fn advance_resolve(&mut self) {
        let Some(mut res) = self.resolve.take() else {
            return;
        };
        let entries = crate::mavftp::parse_list(&res.raw);
        res.raw.clear();

        if res.stage == 0 {
            res.dirs = entries
                .iter()
                .filter(|e| e.is_dir)
                .map(|e| e.name.clone())
                .collect();
            res.dirs.sort();
            if res.dirs.is_empty() {
                self.log_error("not_found", &i18n::tr!("be.gcsd.log_link.px4_no_subdirs"));
                return;
            }
            info!(dirs = res.dirs.len(), "Found log directories");
            res.stage = 1;
            res.idx = 0;
            self.resolve = Some(res);
            self.send_dir_list().await;
            return;
        }

        // stage 1：刚收到 dirs[idx] 的条目 → 收进 files（列表模式）或直接匹配（下载模式）
        if let Some(dir) = res.dirs.get(res.idx).cloned() {
            for e in entries.iter().filter(|e| !e.is_dir) {
                if res.seen.len() < 6 {
                    res.seen.push(e.size);
                }
                // `sess*` 是 PX4 的**当前日志会话**（log100.ulg 可能正在写入、
                // open 会失败），不列给用户；真实的历史日志都在日期目录里。
                let in_sess = dir.starts_with("sess");
                if !in_sess && (e.name.ends_with(".ulg") || e.name.ends_with(".bin")) {
                    res.files.push((
                        format!("{}/{dir}/{}", crate::mavftp::PX4_LOG_DIR, e.name),
                        e.size,
                    ));
                }
            }
        }
        res.idx += 1;
        if res.idx >= res.dirs.len() {
            if res.for_list {
                // 遍历完成：按路径排序编号，填 entries + px4_paths
                self.px4_paths.clear();
                self.entries.clear();
                let mut files = res.files;
                // sess100 是 PX4 的**当前会话**日志（可能正在写、或不允许打开），
                // 排到最后，避免用户一下载就选中它。
                files.sort();
                let n = files.len();
                for (i, (path, size)) in files.into_iter().enumerate() {
                    let id = (i + 1) as u16;
                    self.px4_paths.insert(id, path);
                    self.entries.push(Entry {
                        id,
                        size,
                        time_utc: 0,
                        last: id as usize == n,
                    });
                }
                info!(files = n, "PX4 log list built (MAVFTP walk)");
                self.finish_listing(true);
                return;
            }
            self.log_error(
                "not_found",
                &i18n::tr!(
                    "be.gcsd.log_link.px4_file_not_found",
                    "size" => res.want_size,
                    "seen" => format!("{:?}", res.seen)
                ),
            );
            return;
        }
        self.resolve = Some(res);
        self.send_dir_list().await;
    }

    /// 给当前 `dirs[idx]` 发一条 LIST。
    async fn send_dir_list(&mut self) {
        let Some(res) = self.resolve.as_mut() else {
            return;
        };
        let path = if res.stage == 0 {
            crate::mavftp::PX4_LOG_DIR.to_owned()
        } else {
            format!("{}/{}", crate::mavftp::PX4_LOG_DIR, res.dirs[res.idx])
        };
        res.deadline = Instant::now() + LIST_DEADLINE;
        let req = crate::mavftp::list_request(&path, res.offset, res.seq, 1, (self.sysid, 1));
        let _ = self.out.send(req).await;
    }

    /// 处理 `RemoveFile` 的应答（ACK / NAK）。
    ///
    /// **只有 ACK 才算删掉**：ArduPilot 的 RemoveFile 成功回 ACK（size 0），
    /// 失败回 NAK（data[0] 是错误码）；PX4 同样成功 ACK、失败 NAK。
    /// 超时/NAK 一律回报 `ok: false`，绝不把「没回话」说成已删除。
    fn on_erase_reply(&mut self, msg: &MavMessage) -> bool {
        let Some(rep) = crate::mavftp::parse_reply(msg) else {
            return false;
        };
        // 删除请求固定用 ERASE_SEQ=1、session=0：只认回显同一组 (seq, session) 且
        // req_opcode=RemoveFile 的应答。总线上其它请求的 ACK/NAK、旧会话的迟到应答
        // 都不能被当成删除结果（来源过滤在 on_message 入口完成）。
        if rep.req_opcode != crate::mavftp::OP_REMOVE || rep.seq != ERASE_SEQ || rep.session != 0 {
            return false;
        }
        let Some(er) = self.erase.take() else {
            return false;
        };
        if rep.opcode == crate::mavftp::OP_ACK {
            self.entries.retain(|e| e.id != er.id);
            self.px4_paths.remove(&er.id);
            info!(id = er.id, path = %er.path, "Onboard log deleted");
            self.emit_erased(er.id, er.path, true, String::new());
            return true;
        }
        let reason = erase_nak_reason(rep.error, rep.data.first().copied());
        warn!(id = er.id, path = %er.path, nak = rep.error, "Flight controller refused deletion: {reason}");
        self.emit_erased(er.id, er.path, false, reason);
        true
    }

    fn fail_ftp(&mut self, reason: &str) {
        // MAVFTP 下载（含还没 open 成功的阶段）。只有 ftp 状态机真的在途才报进度；
        // ftp_meta 可能在早先的失败路径里留下残值，那种情况只清理不重复报错。
        let ftp_active = self.ftp.is_some();
        let ftp_got = self.ftp.as_ref().map(|f| f.buf.len() as u32).unwrap_or(0);
        self.ftp = None;
        self.ftp_deadline = None;
        self.ftp_path = None;
        self.ftp_need_open = false;
        if let Some((id, size, _)) = self.ftp_meta.take()
            && ftp_active
        {
            self.emit_progress(id, ftp_got, size, "error", String::new(), reason.into());
        }
    }

    /// 链路结束时调用：中止并清空所有在途的日志操作，给界面补发终止帧。
    ///
    /// 链路已断，不再向飞控发 TERMINATE / LOG_REQUEST_END；重连由新的 pump 新建状态机。
    pub fn on_link_down(&mut self) {
        let aborted = i18n::tr!("be.gcsd.log_link.link_down_aborted");
        self.fail_ftp(&aborted);
        // LOG_REQUEST_DATA 下载
        if let Some(d) = self.download.take() {
            self.emit_progress(d.id, d.ofs, d.size, "error", String::new(), aborted.clone());
        }
        // 日志列表：ArduPilot 的 LOG_ENTRY 列表或 PX4 的 MAVFTP 遍历
        if self.listing.take().is_some() {
            self.log_error("disconnected", &aborted);
        }
        if self.resolve.take().is_some() {
            self.log_error("disconnected", &aborted);
        }
        // 删除在途：没有收到飞控 ACK，按失败回报，条目保留
        if let Some(er) = self.erase.take() {
            warn!(id = er.id, path = %er.path, "Link disconnected; deletion aborted");
            self.emit_erased(
                er.id,
                er.path,
                false,
                i18n::tr!("be.gcsd.log_link.link_down"),
            );
        }
        // 列表缓存与路径表来自上一条链路，重连后重新拉取
        self.entries.clear();
        self.px4_paths.clear();
    }

    fn emit_erased(&self, id: u16, path: String, ok: bool, message: String) {
        self.hub.broadcast_control(
            Frame::LogRemoteErased {
                id,
                path,
                ok,
                message,
            }
            .to_text(),
        );
    }

    fn emit_progress(
        &self,
        id: u16,
        received: u32,
        total: u32,
        state: &'static str,
        name: String,
        message: String,
    ) {
        self.hub.broadcast_control(
            Frame::LogDownloadProgress {
                id,
                received: u64::from(received),
                total: u64::from(total),
                state,
                name,
                message,
            }
            .to_text(),
        );
    }

    fn log_error(&self, code: &str, message: &str) {
        self.hub.broadcast_control(
            serde_json::json!({"type":"log.error","code":code,"message":message}).to_string(),
        );
    }
}

/// 删除路径白名单：只允许日志目录下的日志文件。
///
/// ArduPilot 的日志固定是 `/APM/LOGS/<id 补 8 位>.BIN`；
/// PX4 是从 `@MAV_LOG` 遍历出来的 `.ulg`/`.bin`。
fn erase_path_allowed(path: &str, is_px4: bool) -> bool {
    if path.contains("..") || path.contains('\0') || path.contains('\\') {
        return false;
    }
    if is_px4 {
        path.starts_with("@MAV_LOG/") && (path.ends_with(".ulg") || path.ends_with(".bin"))
    } else {
        path.starts_with("/APM/LOGS/") && path.ends_with(".BIN")
    }
}

/// MAVFTP NAK 错误码 → 人话。两个固件的错误码表一致（见 ArduPilot `GCS.h` 的
/// `FTP_ERROR` 与 PX4 `mavlink_ftp.hpp` 的 `ErrorCode`）。
fn erase_nak_reason(code: u8, errno: Option<u8>) -> String {
    match code {
        2 => match errno {
            Some(e) => i18n::tr!("be.gcsd.log_link.erase_rejected_errno", "errno" => e),
            None => i18n::tr!("be.gcsd.log_link.erase_rejected"),
        },
        3 => i18n::tr!("be.gcsd.log_link.erase_bad_request"),
        4 | 5 => i18n::tr!("be.gcsd.log_link.erase_session_conflict"),
        6 => i18n::tr!("be.gcsd.log_link.erase_eof"),
        7 => i18n::tr!("be.gcsd.log_link.erase_unsupported"),
        8 => i18n::tr!("be.gcsd.log_link.erase_exists"),
        9 => i18n::tr!("be.gcsd.log_link.erase_protected"),
        10 => i18n::tr!("be.gcsd.log_link.erase_not_found"),
        n => i18n::tr!("be.gcsd.log_link.erase_unknown_error", "code" => n),
    }
}

/// 用首包魔数判断扩展名。
///
/// 为什么不信飞控：LOG_ENTRY 里**没有**文件名或格式字段（只有 id/size/time_utc），
/// 而 PX4 与 ArduPilot 都可能挂在同一条链路上。魔数是唯一可靠来源。
fn sniff_ext(buf: &[u8]) -> &'static str {
    if buf.starts_with(b"ULog\x01\x12\x35") {
        "ulg"
    } else {
        // 0xA3 0x95 是 DataFlash 记录头；认不出也按 .bin 存 ——
        // 名不副实比丢掉文件好，用户至少还能拿 MP 打开看看。
        "bin"
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Unix 秒 -> YYYYMMDD-HHMMSS（UTC）。文件名要能排序、能人工读。
fn stamp_from_unix(secs: u64) -> String {
    let secs = secs as i64;
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

/// 天数（1970-01-01 起）-> 公历年月日。Howard Hinnant 的 civil_from_days。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mav_core::mavlink::dialects::all::LOG_DATA_DATA;

    fn transfer(dir: &str) -> (LogTransfer, tokio::sync::mpsc::Receiver<MavMessage>) {
        let hub = Hub::new(64);
        let (tx, rx) = tokio::sync::mpsc::channel::<MavMessage>(32);
        (LogTransfer::new(tx, hub, PathBuf::from(dir)), rx)
    }

    /// 测试用的临时落盘目录。
    ///
    /// **不能写 "."**：cargo test 的 cwd 是 crate 根目录，落盘的文件会真的留在
    /// crates/gcsd/ 里（第一次跑就留下一个 remote-*.bin，被 git status 抓出来）。
    fn scratch_dir() -> PathBuf {
        let d = std::env::temp_dir().join("rgcs-log-link-test");
        let _ = std::fs::create_dir_all(&d);
        d
    }

    fn log_data(id: u16, ofs: u32, n: u8) -> MavMessage {
        let mut data = [0u8; 90];
        for (i, b) in data.iter_mut().enumerate() {
            *b = (ofs as usize + i) as u8;
        }
        MavMessage::LOG_DATA(LOG_DATA_DATA {
            ofs,
            id,
            count: n,
            data,
        })
    }

    #[test]
    fn stamp_is_human_readable() {
        assert_eq!(stamp_from_unix(1_796_724_662), "20261208-101102");
        assert_eq!(stamp_from_unix(0), "19700101-000000");
    }

    #[test]
    fn civil_days_roundtrip_known_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20795), (2026, 12, 8));
        assert_eq!(civil_from_days(18_321), (2020, 2, 29));
    }

    #[test]
    fn extension_comes_from_magic() {
        assert_eq!(sniff_ext(b"ULog\x01\x12\x35rest"), "ulg");
        assert_eq!(sniff_ext(&[0xA3, 0x95, 0x80]), "bin");
        assert_eq!(sniff_ext(b"garbage"), "bin");
    }

    /// 没列过表就下：必须是「列表里没有这个编号」，而不是发一串注定失败的请求。
    #[tokio::test]
    async fn download_without_listing_is_rejected() {
        let (mut t, mut rx) = transfer(".");
        t.entries.clear();
        t.submit(LogRemoteCmd::Download { id: 3 }).await;
        assert!(rx.try_recv().is_err(), "must not send any MAVLink request");
    }

    /// 没有下载时取消：不是错误（界面上的「取消」按钮任何时刻都能点）。
    #[tokio::test]
    async fn cancel_without_download_is_noop() {
        let (mut t, mut rx) = transfer(".");
        t.submit(LogRemoteCmd::Cancel).await;
        assert!(
            rx.try_recv().is_err(),
            "must not send LOG_REQUEST_END when there is no download"
        );
    }

    /// 下载过程中的分片请求：偏移必须连续推进，ofs 精确对应已收字节数。
    #[tokio::test]
    async fn chunks_advance_offset_and_ignore_duplicates() {
        let dir = scratch_dir();
        let (mut t, mut rx) = transfer(dir.to_str().expect("temp directory must be UTF-8"));
        t.entries = vec![Entry {
            id: 7,
            size: 200,
            time_utc: 0,
            last: true,
        }];
        t.submit(LogRemoteCmd::Download { id: 7 }).await;
        // 默认先试 MAVFTP（submit 只发 RESET 一条 —— OPEN 要等 RESET 的应答，
        // PX4 不接受连发），这两个用例验证的是**回退后**的 LOG_REQUEST_DATA 路径：
        // 先把那条取掉，再丢掉 FTP 状态、显式走 legacy。
        let _ = rx.recv().await;
        t.ftp = None;
        t.ftp_deadline = None;
        t.start_legacy().await;

        // 第一条请求必须是 ofs=0，count 取 min(90, 剩余)
        let Some(MavMessage::LOG_REQUEST_DATA(req)) = rx.recv().await else {
            panic!("no LOG_REQUEST_DATA was sent");
        };
        assert_eq!(req.ofs, 0);
        assert_eq!(req.count, 90);
        assert_eq!(req.id, 7);

        assert!(t.on_message(&log_data(7, 0, 90), 1, 1).await);
        // 重传导致的重复片：必须被丢掉，否则文件里会出现重复字节
        assert!(t.on_message(&log_data(7, 0, 90), 1, 1).await);
        assert_eq!(t.download.as_ref().unwrap().buf.len(), 90);

        let Some(MavMessage::LOG_REQUEST_DATA(req)) = rx.recv().await else {
            panic!("did not request the next chunk");
        };
        assert_eq!(req.ofs, 90);
        assert_eq!(req.count, 90);

        assert!(t.on_message(&log_data(7, 180, 20), 1, 1).await);
        assert!(
            t.download.is_none(),
            "download must finish once size bytes are received"
        );
        // 收满就会落盘：清理掉，别在临时目录里留垃圾
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let _ = std::fs::remove_file(e.path());
        }
    }

    #[tokio::test]
    async fn ftp_nak_ends_the_matching_download() {
        let (mut t, _rx) = transfer(".");
        let mut ctl = t.hub.subscribe_control();
        t.begin_ftp(52, 100, 0, "@MAV_LOG/a.ulg".into()).await;
        t.ftp.as_mut().unwrap().last_error = Some(10);
        t.tick().await;
        assert!(t.ftp_meta.is_none());
        assert!(
            drain_control(&mut ctl)
                .iter()
                .any(|f| f["type"] == "log.download.progress"
                    && f["state"] == "error"
                    && f["id"] == 52)
        );
    }

    #[tokio::test]
    async fn px4_list_matches_pages_and_ignores_late_replies() {
        use crate::mavftp::{OP_ACK, OP_LIST, OP_NAK};
        let (mut t, mut rx) = transfer(".");
        t.start_px4_list().await;
        let _ = rx.try_recv().unwrap();
        let mut page = ftp_reply(2, 0, OP_ACK, OP_LIST, 0);
        if let MavMessage::FILE_TRANSFER_PROTOCOL(ref mut ft) = page {
            let data = b"S\0Ddate\0";
            ft.payload[4] = data.len() as u8;
            ft.payload[12..12 + data.len()].copy_from_slice(data);
        }
        t.on_message(&page, 1, 1).await;
        let MavMessage::FILE_TRANSFER_PROTOCOL(next) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(next.payload[8], 2);
        t.on_message(&page, 1, 1).await;
        assert!(rx.try_recv().is_err());
        let eof = ftp_reply(4, 0, OP_NAK, OP_LIST, 6);
        t.on_message(&eof, 1, 1).await;
        assert_eq!(t.resolve.as_ref().unwrap().dirs, ["date"]);
    }

    /// 构造一条 MAVFTP 应答（ACK / NAK）。
    fn ftp_reply(seq: u16, session: u8, opcode: u8, req_opcode: u8, error: u8) -> MavMessage {
        let mut payload = [0u8; crate::mavftp::PACKET_LEN];
        payload[0..2].copy_from_slice(&seq.to_le_bytes());
        payload[2] = session;
        payload[3] = opcode;
        payload[5] = req_opcode;
        if opcode == crate::mavftp::OP_NAK {
            payload[4] = 1;
            payload[12] = error;
        }
        MavMessage::FILE_TRANSFER_PROTOCOL(FILE_TRANSFER_PROTOCOL_DATA {
            target_network: 0,
            target_system: 1,
            target_component: 1,
            payload,
        })
    }

    fn one_entry(id: u16, size: u32) -> Vec<Entry> {
        vec![Entry {
            id,
            size,
            time_utc: 0,
            last: true,
        }]
    }

    /// 没列过表就删：拒绝且不发任何包。
    #[tokio::test]
    async fn erase_without_listing_is_rejected() {
        let (mut t, mut rx) = transfer(".");
        t.entries.clear();
        t.submit(LogRemoteCmd::Erase { id: 3 }).await;
        assert!(rx.try_recv().is_err(), "must not send RemoveFile");
        assert!(t.erase.is_none());
    }

    /// 删除请求的载荷：opcode=RemoveFile、路径 NUL 结尾、**size 不含 NUL**
    /// （ArduPilot 校验 strnlen(data) == size，多 1 字节就 NAK InvalidDataSize）。
    #[tokio::test]
    async fn erase_sends_remove_request_with_exact_path_size() {
        let (mut t, mut rx) = transfer(".");
        t.entries = one_entry(3, 1024);
        t.submit(LogRemoteCmd::Erase { id: 3 }).await;
        let Some(MavMessage::FILE_TRANSFER_PROTOCOL(ft)) = rx.recv().await else {
            panic!("no RemoveFile was sent");
        };
        let payload = &ft.payload;
        assert_eq!(payload[3], crate::mavftp::OP_REMOVE);
        assert_eq!(payload[5], 0, "request req_opcode field must be 0");
        let path = "/APM/LOGS/00000003.BIN";
        assert_eq!(
            usize::from(payload[4]),
            path.len(),
            "size must not count the NUL terminator"
        );
        assert_eq!(&payload[12..12 + path.len()], path.as_bytes());
        assert_eq!(payload[12 + path.len()], 0, "path must end with NUL");
        assert!(t.erase.is_some(), "must remember the pending deletion");
    }

    /// 飞控 ACK：列表里摘掉这条，状态清空，消息被认领。
    #[tokio::test]
    async fn erase_ack_removes_entry_from_list() {
        let (mut t, _rx) = transfer(".");
        t.entries = one_entry(5, 2048);
        t.submit(LogRemoteCmd::Erase { id: 5 }).await;
        let reply = ftp_reply(
            ERASE_SEQ,
            0,
            crate::mavftp::OP_ACK,
            crate::mavftp::OP_REMOVE,
            0,
        );
        assert!(t.on_message(&reply, 1, 1).await);
        assert!(t.erase.is_none());
        assert!(
            t.entries.is_empty(),
            "the deleted entry must not remain in the list"
        );
    }

    /// 飞控 NAK：明确失败，条目保留（界面不能假装删掉了）。
    #[tokio::test]
    async fn erase_nak_keeps_entry_and_clears_pending() {
        let (mut t, _rx) = transfer(".");
        t.entries = one_entry(5, 2048);
        t.submit(LogRemoteCmd::Erase { id: 5 }).await;
        let reply = ftp_reply(
            ERASE_SEQ,
            0,
            crate::mavftp::OP_NAK,
            crate::mavftp::OP_REMOVE,
            9,
        );
        assert!(t.on_message(&reply, 1, 1).await);
        assert!(t.erase.is_none());
        assert_eq!(
            t.entries.len(),
            1,
            "an undeleted entry must remain in the list"
        );
    }

    /// 超时重发用同一个 seq（飞控据此把重复请求折叠），重试用尽后清状态。
    #[tokio::test]
    async fn erase_timeout_retries_same_seq_then_gives_up() {
        let (mut t, mut rx) = transfer(".");
        t.entries = one_entry(1, 10);
        t.submit(LogRemoteCmd::Erase { id: 1 }).await;
        let Some(MavMessage::FILE_TRANSFER_PROTOCOL(first)) = rx.recv().await else {
            panic!("no first packet was sent");
        };
        let first_seq = u16::from_le_bytes([first.payload[0], first.payload[1]]);
        for _ in 0..ERASE_MAX_RETRY {
            t.erase
                .as_mut()
                .expect("still waiting for the reply")
                .sent_at = Instant::now() - ERASE_TIMEOUT - Duration::from_millis(1);
            t.tick().await;
            let Some(MavMessage::FILE_TRANSFER_PROTOCOL(again)) = rx.try_recv().ok() else {
                panic!("RemoveFile must be resent after a timeout");
            };
            assert_eq!(
                u16::from_le_bytes([again.payload[0], again.payload[1]]),
                first_seq
            );
            assert_eq!(again.payload[3], crate::mavftp::OP_REMOVE);
            assert!(t.erase.is_some(), "retry limit not reached yet");
        }
        t.erase
            .as_mut()
            .expect("still waiting for the reply")
            .sent_at = Instant::now() - ERASE_TIMEOUT - Duration::from_millis(1);
        t.tick().await;
        assert!(t.erase.is_none(), "must give up when retries are exhausted");
        assert_eq!(
            t.entries.len(),
            1,
            "a timeout is not a deletion; the list is kept"
        );
        assert!(rx.try_recv().is_err(), "no more requests after giving up");
    }

    /// 白名单：只有日志目录下的日志文件能删。
    #[test]
    fn erase_path_whitelist() {
        assert!(erase_path_allowed("/APM/LOGS/00000003.BIN", false));
        assert!(!erase_path_allowed("/APM/LOGS/../../secret.BIN", false));
        assert!(!erase_path_allowed("/APM/LOGS/00000003.bin", false));
        assert!(!erase_path_allowed("/APM/other/1.BIN", false));
        assert!(erase_path_allowed("@MAV_LOG/2026-01-02/22_46_43.ulg", true));
        assert!(!erase_path_allowed("@MAV_LOG/../../etc/passwd", true));
        assert!(!erase_path_allowed("@MAV_LOG/x.txt", true));
    }

    /// 飞控报的偏移跳变（中间丢了）：按飞控的偏移对齐，不留空洞。
    #[tokio::test]
    async fn offset_jump_resyncs_to_vehicle() {
        let (mut t, mut rx) = transfer(".");
        t.entries = vec![Entry {
            id: 1,
            size: 400,
            time_utc: 0,
            last: false,
        }];
        t.submit(LogRemoteCmd::Download { id: 1 }).await;
        t.ftp = None;
        t.ftp_deadline = None;
        t.start_legacy().await;
        let _ = rx.recv().await;

        // 请求 ofs=0 的那一段丢了，飞控直接回了 ofs=90 的下一段
        assert!(t.on_message(&log_data(1, 90, 90), 1, 1).await);
        let dl = t.download.as_ref().unwrap();
        assert_eq!(dl.ofs, 180);
        assert_eq!(
            dl.buf.len(),
            90,
            "the offset jump must not leave a 90-byte hole"
        );
    }

    fn drain_control(
        rx: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<String>>,
    ) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        while let Ok(s) = rx.try_recv() {
            out.push(serde_json::from_str(s.as_str()).expect("control frame must be JSON"));
        }
        out
    }

    /// 删除应答必须同时匹配 req_opcode=RemoveFile、seq=ERASE_SEQ、session=0；
    /// 任一不符都不能认领（旧应答/别的请求的应答不能提前结束等待）。
    #[tokio::test]
    async fn erase_reply_with_wrong_seq_session_or_opcode_is_ignored() {
        let (mut t, _rx) = transfer(".");
        t.entries = one_entry(5, 2048);
        t.submit(LogRemoteCmd::Erase { id: 5 }).await;
        let bad = [
            ftp_reply(
                ERASE_SEQ + 1,
                0,
                crate::mavftp::OP_ACK,
                crate::mavftp::OP_REMOVE,
                0,
            ),
            ftp_reply(
                ERASE_SEQ,
                1,
                crate::mavftp::OP_ACK,
                crate::mavftp::OP_REMOVE,
                0,
            ),
            ftp_reply(
                ERASE_SEQ,
                0,
                crate::mavftp::OP_ACK,
                crate::mavftp::OP_LIST,
                0,
            ),
        ];
        for reply in &bad {
            assert!(
                !t.on_message(reply, 1, 1).await,
                "a mismatched reply must not be claimed"
            );
            assert!(
                t.erase.is_some(),
                "still waiting for the correct deletion reply"
            );
            assert_eq!(
                t.entries.len(),
                1,
                "must not remove from the list before confirmation"
            );
        }
        // 最终正确的应答仍能被接受
        let good = ftp_reply(
            ERASE_SEQ,
            0,
            crate::mavftp::OP_ACK,
            crate::mavftp::OP_REMOVE,
            0,
        );
        assert!(t.on_message(&good, 1, 1).await);
        assert!(t.erase.is_none());
        assert!(t.entries.is_empty());
    }

    /// 只接受来自 (sysid, 1) 的日志/FTP 应答：别的系统/组件回同一 seq/session 的 ACK 也不算。
    #[tokio::test]
    async fn erase_reply_from_other_source_is_ignored() {
        let (mut t, _rx) = transfer(".");
        t.entries = one_entry(5, 2048);
        t.submit(LogRemoteCmd::Erase { id: 5 }).await;
        let good = ftp_reply(
            ERASE_SEQ,
            0,
            crate::mavftp::OP_ACK,
            crate::mavftp::OP_REMOVE,
            0,
        );
        for (sysid, compid) in [(2u8, 1u8), (1, 2)] {
            assert!(!t.on_message(&good, sysid, compid).await);
        }
        assert!(t.erase.is_some());
        assert_eq!(t.entries.len(), 1);
        // 本飞控 (1,1) 的应答才被接受
        assert!(t.on_message(&good, 1, 1).await);
        assert!(t.erase.is_none());
        assert!(t.entries.is_empty());
    }

    /// 断链收尾：MAVFTP 下载在途 → 广播 progress(error)，清空全部在途状态。
    #[tokio::test]
    async fn link_down_aborts_ftp_download_and_emits_terminal_frame() {
        let dir = scratch_dir();
        let (mut t, mut rx) = transfer(dir.to_str().expect("temp directory must be UTF-8"));
        t.entries = one_entry(7, 2048);
        let mut ctl = t.hub.subscribe_control();
        t.submit(LogRemoteCmd::Download { id: 7 }).await;
        assert!(t.ftp.is_some() && t.ftp_meta.is_some());
        assert!(rx.try_recv().is_ok(), "submit must send RESET");
        t.on_link_down();
        assert!(t.ftp.is_none() && t.ftp_meta.is_none());
        assert!(t.ftp_deadline.is_none() && t.ftp_path.is_none() && !t.ftp_need_open);
        assert!(t.entries.is_empty() && t.px4_paths.is_empty());
        let frames = drain_control(&mut ctl);
        let f = frames
            .iter()
            .find(|f| f["type"] == "log.download.progress")
            .expect("expected a terminal download progress frame");
        assert_eq!(f["state"], "error");
        assert_eq!(f["id"], 7);
        assert_eq!(
            f["message"],
            i18n::tr!("be.gcsd.log_link.link_down_aborted")
        );
        // 收尾后 tick 不再发任何 MAVLink 包
        t.tick().await;
        assert!(rx.try_recv().is_err());
    }

    /// 断链收尾：LOG_REQUEST_DATA 老路下载在途 → 同样广播 progress(error)。
    #[tokio::test]
    async fn link_down_aborts_legacy_download_with_progress_error() {
        let dir = scratch_dir();
        let (mut t, mut rx) = transfer(dir.to_str().expect("temp directory must be UTF-8"));
        t.entries = one_entry(3, 200);
        let mut ctl = t.hub.subscribe_control();
        t.submit(LogRemoteCmd::Download { id: 3 }).await;
        let _ = rx.recv().await;
        t.ftp = None;
        t.ftp_deadline = None;
        t.start_legacy().await;
        assert!(t.download.is_some());
        let _ = rx.recv().await; // LOG_REQUEST_DATA
        let _ = drain_control(&mut ctl); // starting progress
        t.on_link_down();
        assert!(t.download.is_none());
        let frames = drain_control(&mut ctl);
        let f = frames
            .iter()
            .find(|f| f["type"] == "log.download.progress")
            .expect("expected a terminal download progress frame");
        assert_eq!(f["state"], "error");
        assert_eq!(f["id"], 3);
        assert_eq!(
            f["message"],
            i18n::tr!("be.gcsd.log_link.link_down_aborted")
        );
    }

    /// 断链收尾：列表 / PX4 路径解析 → log.error(disconnected)；删除在途 → erased(ok=false)。
    #[tokio::test]
    async fn link_down_clears_listing_resolve_and_erase_with_terminal_frames() {
        // ArduPilot 列表
        let (mut t, _rx) = transfer(".");
        let mut ctl = t.hub.subscribe_control();
        t.submit(LogRemoteCmd::List).await;
        assert!(t.listing.is_some());
        t.on_link_down();
        assert!(t.listing.is_none());
        let frames = drain_control(&mut ctl);
        assert!(
            frames
                .iter()
                .any(|f| f["type"] == "log.error" && f["code"] == "disconnected")
        );

        // PX4 的 MAVFTP 列表遍历（resolve）
        let (mut t, _rx) = transfer(".");
        let mut ctl = t.hub.subscribe_control();
        t.start_resolve(123, false).await;
        assert!(t.resolve.is_some());
        t.on_link_down();
        assert!(t.resolve.is_none());
        let frames = drain_control(&mut ctl);
        assert!(
            frames
                .iter()
                .any(|f| f["type"] == "log.error" && f["code"] == "disconnected")
        );

        // 删除在途
        let (mut t, _rx) = transfer(".");
        let mut ctl = t.hub.subscribe_control();
        t.entries = one_entry(5, 2048);
        t.submit(LogRemoteCmd::Erase { id: 5 }).await;
        assert!(t.erase.is_some());
        t.on_link_down();
        assert!(t.erase.is_none());
        let frames = drain_control(&mut ctl);
        let f = frames
            .iter()
            .find(|f| f["type"] == "log.remote.erased")
            .expect("expected a deletion failure terminal frame");
        assert_eq!(f["ok"], false);
        assert_eq!(f["message"], i18n::tr!("be.gcsd.log_link.link_down"));
        assert_eq!(f["id"], 5);
    }
}
