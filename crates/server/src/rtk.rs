//! RTK：NTRIP 客户端 + RTCM 差分数据注入。
//!
//! ## 两种做法，这条链路对应哪一种
//!
//! | 做法 | 谁注入 | 本项目 |
//! |---|---|---|
//! | 串口直插 GPS 模块 | MP 的「RTK/GPS Inject」串口模式 | 不做（要独占一个串口，与链路冲突） |
//! | 经飞控转发 | MP 的 NTRIP 模式 / QGC | **就是这条**：`GPS_RTCM_DATA`(233) |
//!
//! RTCM 从 caster 拉下来，切成 180 字节一片，用 `GPS_RTCM_DATA` 发给飞控，
//! 飞控把它转给 GPS 的 UART。差分生效后 `GPS_RAW_INT.fix_type` 会从 3 跳到 5（浮点解）
//! 或 6（固定解），`GPS_RTK`(127) 会带来基线与精度。
//!
//! ## 为什么 NTRIP 客户端放后端
//!
//! 浏览器连不了裸 TCP（WebSocket 不是 TCP 透传），而 NTRIP 就是「TCP 上先发一个
//! HTTP 请求，之后是一条裸字节流」。另外 GGA 上报要用**飞控当前的位置**——
//! 那份数据本来就在后端。
//!
//! ## 协议要点（NTRIP 2.0）
//!
//! ```text
//! GET /MOUNTPOINT HTTP/1.0
//! Host: caster:2101
//! Ntrip-Version: Ntrip/2.0
//! User-Agent: NTRIP rgcs/0.1
//! Authorization: Basic base64(user:pass)
//! ```
//!
//! 回应 `HTTP/1.1 200 OK`（或老式 `ICY 200 OK`）之后就是 RTCM 流，没有长度、
//! 没有分块边界，只能按字节读。**读不出来就断**，不要等——caster 挂起时
//! `read` 会一直不返回，必须靠超时兜住。
//!
//! Ntrip 2.0 要求客户端**周期性上报 GGA**（caster 靠它做 VRS 网格式改正），
//! 一般 5~10 秒一次。不上报的话，VRS 类挂载点根本不发数据。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tracing::{info, warn};

use crate::Hub;

/// 数据源类型。名字对齐 MP 的串口下拉（NTRIP / COMx / UDP Host / UDP Client / TCP Client）。
///
/// 为什么用一个扁平结构而不是 `serde(tag = "mode")` 的枚举：前端表单是「先选类型、
/// 再显示对应字段」，扁平结构让「切换类型时不丢已填的内容」这件事自然成立，
/// 也让 `POST /rtk/start` 的 body 始终是同一个形状。
#[derive(Debug, Clone, Deserialize)]
pub struct NtripConfig {
    /// `ntrip` / `serial` / `udp-host` / `udp-client` / `tcp-client`
    #[serde(default = "default_mode")]
    pub mode: String,
    /// 串口名（mode=serial），例如 COM14
    #[serde(default)]
    pub serial_port: String,
    #[serde(default = "default_baud")]
    pub baud: u32,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// 挂载点，形如 `RTCM32_GGB`；有的 caster 用 `user:pass@mount` 的旧写法，这里分开。
    #[serde(default)]
    pub mount: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub pass: String,
    /// 是否周期性上报 GGA（VRS 类挂载点必须开）
    #[serde(default = "default_true")]
    pub send_gga: bool,
    /// 断线后自动重连（默认开）。串口/UDP 模式忽略此项。
    #[serde(default = "default_true")]
    pub auto_reconnect: bool,
    /// 最多重试几次
    #[serde(default = "default_retries")]
    pub max_retries: u32,
    /// 每次重试的间隔（秒）
    #[serde(default = "default_retry_secs")]
    pub retry_secs: u32,
    ///
    /// GGA 兜底位置（WGS84 度 / 米）。
    ///
    /// **这是实测踩到的坑**：VRS 类 caster（国内绝大多数 CORS）在收到第一条 GGA 之前
    /// **一个字节都不发**。而飞控在室内、GPS 还没定位时 position 是 0,0，我们就不发 GGA，
    /// 于是状态显示「已连接、0 B/s」，看起来像连上了其实是死的。
    ///
    /// MP 用 `PlannedHomeLocation` 兜底，QGC 用「等首个 GGA 时 1 秒快重试」。这里两者都做：
    /// 飞控有定位就用飞控，没有就用这三个值；两个都没有才不发。
    ///
    /// GGA 来源模式：
    ///
    /// | 值 | 含义 |
    /// |---|---|
    /// | `auto`（默认） | 飞控定位 → 手填 → 地图 → 外网 IP，逐级兜底 |
    /// | `vehicle` | 只用飞控定位（没有就不发） |
    /// | `manual` | 只用手填坐标 |
    /// | `map-center` | 只用地图中心（随拖动实时更新） |
    /// | `map-picked` | 只用地图上右键选定的点 |
    /// | `ip` | 只用外网 IP |
    #[serde(default = "default_gga_mode")]
    pub gga_mode: String,
    #[serde(default)]
    pub gga_lat: Option<f64>,
    #[serde(default)]
    pub gga_lon: Option<f64>,
    #[serde(default)]
    pub gga_alt: Option<f64>,
}

fn default_mode() -> String {
    "ntrip".to_string()
}

fn default_retries() -> u32 {
    5
}

fn default_retry_secs() -> u32 {
    5
}

fn default_gga_mode() -> String {
    "auto".to_string()
}

fn default_baud() -> u32 {
    57600
}

fn default_port() -> u16 {
    2101
}

fn default_true() -> bool {
    true
}

/// 客户端状态。`state` 是给界面直接用的字符串，不在这里翻译。
#[derive(Debug, Clone, Serialize)]
pub struct RtkStatus {
    /// idle / connecting / streaming / error
    pub state: &'static str,
    pub host: String,
    pub port: u16,
    pub mount: String,
    /// 人类可读的数据源，例如 `serial:COM14:115200` / `ntrip://host:2101/MOUNT`
    pub source: String,
    /// 累计收到的原始字节
    pub bytes: u64,
    /// 累计**解析出的 RTCM 报文条数**（不是字节）。
    ///
    /// 这个数才是「差分链路真的在工作」的证据：caster 可能一直在发字节（心跳、
    /// HTML 错误页、源列表），但一条合法 RTCM 帧都没有。看门狗用的也是它。
    pub frames: u64,
    /// 最近 5 秒的平均速率（bit/s）；0 = 还没测出来
    pub bps: u64,
    /// 失败原因（state=error 时有值）
    pub error: String,
    /// GGA 上报来源：`vehicle`（飞控定位）/ `manual`（手填）/ `ip`（外网 IP）/ `none`（没报）
    pub gga_source: String,
    /// 实际上报给 caster 的 GGA 位置（地图上要画出来，尤其 IP 兜底时能一眼看出偏差）
    pub gga_lat: Option<f64>,
    pub gga_lon: Option<f64>,
    /// 已连接时长（秒）
    pub uptime_s: f64,
    /// RTCM 明细（消息号 / 星座时效 / 基准站 / 发送量）。MP 页面下半部分就是这些。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rtcm: Option<serde_json::Value>,
}

impl Default for RtkStatus {
    fn default() -> Self {
        Self {
            state: "idle",
            host: String::new(),
            port: 0,
            mount: String::new(),
            source: String::new(),
            bytes: 0,
            frames: 0,
            bps: 0,
            error: String::new(),
            gga_source: String::new(),
            gga_lat: None,
            gga_lon: None,
            uptime_s: 0.0,
            rtcm: None,
        }
    }
}

/// 一个 RTK 会话。整个进程只有一个——同时接两个 caster 没有意义，
/// 而且 RTCM 注入通道也只有一条。
pub struct RtkService {
    hub: Arc<Hub>,
    status: std::sync::Mutex<RtkStatus>,
    ///
    /// 会话代号。每次 `start()` 加一，正在跑的任务发现自己的代号过时了就退出。
    ///
    /// 为什么不用一个 `AtomicBool stop`：那样只能表达「停」，表达不了「换」——
    /// 换 caster 时既要停掉旧会话，又不能让旧会话把新会话的 stop 标志读成 true。
    /// 代号是唯一能同时表达这两件事的东西，也不会出现两个会话共用一个标志的竞争。
    generation: AtomicU64,
    running: AtomicBool,
    /// 自动重连的会话代号：断线后由重连任务推进，用户点停止时也会推进（从而作废）。
    ///
    /// 为什么要有它：NTRIP 断线是常态（caster 重启、网络抖动）。原来失败一次就停在
    /// `error` 等用户手动重连，现场没人盯着就一直没数据。这里对齐 MP / 参考实现的
    /// 「固定间隔重试 + 次数上限」。
    reconnect: AtomicU64,
    /// 地图侧坐标（中心或选定点），由前端 `POST /rtk/gga` 实时更新。
    /// 放在 Service 上而不是配置里：地图中心每次拖动都变，不能靠重启会话生效。
    map_point: std::sync::Mutex<Option<(f64, f64)>>,
}

impl RtkService {
    pub fn new(hub: Arc<Hub>) -> Arc<Self> {
        Arc::new(Self {
            hub,
            status: std::sync::Mutex::new(RtkStatus::default()),
            generation: AtomicU64::new(0),
            running: AtomicBool::new(false),
            reconnect: AtomicU64::new(0),
            map_point: std::sync::Mutex::new(None),
        })
    }

    pub fn status(&self) -> RtkStatus {
        self.status.lock().expect("rtk status").clone()
    }

    fn set_state(&self, state: &'static str, error: &str) {
        {
            let mut st = self.status.lock().expect("rtk status");
            st.state = state;
            st.error = error.to_string();
            if state == "idle" || state == "error" {
                st.bytes = 0;
                st.bps = 0;
                st.uptime_s = 0.0;
            }
        }
        self.broadcast();
    }

    fn broadcast(&self) {
        let st = self.status();
        if let Ok(v) = serde_json::to_value(&st) {
            let mut frame = v.clone();
            if let Some(o) = frame.as_object_mut() {
                o.insert("type".into(), serde_json::json!("rtk.status"));
            }
            self.hub.broadcast_control(frame.to_string());
        }
    }

    /// 启动一次连接。已有会话先停掉（换数据源时不用先手动停）。
    ///
    /// 五种源分两类：NTRIP 要做 HTTP 握手 + GGA 上报 + 看门狗；
    /// 其余四种（串口 / UDP Host / UDP Client / TCP Client）都是「拿一条裸字节流」，
    /// 走同一个 `run_stream`。
    pub fn start(self: &Arc<Self>, cfg: NtripConfig) {
        let epoch = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.running.store(true, Ordering::SeqCst);

        // 状态里的 source 是给界面看的：一串能认出来的地址
        let source = match cfg.mode.as_str() {
            "ntrip" => format!("ntrip://{}:{}/{}", cfg.host, cfg.port, cfg.mount),
            "serial" => format!("serial:{}:{}", cfg.serial_port, cfg.baud),
            "udp-host" => format!("udpin:0.0.0.0:{}", cfg.port),
            "udp-client" => format!("udpout:{}:{}", cfg.host, cfg.port),
            "tcp-client" => format!("tcp:{}:{}", cfg.host, cfg.port),
            other => i18n::tr!("be.srv_http.rtk.unknown_source", "source" => other),
        };
        {
            let mut st = self.status.lock().expect("rtk status");
            st.host = cfg.host.clone();
            st.port = cfg.port;
            st.mount = cfg.mount.clone();
            st.source = source.clone();
            st.bytes = 0;
            st.bps = 0;
            st.error.clear();
        }
        self.set_state("connecting", "");

        let me = self.clone();
        let hub = self.hub.clone();
        // 重连代号：新一轮 start() 或 stop() 都会推进它，旧的重连任务随之作废
        let reconn = self.reconnect.fetch_add(1, Ordering::SeqCst) + 1;
        tokio::spawn(async move {
            let err = if cfg.mode == "ntrip" {
                run_session(me.clone(), hub, cfg.clone(), epoch).await
            } else {
                match endpoint_of(&cfg) {
                    Some(ep) => run_stream(me.clone(), hub, ep, epoch).await,
                    None => i18n::tr!("be.srv_http.rtk.incomplete_source_params"),
                }
            };
            // 只有「自己还是当前会话」时才改状态，否则会把新会话覆盖成 idle
            if me.generation.load(Ordering::SeqCst) != epoch {
                return;
            }
            if me.is_stale(epoch) {
                me.running.store(false, Ordering::SeqCst);
                me.set_state("idle", "");
                return;
            }

            // 断线自动重连：5 次，间隔 5 秒（对齐 MP / 参考实现的策略）。
            // 只对 NTRIP 做：串口/UDP 断线通常意味着硬件问题，反复重连只会刷日志。
            if cfg.mode == "ntrip" && cfg.auto_reconnect {
                for attempt in 1..=cfg.max_retries.max(1) {
                    warn!(attempt, total = cfg.max_retries, err = %err, "NTRIP disconnected, retrying later");
                    {
                        let mut st = me.status.lock().expect("rtk status");
                        st.error = i18n::tr!(
                            "be.srv_http.rtk.retrying",
                            "error" => err,
                            "attempt" => attempt,
                            "total" => cfg.max_retries
                        );
                    }
                    me.broadcast();
                    tokio::time::sleep(Duration::from_secs(cfg.retry_secs.max(1) as u64)).await;
                    // 用户在这期间点了停止 / 换了数据源
                    if me.reconnect.load(Ordering::SeqCst) != reconn
                        || me.generation.load(Ordering::SeqCst) != epoch
                    {
                        return;
                    }
                    let retry_epoch = me.generation.fetch_add(1, Ordering::SeqCst) + 1;
                    let cfg2 = cfg.clone();
                    let hub2 = me.hub.clone();
                    let again = run_session(me.clone(), hub2, cfg2, retry_epoch).await;
                    if again.is_empty() {
                        // 成功连上过（run_session 正常返回空串表示被停）
                        me.running.store(false, Ordering::SeqCst);
                        me.set_state("idle", "");
                        return;
                    }
                    let _ = again;
                }
                me.running.store(false, Ordering::SeqCst);
                me.set_state(
                    "error",
                    &i18n::tr!(
                        "be.srv_http.rtk.retries_exhausted",
                        "error" => err,
                        "count" => cfg.max_retries
                    ),
                );
                return;
            }

            me.running.store(false, Ordering::SeqCst);
            me.set_state("error", &err);
        });
    }
    pub fn stop(&self) {
        // 推进代号让正在跑的会话退出，并把状态复位
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.reconnect.fetch_add(1, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);
        if self.status().state != "idle" {
            self.set_state("idle", "");
        }
    }

    /// 这个代号对应的会话是不是已经被换掉了 / 被停了。
    fn is_stale(&self, epoch: u64) -> bool {
        self.generation.load(Ordering::SeqCst) != epoch
    }
}
/// 构造 NTRIP 请求。`v2=true` 用 NTRIP 2.0 的写法，否则退回 1.0。
///
/// MP 的做法是**先试 v2，失败了再试 v1**（`CommsNTRIP.cs` 里两段 `linev1`/`linev2`）。
/// 原因很简单：很多自建 caster 只认 1.0，收到 `Ntrip-Version: Ntrip/2.0` 直接 400。
/// 而只发 1.0 又会丢掉 VRS 需要的 GGA 语义，所以不能一刀切用哪个。
fn build_request(addr: &str, mount: &str, cfg: &NtripConfig, v2: bool) -> String {
    let mut req = if v2 {
        format!("GET {mount} HTTP/1.1\r\nHost: {addr}\r\nNtrip-Version: Ntrip/2.0\r\n")
    } else {
        format!("GET {mount} HTTP/1.0\r\nHost: {addr}\r\n")
    };
    // User-Agent **必须以 NTRIP 开头**：很多 caster 靠这一行识别客户端类型，
    // 写成别的前缀会被当成浏览器请求直接拒掉。
    req.push_str("User-Agent: NTRIP rgcs/0.1\r\nConnection: close\r\n");
    if !cfg.user.is_empty() {
        req.push_str(&format!(
            "Authorization: Basic {}\r\n",
            base64(format!("{}:{}", cfg.user, cfg.pass).as_bytes())
        ));
    }
    req.push_str("\r\n");
    req
}

/// 连一次、发一次请求、读到响应头为止。成功返回 socket（已就绪，可以直接读 RTCM）。
async fn open_stream(
    addr: &str,
    mount: &str,
    cfg: &NtripConfig,
    v2: bool,
    svc: &Arc<RtkService>,
) -> Result<TcpStream, String> {
    let connect = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(addr)).await;
    let mut sock = match connect {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            return Err(i18n::tr!(
                "be.srv_http.rtk.connect_failed",
                "addr" => addr,
                "error" => e
            ));
        }
        Err(_) => {
            return Err(i18n::tr!(
                "be.srv_http.rtk.connect_timeout",
                "addr" => addr
            ));
        }
    };
    let _ = sock.set_nodelay(true);
    let req = build_request(addr, mount, cfg, v2);
    if let Err(e) = sock.write_all(req.as_bytes()).await {
        return Err(i18n::tr!("be.srv_http.rtk.send_request_failed", "error" => e));
    }

    // 只读到空行为止，**不读多**：多读的字节就是 RTCM 的开头，丢了会让差分流错位。
    let mut head = Vec::with_capacity(512);
    let mut byte = [0u8; 1];
    loop {
        match tokio::time::timeout(Duration::from_secs(15), sock.read(&mut byte)).await {
            Ok(Ok(1)) => {
                head.push(byte[0]);
                // ICY 类 caster 可能只有一个 \r\n 就直接进 body
                if head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") {
                    break;
                }
                if head.len() > 4096 {
                    return Err(i18n::tr!("be.srv_http.rtk.response_header_too_large"));
                }
            }
            Ok(Ok(_)) => {
                return Err(i18n::tr!("be.srv_http.rtk.closed_before_headers"));
            }
            Ok(Err(e)) => {
                return Err(i18n::tr!("be.srv_http.rtk.read_response_failed", "error" => e));
            }
            Err(_) => return Err(i18n::tr!("be.srv_http.rtk.no_response")),
        }
    }
    let head_text = String::from_utf8_lossy(&head).to_string();
    let first = head_text.lines().next().unwrap_or("").to_string();
    let ok = first.contains(" 200") || first.starts_with("ICY 200");
    if !ok {
        let hint = if first.contains("401") {
            i18n::tr!("be.srv_http.rtk.hint_bad_credentials")
        } else if first.contains("404") {
            i18n::tr!("be.srv_http.rtk.hint_mount_missing")
        } else if first.to_ascii_uppercase().contains("SOURCETABLE") {
            i18n::tr!("be.srv_http.rtk.hint_sourcetable")
        } else {
            String::new()
        };
        svc.set_state("error", &first);
        return Err(format!("{first}{hint}"));
    }
    Ok(sock)
}

/// RTCM 数据流的运行统计（对应 MP 页面下半部分的「消息 ID / 数据时效 / 基准站位置」）。
///
/// 为什么按**星座**而不是按消息号分组：一条 GPS 差分可能来自 1074（MSM4）也可能来自
/// 1077（MSM7），用户关心的是「GPS 的差分新鲜吗」，不是「1074 来了几条」。
/// 按 `msg / 10` 归组正好覆盖 MSM1..MSM7 全部变体（1071..1077 → 107）。
#[derive(Default)]
struct RtcmTrack {
    /// 每个消息号最后一次出现的时间与累计条数
    msg_last: std::collections::BTreeMap<u16, Instant>,
    msg_count: std::collections::BTreeMap<u16, u64>,
    /// 每个星座最后一次收到观测值的时间
    const_last: std::collections::BTreeMap<&'static str, Instant>,
    const_count: std::collections::BTreeMap<&'static str, u64>,
    /// 基准站坐标（来自 1005/1006），以及最后一次收到的时刻
    base: Option<(f64, f64, f64)>,
    base_at: Option<Instant>,
    /// 已注入给飞控的字节（分片后的 MAVLink 载荷总量）与 5 秒窗口
    sent_bytes: u64,
    window_sent: u64,
}

impl RtcmTrack {
    /// 记录一条报文。`sent` 是这条报文分片后的字节数。
    fn note(&mut self, msg: u16, sent: usize) {
        let now = Instant::now();
        self.msg_last.insert(msg, now);
        *self.msg_count.entry(msg).or_insert(0) += 1;
        self.sent_bytes += sent as u64;
        self.window_sent += sent as u64;
        if let Some(c) = constellation_of(msg) {
            self.const_last.insert(c, now);
            *self.const_count.entry(c).or_insert(0) += 1;
        }
        if msg == 1005 || msg == 1006 {
            self.base_at = Some(now);
        }
    }

    fn set_base(&mut self, pos: (f64, f64, f64)) {
        self.base = Some(pos);
    }

    /// 吐给状态的快照。年龄用秒数，不把 Instant 扔进 JSON。
    fn snapshot(&self) -> serde_json::Value {
        let age_opt = |i: Option<&Instant>| i.map(|x| x.elapsed().as_secs_f64());
        let msg_ids: Vec<serde_json::Value> = self
            .msg_count
            .iter()
            .map(|(id, n)| {
                serde_json::json!({
                    "id": id,
                    "count": n,
                    "age_s": age_opt(self.msg_last.get(id)).unwrap_or(f64::MAX),
                })
            })
            .collect();
        let consts: Vec<serde_json::Value> =
            ["gps", "glonass", "galileo", "sbas", "qzss", "beidou"]
                .iter()
                .map(|k| {
                    serde_json::json!({
                        "key": k,
                        "count": self.const_count.get(*k).copied().unwrap_or(0),
                        "age_s": age_opt(self.const_last.get(*k)),
                    })
                })
                .collect();
        let (blat, blon, balt) = match self.base {
            Some((la, lo, h)) => (Some(la), Some(lo), Some(h)),
            None => (None, None, None),
        };
        serde_json::json!({
            "msg_ids": msg_ids,
            "constellations": consts,
            "base_lat": blat,
            "base_lon": blon,
            "base_alt": balt,
            "base_age_s": age_opt(self.base_at.as_ref()),
            "sent_bytes": self.sent_bytes,
        })
    }
}

/// 消息号 → 星座。用 `/10` 是因为 RTCM 的 MSM 观测值按 107x(GPS)/108x(GLO)/
/// 109x(GAL)/110x(SBAS)/111x(QZSS)/112x(BDS) 编址，MSM1..7 只差最后一位。
fn constellation_of(msg: u16) -> Option<&'static str> {
    match msg / 10 {
        107 => Some("gps"),
        108 => Some("glonass"),
        109 => Some("galileo"),
        110 => Some("sbas"),
        111 => Some("qzss"),
        112 => Some("beidou"),
        _ => None,
    }
}

/// 把一段来自数据源的原始字节喂进解析器，并把解析出的每条 RTCM 报文分片投递给链路。
///
/// 返回这次解析出的帧数（看门狗靠它判断「是不是有真的差分数据」——
/// 只统计字节数会被 caster 的心跳/错误页骗过去）。
#[allow(clippy::too_many_arguments)]
fn feed_bytes(
    parser: &mut crate::rtcm::RtcmParser,
    data: &[u8],
    hub: &Arc<Hub>,
    seq: &mut u8,
    track: &mut RtcmTrack,
) -> usize {
    let frames = parser.push(data);
    for frame in &frames {
        // 1005/1006 里带基站 ECEF 坐标：解出来界面上就能显示「基线立在哪儿」
        if let Some(pos) = crate::rtcm::parse_arp_ecef(frame) {
            track.set_base(pos);
        }
        let packets = fragment_rtcm(&frame.bytes, seq);
        let mut sent = 0usize;
        for packet in packets {
            sent += packet.data.len();
            if !hub.submit_rtcm(packet) {
                hub.note_rtcm_drop(RTCM_FRAG_LEN as u64);
            }
        }
        track.note(frame.msg, sent);
    }
    frames.len()
}
/// 裸流会话：串口 / UDP Host / UDP Client / TCP Client。
///
/// 这四种在 MP 里是不同的选项（`CommsInjection` / `UdpSerial` / `CommsTCP`），
/// 但对「拿 RTCM 字节」这件事完全同构——只有**怎么建立那条字节流**不一样。
/// 所以统一成 `transport::Endpoint`：`serial:COM14:115200`、`udpin:0.0.0.0:2101`、
/// `udpout:host:port`、`tcp:host:port`。transport 里已经处理过串口超时、
/// UDP 记住首个对端、TCP 断线这些细节，不需要在 RTK 这里再写一遍。
async fn run_stream(
    svc: Arc<RtkService>,
    hub: Arc<Hub>,
    ep: transport::Endpoint,
    epoch: u64,
) -> String {
    info!(endpoint = %ep, "RTK source connecting");
    if svc.is_stale(epoch) {
        return String::new();
    }
    let mut io = match transport::open(&ep).await {
        Ok(io) => io,
        Err(e) => {
            return i18n::tr!(
                "be.srv_http.rtk.open_failed",
                "endpoint" => ep,
                "error" => e
            );
        }
    };
    svc.set_state("streaming", "");
    info!(endpoint = %ep, "RTK source connected");

    let mut parser = crate::rtcm::RtcmParser::new();
    let mut seq: u8 = 0;
    let mut track = RtcmTrack::default();
    let started = Instant::now();
    let mut total: u64 = 0;
    let mut frames_total: u64 = 0;
    let mut window_bytes: u64 = 0;
    let mut window_start = Instant::now();
    let mut last_frame_at = Instant::now();
    let watchdog = Duration::from_secs(40);
    let mut buf = vec![0u8; 4096];

    loop {
        if svc.is_stale(epoch) {
            return String::new();
        }
        if last_frame_at.elapsed() > watchdog {
            return i18n::tr!(
                "be.srv_http.rtk.stream_watchdog",
                "seconds" => watchdog.as_secs()
            );
        }
        // 用 AsyncRead 的 read：三种端点都是 Duplex，不需要区分
        let read = tokio::time::timeout(
            Duration::from_millis(500),
            tokio::io::AsyncReadExt::read(&mut io, &mut buf),
        )
        .await;
        match read {
            Ok(Ok(0)) => return i18n::tr!("be.srv_http.rtk.stream_closed"),
            Ok(Ok(n)) => {
                total += n as u64;
                window_bytes += n as u64;
                let got = feed_bytes(&mut parser, &buf[..n], &hub, &mut seq, &mut track);
                if got > 0 {
                    frames_total += got as u64;
                    last_frame_at = Instant::now();
                }
            }
            Ok(Err(e)) => {
                return i18n::tr!("be.srv_http.rtk.stream_read_failed", "error" => e);
            }
            Err(_) => {}
        }
        if window_start.elapsed() >= Duration::from_secs(5) {
            let bps = window_bytes * 8 / window_start.elapsed().as_secs().max(1);
            window_bytes = 0;
            window_start = Instant::now();
            {
                let mut st = svc.status.lock().expect("rtk status");
                st.bytes = total;
                st.frames = frames_total;
                st.bps = bps;
                st.uptime_s = started.elapsed().as_secs_f64();
                st.rtcm = Some(track.snapshot());
            }
            svc.broadcast();
        }
    }
}

/// 从配置拼出端点。返回 `None` 表示字段不全。
fn endpoint_of(cfg: &NtripConfig) -> Option<transport::Endpoint> {
    use transport::Endpoint;
    match cfg.mode.as_str() {
        "serial" => {
            if cfg.serial_port.trim().is_empty() {
                return None;
            }
            Some(Endpoint::Serial {
                port: cfg.serial_port.trim().to_string(),
                baud: cfg.baud,
            })
        }
        "udp-host" => format!("0.0.0.0:{}", cfg.port)
            .parse()
            .ok()
            .map(Endpoint::UdpIn),
        "udp-client" => format!("{}:{}", cfg.host.trim(), cfg.port)
            .parse()
            .ok()
            .map(Endpoint::UdpOut),
        "tcp-client" => format!("{}:{}", cfg.host.trim(), cfg.port)
            .parse()
            .ok()
            .map(Endpoint::Tcp),
        _ => None,
    }
}

/// 一次会话：连上 → 发请求 → 读流 → 注入，直到出错或被停。
/// 返回错误字符串（正常停止由调用方判断）。
async fn run_session(svc: Arc<RtkService>, hub: Arc<Hub>, cfg: NtripConfig, epoch: u64) -> String {
    let addr = format!("{}:{}", cfg.host, cfg.port);
    info!(addr = %addr, mount = %cfg.mount, "NTRIP connecting");
    // 挂载点必须以 / 开头；用户手输常常漏掉
    let mount = if cfg.mount.starts_with('/') {
        cfg.mount.clone()
    } else {
        format!("/{}", cfg.mount)
    };

    // **v2 → v1 降级**（MP 的做法）：很多自建 caster 只认 HTTP/1.0，
    // 见到 Ntrip-Version: Ntrip/2.0 回 400。先按 2.0 试，被拒再按 1.0 试一次；
    // 两次都失败才报错，并把两次的原因都带上——只报第一次会让人以为是账号问题。
    let mut sock = match open_stream(&addr, &mount, &cfg, true, &svc).await {
        Ok(s) => s,
        Err(e2) => {
            info!(error = %e2, "NTRIP 2.0 failed, retrying with 1.0");
            match open_stream(&addr, &mount, &cfg, false, &svc).await {
                Ok(s) => s,
                Err(e1) => {
                    return i18n::tr!(
                        "be.srv_http.rtk.caster_rejected_both",
                        "v2_error" => e2,
                        "v1_error" => e1
                    );
                }
            }
        }
    };
    svc.set_state("streaming", "");
    info!(addr = %addr, mount = %mount, "NTRIP connected, receiving RTCM");

    // ---- 主循环 ----
    //
    // 两件事并发：读 RTCM 注入飞控；每 5 秒上报 GGA。
    // 用 select 而不是两个 task 是为了共享同一个 socket 与控制流。
    let started = Instant::now();
    let mut parser = crate::rtcm::RtcmParser::new();
    let mut seq: u8 = 0;
    let mut track = RtcmTrack::default();
    let mut total: u64 = 0;
    let mut frames_total: u64 = 0;
    // 看门狗：**不是「有没有收到字节」，而是「有没有解析出合法的 RTCM 帧」**。
    // caster 挂起时常常仍有零星字节（心跳行、HTML 错误页），只看字节数会一直
    // 显示「已连接」而实际没有任何差分数据。QGC 的 DATA_WATCHDOG 就是这个思路。
    let mut last_frame_at = Instant::now();
    let watchdog = Duration::from_secs(40);
    let mut window_start = Instant::now();
    let mut window_bytes: u64 = 0;
    let mut last_gga = Instant::now() - Duration::from_secs(60);
    let mut buf = vec![0u8; 4096];

    loop {
        if svc.is_stale(epoch) {
            info!("NTRIP session ended (stopped or replaced)");
            return String::new();
        }
        if last_frame_at.elapsed() > watchdog {
            return i18n::tr!(
                "be.srv_http.rtk.ntrip_watchdog",
                "seconds" => watchdog.as_secs()
            );
        }
        let want_gga = cfg.send_gga && last_gga.elapsed() >= Duration::from_secs(5);
        let read_after = if want_gga { 100 } else { 500 };

        let read =
            tokio::time::timeout(Duration::from_millis(read_after), sock.read(&mut buf)).await;
        match read {
            Ok(Ok(0)) => return i18n::tr!("be.srv_http.rtk.caster_closed"),
            Ok(Ok(n)) => {
                total += n as u64;
                window_bytes += n as u64;
                // 先解析成 RTCM3 帧，再逐帧分片投递。
                //
                // **不能直接切片转发**：caster 的流里混着 HTTP 残留与非 RTCM 内容，
                // 原样喂给飞控会让 GPS 收到垃圾（表现为一直浮点解或干脆不定位）。
                // QGC 与 MP 都在这一层做了解析，这里对齐它们。
                let got = feed_bytes(&mut parser, &buf[..n], &hub, &mut seq, &mut track);
                if got > 0 {
                    frames_total += got as u64;
                    last_frame_at = Instant::now();
                }
            }
            Ok(Err(e)) => {
                return i18n::tr!("be.srv_http.rtk.read_rtcm_failed", "error" => e);
            }
            // 超时是正常的（没数据），继续循环，顺便看看要不要发 GGA
            Err(_) => {}
        }

        // 速率：5 秒一个窗口
        if window_start.elapsed() >= Duration::from_secs(5) {
            let bps = window_bytes * 8 / window_start.elapsed().as_secs().max(1);
            window_bytes = 0;
            window_start = Instant::now();
            {
                let mut st = svc.status.lock().expect("rtk status");
                st.bytes = total;
                st.frames = frames_total;
                st.bps = bps;
                st.uptime_s = started.elapsed().as_secs_f64();
                st.rtcm = Some(track.snapshot());
            }
            svc.broadcast();
        }

        // GGA 上报：caster（尤其 VRS）靠它决定给哪一片的改正数
        if want_gga {
            last_gga = Instant::now();
            let fallback = match (cfg.gga_lat, cfg.gga_lon) {
                (Some(la), Some(lo)) => Some((la, lo, cfg.gga_alt.unwrap_or(0.0))),
                _ => None,
            };
            let map_pt = *svc.map_point.lock().expect("map point");
            match build_gga(&hub, &cfg.gga_mode, fallback, map_pt).await {
                Some((line, src, glat, glon)) => {
                    // 来源变了才广播，免得每 5 秒刷一帧
                    let changed = {
                        let mut st = svc.status.lock().expect("rtk status");
                        let c = st.gga_source != src;
                        st.gga_source = src.to_string();
                        st.gga_lat = Some(glat);
                        st.gga_lon = Some(glon);
                        c
                    };
                    if changed {
                        info!(source = src, "GGA source determined");
                        svc.broadcast();
                    }
                    if sock.write_all(line.as_bytes()).await.is_err() {
                        return i18n::tr!("be.srv_http.rtk.gga_send_failed");
                    }
                }
                None => {
                    // 三级兜底全空：飞控没定位、没手填、IP 也查不到。
                    // 不静默：状态里说明白，否则就是「已连接、0 B/s」那种假象。
                    let mut st = svc.status.lock().expect("rtk status");
                    if st.gga_source != "none" {
                        st.gga_source = "none".to_string();
                        drop(st);
                        svc.broadcast();
                    }
                }
            }
        }
    }
}

/// 用**地面站的外网 IP** 估一个位置，作为 GGA 的最后兜底。
///
/// 什么时候需要它：飞控还没定位（室内试链路）、用户也没手填坐标，而 caster 是 VRS ——
/// 那种 caster 在收到第一条 GGA 前**一个字节都不发**，界面就成了「已连接、0 B/s」。
/// 有了这一环，至少能确认「账号、挂载点、网络都通」。
///
/// **精度只有城市级**（几十公里），拿到的是这一片区域的改正数，不能用于作业。
/// 所以状态里会明确标出 GGA 的来源，让人知道现在上报的是哪一种。
///
/// 数据源选 `ip-api.com`：实测本机可达且直接给经纬度（1.6~3.5 秒）。
/// 其它几个（ipapi.co 403、vore.top 不给坐标、pconline 只给城市名）都试过。
/// 结果缓存 10 分钟：这个接口每次 3 秒，每 5 秒一次 GGA 都去请求会把自己拖死。
/// 缓存槽：(缓存时刻, 坐标)。坐标为 None 表示查过了但拿不到（失败也缓存，TTL 更短）。
type IpCacheSlot = Option<(Instant, Option<(f64, f64)>)>;

static IP_CACHE: std::sync::LazyLock<std::sync::Mutex<IpCacheSlot>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

/// 查询成功缓存 10 分钟；**失败只缓存 30 秒**。
///
/// 原因：ip-api 免费版有频率限制（约 45 次/分钟），调试时反复重连很容易被限流。
/// 如果失败也缓存 10 分钟，那接下来 10 分钟 auto 模式都拿不到兜底位置——
/// 表现为「刚才还能连，现在 GGA 来源变成 none」，而这跟 caster 一点关系都没有。
const IP_CACHE_TTL: Duration = Duration::from_secs(600);
const IP_CACHE_TTL_FAIL: Duration = Duration::from_secs(30);

fn ip_location_blocking() -> Option<(f64, f64)> {
    {
        let guard = IP_CACHE.lock().expect("ip cache");
        if let Some((at, v)) = guard.as_ref() {
            let ttl = if v.is_some() {
                IP_CACHE_TTL
            } else {
                IP_CACHE_TTL_FAIL
            };
            if at.elapsed() < ttl {
                return *v;
            }
        }
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(6)))
        .build()
        .into();
    // 每个失败点都要能说清楚原因：直接 `.ok()?` 吞掉错误时，
    // 表现只有一句「IP 定位失败」，既不知道是网络、限流还是解析。
    let got = (|| -> Option<(f64, f64)> {
        let resp = match agent
            // 必须带 UA：有些服务对空 UA 直接拒（ip-api 免费版会按 UA 判客户端）
            .get("http://ip-api.com/json/?fields=status,lat,lon,city,message")
            .header("User-Agent", "rgcs/0.1 (rtk)")
            .call()
        {
            Ok(r) => r,
            Err(e) => {
                warn!(error = %e, "public-IP geolocation request failed");
                return None;
            }
        };
        let text = match resp.into_body().read_to_string() {
            Ok(s) => s,
            Err(e) => {
                warn!(error = %e, "failed to read public-IP geolocation response");
                return None;
            }
        };
        let v: serde_json::Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                warn!(error = %e, body = %text.chars().take(120).collect::<String>(), "public-IP geolocation response is not JSON");
                return None;
            }
        };
        if v.get("status").and_then(|s| s.as_str()) != Some("success") {
            warn!(
                message = %v.get("message").and_then(|s| s.as_str()).unwrap_or(""),
                "public-IP geolocation rejected (the free plan is rate limited)"
            );
            return None;
        }
        match (
            v.get("lat").and_then(|x| x.as_f64()),
            v.get("lon").and_then(|x| x.as_f64()),
        ) {
            (Some(lat), Some(lon)) => Some((lat, lon)),
            _ => {
                warn!("public-IP geolocation response has no coordinates");
                None
            }
        }
    })();
    *IP_CACHE.lock().expect("ip cache") = Some((Instant::now(), got));
    if let Some((lat, lon)) = got {
        info!(
            lat,
            lon,
            "estimated ground station location from public IP (only so the caster starts sending)"
        );
    } else {
        warn!("public-IP geolocation failed (other fallbacks are unaffected)");
    }
    got
}

async fn ip_location() -> Option<(f64, f64)> {
    // ureq 是同步的：丢到 blocking 线程，别卡住 NTRIP 的读循环
    i18n::blocking(ip_location_blocking).await.ok().flatten()
}

/// 用飞控当前位置生成一条 NMEA GGA。
///
/// 为什么用飞控的位置而不是本机：caster 要的是**流动站**的位置，而流动站就是
/// 那架飞机。用地面上笔记本的位置会让 VRS 给错区域的改正数——表现是
/// 「连上了、有数据，但永远浮点解」。
///
/// 字段顺序（NMEA 0183）：
/// `$GPGGA,hhmmss.ss,llll.ll,a,yyyyy.yy,a,q,ss,h.h,alt,M,...`
async fn build_gga(
    hub: &Arc<Hub>,
    mode: &str,
    manual: Option<(f64, f64, f64)>,
    map_point: Option<(f64, f64)>,
) -> Option<(String, &'static str, f64, f64)> {
    // 字段 id 见 telemetry::fields：7=lat 8=lon 9=alt_msl 27=gps_fix 28=gps_sats
    let (lat, lon, alt, fix, sats) = hub
        .with_aggregator(|a| (a.value(7), a.value(8), a.value(9), a.value(27), a.value(28)))
        .await;
    let (mut lat, mut lon, mut alt) = (lat as f64, lon as f64, alt as f64);
    let (fix, sats) = (fix as f64, sats as f64);
    // 飞控没定位（或落在 0,0）就用调用方给的兜底位置：VRS 只要知道「大概在哪片」
    // 就会开始发改正数，精度由坐标精度决定，但**没有 GGA 就是一帧都不发**。
    // 来源按模式选，选不到就**不发**（而不是偷偷换成别的源）：
    // 用户明确选了「只用飞控定位」时，拿 IP 位置顶上会让他以为定位好了。
    let mut source = "vehicle";
    let vehicle_ok = lat.is_finite() && lon.is_finite() && !(lat == 0.0 && lon == 0.0);
    let mut picked = false;
    match mode {
        "vehicle" => picked = vehicle_ok,
        "manual" => {
            if let Some((la, lo, al)) = manual {
                lat = la;
                lon = lo;
                alt = al;
                source = "manual";
                picked = true;
            }
        }
        "map-center" | "map-picked" => {
            if let Some((la, lo)) = map_point {
                lat = la;
                lon = lo;
                alt = 0.0;
                source = if mode == "map-center" {
                    "map-center"
                } else {
                    "map-picked"
                };
                picked = true;
            }
        }
        "ip" => {
            if let Some((la, lo)) = ip_location().await {
                lat = la;
                lon = lo;
                alt = 0.0;
                source = "ip";
                picked = true;
            }
        }
        // auto：飞控 → 手填 → 地图 → IP
        _ => {
            if vehicle_ok {
                picked = true;
            } else if let Some((la, lo, al)) = manual {
                lat = la;
                lon = lo;
                alt = al;
                source = "manual";
                picked = true;
            } else if let Some((la, lo)) = map_point {
                lat = la;
                lon = lo;
                alt = 0.0;
                source = "map-center";
                picked = true;
            } else if let Some((la, lo)) = ip_location().await {
                lat = la;
                lon = lo;
                alt = 0.0;
                source = "ip";
                picked = true;
            }
        }
    }
    if !picked {
        return None;
    }
    // NMEA 的时间字段用 UTC 的 hhmmss
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let secs_of_day = now % 86400;
    let (h, m, s) = (
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    );
    // 时间字段带 0.01 秒小数：NMEA 标准写法是 hhmmss.ss。
    // 只给到秒也常见，但有 caster 拿它判断「这条 GGA 是不是新算的」，
    // 同一秒内连发两次（重试时）会被当成重复丢掉。
    let centis = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_millis())
        .unwrap_or(0))
        / 10;
    let lat_abs = lat.abs();
    let lon_abs = lon.abs();
    let lat_deg = (lat_abs as u32) as f64;
    let lat_min = (lat_abs - lat_deg) * 60.0;
    let lon_deg = (lon_abs as u32) as f64;
    let lon_min = (lon_abs - lon_deg) * 60.0;

    // GGA 的质量位用 GPS_RAW_INT 的 fix_type 原样传：0~8 与 NMEA 基本同义
    let quality = (fix.clamp(0.0, 8.0) as u8).max(1);
    let nsat = sats.clamp(0.0, 99.0) as u8;
    let body = format!(
        "GPGGA,{:02}{:02}{:02}.{:02},{:02}{:07.4},{},{:03}{:07.4},{},{:02},{:02},1.0,{:.1},M,0.0,M,,",
        h,
        m,
        s,
        centis,
        lat_deg as u32,
        lat_min,
        if lat >= 0.0 { 'N' } else { 'S' },
        lon_deg as u32,
        lon_min,
        if lon >= 0.0 { 'E' } else { 'W' },
        quality,
        nsat,
        alt
    );
    let sum = body.bytes().fold(0u8, |a, b| a ^ b);
    // 重要：**每组末尾都要带 \r\n**，有的 caster 靠行尾判断 GGA 结束
    Some((format!("${body}*{sum:02X}\r\n"), source, lat, lon))
}

/// 极简 base64（只为 NTRIP 的 Basic 认证，不为通用）。
fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(T[(b[0] >> 2) as usize] as char);
        out.push(T[(((b[0] & 0b11) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[(((b[1] & 0b1111) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(b[2] & 0b111111) as usize] as char
        } else {
            '='
        });
    }
    out
}
// ============================================================================
// HTTP 端点（REST，不走 WS）
// ============================================================================
//
// 为什么这几个用 REST 而不是 WS 控制帧：它们**低频、一次性**，而且带结构化参数，
// 走 JSON 请求体比在 WS 帧里塞一个 config 对象清楚得多。状态推送仍然走 WS
// （`rtk.status`），因为那是高频的（1 Hz 速率/字节数）。

/// `POST /rtk/gga` —— 更新「地图坐标」（地图中心 / 选定点）。
///
/// 为什么单独开一个接口而不是重启会话：地图中心每次拖动都变，而 NTRIP 会话
/// 是有状态的（握手、GGA 节流、看门狗）。为了换一个 GGA 坐标去重连 caster 是荒谬的。
#[derive(Debug, Deserialize)]
pub struct GgaPoint {
    pub lat: f64,
    pub lon: f64,
}

pub(crate) async fn gga_point_handler(
    State(st): State<crate::AppState>,
    Json(p): Json<GgaPoint>,
) -> Response {
    let Some(svc) = st.rtk.clone() else {
        return (
            StatusCode::NOT_FOUND,
            i18n::tr!("be.srv_http.rtk.service_disabled"),
        )
            .into_response();
    };
    if !p.lat.is_finite() || !p.lon.is_finite() || p.lat.abs() > 90.0 || p.lon.abs() > 180.0 {
        return (
            StatusCode::BAD_REQUEST,
            i18n::tr!("be.srv_http.rtk.latlon_out_of_range"),
        )
            .into_response();
    }
    *svc.map_point.lock().expect("map point") = Some((p.lat, p.lon));
    StatusCode::NO_CONTENT.into_response()
}

/// `POST /rtk/start`
pub(crate) async fn start_handler(
    State(st): State<crate::AppState>,
    Json(cfg): Json<NtripConfig>,
) -> Response {
    let Some(svc) = st.rtk.clone() else {
        return (
            StatusCode::NOT_FOUND,
            i18n::tr!("be.srv_http.rtk.service_disabled"),
        )
            .into_response();
    };
    // 校验按数据源类型来：串口不需要 host，NTRIP 不需要串口名
    let bad = match cfg.mode.as_str() {
        "ntrip" => {
            if cfg.host.trim().is_empty() {
                Some(i18n::tr!("be.srv_http.rtk.ntrip_host_required"))
            } else if cfg.mount.trim().is_empty() {
                Some(i18n::tr!("be.srv_http.rtk.ntrip_mount_required"))
            } else {
                None
            }
        }
        "serial" => {
            if cfg.serial_port.trim().is_empty() {
                Some(i18n::tr!("be.srv_http.rtk.serial_port_required"))
            } else {
                None
            }
        }
        "udp-host" => None,
        "udp-client" | "tcp-client" => {
            if cfg.host.trim().is_empty() {
                Some(i18n::tr!("be.srv_http.rtk.remote_host_required"))
            } else {
                None
            }
        }
        _ => Some(i18n::tr!("be.srv_http.rtk.unknown_source_type")),
    };
    if let Some(msg) = bad {
        return (StatusCode::BAD_REQUEST, msg).into_response();
    }
    svc.start(cfg);
    StatusCode::ACCEPTED.into_response()
}

/// `POST /rtk/stop`
pub(crate) async fn stop_handler(State(st): State<crate::AppState>) -> Response {
    match st.rtk.clone() {
        Some(svc) => {
            svc.stop();
            StatusCode::NO_CONTENT.into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            i18n::tr!("be.srv_http.rtk.service_disabled"),
        )
            .into_response(),
    }
}

/// `GET /rtk/status`（WS 断线时前端也能查）
pub(crate) async fn status_handler(State(st): State<crate::AppState>) -> Response {
    match st.rtk.clone() {
        Some(svc) => Json(svc.status()).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            i18n::tr!("be.srv_http.rtk.service_disabled"),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_reference() {
        // 与 RFC 4648 的样例对照：rover 的账号密码走的就是这个
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"user:pass"), "dXNlcjpwYXNz");
    }

    #[test]
    fn gga_checksum_is_xor() {
        // NMEA 的校验和是 $ 与 * 之间所有字节的异或
        let body = "GPGGA,120000.00,3040.0000,N,10404.0000,E,4,12,1.0,500.0,M,0.0,M,,";
        let sum = body.bytes().fold(0u8, |a, b| a ^ b);
        let line = format!("${body}*{sum:02X}\r\n");
        assert!(line.contains("*"));
        assert_eq!(line.matches('*').count(), 1);
        assert!(line.ends_with("\r\n"));
    }
}
// ============================================================================
// RTCM → GPS_RTCM_DATA 分片
// ============================================================================
//
// 这一节的位布局**照抄 QGC**（`src/GPS/Corrections/RTCMMAVLinkPacket.cc`）：
//
// ```text
// flags:  bit0      = 1 表示「这是一条分片报文的其中一片」
//         bit1..2   = 片号 0..3
//         bit3..7   = 序列号 0..31（区分不同的 RTCM 报文，接收端按它重排）
// ```
//
// 三个容易写错的地方：
//
// 1. **单片时 bit0 必须是 0**，flags 就等于 `(seq & 0x1F) << 3`。我第一版写成
//    `0b100`（以为那是个「单片」标记），飞控会把那条报文当成序列号 0 的分片 0，
//    永远凑不齐一帧。
// 2. **片号只有 2 位（最多 4 片）**，所以一条 RTCM 最多 720 字节；更长的帧不能
//    靠循环片号硬塞，只能丢（或走流式重组，QGC 也是限制在这里）。
// 3. **长度正好是 180 的整数倍时必须补一个空片**当终止符：接收端靠「片号不连续」
//    或空片判断结束，否则 720 字节的帧会永远等最后一片。

/// 每片的数据长度：MAVLink 的 `GPS_RTCM_DATA.data` 字段就是 180 字节。
pub const RTCM_FRAG_LEN: usize = 180;
/// 分片数上限（片号 2 bit）。
const MAX_FRAGS: usize = 4;

/// 一片待发送的 RTCM 数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtcmPacket {
    pub flags: u8,
    /// 长度 ≤ 180；空片用于终止符
    pub data: Vec<u8>,
}

/// 把一条 RTCM 报文切成 `GPS_RTCM_DATA` 分片。
///
/// `seq` 是调用方维护的 5 位序列号，函数内部会推进它（不同报文用不同序号，
/// 同一个报文的所有分片共用一个序号）。
pub fn fragment_rtcm(frame: &[u8], seq: &mut u8) -> Vec<RtcmPacket> {
    let mut out = Vec::new();
    if frame.is_empty() {
        return out;
    }
    // 超过 4*180 = 720 字节的帧不拆也不发：片号放不下，强行发只会污染接收端状态
    if frame.len() > RTCM_FRAG_LEN * MAX_FRAGS {
        *seq = seq.wrapping_add(1) & 0x1F;
        return out;
    }
    let fragmented = frame.len() > RTCM_FRAG_LEN;
    let mut frag_id: u8 = 0;
    for chunk in frame.chunks(RTCM_FRAG_LEN) {
        out.push(RtcmPacket {
            flags: make_flags(fragmented, frag_id, *seq),
            data: chunk.to_vec(),
        });
        if fragmented {
            frag_id += 1;
        }
    }
    if fragmented {
        // 正好整除：补空片当终止符
        if frame.len() % RTCM_FRAG_LEN == 0 && (frag_id as usize) < MAX_FRAGS {
            out.push(RtcmPacket {
                flags: make_flags(true, frag_id, *seq),
                data: Vec::new(),
            });
        }
    }
    *seq = seq.wrapping_add(1) & 0x1F;
    out
}

fn make_flags(fragmented: bool, frag_id: u8, seq: u8) -> u8 {
    let mut flags = (seq & 0x1F) << 3;
    if fragmented {
        flags |= 0x01;
        flags |= (frag_id & 0x03) << 1;
    }
    flags
}
#[cfg(test)]
mod frag_tests {
    use super::*;

    #[test]
    fn single_frame_sets_no_fragment_bit() {
        let mut seq = 0u8;
        let f = vec![0xAA; 100];
        let out = fragment_rtcm(&f, &mut seq);
        assert_eq!(out.len(), 1);
        // 单片：bit0 = 0，flags 只有序列号
        assert_eq!(
            out[0].flags, 0b0000_0000,
            "a single fragment must not set the fragment bit"
        );
        assert_eq!(out[0].data.len(), 100);
        assert_eq!(seq, 1);
    }

    #[test]
    fn sequence_advances_and_wraps() {
        let mut seq = 31u8;
        let _ = fragment_rtcm(&[0u8; 10], &mut seq);
        assert_eq!(seq, 0, "the 5-bit sequence number wraps to 0 after 31");
        let mut seq2 = 1u8;
        let out = fragment_rtcm(&[0u8; 10], &mut seq2);
        assert_eq!(
            out[0].flags,
            1 << 3,
            "the sequence number lives in bits 3..7"
        );
    }

    #[test]
    fn multi_fragment_numbering() {
        let mut seq = 2u8;
        let f = vec![0x55; 400]; // 3 片：180 + 180 + 40
        let out = fragment_rtcm(&f, &mut seq);
        assert_eq!(out.len(), 3);
        for (i, p) in out.iter().enumerate() {
            assert_eq!(p.flags & 0b1, 1, "a fragment must set bit0");
            assert_eq!(
                ((p.flags >> 1) & 0b11) as usize,
                i,
                "fragment id increments"
            );
            assert_eq!(
                ((p.flags >> 3) & 0x1F),
                2,
                "all fragments share the sequence number"
            );
        }
        assert_eq!(out[2].data.len(), 40);
    }

    #[test]
    fn exact_multiple_gets_empty_terminator() {
        // 360 字节 = 正好两片：必须补空片，否则接收端等不到结束
        let mut seq = 0u8;
        let out = fragment_rtcm(&vec![1u8; 360], &mut seq);
        assert_eq!(out.len(), 3, "two data fragments + one empty terminator");
        assert_eq!(out[2].data.len(), 0);
        assert_eq!(
            ((out[2].flags >> 1) & 0b11),
            2,
            "the terminator takes the next fragment id"
        );
        assert_eq!(out[2].flags & 0b1, 1);
    }

    #[test]
    fn oversized_frame_is_dropped_not_wrapped() {
        // 片号只有 2 位，超过 4 片就没法表达：宁可丢，也不要发一条拼不回来的
        let mut seq = 5u8;
        let out = fragment_rtcm(&vec![0u8; 721], &mut seq);
        assert!(out.is_empty());
        assert_eq!(
            seq, 6,
            "dropped frames still advance the sequence number to keep the stream consistent"
        );
    }

    #[test]
    fn empty_input_yields_nothing() {
        let mut seq = 0u8;
        assert!(fragment_rtcm(&[], &mut seq).is_empty());
    }

    #[test]
    fn endpoint_mapping_matches_mp_options() {
        let mk = |mode: &str, host: &str, port: u16, sp: &str| NtripConfig {
            mode: mode.into(),
            serial_port: sp.into(),
            baud: 57600,
            host: host.into(),
            port,
            mount: String::new(),
            user: String::new(),
            pass: String::new(),
            send_gga: true,
            auto_reconnect: true,
            max_retries: 5,
            retry_secs: 5,
            gga_mode: "auto".to_string(),
            gga_lat: None,
            gga_lon: None,
            gga_alt: None,
        };
        // MP 的五个选项 → 四种端点（NTRIP 不走端点，单独一条路）
        assert_eq!(
            endpoint_of(&mk("serial", "", 0, "COM14")),
            Some(transport::Endpoint::Serial {
                port: "COM14".into(),
                baud: 57600
            })
        );
        assert!(matches!(
            endpoint_of(&mk("udp-host", "", 2101, "")),
            Some(transport::Endpoint::UdpIn(_))
        ));
        assert!(matches!(
            endpoint_of(&mk("udp-client", "10.0.0.2", 2101, "")),
            Some(transport::Endpoint::UdpOut(_))
        ));
        assert!(matches!(
            endpoint_of(&mk("tcp-client", "10.0.0.2", 2101, "")),
            Some(transport::Endpoint::Tcp(_))
        ));
        // 串口名空 = 拼不出端点（上层会报「参数不完整」）
        assert_eq!(endpoint_of(&mk("serial", "", 0, "")), None);
        // NTRIP 不在这里拼端点
        assert_eq!(endpoint_of(&mk("ntrip", "h", 2101, "")), None);
    }
}
