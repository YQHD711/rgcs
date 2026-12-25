//! server —— axum HTTP + WebSocket 服务。
//!
//! 安全（见 docs/REVIEW.md 1.6）：默认只监听 `127.0.0.1`；绑定到非回环地址时
//! **必须**提供 token（由 CLI 保证），否则任何同网段设备都能读遥测、后续还能
//! 写参数。

pub mod actuator_cmd;
pub mod command_cmd;
pub mod console_cmd;
pub mod esc_serial;
pub mod fence_cmd;
pub mod files_ws;
#[cfg(feature = "domain-firmware")]
pub mod firmware_api;
pub mod frames;
pub mod guided_cmd;
pub mod hub;
#[cfg(feature = "domain-logtools")]
pub mod log_analysis;
pub mod log_remote;
#[cfg(feature = "domain-logtools")]
pub mod log_ws;
pub mod manual_cmd;
pub mod mission_cmd;
pub mod nmea;
pub mod osd;
pub mod param_write;
pub mod params_ws;
pub mod passthrough_cmd;
pub mod protocol;
pub mod rally_cmd;
pub mod replay_ctl;
pub mod ros_cmd;
pub mod rtcm;
pub mod rtk;
mod terrain;
pub mod tiles;
pub mod tracker;
pub mod vehicle_info;
// 视频链路（proto/video.md）：不做 feature 门控，core / standard / extended 都可用。
pub mod video;
pub mod video_rtsp;
pub mod video_ws;
mod ws;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{WebSocket, WebSocketUpgrade};
use axum::response::IntoResponse;
use axum::routing::get;
use serde_json::{Value, json};
// 仅 serve_on 里 domain-firmware 的固件/DFU 进度转发循环使用；core 档不编译那段。
#[cfg(feature = "domain-firmware")]
use tokio::sync::broadcast::error::RecvError;
use tower_http::compression::CompressionLayer;
use tower_http::services::{ServeDir, ServeFile};
use tracing::{info, warn};

use crate::hub::Hub;
pub mod settings;
use params::ParamsHandle;

/// 握手/状态栏里报的服务端标识。
///
/// **版本必须从 Cargo 取**：写死成 gcsd/0.1.0 之后，0.2.0 的安装包启动了
/// 还在报 0.1.0（用户在界面右上角看到的就是它），而没有任何测试会去比对这个字符串。
pub const SERVER_ID: &str = concat!("gcsd/", env!("CARGO_PKG_VERSION"));

/// 当前 server 编译进来的发行版标识。
///
/// 由 gcsd 的 edition-* feature 透传到本包的 edition-* feature；gcsd 依赖本包时
/// 关闭了默认 feature，所以三档构建里这个值与 gcsd::EDITION 一致。
/// hello 帧带上它，客户端据此知道自己连到的是哪种裁剪版本。
pub const EDITION: &str = if cfg!(feature = "edition-extended") {
    "extended"
} else if cfg!(feature = "edition-standard") {
    "standard"
} else {
    "core"
};

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{}", i18n::tr!("be.srv_ws.lib.addr_parse_failed", "error" => .0))]
    Addr(String),
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub listen: std::net::SocketAddr,
    /// `None` = 不鉴权（仅回环监听时允许）。
    pub token: Option<String>,
    /// 静��前端目录；`None` = 不提供静态文件。
    pub web_dir: Option<PathBuf>,
    /// 数据帧推送频率（Hz）。
    pub push_hz: f32,
    /// 参数通道句柄；`None` = 不启用（`gcsd --no-params`）。
    pub params: Option<ParamsHandle>,
    /// 日志分析目录（proto/log.md）；None = 默认 data/logs。
    pub log_dir: Option<PathBuf>,
    /// 应用数据目录根（proto/files.md 文件管理）；None = 只启用日志目录，不列固件/导出/瓦片。
    pub data_dir: Option<PathBuf>,
    /// 收到 POST /shutdown 时点亮。
    ///
    /// **为什么需要**：原生 app 关闭窗口时如果直接 kill 子进程，正在写的
    /// MCAP / tlog 会留在缓冲里丢掉最后一段。有了这个端点，壳可以先请它
    /// 自己收尾，超时再兜底 kill。
    ///
    /// 只接受**回环来源**的请求：能让任意本机进程关掉地面站可以接受，
    /// 能从局域网关掉不行。
    pub shutdown: Option<Arc<tokio::sync::Notify>>,
    ///
    /// 瓦片代理配置；`None` = 不提供 `/tile/*`（地图会走各自的原��� URL）。
    ///
    /// 由 gcsd 传入（它知道 cwd 与 --web 的相对关系），server 本身不做路径推断。
    pub tiles: Option<crate::tiles::TileOptions>,
    ///
    /// 固件子系统（proto/firmware.md）；`None` = 不提供 /firmware/*（功能关闭）。
    ///
    /// 由 gcsd 构造：它知道 data_dir，也持有链路（刷写前要断开链路）。
    #[cfg(feature = "domain-firmware")]
    pub firmware: Option<Arc<firmware::FirmwareState>>,
    /// 运行期设置文件路径（GET/POST /settings）。`None` = 用 data/settings.json。
    pub settings_path: Option<PathBuf>,
    /// MCP 工具层 + 站内 AI；`None` = 不提供 /mcp 与 /ai/*。
    ///
    /// 由 gcsd 构造：它实现了 agent::Backend（持有 Hub），server 只负责把
    /// HTTP 请求转成一行 JSON-RPC。这样协议层不碰飞控，飞控也不碰 HTTP。
    #[cfg(feature = "domain-ai")]
    pub agent: Option<Arc<agent::Ctx>>,
}

#[derive(Clone)]
pub(crate) struct AppState {
    hub: Arc<Hub>,
    token: Option<String>,
    params: Option<ParamsHandle>,
    /// 日志分析状态（proto/log.md）。目录固定为 `data/logs`（相对进程 cwd）。
    #[cfg(feature = "domain-logtools")]
    log: Arc<crate::log_ws::LogState>,
    /// 退出通知（POST /shutdown）
    shutdown: Option<Arc<tokio::sync::Notify>>,
    /// 应用数据目录文件管理（proto/files.md）
    files: Arc<crate::files_ws::FileStore>,
    /// 瓦片代理（磁盘缓存 + 并发下载）；`None` = 未启用
    tiles: Option<Arc<crate::tiles::TileStore>>,
    terrain_cache: PathBuf,
    /// RTK / NTRIP 注入服务
    rtk: Option<Arc<crate::rtk::RtkService>>,
    /// 固件刷写（proto/firmware.md）
    #[cfg(feature = "domain-firmware")]
    fw: Option<Arc<firmware::FirmwareState>>,
    /// 原生 USB DFU 刷写（proto/firmware.md §8）：与串口刷写独立的 busy / cancel / 状态。
    #[cfg(feature = "domain-firmware")]
    dfu: Arc<firmware::DfuManager>,
    /// MCP + 站内 AI（agent crate）
    #[cfg(feature = "domain-ai")]
    agent: Option<Arc<agent::Ctx>>,
    /// 运行期设置（内存里一份，写盘一份）
    settings: Arc<std::sync::Mutex<settings::AppSettings>>,
    settings_path: PathBuf,
    /// 视频管理器（proto/video.md）：一路 RTSP 上游 + `/video/ws` 二进制分发。
    video: crate::video::VideoManager,
    /// 独立串口 4way 电调会话（本地 COM/tty 直连，不经过飞控链路）。
    esc_serial: Arc<crate::esc_serial::EscSerialManager>,
    /// NMEA 0183 UDP 输出（对标 MP Ctrl-G / 天线跟踪器）：默认关闭，显式配置目标才发包。
    nmea: Arc<std::sync::Mutex<crate::nmea::NmeaState>>,
    /// 天线跟踪器指向解算（对标 MP Antenna Tracker）：默认关闭，需配置跟踪器坐标。
    tracker: Arc<std::sync::Mutex<crate::tracker::TrackerState>>,
}

/// POST /logs/import?name=<文件名>（proto/log.md §3）。
///
/// 请求体是**原始字节**（不是 multipart）：浏览器直接 fetch(file) 就能发，
/// 不需要给 axum 加 multipart feature，也不需要在前端拼 boundary。
///
/// ## 谁能调
///
/// 这是唯一一个会**写**日志目录的 HTTP 端点。规则与 POST /shutdown 一致：
/// 只接受回环来源，或者带对 token 的请求（--listen 0.0.0.0 时局域网里的
/// 浏览器要能导入日志，但那必须凭 token，不能靠"能连上"）。
#[cfg(feature = "domain-logtools")]
async fn log_import_handler(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    axum::extract::State(state): axum::extract::State<AppState>,
    axum::extract::Query(q): axum::extract::Query<ImportQuery>,
    body: axum::body::Bytes,
) -> (axum::http::StatusCode, String) {
    let token_ok = match state.token.as_deref() {
        None => true,
        Some(want) => q.token.as_deref() == Some(want),
    };
    if !addr.ip().is_loopback() && !token_ok {
        return (
            axum::http::StatusCode::FORBIDDEN,
            json!({"ok": false, "error": i18n::tr!("be.srv_ws.lib.local_import_only")}).to_string(),
        );
    }
    let name = q.name.unwrap_or_default();
    let log = state.log.clone();
    let out = i18n::blocking(move || crate::log_ws::import_file(&log, &name, &body)).await;
    match out {
        Ok(Ok(v)) => (axum::http::StatusCode::OK, v.to_string()),
        Ok(Err((code, msg))) => (
            axum::http::StatusCode::from_u16(code).unwrap_or(axum::http::StatusCode::BAD_REQUEST),
            json!({"ok": false, "error": msg}).to_string(),
        ),
        Err(_) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            json!({"ok": false, "error": i18n::tr!("be.srv_ws.lib.write_task_failed")}).to_string(),
        ),
    }
}

/// /files/upload 与 /files/download 的查询参数。
#[derive(serde::Deserialize)]
pub(crate) struct FilesQuery {
    root: Option<String>,
    name: Option<String>,
    token: Option<String>,
}

/// 文件管理的 HTTP 鉴权口径与 /logs/import 一致：回环来源放行；否则必须带对 token。
fn files_http_allowed(
    addr: std::net::SocketAddr,
    state_token: Option<&str>,
    got_token: Option<&str>,
) -> bool {
    if addr.ip().is_loopback() {
        return true;
    }
    match state_token {
        None => true,
        Some(want) => got_token == Some(want),
    }
}

/// POST /files/upload?root=logs|firmware|exports&name=<文件名>（proto/files.md）。
///
/// 请求体是原始字节（与 /logs/import 同一约定）。root=logs 时复用 log_ws::import_file
/// （扩展名白名单 + 魔数嗅探），其余文件根走 files_ws::write_upload。
async fn files_upload_handler(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    axum::extract::State(state): axum::extract::State<AppState>,
    axum::extract::Query(q): axum::extract::Query<FilesQuery>,
    body: axum::body::Bytes,
) -> (axum::http::StatusCode, String) {
    if !files_http_allowed(addr, state.token.as_deref(), q.token.as_deref()) {
        return (
            axum::http::StatusCode::FORBIDDEN,
            json!({"ok": false, "error": i18n::tr!("be.srv_ws.lib.local_upload_only")}).to_string(),
        );
    }
    let root = q.root.unwrap_or_default();
    let name = q.name.unwrap_or_default();
    let files = state.files.clone();
    #[cfg(feature = "domain-logtools")]
    let log_state = state.log.clone();
    let out = i18n::blocking(move || -> Result<Value, (u16, String)> {
        #[cfg(feature = "domain-logtools")]
        if root == crate::files_ws::ROOT_LOGS {
            let v = crate::log_ws::import_file(&log_state, &name, &body)?;
            return Ok(json!({
                "ok": true,
                "root": crate::files_ws::ROOT_LOGS,
                "name": v["name"],
                "size": v["size"],
                "kind": v["kind"],
            }));
        }
        files.write_upload(&root, &name, &body)
    })
    .await;
    match out {
        Ok(Ok(v)) => (axum::http::StatusCode::OK, v.to_string()),
        Ok(Err((code, msg))) => (
            axum::http::StatusCode::from_u16(code).unwrap_or(axum::http::StatusCode::BAD_REQUEST),
            json!({"ok": false, "error": msg}).to_string(),
        ),
        Err(_) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            json!({"ok": false, "error": i18n::tr!("be.srv_ws.lib.write_task_failed")}).to_string(),
        ),
    }
}

/// 把文件名编码成 Content-Disposition 的 ASCII 兜底名与 RFC 5987 UTF-8 名。
fn content_disposition(name: &str) -> String {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut enc = String::new();
    for b in name.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'.' | b'_' | b'~') {
            enc.push(*b as char);
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{enc}")
}

/// GET /files/download?root=logs|firmware|exports|qgc&name=<文件名>（proto/files.md）。
///
/// 只读；root=qgc 时只允许 QGroundControl/Logs 里的 .ulg / .bin（与只读接入口径一致）。
async fn files_download_handler(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    axum::extract::State(state): axum::extract::State<AppState>,
    axum::extract::Query(q): axum::extract::Query<FilesQuery>,
) -> Result<axum::response::Response, (axum::http::StatusCode, String)> {
    let bad = |code: u16, msg: String| {
        (
            axum::http::StatusCode::from_u16(code).unwrap_or(axum::http::StatusCode::BAD_REQUEST),
            msg,
        )
    };
    if !files_http_allowed(addr, state.token.as_deref(), q.token.as_deref()) {
        return Err(bad(403, i18n::tr!("be.srv_ws.lib.local_download_only")));
    }
    let root = q.root.unwrap_or_default();
    let name = q.name.unwrap_or_default();
    let base = crate::files_ws::sanitize_name(&name).map_err(|(c, m)| bad(c, m))?;
    let path = if root == "qgc" {
        #[cfg(feature = "domain-logtools")]
        {
            let ext = std::path::Path::new(&base)
                .extension()
                .and_then(|x| x.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext != "ulg" && ext != "bin" {
                return Err(bad(400, i18n::tr!("be.srv_ws.lib.qgc_logs_ext_only")));
            }
            crate::files_ws::resolve_named_in(state.log.qgc_dir(), &base)
                .map_err(|(c, m)| bad(c, m))?
        }
        #[cfg(not(feature = "domain-logtools"))]
        {
            return Err(bad(
                404,
                i18n::tr!("be.srv_ws.lib.log_analysis_not_in_build"),
            ));
        }
    } else {
        state
            .files
            .resolve_download(&root, &base)
            .map_err(|(c, m)| bad(c, m))?
    };
    let read_path = path.clone();
    let data = i18n::blocking(move || std::fs::read(&read_path))
        .await
        .map_err(|_| bad(500, i18n::tr!("be.srv_ws.lib.read_task_failed")))?
        .map_err(|e| bad(404, i18n::tr!("be.srv_ws.lib.read_failed", "e" => e)))?;
    let resp = axum::response::Response::builder()
        .header(axum::http::header::CONTENT_TYPE, "application/octet-stream")
        .header(
            axum::http::header::CONTENT_DISPOSITION,
            content_disposition(&base),
        )
        .body(axum::body::Body::from(data))
        .map_err(|e| {
            bad(
                500,
                i18n::tr!("be.srv_ws.lib.build_response_failed", "e" => e),
            )
        })?;
    Ok(resp)
}

/// POST /logs/import 的查询参数。
#[cfg(feature = "domain-logtools")]
#[derive(serde::Deserialize)]
pub(crate) struct ImportQuery {
    /// 文件名（只取最后一段，扩展名白名单）
    name: Option<String>,
    /// --listen 0.0.0.0 时局域网浏览器要带它
    token: Option<String>,
}

/// /mcp、/ai/* 的鉴权：与 /ws 同一套 token，走请求头。
///
/// 为什么不用 query 参数：MCP 客户端把 URL 记在配置里，query 里的 token
/// 会被写进别人的配置文件并被同步到云端；请求头不会。
fn agent_auth(state: &AppState, headers: &axum::http::HeaderMap) -> bool {
    match state.token.as_deref() {
        None => true,
        Some(want) => headers
            .get("x-gcs-token")
            .and_then(|v| v.to_str().ok())
            .map(|got| got == want)
            .unwrap_or(false),
    }
}

/// POST /mcp：一行 JSON-RPC 进，一行 JSON-RPC 出。
///
/// 通知（没有 id）返回 202 + 空体 —— 规范里通知本来就没有响应。
#[cfg(feature = "domain-ai")]
async fn mcp_handler(
    axum::extract::State(state): axum::extract::State<AppState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> (axum::http::StatusCode, axum::response::Response) {
    use axum::response::IntoResponse;
    let Some(ctx) = state.agent.clone() else {
        return (
            axum::http::StatusCode::NOT_FOUND,
            i18n::tr!("be.srv_ws.lib.mcp_not_enabled").into_response(),
        );
    };
    if !agent_auth(&state, &headers) {
        return (
            axum::http::StatusCode::FORBIDDEN,
            i18n::tr!("be.srv_ws.lib.mcp_token_mismatch").into_response(),
        );
    }
    // 设置面板可以整体关掉 MCP（现场不需要外部 agent 时）
    let enabled = state.settings.lock().map(|g| g.mcp_enabled).unwrap_or(true);
    if !enabled {
        return (
            axum::http::StatusCode::NOT_FOUND,
            i18n::tr!("be.srv_ws.lib.mcp_disabled_in_settings").into_response(),
        );
    }
    let text = String::from_utf8_lossy(&body).to_string();
    // `handle_line` 是同步的，而 `log.brief` / `log.series` / `tuning.analyze`
    // 会读整个日志文件再解析（82 MB 量级、数百毫秒）。直接在 async handler 里调用
    // 会占住 tokio worker —— WS 推送跑在同一个 runtime 上，于是「分析一份日志」
    // 会让实时遥测跟着卡顿。同一能力在 `/logs/import`（本文件上方）走的就是
    // `spawn_blocking`，这里对齐。
    //
    // `Ctx` 里全是 `Arc`，克隆一份移进阻塞线程即可。
    let out = i18n::blocking(move || agent::mcp::handle_line(&ctx, &text)).await;
    match out {
        Ok(Some(line)) => (
            axum::http::StatusCode::OK,
            ([("content-type", "application/json")], line).into_response(),
        ),
        // 通知没有响应体（规范如此）
        Ok(None) => (axum::http::StatusCode::ACCEPTED, "".into_response()),
        Err(_) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            i18n::tr!("be.srv_ws.lib.mcp_task_failed").into_response(),
        ),
    }
}

/// GET /ai/status：模型是否可用。**不返回 key**，只返回有没有。
#[cfg(feature = "domain-ai")]
async fn ai_status_handler(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> (axum::http::StatusCode, String) {
    if state.agent.is_none() {
        return (
            axum::http::StatusCode::NOT_FOUND,
            json!({"available": false, "error": i18n::tr!("be.srv_ws.lib.agent_not_enabled")})
                .to_string(),
        );
    }
    match agent::llm::LlmCfg::from_env() {
        Some(c) => (
            axum::http::StatusCode::OK,
            json!({"available": true, "llm": c.describe()}).to_string(),
        ),
        None => (
            axum::http::StatusCode::OK,
            json!({
                "available": false,
                "hint": i18n::tr!("be.srv_ws.lib.ai_key_hint")
            })
            .to_string(),
        ),
    }
}

/// POST /ai/ask：站内 AI 的唯一入口。
///
/// 请求：{ "question": "...", "log": "可选日志路径" }
/// 返回：{ "answer": "...", "model": "...", "context": {...} }
///
/// context 原样返回是**故意的**：飞手要能看到模型到底看了什么才敢信它。
#[cfg(feature = "domain-ai")]
async fn ai_ask_handler(
    axum::extract::State(state): axum::extract::State<AppState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> (axum::http::StatusCode, String) {
    let Some(ctx) = state.agent.clone() else {
        return (
            axum::http::StatusCode::NOT_FOUND,
            json!({"error": i18n::tr!("be.srv_ws.lib.agent_not_enabled")}).to_string(),
        );
    };
    if !agent_auth(&state, &headers) {
        return (
            axum::http::StatusCode::FORBIDDEN,
            json!({"error": i18n::tr!("be.srv_ws.lib.token_mismatch")}).to_string(),
        );
    }
    let v: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                axum::http::StatusCode::BAD_REQUEST,
                json!({"error": i18n::tr!("be.srv_ws.lib.body_not_json", "e" => e)}).to_string(),
            );
        }
    };
    let question = v
        .get("question")
        .and_then(|x| x.as_str())
        .unwrap_or_default();
    if question.is_empty() {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            json!({"error": i18n::tr!("be.srv_ws.lib.missing_question")}).to_string(),
        );
    }
    let log = v.get("log").and_then(|x| x.as_str()).map(|s| s.to_string());
    let Some(cfg) = agent::llm::LlmCfg::from_env() else {
        return (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": i18n::tr!("be.srv_ws.lib.model_not_configured")}).to_string(),
        );
    };

    // 模型调用是阻塞的（ureq），必须离开 async worker 线程
    let q = question.to_string();
    let out = i18n::blocking(move || agent::llm::ask(&ctx, &cfg, &q, log.as_deref())).await;
    match out {
        Ok(Ok(a)) => (
            axum::http::StatusCode::OK,
            json!({"answer": a.text, "model": a.model, "context": a.context}).to_string(),
        ),
        Ok(Err(e)) => (
            axum::http::StatusCode::BAD_GATEWAY,
            json!({"error": e}).to_string(),
        ),
        Err(_) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": i18n::tr!("be.srv_ws.lib.model_task_failed")}).to_string(),
        ),
    }
}

/// GET /settings：当前运行期设置 + 只读的运行状态。
///
/// **不返回任何密钥**：AI key 只从环境变量读，这里只说有没有。
async fn settings_get(
    axum::extract::State(state): axum::extract::State<AppState>,
    headers: axum::http::HeaderMap,
) -> (axum::http::StatusCode, String) {
    let st = state.settings.lock().map(|g| g.clone()).unwrap_or_default();
    // 签名密钥永远不返回给前端：脱敏为空串 + mavlink_signing_key_set 标志。
    let mut v = st.redacted();
    // video_url 可能内嵌 RTSP 凭据（user:pass@）：只对已鉴权调用方（或未设 token 的本机模式）返回原值，
    // 其余情况脱敏为空串 + video_url_redacted=true。POST /settings 的响应同样处理。
    let can_see_video_credential = state.token.is_none() || agent_auth(&state, &headers);
    if !can_see_video_credential && let Some(o) = v.as_object_mut() {
        o.insert("video_url".into(), json!(""));
        o.insert("video_url_redacted".into(), json!(true));
    }
    #[cfg(feature = "domain-ai")]
    {
        v["agent_present"] = json!(state.agent.is_some());
        v["tool_count"] = json!(agent::tool_defs().as_array().map(|a| a.len()).unwrap_or(0));
        v["ai_key_present"] = json!(agent::llm::LlmCfg::from_env().is_some());
    }
    // 关闭 domain-ai 时仍返回同名字段（全为 false/0），保持 /settings 的响应形状稳定。
    #[cfg(not(feature = "domain-ai"))]
    {
        v["agent_present"] = json!(false);
        v["tool_count"] = json!(0);
        v["ai_key_present"] = json!(false);
    }
    v["settings_path"] = json!(state.settings_path.display().to_string());
    (axum::http::StatusCode::OK, v.to_string())
}

/// POST /settings：改设置并落盘。
///
/// 只接受**局部补丁**（给了哪个字段改哪个），没给的保持不变 ——
/// 否则前端少传一个字段就会把自主级别重置成 read-only，非常难查。
async fn settings_post(
    axum::extract::State(state): axum::extract::State<AppState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> (axum::http::StatusCode, String) {
    if !agent_auth(&state, &headers) {
        let err =
            crate::settings::SettingsError::new("settings.forbidden", json!({}), "Token mismatch");
        return (axum::http::StatusCode::FORBIDDEN, err.body().to_string());
    }
    let patch: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            let err = crate::settings::SettingsError::new(
                "settings.invalid_json",
                json!({ "detail": e.to_string() }),
                format!("Request body is not valid JSON: {e}"),
            );
            return (axum::http::StatusCode::BAD_REQUEST, err.body().to_string());
        }
    };
    // 日志保留天数：0 = 关闭自动清理（默认），只接受 0..=3650 的整数。
    // 先校验再改任何字段：非法值按上面的 400 `{"error":...}` 约定拒绝，
    // 不能 and_then 静默忽略后照样回 ok；normalize 里的 clamp 仍保留作保险。
    let log_retention_days = match crate::settings::parse_log_retention_patch(&patch) {
        Ok(v) => v,
        Err(e) => {
            return (axum::http::StatusCode::BAD_REQUEST, e.body().to_string());
        }
    };
    // MAVLink 签名（GAP 5.10）：先严格校验签名字段（非法 key / 越界 link_id / 类型不对），
    // 在改任何字段之前就按既有 400 `{"error":...}` 约定拒绝，不落盘。
    let signing_patch = match crate::settings::parse_signing_patch(&patch) {
        Ok(v) => v,
        Err(e) => {
            return (axum::http::StatusCode::BAD_REQUEST, e.body().to_string());
        }
    };
    let mut g = state.settings.lock().unwrap_or_else(|e| e.into_inner());
    let before = g.clone();
    if let Some(v) = patch.get("mcp_enabled").and_then(|x| x.as_bool()) {
        g.mcp_enabled = v;
    }
    if let Some(v) = patch.get("autonomy").and_then(|x| x.as_str()) {
        g.autonomy = v.to_string();
    }
    if let Some(v) = patch.get("ai_model").and_then(|x| x.as_str()) {
        g.ai_model = v.to_string();
    }
    if let Some(v) = patch.get("ai_base_url").and_then(|x| x.as_str()) {
        g.ai_base_url = v.to_string();
    }
    if let Some(v) = patch.get("push_hz").and_then(|x| x.as_f64()) {
        g.push_hz = v as f32;
    }
    // 失败重试间隔：数字或 null（null = 跟随启动参数 --reconnect-delay）；夹取在 normalize 做。
    if let Some(v) = patch.get("link_retry_s") {
        g.link_retry_s = if v.is_null() { None } else { v.as_f64() };
    }
    if let Some(v) = log_retention_days {
        g.log_retention_days = v;
    }
    // 自动连接的候选端点：给数组就整表替换（空数组 = 回到内置默认表）。
    // 只接受字符串数组；解析与去重在 AppSettings::normalize 里做。
    if let Some(arr) = patch.get("auto_connect").and_then(|x| x.as_array()) {
        g.auto_connect = arr
            .iter()
            .filter_map(|x| x.as_str().map(str::to_owned))
            .collect();
    }
    // 视频上游 URL（proto/video.md）：局部补丁，trim 由 normalize 做；格式校验在视频管理器连接时做。
    let video_url_patched = patch.get("video_url").and_then(|x| x.as_str()).is_some();
    if let Some(v) = patch.get("video_url").and_then(|x| x.as_str()) {
        g.video_url = v.to_string();
    }
    // 签名字段：补丁里没给的保持原值；key 为空/占位在 parse_signing_patch 里已归为 None。
    if let Some(v) = signing_patch.enabled {
        g.mavlink_signing_enabled = v;
    }
    if let Some(v) = signing_patch.allow_unsigned {
        g.mavlink_signing_allow_unsigned = v;
    }
    if let Some(v) = signing_patch.link_id {
        g.mavlink_signing_link_id = v;
    }
    if signing_patch.clear_key {
        g.mavlink_signing_key.clear();
    }
    if let Some(k) = signing_patch.key {
        g.mavlink_signing_key = k;
    }
    if g.mavlink_signing_enabled && g.mavlink_signing_key.is_empty() {
        // 启用签名必须有密钥：整份设置回滚到补丁前（内存与磁盘都不动）。
        *g = before;
        let err = crate::settings::SettingsError::new(
            "settings.signing_enabled_without_key",
            json!({}),
            "Set a 64-character hexadecimal signing key before enabling MAVLink signing",
        );
        return (axum::http::StatusCode::BAD_REQUEST, err.body().to_string());
    }
    g.normalize();
    let snapshot = g.clone();
    drop(g);
    let signing_changed = snapshot.mavlink_signing_enabled != before.mavlink_signing_enabled
        || snapshot.mavlink_signing_key != before.mavlink_signing_key
        || snapshot.mavlink_signing_link_id != before.mavlink_signing_link_id
        || snapshot.mavlink_signing_allow_unsigned != before.mavlink_signing_allow_unsigned;

    let saved = snapshot.save(&state.settings_path);
    // 通过 POST /settings 改了视频地址：同步通知视频管理器切换（与 /ws 的 video.configure 等效，
    // 但落盘已由上面的 snapshot.save 完成，不重复写）。
    if video_url_patched {
        state.video.apply_settings_url(&snapshot.video_url);
    }
    #[cfg(feature = "domain-ai")]
    if let Some(a) = &state.agent {
        a.policy.set_dangerous_allowed(snapshot.dangerous_allowed());
        a.audit.record_as(
            "web-settings",
            "settings.change",
            // 审计记录也不能带原始密钥：只写 settings.json。
            &crate::settings::redact_signing_patch(&patch),
            &agent::ToolResult {
                text: String::new(),
                is_error: saved.is_err(),
            },
            std::time::Duration::ZERO,
        );
    }
    match saved {
        Ok(()) => {
            // 签名配置在 gcsd::pump 启动会话时读取；若当前是活链路，保存后立即请链路
            // supervisor 用同一端点重开一次（不重启进程），新配置随之生效。
            // 回放/暂停/探测中不主动切换：下一次建链自然读取新设置。
            let mut signing_reconnect = false;
            if signing_changed && state.hub.link_phase() == "connected" {
                let endpoint = state.hub.link_endpoint();
                if !endpoint.is_empty() {
                    match state.hub.switch_link(endpoint) {
                        Ok(()) => signing_reconnect = true,
                        Err(code) => {
                            warn!(
                                code,
                                "Signing settings saved, but requesting a link reconnect failed; they will take effect on the next link setup"
                            );
                        }
                    }
                }
            }
            let can_see_video_credential = state.token.is_none() || agent_auth(&state, &headers);
            let mut body = json!({
                "ok": true,
                "settings": snapshot.redacted(),
                "signing_reconnect": signing_reconnect,
            });
            if !can_see_video_credential && let Some(o) = body["settings"].as_object_mut() {
                o.insert("video_url".into(), json!(""));
                o.insert("video_url_redacted".into(), json!(true));
            }
            (axum::http::StatusCode::OK, body.to_string())
        }
        Err(e) => {
            let mut body = e.body();
            body["ok"] = json!(false);
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                body.to_string(),
            )
        }
    }
}

/// POST /shutdown：请进程自己收尾退出。
///
/// 只接受回环来源 —— 局域网里能关掉地面站等于拒绝服务。
async fn shutdown_handler(
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    axum::extract::State(state): axum::extract::State<AppState>,
) -> (axum::http::StatusCode, &'static str) {
    if !addr.ip().is_loopback() {
        return (axum::http::StatusCode::FORBIDDEN, "only loopback allowed");
    }
    match state.shutdown.as_ref() {
        Some(n) => {
            n.notify_one();
            (axum::http::StatusCode::OK, "shutting down")
        }
        None => (
            axum::http::StatusCode::NOT_IMPLEMENTED,
            "shutdown hook not configured",
        ),
    }
}

/// 每个 HTTP 请求的界面语言：`x-rgcs-locale` 头或 `rgcs.locale` cookie（前端设置）；默认 zh-CN。
/// 在 `i18n::scope` 里跑整条请求（跨 await 有效），handler 内的 `i18n::tr!` 按该语言渲染。
async fn locale_scope(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let from_header = req
        .headers()
        .get("x-rgcs-locale")
        .and_then(|v| v.to_str().ok());
    let from_cookie = req
        .headers()
        .get(axum::http::header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|c| {
            c.split(';').find_map(|kv| {
                let (k, v) = kv.trim().split_once('=')?;
                (k == "rgcs.locale").then_some(v)
            })
        });
    let loc = i18n::Locale::from_tag(from_header.or(from_cookie).unwrap_or(""));
    i18n::scope(loc, next.run(req)).await
}

/// 静态 HTML 入口禁止启发式缓存（D-030/F35）：旧 WebView2 缓存会让升级后仍显示旧前端；
/// 带 hash 的资源不受影响（这里只给 text/html 加 no-cache）。
async fn no_cache_html(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::{HeaderValue, header};
    let mut res = next.run(req).await;
    let is_html = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    if is_html {
        res.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    res
}

pub async fn serve(cfg: ServerConfig, hub: Arc<Hub>) -> Result<(), ServerError> {
    // 先 bind 再初始化：端口被占用时不该先加载 pdef、建录制、起链路任务，
    // 然后才在最后一步失败——那些日志会让用户以为已经启动成功了。
    let listener = tokio::net::TcpListener::bind(cfg.listen)
        .await
        .map_err(|e| {
            tracing::error!(
                addr = %cfg.listen,
                error = %e,
                "Cannot listen on {0}: the port may already be in use. Choose another --listen or stop the process occupying it",
                cfg.listen
            );
            ServerError::Io(e)
        })?;
    serve_on(cfg, hub, listener).await
}

/// 用已经 bind 好的 listener 提供服务（桌面壳/测试可以直接传进来）。
pub async fn serve_on(
    cfg: ServerConfig,
    hub: Arc<Hub>,
    listener: tokio::net::TcpListener,
) -> Result<(), ServerError> {
    hub.spawn_pusher(cfg.push_hz);
    // 日志目录：--log-dir 优先；否则 `<data_dir>/logs`；再否则默认 data/logs（相对 cwd）。
    let log_dir = cfg.log_dir.clone().unwrap_or_else(|| {
        cfg.data_dir
            .as_ref()
            .map(|d| d.join("logs"))
            .unwrap_or_else(|| PathBuf::from("data/logs"))
    });
    #[cfg(feature = "domain-logtools")]
    if log_dir.is_dir() {
        info!(dir = %log_dir.display(), "Log analysis directory");
    } else {
        warn!(dir = %log_dir.display(), "Log analysis directory does not exist; log.list will return empty");
    }
    // 文件管理根目录：日志 / 固件缓存 / 导出文件 / 瓦片缓存（全在 data_dir 下，测试可不传）。
    let files = Arc::new(crate::files_ws::FileStore::new(
        log_dir.clone(),
        cfg.data_dir.as_ref().map(|d| d.join("firmware")),
        cfg.data_dir.as_ref().map(|d| d.join("exports")),
        cfg.tiles
            .as_ref()
            .map(|t| t.root.clone())
            .or_else(|| cfg.data_dir.as_ref().map(|d| d.join("tiles"))),
    ));
    // ---- 瓦片代理 ----
    //
    // 失败不致命：没有瓦片代理时前端会回落到直连上游 URL（能看图，但没有本地缓存）。
    // 一份可选的地图配置不该让地面站起不来。
    let tiles = match cfg.tiles.clone() {
        Some(opts) => match crate::tiles::TileStore::new(opts) {
            Ok((store, rx)) => {
                info!(
                    providers = store.provider_ids().len(),
                    "Tile proxy enabled (/tile/*, disk cache + concurrent downloads)"
                );
                tokio::spawn(crate::tiles::run_prefetcher(store.clone(), rx));
                Some(store)
            }
            Err(e) => {
                warn!(error = %e, "Tile proxy disabled (map connects directly to upstream, no local cache)");
                None
            }
        },
        None => None,
    };

    // RTK 服务总是创建：NTRIP 是纯网络客户端，没有配置也能先起来，
    // 用户填完参数点「连接」就能用。
    let rtk = Some(crate::rtk::RtkService::new(hub.clone()));

    let settings_path = cfg
        .settings_path
        .clone()
        .unwrap_or_else(|| PathBuf::from("data/settings.json"));
    let settings = {
        let st = settings::AppSettings::load(&settings_path);
        // 把自主级别应用到 agent 策略上：设置面板改的就是这个
        #[cfg(feature = "domain-ai")]
        if let Some(a) = &cfg.agent {
            a.policy.set_dangerous_allowed(st.dangerous_allowed());
        }
        Arc::new(std::sync::Mutex::new(st))
    };
    // 视频管理器（proto/video.md）：settings.json 里已有 video_url 时启动即自动连接；
    // 为空则保持 idle、不发起任何网络连接。supervisor 任务只持 Weak，随服务生命周期回收。
    let video =
        crate::video::VideoManager::spawn(hub.clone(), settings.clone(), settings_path.clone());
    // 独立串口 4way 电调会话：线程随进程存活，按需开关本地串口。
    let esc_serial = Arc::new(crate::esc_serial::EscSerialManager::new(hub.clone()));
    // NMEA 0183 UDP 输出：任务随进程存活，但默认 enabled=false / 无目标，绝不主动发包。
    let nmea = Arc::new(std::sync::Mutex::new(crate::nmea::NmeaState::default()));
    crate::nmea::spawn_nmea_task(hub.clone(), nmea.clone());
    // 天线跟踪器指向解算：默认关闭，只有配置跟踪器坐标后才广播 state。
    let tracker = Arc::new(std::sync::Mutex::new(
        crate::tracker::TrackerState::default(),
    ));
    crate::tracker::spawn_tracker_task(hub.clone(), tracker.clone());
    // 原生 USB DFU 任务管理器（proto/firmware.md §8）；不依赖串口，独立于 FirmwareService。
    #[cfg(feature = "domain-firmware")]
    let dfu = firmware::DfuManager::new();
    let state = AppState {
        hub: hub.clone(),
        token: cfg.token.clone(),
        params: cfg.params.clone(),
        #[cfg(feature = "domain-logtools")]
        log: Arc::new(crate::log_ws::LogState::new(log_dir)),
        shutdown: cfg.shutdown.clone(),
        files,
        tiles,
        terrain_cache: cfg
            .data_dir
            .as_deref()
            .unwrap_or_else(|| std::path::Path::new("data"))
            .join("terrain"),
        rtk,
        #[cfg(feature = "domain-firmware")]
        fw: cfg.firmware.clone(),
        #[cfg(feature = "domain-firmware")]
        dfu: dfu.clone(),
        #[cfg(feature = "domain-ai")]
        agent: cfg.agent.clone(),
        settings,
        settings_path,
        video,
        esc_serial,
        nmea: nmea.clone(),
        tracker: tracker.clone(),
    };

    // ---- 日志自动清理（proto/log.md）----
    //
    // 默认 0 = 关闭。开启后：启动时清一次，之后每 24h 检查一次。
    // 删除本身是阻塞 I/O，统一丢 spawn_blocking；清理范围与手动删除共用
    // `log_ws::clean_older_than` 的白名单与路径校验。
    #[cfg(feature = "domain-logtools")]
    let retention = {
        let g = state.settings.lock().unwrap_or_else(|e| e.into_inner());
        g.log_retention_days
    };
    #[cfg(feature = "domain-logtools")]
    if retention > 0 {
        let log = state.log.clone();
        if let Ok(v) =
            i18n::blocking(move || crate::log_ws::clean_older_than(&log, retention, false)).await
        {
            let removed = v["removed"].as_array().map_or(0, Vec::len);
            if removed > 0 {
                info!(days = retention, removed, "Cleaning up old logs at startup");
            }
        }
    }
    #[cfg(feature = "domain-logtools")]
    {
        let log_daily = state.log.clone();
        let settings_daily = state.settings.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(86_400));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // 第一次 tick 是立即触发的；启动时已经清过，跳过它。
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let days = {
                    let g = settings_daily.lock().unwrap_or_else(|e| e.into_inner());
                    g.log_retention_days
                };
                if days == 0 {
                    continue;
                }
                let log = log_daily.clone();
                let _ = i18n::blocking(move || crate::log_ws::clean_older_than(&log, days, false))
                    .await;
            }
        });
    }

    // ---- 固件进度 → WS 控制帧 ----
    //
    // 用 broadcast 而不是让 handler 直接写 hub：一次刷写只应有一条事件流，
    // 而 handler 可能有多个（下载 / 刷写 / 取消），谁都不该拥有它。
    #[cfg(feature = "domain-firmware")]
    if let Some(fw) = &cfg.firmware {
        let hub2 = hub.clone();
        let mut rx = fw.service.subscribe();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => hub2.broadcast_control(
                        json!({"type": "firmware.progress", "data": ev}).to_string(),
                    ),
                    Err(RecvError::Lagged(n)) => {
                        warn!(
                            skipped = n,
                            "Firmware progress event backlog; skipping frames"
                        );
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
        info!("Firmware flashing enabled (/firmware/*)");
    }

    // ---- USB DFU 进度 → WS 控制帧（复用 firmware.progress；execution 与串口共用全局计数器）----
    #[cfg(feature = "domain-firmware")]
    {
        let hub2 = hub.clone();
        let mut rx = dfu.subscribe();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => hub2.broadcast_control(
                        json!({"type": "firmware.progress", "data": ev}).to_string(),
                    ),
                    Err(RecvError::Lagged(n)) => {
                        warn!(skipped = n, "DFU progress event backlog; skipping frames");
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
    }

    // core 下没有可选路由追加，mut 只在启用 domain-* 时才用得上。
    #[allow(unused_mut)]
    let mut app = Router::new()
        .route("/ws", get(ws_handler))
        // ---- 视频数据面（proto/video.md）：独立 WebSocket，二进制 DV 帧 ----
        .route("/video/ws", get(video_ws::handler))
        .route("/healthz", get(|| async { "ok" }))
        .route("/mission/survey", axum::routing::post(mission_cmd::survey))
        // ---- 瓦片代理（proto/tiles.md）----
        .route("/tile/{provider}/{z}/{x}/{y}", get(tiles::tile_handler))
        .route(
            "/tiles/offline/{provider}/{z}/{x}/{y}",
            get(tiles::offline_handler),
        )
        .route(
            "/tiles/prefetch",
            axum::routing::post(tiles::prefetch_handler),
        )
        .route("/tiles/profile", axum::routing::post(terrain::profile))
        .route(
            "/tiles/profile/cached",
            axum::routing::post(terrain::cached_profile),
        )
        .route("/tiles/stats", get(tiles::stats_handler))
        .route("/tiles/clear", axum::routing::post(tiles::clear_handler))
        .route(
            "/tiles/refresh",
            axum::routing::post(tiles::refresh_handler),
        )
        // ---- RTK / NTRIP（proto/rtk.md）----
        .route("/rtk/start", axum::routing::post(rtk::start_handler))
        .route("/rtk/stop", axum::routing::post(rtk::stop_handler))
        .route("/rtk/status", get(rtk::status_handler))
        .route("/rtk/gga", axum::routing::post(rtk::gga_point_handler))
        .route("/shutdown", axum::routing::post(shutdown_handler))
        // ---- 运行期设置 ----
        .route(
            "/settings",
            axum::routing::get(settings_get).post(settings_post),
        )
        // ---- 应用数据文件管理（proto/files.md）：上传 / 下载（列表与删除走 WS）----
        .route(
            "/files/upload",
            axum::routing::post(files_upload_handler).layer(axum::extract::DefaultBodyLimit::max(
                crate::files_ws::MAX_UPLOAD_BYTES,
            )),
        )
        .route("/files/download", get(files_download_handler));

    // ---- 日志导入（proto/log.md §3）· domain-logtools ----
    // 原始字节进日志目录；默认 body 上限是 2 MB，日志动辄几十 MB，必须显式放宽。
    #[cfg(feature = "domain-logtools")]
    {
        app = app.route(
            "/logs/import",
            axum::routing::post(log_import_handler)
                .layer(axum::extract::DefaultBodyLimit::max(512 * 1024 * 1024)),
        );
    }

    // ---- 固件刷写（proto/firmware.md）· domain-firmware ----
    // 全部是**写**操作或读硬件状态，鉴权规则与 /logs/import 一致（回环或 token）。
    #[cfg(feature = "domain-firmware")]
    {
        app = app
            .route("/firmware/status", get(firmware_api::status_handler))
            .route("/firmware/ports", get(firmware_api::ports_handler))
            .route(
                "/firmware/download",
                axum::routing::post(firmware_api::download_handler),
            )
            .route(
                "/firmware/flash",
                axum::routing::post(firmware_api::flash_handler),
            )
            // 只读识别：问 bootloader 板子是谁，不写 flash（Android 刷写通道的自检入口）
            .route(
                "/firmware/identify",
                axum::routing::post(firmware_api::identify_handler),
            )
            .route(
                "/firmware/cancel",
                axum::routing::post(firmware_api::cancel_handler),
            )
            // 本机选的 .apj：浏览器只能给字节，不能给路径（proto/firmware.md §1）
            .route(
                "/firmware/upload",
                axum::routing::post(firmware_api::upload_handler)
                    .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024)),
            )
            .route("/firmware/manifest", get(firmware_api::manifest_handler))
            // PX4 官方版本（GitHub Releases）：与 ArduPilot 的 manifest 同一层，只列版本
            .route("/firmware/px4", get(firmware_api::px4_handler))
            .route(
                "/firmware/manifest/refresh",
                axum::routing::post(firmware_api::manifest_refresh_handler),
            );
        // ---- 原生 USB DFU（proto/firmware.md §8）：列设备 / 开始 / 取消 / 状态 ----
        app = app
            .route(
                "/firmware/dfu/devices",
                get(firmware_api::dfu_devices_handler),
            )
            .route(
                "/firmware/dfu/status",
                get(firmware_api::dfu_status_handler),
            )
            .route(
                "/firmware/dfu/flash",
                axum::routing::post(firmware_api::dfu_flash_handler),
            )
            .route(
                "/firmware/dfu/cancel",
                axum::routing::post(firmware_api::dfu_cancel_handler),
            );
    }

    // ---- MCP + 站内 AI（agent crate）· domain-ai ----
    // /mcp 必须**显式注册**：下面还有 ServeDir 兜底，未注册的 POST 会拿到 index.html。
    #[cfg(feature = "domain-ai")]
    {
        app = app
            .route("/mcp", axum::routing::post(mcp_handler))
            .route("/ai/status", axum::routing::get(ai_status_handler))
            .route("/ai/ask", axum::routing::post(ai_ask_handler));
    }

    let mut app = app.with_state(state);

    if let Some(dir) = &cfg.web_dir {
        if dir.is_dir() {
            info!(dir = %dir.display(), "Serving static frontend");
            let index = dir.join("index.html");
            app = app.fallback_service(ServeDir::new(dir).not_found_service(ServeFile::new(index)));
        } else {
            warn!(dir = %dir.display(), "Frontend directory does not exist; skipping static serving");
        }
    }

    // 响应在线压缩（brotli / gzip，按 Accept-Encoding 协商）：
    // 前端主入口 JS 2.17 MB 裸传在局域网 / iPad 上首屏很慢，压缩后只有 0.5–0.7 MB。
    // DefaultPredicate 已跳过图片、SSE、<32 B 响应与 gRPC；WebSocket 101 无响应体也不会被包装，
    // 所以整棵路由共用一层即可（REST/JSON 小响应顺带受益，各协议行为不变）。
    app = app.layer(CompressionLayer::new());
    // 升级后入口 HTML 必须重新验证，避免 WebView2 继续用旧 index.html（F35）。
    app = app.layer(axum::middleware::from_fn(locale_scope));
    app = app.layer(axum::middleware::from_fn(no_cache_html));

    info!(addr = %cfg.listen, "gcsd HTTP/WS started");
    if cfg.listen.ip().is_loopback() {
        info!(
            "Listening on loopback only: LAN devices cannot connect (to open it, pass --listen 0.0.0.0 and --token)"
        );
    } else {
        if cfg.token.is_none() {
            warn!(
                "Bound to a non-loopback address without a token -- this is an insecure configuration"
            );
        }
        // Windows 上即使服务在监听，外部设备也常被防火墙挡住（实测：三个配置文件全部
        // 启用、默认入站动作是 Block，且没有为本端口建规则）。用户只会看到「iPad 打不开」，
        // 很难想到是防火墙。启动时直接说清楚，省一轮排查。
        #[cfg(windows)]
        info!("If LAN devices cannot connect, check that Windows Firewall allows this port");
        #[cfg(not(windows))]
        info!(
            "If LAN devices cannot connect, check that the firewall/security group allows this port"
        );
    }
    // 必须带 connect_info：POST /shutdown 要靠它判断来源是不是回环。
    // 少了这个，ConnectInfo 提取失败会直接变成 500（实测过）。
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await?;
    Ok(())
}

async fn ws_handler(ws: WebSocketUpgrade, State(st): State<AppState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| client_loop(socket, st))
}

/// `/ws` 连接的薄入口：状态、select 主循环与消息分派实现在 [`ws`] 模块。
async fn client_loop(socket: WebSocket, st: AppState) {
    ws::client_loop(socket, st).await;
}
