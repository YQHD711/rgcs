//! RTSP/1.0 over TCP 拉流客户端（proto/video.md）：OPTIONS → DESCRIBE → SETUP → PLAY → 读取
//! interleaved RTP → TEARDOWN；每约 20 秒发一次带 Session 的 OPTIONS 保活。
//!
//! 只在默认多线程 tokio runtime 的独立任务里跑，不阻塞 `/ws` 的 client_loop。
//! 纯解析逻辑（SDP / RTP / H.264 / RTSP 文本）在 `media` crate。

use std::sync::Weak;
use std::time::{Duration, Instant};

use base64::Engine as _;
use media::h264::H264Assembler;
use media::h265::H265Assembler;
use media::rtp::parse_rtp;
use media::rtsp::{self, RtspResponse};
use media::sdp;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tracing::{debug, info, warn};

use crate::video::{BACKOFF_SECS, Inner, redact_detail, sanitize_rtsp_url};

/// TCP 连接超时。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
/// 单条 RTSP 响应等待超时（握手阶段）。
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
/// 保活间隔（服务器 Session timeout 更短时取一半，但不少于 5 秒）。
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(20);
/// 多久收不到任何 RTP/RTCP 就认为流已停滞并重连。
const STALL_TIMEOUT: Duration = Duration::from_secs(15);
/// 单条 RTSP 控制消息（如 DESCRIBE 的 SDP）最大接收长度。
const MAX_RTSP_MESSAGE: usize = 1024 * 1024;

// ---------------------------------------------------------------------------
// URL 解析
// ---------------------------------------------------------------------------

/// 解析后的 `rtsp://[user:pass@]host[:port]/path`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RtspUrl {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: Option<String>,
    /// 以 `/` 开头的路径（可带 `?query`，已去掉 `#fragment`）。
    pub path: String,
}

impl RtspUrl {
    /// 请求行里使用的 URI：不含 userinfo（凭据只放 Authorization 头）。
    fn request_uri(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!("rtsp://{}:{}{}", host, self.port, self.path)
    }

    /// `Basic base64(user:pass)`；URL 里没有任何凭据时返回 None。
    fn basic_credential(&self) -> Option<String> {
        if self.username.is_empty() && self.password.is_none() {
            return None;
        }
        let raw = format!(
            "{}:{}",
            self.username,
            self.password.as_deref().unwrap_or("")
        );
        Some(format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(raw.as_bytes())
        ))
    }
}

/// 解析 RTSP URL。错误文本已脱敏（不回显凭据）。
pub(crate) fn parse_rtsp_url(raw: &str) -> Result<RtspUrl, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(i18n::tr!("be.srv_http.rtsp.url_empty"));
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(i18n::tr!("be.srv_http.rtsp.url_has_whitespace"));
    }
    let Some((scheme, rest)) = raw.split_once("://") else {
        return Err(i18n::tr!("be.srv_http.rtsp.url_missing_rtsp_scheme"));
    };
    let scheme_l = scheme.to_ascii_lowercase();
    if scheme_l == "rtsps" {
        return Err(i18n::tr!("be.srv_http.rtsp.url_rtsps_unsupported"));
    }
    if scheme_l != "rtsp" {
        return Err(i18n::tr!(
            "be.srv_http.rtsp.url_unsupported_scheme",
            "scheme" => scheme_l
        ));
    }
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    let tail = &rest[auth_end..];
    if authority.is_empty() {
        return Err(i18n::tr!("be.srv_http.rtsp.url_missing_host"));
    }
    let (userinfo, hostport) = match authority.rfind('@') {
        Some(p) => (Some(&authority[..p]), &authority[p + 1..]),
        None => (None, authority),
    };
    let (username, password) = match userinfo {
        Some(ui) => match ui.split_once(':') {
            Some((u, p)) => (u.to_string(), Some(p.to_string())),
            None => (ui.to_string(), None),
        },
        None => (String::new(), None),
    };
    let (host, port) = if let Some(h) = hostport.strip_prefix('[') {
        let Some(end) = h.find(']') else {
            return Err(i18n::tr!("be.srv_http.rtsp.url_ipv6_missing_bracket"));
        };
        let host = &h[..end];
        let after = &h[end + 1..];
        let port = if let Some(p) = after.strip_prefix(':') {
            parse_port(p)?
        } else if after.is_empty() {
            554
        } else {
            return Err(i18n::tr!("be.srv_http.rtsp.url_ipv6_trailing_garbage"));
        };
        (host.to_string(), port)
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => {
                if h.is_empty() {
                    return Err(i18n::tr!("be.srv_http.rtsp.url_missing_host"));
                }
                (h.to_string(), parse_port(p)?)
            }
            None => (hostport.to_string(), 554),
        }
    };
    if host.is_empty() {
        return Err(i18n::tr!("be.srv_http.rtsp.url_missing_host"));
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '_'))
    {
        return Err(i18n::tr!("be.srv_http.rtsp.url_host_invalid_chars"));
    }
    let mut path = tail.split('#').next().unwrap_or("");
    if path.is_empty() {
        path = "/";
    }
    if path.len() > 2048 {
        return Err(i18n::tr!("be.srv_http.rtsp.url_path_too_long"));
    }
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        // 例如 rtsp://host?x=1 → /?x=1
        format!("/{path}")
    };
    Ok(RtspUrl {
        host,
        port,
        username,
        password,
        path,
    })
}

fn parse_port(p: &str) -> Result<u16, String> {
    let port: u16 = p
        .parse()
        .map_err(|_| i18n::tr!("be.srv_http.rtsp.port_invalid"))?;
    if port == 0 {
        return Err(i18n::tr!("be.srv_http.rtsp.port_invalid"));
    }
    Ok(port)
}

/// 把 SDP 的 `a=control:` 解析成绝对 URL。
fn resolve_control(base: &str, control: &str) -> String {
    let control = control.trim();
    if control.starts_with("rtsp://") || control.starts_with("rtsps://") {
        control.to_string()
    } else if control == "*" || control.is_empty() {
        base.to_string()
    } else if base.ends_with('/') {
        format!("{base}{control}")
    } else {
        format!("{base}/{control}")
    }
}

// ---------------------------------------------------------------------------
// RTSP 连接与请求/响应
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum RtspErr {
    /// 不需要重试的错误（认证失败、URL 非法等）。
    Fatal(String),
    Io(String),
    Timeout,
    Closed,
    Protocol(String),
}

impl RtspErr {
    fn into_end(self, streamed: bool) -> SessionEnd {
        match self {
            RtspErr::Fatal(detail) => SessionEnd::Fatal(detail),
            RtspErr::Io(d) => SessionEnd::Retry {
                detail: i18n::tr!("be.srv_http.rtsp.io_error", "detail" => d),
                streamed,
            },
            RtspErr::Timeout => SessionEnd::Retry {
                detail: i18n::tr!("be.srv_http.rtsp.response_timeout"),
                streamed,
            },
            RtspErr::Closed => SessionEnd::Retry {
                detail: i18n::tr!("be.srv_http.rtsp.server_closed"),
                streamed,
            },
            RtspErr::Protocol(d) => SessionEnd::Retry {
                detail: d,
                streamed,
            },
        }
    }
}

fn format_request(
    method: &str,
    uri: &str,
    cseq: u32,
    headers: &[(&str, &str)],
    auth: Option<&str>,
    session: Option<&str>,
) -> String {
    let mut req = format!(
        "{method} {uri} RTSP/1.0\r\nCSeq: {cseq}\r\nUser-Agent: rgcs/{}\r\n",
        env!("CARGO_PKG_VERSION")
    );
    let mut has_auth = false;
    let mut has_session = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("authorization") {
            has_auth = true;
        }
        if k.eq_ignore_ascii_case("session") {
            has_session = true;
        }
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(a) = auth {
        if !has_auth {
            req.push_str(&format!("Authorization: {a}\r\n"));
        }
    }
    if let Some(s) = session {
        if !has_session {
            req.push_str(&format!("Session: {s}\r\n"));
        }
    }
    req.push_str("\r\n");
    req
}

struct RtspConn {
    stream: TcpStream,
    /// 已从 socket 读入但尚未消费的字节。
    buf: Vec<u8>,
    cseq: u32,
    url: RtspUrl,
    /// `Basic <base64>`，首次 401 拿到 Basic challenge 后设置。
    auth: Option<String>,
    session: Option<String>,
    timeout_s: Option<u32>,
}

impl RtspConn {
    fn new(stream: TcpStream, url: RtspUrl) -> Self {
        Self {
            stream,
            buf: Vec::with_capacity(16 * 1024),
            cseq: 0,
            url,
            auth: None,
            session: None,
            timeout_s: None,
        }
    }

    async fn send_request(
        &mut self,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
    ) -> Result<u32, RtspErr> {
        self.cseq = self.cseq.wrapping_add(1).max(1);
        let req = format_request(
            method,
            uri,
            self.cseq,
            headers,
            self.auth.as_deref(),
            self.session.as_deref(),
        );
        self.stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| RtspErr::Io(e.to_string()))?;
        Ok(self.cseq)
    }

    /// 读一条 RTSP 响应。握手阶段若其间夹着 interleaved 媒体帧，直接丢弃（握手后还有关键帧）。
    async fn read_message(&mut self, wait: Duration) -> Result<RtspResponse, RtspErr> {
        let deadline = tokio::time::Instant::now() + wait;
        let mut tmp = [0u8; 8192];
        loop {
            loop {
                if self.buf.first() == Some(&b'$') {
                    if let Some(len) = rtsp::interleaved_len(&self.buf) {
                        self.buf.drain(..len);
                        continue;
                    }
                    break;
                }
                if let Some(len) = rtsp::rtsp_message_len(&self.buf) {
                    let raw: Vec<u8> = self.buf.drain(..len).collect();
                    return rtsp::parse_response(&raw).map_err(|e| {
                        RtspErr::Protocol(i18n::tr!(
                            "be.srv_http.rtsp.protocol_parse_failed",
                            "error" => e
                        ))
                    });
                }
                break;
            }
            if self.buf.len() > MAX_RTSP_MESSAGE {
                return Err(RtspErr::Protocol(i18n::tr!(
                    "be.srv_http.rtsp.control_message_too_large"
                )));
            }
            let n = match tokio::time::timeout_at(deadline, self.stream.read(&mut tmp)).await {
                Err(_) => return Err(RtspErr::Timeout),
                Ok(Ok(0)) => return Err(RtspErr::Closed),
                Ok(Ok(n)) => n,
                Ok(Err(e)) => return Err(RtspErr::Io(e.to_string())),
            };
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }

    /// 发一条请求并等它的响应（按 CSeq 对齐，跳过过期的保活响应）。
    /// 401 且服务器提供 Basic 时自动附上 `Authorization: Basic ...` 重发一次。
    async fn request(
        &mut self,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
    ) -> Result<RtspResponse, RtspErr> {
        loop {
            let had_auth = self.auth.is_some();
            let cseq = self.send_request(method, uri, headers).await?;
            let resp = loop {
                let r = self.read_message(RESPONSE_TIMEOUT).await?;
                let matched =
                    r.header("cseq").and_then(|s| s.trim().parse::<u32>().ok()) == Some(cseq);
                if matched {
                    break r;
                }
                debug!(
                    expected = cseq,
                    "ignoring RTSP response with a mismatched CSeq"
                );
            };
            if resp.status == 401 {
                if had_auth {
                    return Err(RtspErr::Fatal(i18n::tr!(
                        "be.srv_http.rtsp.auth_failed",
                        "method" => method
                    )));
                }
                if !resp.offers_basic_auth() {
                    return Err(RtspErr::Fatal(i18n::tr!(
                        "be.srv_http.rtsp.auth_digest_unsupported",
                        "method" => method
                    )));
                }
                let Some(cred) = self.url.basic_credential() else {
                    return Err(RtspErr::Fatal(i18n::tr!(
                        "be.srv_http.rtsp.auth_credentials_missing",
                        "method" => method
                    )));
                };
                self.auth = Some(cred);
                continue;
            }
            return Ok(resp);
        }
    }
}

/// 成功 PLAY 后的媒体参数。
struct PlayOk {
    expected_pt: u8,
    /// 服务器 Session 头里的 timeout（秒）；用于决定保活间隔。
    timeout_s: Option<u32>,
    /// 选中的视频编码（决定用哪个 depacketizer）。
    codec: VideoCodec,
    /// 可选的音频轨：SETUP 成功后的 payload type 与编码。
    audio: Option<PlayAudio>,
}

struct PlayAudio {
    payload_type: u8,
    codec: media::sdp::AudioCodec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VideoCodec {
    H264,
    H265,
}

/// 统一后的访问单元（H.264/H.265 的 AU 字段一致）。
struct Unit {
    timestamp_us: u64,
    keyframe: bool,
    nalus: Vec<Vec<u8>>,
}

struct Processed {
    config_updated: bool,
    units: Vec<Unit>,
}

/// 视频 depacketizer 抽象：一个会话持有一个具体编解码器实例。
enum Assembler {
    H264(H264Assembler),
    H265(H265Assembler),
}

impl Assembler {
    fn new(codec: VideoCodec) -> Self {
        match codec {
            VideoCodec::H264 => Self::H264(H264Assembler::new()),
            VideoCodec::H265 => Self::H265(H265Assembler::new()),
        }
    }

    fn push(&mut self, pkt: &media::rtp::RtpPacket<'_>) -> Processed {
        match self {
            Self::H264(a) => {
                let out = a.push(pkt);
                Processed {
                    config_updated: out.config_updated,
                    units: out
                        .units
                        .into_iter()
                        .map(|u| Unit {
                            timestamp_us: u.timestamp_us,
                            keyframe: u.keyframe,
                            nalus: u.nalus,
                        })
                        .collect(),
                }
            }
            Self::H265(a) => {
                let out = a.push(pkt);
                Processed {
                    config_updated: out.config_updated,
                    units: out
                        .units
                        .into_iter()
                        .map(|u| Unit {
                            timestamp_us: u.timestamp_us,
                            keyframe: u.keyframe,
                            nalus: u.nalus,
                        })
                        .collect(),
                }
            }
        }
    }

    fn mark_loss(&mut self) {
        match self {
            Self::H264(a) => a.mark_loss(),
            Self::H265(a) => a.mark_loss(),
        }
    }

    /// 配置是否到齐（有 VPS/SPS/PPS 或 SPS/PPS 才能发布 config）。
    fn has_config(&self) -> bool {
        match self {
            Self::H264(a) => a.config().is_some(),
            Self::H265(a) => a.config().is_some(),
        }
    }

    /// 把当前参数集发布为 config 帧（按编解码器分派）。
    fn publish_config(&self, inner: &Inner) {
        match self {
            Self::H264(a) => {
                if let Some(cfg) = a.config() {
                    inner.publish_config(&cfg);
                }
            }
            Self::H265(a) => {
                if let Some(cfg) = a.config() {
                    inner.publish_hevc_config(&cfg);
                }
            }
        }
    }
}

fn request_failed(method: &str, resp: &RtspResponse) -> SessionEnd {
    let detail = i18n::tr!(
        "be.srv_http.rtsp.request_failed",
        "method" => method,
        "summary" => resp.summary()
    );
    if (400..500).contains(&resp.status) {
        SessionEnd::Fatal(detail)
    } else {
        SessionEnd::Retry {
            detail,
            streamed: false,
        }
    }
}

/// OPTIONS → DESCRIBE → SETUP → PLAY。
async fn handshake(conn: &mut RtspConn) -> Result<PlayOk, SessionEnd> {
    let base_uri = conn.url.request_uri();

    let resp = conn
        .request("OPTIONS", &base_uri, &[])
        .await
        .map_err(|e| e.into_end(false))?;
    if !resp.is_ok() {
        return Err(request_failed("OPTIONS", &resp));
    }

    let resp = conn
        .request("DESCRIBE", &base_uri, &[("Accept", "application/sdp")])
        .await
        .map_err(|e| e.into_end(false))?;
    if !resp.is_ok() {
        return Err(request_failed("DESCRIBE", &resp));
    }
    let sdp_text = String::from_utf8_lossy(&resp.body);
    let info = sdp::parse_sdp(&sdp_text);
    // 音频轨（可选）：只处理 G.711；SETUP 失败不影响视频。
    let audio_track = info.audio.clone();
    // 优先 H.264；没有 H.264 时回退到 H.265/HEVC。
    let (codec, payload_type, control): (VideoCodec, u8, Option<String>) =
        if let Some(t) = info.h264.clone() {
            debug!(
                pt = t.payload_type,
                control = ?t.control,
                packetization_mode = ?t.packetization_mode,
                "SDP selected the H.264 video track"
            );
            (VideoCodec::H264, t.payload_type, t.control)
        } else if let Some(t) = info.h265.clone() {
            debug!(
                pt = t.payload_type,
                control = ?t.control,
                "SDP selected the H.265/HEVC video track"
            );
            (VideoCodec::H265, t.payload_type, t.control)
        } else {
            let detail = if !info.other_video.is_empty() {
                i18n::tr!(
                    "be.srv_http.rtsp.unsupported_video_codec",
                    "codecs" => info.other_video.join("/")
                )
            } else if info.has_video {
                i18n::tr!("be.srv_http.rtsp.sdp_no_rtpmap")
            } else {
                i18n::tr!("be.srv_http.rtsp.sdp_no_video_track")
            };
            return Err(SessionEnd::Unsupported(detail));
        };
    let track_control = control;
    let base = resp
        .header("content-base")
        .or_else(|| resp.header("content-location"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| base_uri.clone());
    let control_url = match track_control.as_deref() {
        Some(c) => resolve_control(&base, c),
        None => base_uri.clone(),
    };

    let resp = conn
        .request(
            "SETUP",
            &control_url,
            &[("Transport", "RTP/AVP/TCP;unicast;interleaved=0-1")],
        )
        .await
        .map_err(|e| e.into_end(false))?;
    if !resp.is_ok() {
        return Err(request_failed("SETUP", &resp));
    }
    let Some(session_hdr) = resp.header("session") else {
        return Err(SessionEnd::Retry {
            detail: i18n::tr!("be.srv_http.rtsp.setup_missing_session"),
            streamed: false,
        });
    };
    let Some(session_id) = rtsp::parse_session_id(session_hdr) else {
        return Err(SessionEnd::Retry {
            detail: i18n::tr!("be.srv_http.rtsp.setup_empty_session"),
            streamed: false,
        });
    };
    let timeout_s = rtsp::parse_session_timeout(session_hdr);
    conn.session = Some(session_id.clone());
    conn.timeout_s = timeout_s;

    // 音频轨（可选）：用同一 Session 再 SETUP 一次，interleaved=2-3。
    // 失败只记日志、关闭音频（视频流继续），不把整个会话判失败。
    let mut play_audio = None;
    if let Some(audio) = audio_track {
        let audio_url = match audio.control.as_deref() {
            Some(c) => resolve_control(&base, c),
            None => base_uri.clone(),
        };
        match conn
            .request(
                "SETUP",
                &audio_url,
                &[("Transport", "RTP/AVP/TCP;unicast;interleaved=2-3")],
            )
            .await
        {
            Ok(r) if r.is_ok() => {
                debug!(pt = audio.payload_type, ?audio.codec, "audio track SETUP succeeded");
                play_audio = Some(PlayAudio {
                    payload_type: audio.payload_type,
                    codec: audio.codec,
                });
            }
            Ok(r) => warn!(
                status = r.status,
                "audio SETUP failed; no audio in this session"
            ),
            Err(e) => warn!(error = ?e, "audio SETUP errored; no audio in this session"),
        }
    }

    let resp = conn
        .request("PLAY", &base_uri, &[("Range", "npt=0.000-")])
        .await
        .map_err(|e| e.into_end(false))?;
    if !resp.is_ok() {
        return Err(request_failed("PLAY", &resp));
    }
    Ok(PlayOk {
        expected_pt: payload_type,
        timeout_s,
        codec,
        audio: play_audio,
    })
}

// ---------------------------------------------------------------------------
// 会话循环
// ---------------------------------------------------------------------------

/// 一次连接的结束方式。
pub(crate) enum SessionEnd {
    Cancelled,
    /// 非 H.264 等不可恢复的「不支持」：不重试，等新的配置。
    Unsupported(String),
    /// 配置/认证等致命错误：不重试。
    Fatal(String),
    /// 断线/超时/协议错误：按退避重连。`streamed` = 本次会话是否已经出过画面。
    Retry {
        detail: String,
        streamed: bool,
    },
}

/// 解析一批 RTP 包并发布产物。返回是否向客户端发布过帧。
fn process_rtp(
    weak: &Weak<Inner>,
    assembler: &mut Assembler,
    expected_pt: u8,
    payload: &[u8],
) -> bool {
    let pkt = match parse_rtp(payload) {
        Ok(p) => p,
        Err(e) => {
            warn!(error = %e, "failed to parse RTP packet; dropping the current frame and waiting for the next keyframe");
            assembler.mark_loss();
            return false;
        }
    };
    if pkt.payload_type != expected_pt {
        // 不是 SDP 选中的视频轨（例如别的 payload type 的辅助数据）：忽略。
        return false;
    }
    let out = assembler.push(&pkt);
    let Some(inner) = weak.upgrade() else {
        return false;
    };
    let mut emitted = false;
    if out.config_updated && assembler.has_config() {
        assembler.publish_config(&inner);
    }
    if out.units.is_empty() || !assembler.has_config() {
        return false;
    }
    for unit in &out.units {
        match media::wire::build_avcc_sample(&unit.nalus) {
            Ok(sample) => {
                inner.publish_frame(unit.timestamp_us, unit.keyframe, &sample);
                emitted = true;
            }
            Err(e) => warn!(error = %e, "failed to build the AVCC access unit; dropping the frame"),
        }
    }
    emitted
}

/// 解析一路 G.711 音频 RTP 包并发布（按音频 payload type 过滤）。
fn process_audio(weak: &Weak<Inner>, audio: &PlayAudio, payload: &[u8]) {
    let pkt = match parse_rtp(payload) {
        Ok(p) => p,
        Err(_) => return, // 音频坏包直接丢，不影响视频
    };
    if pkt.payload_type != audio.payload_type || pkt.payload.is_empty() {
        return;
    }
    let Some(inner) = weak.upgrade() else { return };
    let ts_us = media::wire::audio_timestamp_to_us(pkt.timestamp);
    let pcma = audio.codec == media::sdp::AudioCodec::Pcma;
    inner.publish_audio(ts_us, pcma, pkt.payload);
}

/// 连接任务主体：循环「连接 → 拉流 → 错误退避重连」，直到取消或不可恢复错误。
pub(crate) async fn connection_loop(
    weak: Weak<Inner>,
    raw_url: String,
    mut cancel: watch::Receiver<bool>,
) {
    let mut backoff_idx = 0usize;
    loop {
        if *cancel.borrow() {
            break;
        }
        let mut session_cancel = cancel.clone();
        let end = {
            let session = run_session(&weak, &raw_url, &mut session_cancel);
            tokio::pin!(session);
            tokio::select! {
                biased;
                _ = cancel.changed() => {
                    // 外部取消（换 URL / 停止 / 管理器销毁）：丢掉会话 future 即可（socket 随之关闭）。
                    break;
                }
                end = &mut session => end,
            }
        };
        let Some(inner) = weak.upgrade() else {
            break;
        };
        match end {
            SessionEnd::Cancelled => break,
            SessionEnd::Unsupported(detail) => {
                info!(detail = %detail, "RTSP video stream is not supported");
                inner.publish("unsupported", detail);
                break;
            }
            SessionEnd::Fatal(detail) => {
                info!(detail = %detail, "fatal RTSP video connection error");
                inner.publish("error", detail);
                break;
            }
            SessionEnd::Retry { detail, streamed } => {
                info!(detail = %detail, "RTSP video stream interrupted; reconnecting");
                inner.publish("error", detail);
                drop(inner);
                // 会话真正出过画面后，下次失败从最短退避重新开始。
                if streamed {
                    backoff_idx = 0;
                }
                let idx = backoff_idx.min(BACKOFF_SECS.len() - 1);
                let delay = Duration::from_secs(BACKOFF_SECS[idx]);
                backoff_idx = (backoff_idx + 1).min(BACKOFF_SECS.len() - 1);
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = cancel.changed() => break,
                }
                if *cancel.borrow() {
                    break;
                }
            }
        }
    }
}

/// `Buf` 开头是否可能是 RTSP 文本消息的开头（用于在流中区分控制消息与垃圾字节）。
fn looks_like_rtsp_start(buf: &[u8]) -> bool {
    const PREFIXES: [&[u8]; 4] = [b"RTSP/", b"rtsp/", b"OPTIONS ", b"GET_PARAMETER "];
    PREFIXES
        .iter()
        .any(|p| p.starts_with(buf) || buf.starts_with(p))
}

async fn run_session(
    weak: &Weak<Inner>,
    raw_url: &str,
    cancel: &mut watch::Receiver<bool>,
) -> SessionEnd {
    if let Some(inner) = weak.upgrade() {
        inner.publish(
            "connecting",
            i18n::tr!(
                "be.srv_http.rtsp.connecting",
                "url" => sanitize_rtsp_url(raw_url)
            ),
        );
    }
    let url = match parse_rtsp_url(raw_url) {
        Ok(u) => u,
        Err(e) => return SessionEnd::Fatal(redact_detail(&e, raw_url)),
    };
    let stream = match tokio::time::timeout(
        CONNECT_TIMEOUT,
        TcpStream::connect((url.host.as_str(), url.port)),
    )
    .await
    {
        Err(_) => {
            return SessionEnd::Retry {
                detail: i18n::tr!(
                    "be.srv_http.rtsp.connect_timeout",
                    "host" => url.host,
                    "port" => url.port
                ),
                streamed: false,
            };
        }
        Ok(Err(e)) => {
            return SessionEnd::Retry {
                detail: i18n::tr!(
                    "be.srv_http.rtsp.connect_failed",
                    "host" => url.host,
                    "port" => url.port,
                    "error" => e
                ),
                streamed: false,
            };
        }
        Ok(Ok(s)) => s,
    };
    let _ = stream.set_nodelay(true);
    let mut conn = RtspConn::new(stream, url);
    let play = match handshake(&mut conn).await {
        Ok(p) => p,
        Err(end) => return end,
    };
    debug!(
        host = %conn.url.host,
        port = conn.url.port,
        pt = play.expected_pt,
        "RTSP PLAY succeeded; receiving interleaved RTP"
    );

    let base_uri = conn.url.request_uri();
    let RtspConn {
        stream,
        mut buf,
        mut cseq,
        auth,
        session,
        ..
    } = conn;
    let (mut rd, mut wr) = stream.into_split();
    let mut assembler = Assembler::new(play.codec);
    let mut tmp = vec![0u8; 32 * 1024];
    let mut last_rx = Instant::now();
    let mut last_ka = Instant::now();
    let keepalive_every = play
        .timeout_s
        .map(|t| Duration::from_secs(u64::from((t / 2).clamp(5, 20))))
        .unwrap_or(KEEPALIVE_INTERVAL);
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await; // 第一个 tick 是立即触发的，跳过
    let mut streamed = false;
    let expected_pt = play.expected_pt;
    let play_audio = play.audio;

    let end: SessionEnd = loop {
        // 1) 先消费缓冲区里已经完整的帧/消息。
        loop {
            if buf.is_empty() {
                break;
            }
            if buf[0] == b'$' {
                let Some(len) = rtsp::interleaved_len(&buf) else {
                    break; // 等待剩余字节
                };
                let channel = buf[1];
                let payload: Vec<u8> = buf[4..len].to_vec();
                buf.drain(..len);
                last_rx = Instant::now();
                if channel == 0 && process_rtp(weak, &mut assembler, expected_pt, &payload) {
                    streamed = true;
                } else if channel == 2 {
                    // channel 2 = 音频 RTP（G.711）；channel 3 = 音频 RTCP。
                    if let Some(a) = play_audio.as_ref() {
                        process_audio(weak, a, &payload);
                    }
                }
                // channel 1/3 = RTCP（发送者报告等）：忽略，只更新活跃时间。
                continue;
            }
            if let Some(len) = rtsp::rtsp_message_len(&buf) {
                // 保活请求的响应，或服务器主动发来的 RTSP 消息：消费掉。
                buf.drain(..len);
                continue;
            }
            if !looks_like_rtsp_start(&buf) {
                // 垃圾字节：丢 1 字节重同步。
                buf.remove(0);
                continue;
            }
            break; // 半条 RTSP 消息：等更多数据
        }
        if buf.len() > MAX_RTSP_MESSAGE {
            break SessionEnd::Retry {
                detail: i18n::tr!("be.srv_http.rtsp.control_message_desync"),
                streamed,
            };
        }

        // 2) 等更多数据 / 定时器 / 取消。
        tokio::select! {
            biased;
            changed = cancel.changed() => {
                let _ = changed;
                break SessionEnd::Cancelled;
            }
            r = rd.read(&mut tmp) => {
                match r {
                    Ok(0) => break SessionEnd::Retry {
                        detail: i18n::tr!("be.srv_http.rtsp.server_closed"),
                        streamed,
                    },
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    Err(e) => break SessionEnd::Retry {
                        detail: i18n::tr!("be.srv_http.rtsp.read_stream_failed", "error" => e),
                        streamed,
                    },
                }
            }
            _ = ticker.tick() => {
                if last_rx.elapsed() >= STALL_TIMEOUT {
                    break SessionEnd::Retry {
                        detail: i18n::tr!(
                            "be.srv_http.rtsp.stall_timeout",
                            "seconds" => STALL_TIMEOUT.as_secs()
                        ),
                        streamed,
                    };
                }
                if last_ka.elapsed() >= keepalive_every {
                    last_ka = Instant::now();
                    cseq = cseq.wrapping_add(1).max(1);
                    let req = format_request("OPTIONS", &base_uri, cseq, &[], auth.as_deref(), session.as_deref());
                    if let Err(e) = wr.write_all(req.as_bytes()).await {
                        break SessionEnd::Retry {
                            detail: i18n::tr!(
                                "be.srv_http.rtsp.keepalive_send_failed",
                                "error" => e
                            ),
                            streamed,
                        };
                    }
                }
            }
        }
    };

    // 3) 无论取消还是出错，都尽量发一条 TEARDOWN（最多等 300ms）。
    cseq = cseq.wrapping_add(1).max(1);
    let teardown = format_request(
        "TEARDOWN",
        &base_uri,
        cseq,
        &[],
        auth.as_deref(),
        session.as_deref(),
    );
    let _ = tokio::time::timeout(
        Duration::from_millis(300),
        wr.write_all(teardown.as_bytes()),
    )
    .await;
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_rtsp_url() {
        let u = parse_rtsp_url("rtsp://192.168.1.50/live").unwrap();
        assert_eq!(u.host, "192.168.1.50");
        assert_eq!(u.port, 554);
        assert_eq!(u.path, "/live");
        assert_eq!(u.username, "");
        assert!(u.password.is_none());
        assert_eq!(u.request_uri(), "rtsp://192.168.1.50:554/live");
        assert!(u.basic_credential().is_none());
    }

    #[test]
    fn parses_credentials_port_and_path() {
        let u = parse_rtsp_url("rtsp://admin:p%40ss@cam.local:8554/stream/1?channel=2").unwrap();
        assert_eq!(u.host, "cam.local");
        assert_eq!(u.port, 8554);
        assert_eq!(u.username, "admin");
        assert_eq!(u.password.as_deref(), Some("p%40ss"));
        assert_eq!(u.path, "/stream/1?channel=2");
        // 请求 URI 不含凭据
        assert_eq!(u.request_uri(), "rtsp://cam.local:8554/stream/1?channel=2");
        assert!(!u.request_uri().contains("admin"));
        let cred = u.basic_credential().unwrap();
        assert!(cred.starts_with("Basic "));
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(cred.trim_start_matches("Basic "))
            .unwrap();
        assert_eq!(decoded, b"admin:p%40ss");
    }

    #[test]
    fn password_with_at_sign_uses_last_at() {
        let u = parse_rtsp_url("rtsp://user:p@ss@host/x").unwrap();
        assert_eq!(u.host, "host");
        assert_eq!(u.username, "user");
        assert_eq!(u.password.as_deref(), Some("p@ss"));
    }

    #[test]
    fn parses_ipv6_user_without_password_and_missing_path() {
        let u = parse_rtsp_url("rtsp://[fe80::1]:10554").unwrap();
        assert_eq!(u.host, "fe80::1");
        assert_eq!(u.port, 10554);
        assert_eq!(u.path, "/");
        assert_eq!(u.request_uri(), "rtsp://[fe80::1]:10554/");
        let u = parse_rtsp_url("RTSP://user@host").unwrap();
        assert_eq!(u.username, "user");
        assert!(u.password.is_none());
        assert_eq!(u.port, 554);
    }

    #[test]
    fn rejects_bad_urls_without_echoing_credentials() {
        assert!(parse_rtsp_url("").is_err());
        assert!(
            parse_rtsp_url("http://user:secret@host/x")
                .unwrap_err()
                .contains(&i18n::tr!(
                    "be.srv_http.rtsp.url_unsupported_scheme",
                    "scheme" => "http"
                ))
        );
        let e = parse_rtsp_url("rtsps://user:secret@host/x").unwrap_err();
        assert!(e.contains("TLS") && !e.contains("secret"));
        assert!(parse_rtsp_url("rtsp://user:secret@host\r\n/x").is_err());
        assert!(parse_rtsp_url("rtsp://host:99999/x").is_err());
        assert!(parse_rtsp_url("rtsp://host:0/x").is_err());
        assert!(parse_rtsp_url("rtsp:///x").is_err());
        let e = parse_rtsp_url("rtsp://host with secret/x").unwrap_err();
        assert!(!e.contains("secret"));
    }

    #[test]
    fn control_url_resolution() {
        assert_eq!(
            resolve_control("rtsp://h/a/b", "trackID=1"),
            "rtsp://h/a/b/trackID=1"
        );
        assert_eq!(
            resolve_control("rtsp://h/a/", "trackID=1"),
            "rtsp://h/a/trackID=1"
        );
        assert_eq!(
            resolve_control("rtsp://h/a", "rtsp://h/other"),
            "rtsp://h/other"
        );
        assert_eq!(resolve_control("rtsp://h/a", "*"), "rtsp://h/a");
    }

    #[test]
    fn request_format_includes_headers_auth_session_and_crlf() {
        let req = format_request(
            "DESCRIBE",
            "rtsp://h:554/live",
            2,
            &[("Accept", "application/sdp")],
            Some("Basic YTpi"),
            Some("SESS"),
        );
        assert_eq!(
            req,
            "DESCRIBE rtsp://h:554/live RTSP/1.0\r\nCSeq: 2\r\nUser-Agent: rgcs/".to_string()
                + env!("CARGO_PKG_VERSION")
                + "\r\nAccept: application/sdp\r\nAuthorization: Basic YTpi\r\nSession: SESS\r\n\r\n"
        );
        // 显式传入的 Authorization 不被覆盖
        let req = format_request(
            "OPTIONS",
            "rtsp://h/",
            1,
            &[("Authorization", "Basic XXX")],
            Some("Basic YYY"),
            None,
        );
        assert!(req.contains("Authorization: Basic XXX") && !req.contains("YYY"));
        // 不带凭据时没有 Authorization 头
        let req = format_request("OPTIONS", "rtsp://h/", 1, &[], None, None);
        assert!(!req.contains("Authorization") && !req.contains("Session"));
        assert!(req.ends_with("\r\n\r\n"));
    }

    #[test]
    fn rtsp_start_detection_and_helpers() {
        assert!(looks_like_rtsp_start(b"RTSP/1.0 200 OK"));
        assert!(looks_like_rtsp_start(b"RTS"));
        assert!(looks_like_rtsp_start(b"OPTIONS rtsp://x RTSP/1.0"));
        assert!(looks_like_rtsp_start(b"OPT"));
        assert!(looks_like_rtsp_start(b"GET_PARAMETER rtsp://x"));
        assert!(!looks_like_rtsp_start(b"\x00\x01\x02"));
        assert!(!looks_like_rtsp_start(b"RTCP"));
    }
}
