//! 视频管理器（proto/video.md）：一路共享上游 RTSP，多个 `/video/ws` 客户端共享同一份 H.264 流。
//!
//! 结构：
//!
//! * [`VideoManager`] 是句柄（`Clone`），挂在 `AppState` 上；
//! * 内部一个 **supervisor 任务** 接收 `Configure(url)` 命令：换 URL 时取消旧连接任务
//!   （先请它发 TEARDOWN，最多等 400ms，再 abort），再为新的 URL 起连接任务；
//! * 连接任务（[`crate::video_rtsp`]）负责 RTSP 握手、保活、RTP 重组，把 config 帧与
//!   AVCC 帧发布到进程内 `broadcast` 通道（容量有限，慢客户端自然丢弃旧帧后重同步）；
//! * 状态变化通过 `hub.broadcast_control` 发 `video.state` JSON；`video.get` 直接读当前状态。
//!
//! **凭据**：URL 里的 `user:pass@` 只存在于设置文件与 `Inner::url_raw`（不对外）；状态帧、
//! 日志与 detail 只使用 [`sanitize_rtsp_url`] 之后的文本。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use bytes::Bytes;
use serde_json::json;
use tokio::sync::{broadcast, mpsc, watch};
use tracing::warn;

use crate::hub::Hub;
use crate::settings::AppSettings;

/// 进程内媒体广播队列长度（帧数）。128 帧在 25 fps 下约 5 秒。
pub const BROADCAST_CAPACITY: usize = 128;
/// 断线重连退避（秒）。
pub const BACKOFF_SECS: [u64; 3] = [1, 3, 5];

/// 当前可用的 H.264 解码配置（一份 SPS + 一组 PPS）。
#[derive(Debug, Clone)]
pub struct AvcConfig {
    /// 单调递增 id：客户端用它去重（同 id 的 config 不重复发送）。
    pub id: u64,
    /// `avc1.PPCCLL`。
    pub codec: String,
    /// AVCDecoderConfigurationRecord 字节。
    pub description: Vec<u8>,
    pub width: u16,
    pub height: u16,
    /// 已经编码好的 DV config 二进制帧（16 字节头 + 载荷）。
    pub wire: Bytes,
}

/// 一个 AVCC 访问单元（已编码为 DV frame 二进制帧）。
#[derive(Debug, Clone)]
pub struct VideoFrame {
    pub timestamp_us: u64,
    pub keyframe: bool,
    pub wire: Bytes,
}

/// 广播给所有 `/video/ws` 客户端的内部事件。
#[derive(Debug)]
pub enum Media {
    /// 上游切换/停止：客户端丢弃已缓存的 config，重新等待 config + 关键帧。
    Reset,
    Config(Arc<AvcConfig>),
    Frame(Arc<VideoFrame>),
    /// G.711 音频帧（kind=3）。与视频帧独立的通道，客户端不要求关键帧对齐。
    Audio(Arc<Bytes>),
}

/// 对外可见的状态快照（`video.state` / `video.get` 的字段来源）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Status {
    state: &'static str,
    detail: String,
    codec: String,
    width: u16,
    height: u16,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            state: "idle",
            detail: String::new(),
            codec: String::new(),
            width: 0,
            height: 0,
        }
    }
}

enum SupervisorCmd {
    Configure(String),
}

pub(crate) struct Inner {
    hub: Arc<Hub>,
    settings: Arc<Mutex<AppSettings>>,
    settings_path: PathBuf,
    status: Mutex<Status>,
    config: RwLock<Option<Arc<AvcConfig>>>,
    media_tx: broadcast::Sender<Arc<Media>>,
    cmd_tx: mpsc::UnboundedSender<SupervisorCmd>,
    next_config_id: AtomicU64,
    url_set: AtomicBool,
}

impl Inner {
    fn lock_status(&self) -> std::sync::MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 当前 `video.state` JSON。**不含 URL**，只含 `url_set` 布尔。
    pub fn state_json(&self) -> String {
        let s = self.lock_status().clone();
        json!({
            "type": "video.state",
            "state": s.state,
            "detail": s.detail,
            "codec": s.codec,
            "width": s.width,
            "height": s.height,
            "url_set": self.url_set.load(Ordering::Relaxed),
        })
        .to_string()
    }

    fn broadcast_status(&self) {
        self.hub.broadcast_control(self.state_json());
    }

    /// 发布一个非 streaming 状态（idle / connecting / error / unsupported）并广播。
    /// codec / width / height 清零：它们只在真正有流时才有意义。
    pub(crate) fn publish(&self, state: &'static str, detail: String) {
        {
            let mut s = self.lock_status();
            s.state = state;
            s.detail = detail;
            s.codec = String::new();
            s.width = 0;
            s.height = 0;
        }
        self.broadcast_status();
    }

    pub fn current_config(&self) -> Option<Arc<AvcConfig>> {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 清空当前 config 并通知所有客户端 Reset。
    pub(crate) fn reset_media(&self) {
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = self.media_tx.send(Arc::new(Media::Reset));
    }

    /// 把流状态切到 streaming（codec/宽高变了也会重新广播）。
    fn ensure_streaming(&self, cfg: &AvcConfig) {
        let changed = {
            let mut s = self.lock_status();
            let changed = s.state != "streaming"
                || s.codec != cfg.codec
                || s.width != cfg.width
                || s.height != cfg.height
                || !s.detail.is_empty();
            if changed {
                s.state = "streaming";
                s.detail = String::new();
                s.codec = cfg.codec.clone();
                s.width = cfg.width;
                s.height = cfg.height;
            }
            changed
        };
        if changed {
            self.broadcast_status();
        }
    }

    /// 把一组 codec 字符串 + 配置描述发布为当前 config（H.264/H.265 共用）。
    fn install_config(&self, codec: String, description: Vec<u8>, width: u16, height: u16) {
        let wire = match media::wire::encode_config(&codec, &description) {
            Ok(w) => Bytes::from(w),
            Err(e) => {
                warn!(error = %e, "failed to encode DV config frame");
                return;
            }
        };
        let id = self.next_config_id.fetch_add(1, Ordering::Relaxed) + 1;
        let cfg = Arc::new(AvcConfig {
            id,
            codec,
            description,
            width,
            height,
            wire,
        });
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = Some(cfg.clone());
        let _ = self.media_tx.send(Arc::new(Media::Config(cfg.clone())));
        // 流运行期间参数集更新：同步状态里的 codec/宽高（变化才广播）。
        if self.lock_status().state == "streaming" {
            self.ensure_streaming(&cfg);
        }
    }

    /// 由连接任务调用：捕获到 SPS/PPS（首次或更新）→ 构造 avcC、存为当前 config、广播 Config 帧。
    pub(crate) fn publish_config(&self, raw: &media::h264::RawConfig) {
        let info = match media::avc::build_avc_info(&raw.sps, &raw.pps) {
            Ok(i) => i,
            Err(e) => {
                warn!(error = %e, "failed to build avcC from SPS/PPS; ignoring this config");
                return;
            }
        };
        self.install_config(info.codec, info.description, info.width, info.height);
    }

    /// 由连接任务调用：捕获到 VPS/SPS/PPS（首次或更新）→ 构造 hvcC、存为当前 config、广播 Config 帧。
    ///
    /// HEVC 的宽高不从 SPS 解析（前端以实际解码帧为准），因此填 0。
    pub(crate) fn publish_hevc_config(&self, raw: &media::h265::RawHevcConfig) {
        let info = match media::hevc::build_hevc_info(&raw.vps, &raw.sps, &raw.pps) {
            Ok(i) => i,
            Err(e) => {
                warn!(error = %e, "failed to build hvcC from VPS/SPS/PPS; ignoring this config");
                return;
            }
        };
        self.install_config(info.codec, info.description, 0, 0);
    }

    /// 由连接任务调用：发布一帧 G.711 音频（kind=3 DV 帧）。
    pub(crate) fn publish_audio(&self, timestamp_us: u64, pcma: bool, payload: &[u8]) {
        let wire = Bytes::from(media::wire::encode_audio(timestamp_us, pcma, payload));
        let _ = self.media_tx.send(Arc::new(Media::Audio(Arc::new(wire))));
    }

    /// 由连接任务调用：发布一个完整的 AVCC 访问单元（先确保 streaming 状态已广播）。
    pub(crate) fn publish_frame(&self, timestamp_us: u64, keyframe: bool, avcc_payload: &[u8]) {
        if let Some(cfg) = self.current_config() {
            self.ensure_streaming(&cfg);
        }
        let wire = Bytes::from(media::wire::encode_frame(
            timestamp_us,
            keyframe,
            avcc_payload,
        ));
        let _ = self
            .media_tx
            .send(Arc::new(Media::Frame(Arc::new(VideoFrame {
                timestamp_us,
                keyframe,
                wire,
            }))));
    }
}

/// 视频管理器句柄。克隆共享同一路上游与同一份状态。
#[derive(Clone)]
pub struct VideoManager {
    inner: Arc<Inner>,
}

impl VideoManager {
    /// 创建管理器并启动 supervisor 任务。初始 URL 取自 `settings.video_url`：
    /// 为空则保持 idle，不发起任何网络连接。
    pub fn spawn(hub: Arc<Hub>, settings: Arc<Mutex<AppSettings>>, settings_path: PathBuf) -> Self {
        let (media_tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            hub,
            settings,
            settings_path,
            status: Mutex::new(Status::default()),
            config: RwLock::new(None),
            media_tx,
            cmd_tx,
            next_config_id: AtomicU64::new(0),
            url_set: AtomicBool::new(false),
        });
        // supervisor 只持 Weak：管理器被丢弃后 sender 随之关闭，任务自然退出并取消上游连接。
        tokio::spawn(supervisor(cmd_rx, Arc::downgrade(&inner)));
        let initial = inner
            .settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .video_url
            .trim()
            .to_string();
        let mgr = Self { inner };
        if initial.is_empty() {
            mgr.inner.url_set.store(false, Ordering::Relaxed);
        } else {
            mgr.switch(initial);
        }
        mgr
    }

    /// 当前状态帧（`video.state` 的 JSON 文本）。
    pub fn state_json(&self) -> String {
        self.inner.state_json()
    }

    /// 当前可用的解码配置（尚无 SPS/PPS 时为 None）。
    pub fn current_config(&self) -> Option<Arc<AvcConfig>> {
        self.inner.current_config()
    }

    /// 订阅进程内媒体广播（新连接建立时调用）。
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Media>> {
        self.inner.media_tx.subscribe()
    }

    /// 处理 `/ws` 的 `video.configure`：trim → 写设置并落盘 → 切换上游。
    /// 空字符串 = 停止并断开。
    pub fn configure(&self, raw_url: &str) {
        let url = raw_url.trim().to_string();
        let snapshot = {
            let mut g = self
                .inner
                .settings
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let changed = g.video_url != url;
            if changed {
                g.video_url = url.clone();
                g.normalize();
            }
            changed.then(|| g.clone())
        };
        if let Some(snapshot) = snapshot {
            // 落盘失败不阻止视频生效（内存里已经是新值），但要留日志。
            if let Err(e) = snapshot.save(&self.inner.settings_path) {
                warn!(error = %e, "failed to persist video URL to settings.json; the in-memory value still applies");
            }
        }
        self.switch(url);
    }

    /// 处理 `POST /settings` 的 `video_url` 补丁：设置与落盘由调用方完成，这里只切换上游。
    pub fn apply_settings_url(&self, raw_url: &str) {
        self.switch(raw_url.trim().to_string());
    }

    /// 切换上游：清空 config → 广播 Reset → 立即发布 connecting/idle → 交给 supervisor。
    fn switch(&self, url: String) {
        let nonempty = !url.is_empty();
        self.inner.url_set.store(nonempty, Ordering::Relaxed);
        self.inner.reset_media();
        if url.is_empty() {
            self.inner.publish("idle", String::new());
        } else {
            self.inner.publish(
                "connecting",
                i18n::tr!(
                    "be.srv_http.rtsp.connecting",
                    "url" => sanitize_rtsp_url(&url)
                ),
            );
        }
        if self
            .inner
            .cmd_tx
            .send(SupervisorCmd::Configure(url))
            .is_err()
        {
            warn!("video supervisor has stopped; configure did not take effect");
        }
    }
}

/// supervisor：串行处理 Configure 命令，负责取消旧连接任务、启动新连接任务。
async fn supervisor(mut rx: mpsc::UnboundedReceiver<SupervisorCmd>, inner: Weak<Inner>) {
    let mut current: Option<(watch::Sender<bool>, tokio::task::JoinHandle<()>)> = None;
    while let Some(cmd) = rx.recv().await {
        match cmd {
            SupervisorCmd::Configure(url) => {
                stop_current(&mut current).await;
                let Some(inner) = inner.upgrade() else { break };
                if url.is_empty() {
                    // drop(inner) 后回到 recv 等待；没有强引用残留。
                    continue;
                }
                let (tx, cancel) = watch::channel(false);
                let weak = Arc::downgrade(&inner);
                // 连接任务只持 Weak：管理器丢弃后不会因任务持有 Arc 而成环泄漏。
                let handle = tokio::spawn(async move {
                    crate::video_rtsp::connection_loop(weak, url, cancel).await;
                });
                current = Some((tx, handle));
                drop(inner);
            }
        }
    }
    stop_current(&mut current).await;
}

/// 取消当前连接任务：先发取消信号让它自己发 TEARDOWN/退出，最多等 400ms，超时 abort。
async fn stop_current(current: &mut Option<(watch::Sender<bool>, tokio::task::JoinHandle<()>)>) {
    if let Some((tx, mut handle)) = current.take() {
        let _ = tx.send(true);
        if tokio::time::timeout(Duration::from_millis(400), &mut handle)
            .await
            .is_err()
        {
            handle.abort();
            let _ = handle.await;
        }
    }
}

/// URL 脱敏：只保留 `scheme://host[:port]/path`，去掉 `user:pass@`、query 与 fragment。
///
/// 也用于非法 URL：无法识别的部分只做保守处理（不原样回显）。
pub fn sanitize_rtsp_url(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    let (scheme, rest) = match raw.split_once("://") {
        Some((s, r)) => (s, r),
        None => {
            // 不是一个带 scheme 的 URL：只回显 scheme 前缀（如果有），其余一律隐藏。
            return match raw.split_once(':') {
                Some((s, _))
                    if s.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.'
                    }) =>
                {
                    format!("{}://<invalid>", s)
                }
                _ => "<invalid url>".to_string(),
            };
        }
    };
    let scheme_ok = scheme
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
        && !scheme.is_empty();
    if !scheme_ok {
        return "<invalid url>".to_string();
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    // 最后一个 '@' 之后才是 host[:port]；userinfo 里即使含 '@' 也能正确剥掉。
    let hostport = match authority.rfind('@') {
        Some(pos) => &authority[pos + 1..],
        None => authority,
    };
    let tail = &rest[authority_end..];
    let path_end = tail.find(['?', '#']).unwrap_or(tail.len());
    let path = &tail[..path_end];
    let hostport: String = hostport.chars().filter(|c| !c.is_control()).collect();
    let path: String = path.chars().filter(|c| !c.is_control()).collect();
    if path.is_empty() {
        format!("{}://{}/", scheme, hostport)
    } else {
        format!("{}://{}{}", scheme, hostport, path)
    }
}

/// 兜底脱敏任意 detail 文本：把可能出现的完整 URL / userinfo 替换成脱敏形式。
///
/// 连接任务本来就不把原始 URL 放进错误信息；这一层防止第三方错误文本（如 RTSP 状态行）
/// 意外回显了带凭据的地址。
pub fn redact_detail(detail: &str, raw_url: &str) -> String {
    let raw = raw_url.trim();
    let mut out = detail.to_string();
    if raw.is_empty() {
        return out;
    }
    let clean = sanitize_rtsp_url(raw);
    if raw != clean {
        out = out.replace(raw, &clean);
    }
    // 再单独清掉 userinfo（如 `user:pass@` 或 `user:pass`）：
    if let Some((_, rest)) = raw.split_once("://") {
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        if let Some(pos) = authority.rfind('@') {
            let userinfo = &authority[..pos];
            if userinfo.len() >= 3 {
                out = out.replace(userinfo, "***");
            }
            if let Some((_, pass)) = userinfo.split_once(':') {
                if pass.len() >= 3 {
                    out = out.replace(pass, "***");
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_userinfo_and_query() {
        assert_eq!(
            sanitize_rtsp_url("rtsp://admin:s3cret@192.168.1.50:8554/live/ch1?token=abc#x"),
            "rtsp://192.168.1.50:8554/live/ch1"
        );
        assert_eq!(
            sanitize_rtsp_url("rtsp://user:p@ss@cam/stream"),
            "rtsp://cam/stream"
        );
        assert_eq!(sanitize_rtsp_url("rtsp://cam"), "rtsp://cam/");
        assert_eq!(
            sanitize_rtsp_url("  rtsp://user:pass@cam/a/b  "),
            "rtsp://cam/a/b"
        );
        assert_eq!(
            sanitize_rtsp_url("rtsp://[fe80::1]:554/x"),
            "rtsp://[fe80::1]:554/x"
        );
        assert_eq!(sanitize_rtsp_url(""), "");
    }

    #[test]
    fn sanitize_never_leaks_credentials_on_garbage() {
        let s = sanitize_rtsp_url("not a url admin:secret");
        assert!(!s.contains("admin") && !s.contains("secret"), "{s}");
        let s = sanitize_rtsp_url("http://user:pass@host/path");
        assert_eq!(s, "http://host/path");
        let s = sanitize_rtsp_url("rtsp://admin:secret@");
        assert!(!s.contains("admin") && !s.contains("secret"));
    }

    #[test]
    fn redact_detail_removes_raw_url_and_password() {
        let raw = "rtsp://admin:pa55word@192.168.1.50/live";
        let msg = format!("connecting to {raw} failed: password pa55word is invalid");
        let red = redact_detail(&msg, raw);
        assert!(!red.contains("pa55word"), "{red}");
        assert!(!red.contains("admin"), "{red}");
        assert!(red.contains("rtsp://192.168.1.50/live"), "{red}");
        // 普通文本不变
        assert_eq!(redact_detail("timeout", raw), "timeout");
    }

    /// 管理器级行为：用 tokio 测试 + 一个没人监听的端口，确认状态广播与脱敏。
    #[tokio::test]
    async fn configure_publishes_sanitized_states_and_persists() {
        let dir = std::env::temp_dir().join(format!("rgcs-video-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");
        let hub = Hub::new(16);
        let mut ctl = hub.subscribe_control();
        let settings = Arc::new(Mutex::new(AppSettings::default()));
        let mgr = VideoManager::spawn(hub.clone(), settings.clone(), path.clone());
        // 初始 idle，不发起任何连接
        let v: serde_json::Value = serde_json::from_str(&mgr.state_json()).unwrap();
        assert_eq!(v["type"], "video.state");
        assert_eq!(v["state"], "idle");
        assert_eq!(v["codec"], "");
        assert_eq!(v["width"], 0);
        assert_eq!(v["url_set"], false);
        assert!(
            ctl.try_recv().is_err(),
            "no broadcast expected at startup without a URL"
        );

        // 配置一个带凭据的 URL
        mgr.configure("  rtsp://admin:pa55word@127.0.0.1:1/live  ");
        let first = ctl
            .try_recv()
            .expect("configure should broadcast a state immediately");
        let v: serde_json::Value = serde_json::from_str(&first).unwrap();
        assert_eq!(v["type"], "video.state");
        assert_eq!(v["state"], "connecting");
        assert_eq!(v["url_set"], true);
        assert_eq!(v["codec"], "");
        let text = first.as_str();
        assert!(
            !text.contains("pa55word") && !text.contains("admin"),
            "{text}"
        );
        let _ = v;
        assert!(first.contains("rtsp://127.0.0.1:1/live"));

        // 设置已更新并落盘（settings.json 里保留原始 URL 供下次启动自动连接）
        assert_eq!(
            settings.lock().unwrap().video_url,
            "rtsp://admin:pa55word@127.0.0.1:1/live"
        );
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["video_url"], "rtsp://admin:pa55word@127.0.0.1:1/live");
        assert!(!mgr.state_json().contains("pa55word"));

        // 空字符串 = 停止 → idle
        mgr.configure("");
        let mut saw_idle = false;
        for _ in 0..8 {
            match ctl.try_recv() {
                Ok(t) => {
                    let v: serde_json::Value = serde_json::from_str(&t).unwrap();
                    if v["state"] == "idle" {
                        saw_idle = true;
                        assert_eq!(v["url_set"], false);
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        assert!(saw_idle, "configure('') should broadcast idle");
        assert_eq!(settings.lock().unwrap().video_url, "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn apply_settings_url_switches_without_rewriting_settings() {
        let dir = std::env::temp_dir().join(format!("rgcs-video-test2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");
        let hub = Hub::new(16);
        let settings = Arc::new(Mutex::new(AppSettings::default()));
        let mgr = VideoManager::spawn(hub, settings.clone(), path.clone());
        mgr.apply_settings_url("rtsp://127.0.0.1:1/x");
        let v: serde_json::Value = serde_json::from_str(&mgr.state_json()).unwrap();
        assert_eq!(v["state"], "connecting");
        assert_eq!(v["url_set"], true);
        // 不写设置、不落盘
        assert_eq!(settings.lock().unwrap().video_url, "");
        assert!(!path.exists());
        mgr.apply_settings_url("");
        let v: serde_json::Value = serde_json::from_str(&mgr.state_json()).unwrap();
        assert_eq!(v["state"], "idle");
    }

    #[tokio::test]
    async fn invalid_url_becomes_error_and_never_retries() {
        let dir = std::env::temp_dir().join(format!("rgcs-video-test3-{}", std::process::id()));
        let path = dir.join("settings.json");
        let hub = Hub::new(16);
        let mut ctl = hub.subscribe_control();
        let settings = Arc::new(Mutex::new(AppSettings::default()));
        let mgr = VideoManager::spawn(hub, settings, path);
        mgr.configure("http://user:topsecret@127.0.0.1:1/x");
        // 等到 error 状态
        let mut detail = String::new();
        for _ in 0..50 {
            if let Ok(t) = ctl.try_recv() {
                let v: serde_json::Value = serde_json::from_str(&t).unwrap();
                if v["state"] == "error" {
                    detail = v["detail"].as_str().unwrap_or("").to_string();
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !detail.is_empty(),
            "an invalid scheme should enter the error state"
        );
        assert!(
            !detail.contains("topsecret") && !detail.contains("user"),
            "{detail}"
        );
        assert!(!mgr.state_json().contains("topsecret"));
        mgr.configure("");
    }
}
