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

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::IntoResponse;
use axum::routing::get;
use bytes::Bytes;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tower_http::compression::CompressionLayer;
use tower_http::services::{ServeDir, ServeFile};
use tracing::{debug, info, warn};

use crate::hub::Hub;
pub mod settings;
use crate::params_ws::ParamClientMsg;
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
    #[error("地址解析失败: {0}")]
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
            json!({"ok": false, "error": "只允许本机导入，或带上正确的 token"}).to_string(),
        );
    }
    let name = q.name.unwrap_or_default();
    let log = state.log.clone();
    let out =
        tokio::task::spawn_blocking(move || crate::log_ws::import_file(&log, &name, &body)).await;
    match out {
        Ok(Ok(v)) => (axum::http::StatusCode::OK, v.to_string()),
        Ok(Err((code, msg))) => (
            axum::http::StatusCode::from_u16(code).unwrap_or(axum::http::StatusCode::BAD_REQUEST),
            json!({"ok": false, "error": msg}).to_string(),
        ),
        Err(_) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            json!({"ok": false, "error": "写盘任务异常"}).to_string(),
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
            json!({"ok": false, "error": "只允许本机上传，或带上正确的 token"}).to_string(),
        );
    }
    let root = q.root.unwrap_or_default();
    let name = q.name.unwrap_or_default();
    let files = state.files.clone();
    #[cfg(feature = "domain-logtools")]
    let log_state = state.log.clone();
    let out = tokio::task::spawn_blocking(move || -> Result<Value, (u16, String)> {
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
            json!({"ok": false, "error": "写盘任务异常"}).to_string(),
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
        return Err(bad(403, "只允许本机下载，或带上正确的 token".to_string()));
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
                return Err(bad(
                    400,
                    "QGroundControl/Logs 只允许下载 .ulg / .bin".to_string(),
                ));
            }
            crate::files_ws::resolve_named_in(state.log.qgc_dir(), &base)
                .map_err(|(c, m)| bad(c, m))?
        }
        #[cfg(not(feature = "domain-logtools"))]
        {
            return Err(bad(404, "此发行版未包含日志分析功能".to_string()));
        }
    } else {
        state
            .files
            .resolve_download(&root, &base)
            .map_err(|(c, m)| bad(c, m))?
    };
    let read_path = path.clone();
    let data = tokio::task::spawn_blocking(move || std::fs::read(&read_path))
        .await
        .map_err(|_| bad(500, "读取任务异常".to_string()))?
        .map_err(|e| bad(404, format!("读取失败：{e}")))?;
    let resp = axum::response::Response::builder()
        .header(axum::http::header::CONTENT_TYPE, "application/octet-stream")
        .header(
            axum::http::header::CONTENT_DISPOSITION,
            content_disposition(&base),
        )
        .body(axum::body::Body::from(data))
        .map_err(|e| bad(500, format!("构建响应失败：{e}")))?;
    Ok(resp)
}

/// 当前正在解析的日志文件名（没有打开日志 / 非日志分析档 → None）。
fn open_log_name(st: &AppState) -> Option<String> {
    #[cfg(feature = "domain-logtools")]
    {
        st.log.snapshot().map(|(_, name)| name)
    }
    #[cfg(not(feature = "domain-logtools"))]
    {
        let _ = st;
        None
    }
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
            "MCP 未启用（gcsd 启动时没传 agent 上下文）".into_response(),
        );
    };
    if !agent_auth(&state, &headers) {
        return (
            axum::http::StatusCode::FORBIDDEN,
            "token 不匹配：请在请求头带上 x-gcs-token".into_response(),
        );
    }
    // 设置面板可以整体关掉 MCP（现场不需要外部 agent 时）
    let enabled = state.settings.lock().map(|g| g.mcp_enabled).unwrap_or(true);
    if !enabled {
        return (
            axum::http::StatusCode::NOT_FOUND,
            "MCP 已在设置里关闭".into_response(),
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
    let out = tokio::task::spawn_blocking(move || agent::mcp::handle_line(&ctx, &text)).await;
    match out {
        Ok(Some(line)) => (
            axum::http::StatusCode::OK,
            ([("content-type", "application/json")], line).into_response(),
        ),
        // 通知没有响应体（规范如此）
        Ok(None) => (axum::http::StatusCode::ACCEPTED, "".into_response()),
        Err(_) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "MCP 处理任务异常".into_response(),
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
            json!({"available": false, "error": "agent 未启用"}).to_string(),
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
                "hint": "设置 RGCS_AI_KEY（可选 RGCS_AI_BASE / RGCS_AI_MODEL）后重启"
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
            json!({"error": "agent 未启用"}).to_string(),
        );
    };
    if !agent_auth(&state, &headers) {
        return (
            axum::http::StatusCode::FORBIDDEN,
            json!({"error": "token 不匹配"}).to_string(),
        );
    }
    let v: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                axum::http::StatusCode::BAD_REQUEST,
                json!({"error": format!("body 不是 JSON: {e}")}).to_string(),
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
            json!({"error": "缺少 question"}).to_string(),
        );
    }
    let log = v.get("log").and_then(|x| x.as_str()).map(|s| s.to_string());
    let Some(cfg) = agent::llm::LlmCfg::from_env() else {
        return (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "未配置模型：设置环境变量 RGCS_AI_KEY 后重启"}).to_string(),
        );
    };

    // 模型调用是阻塞的（ureq），必须离开 async worker 线程
    let q = question.to_string();
    let out =
        tokio::task::spawn_blocking(move || agent::llm::ask(&ctx, &cfg, &q, log.as_deref())).await;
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
            json!({"error": "模型调用任务异常"}).to_string(),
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
        return (
            axum::http::StatusCode::FORBIDDEN,
            json!({"error": "token 不匹配"}).to_string(),
        );
    }
    let patch: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                axum::http::StatusCode::BAD_REQUEST,
                json!({"error": format!("body 不是 JSON: {e}")}).to_string(),
            );
        }
    };
    // 日志保留天数：0 = 关闭自动清理（默认），只接受 0..=3650 的整数。
    // 先校验再改任何字段：非法值按上面的 400 `{"error":...}` 约定拒绝，
    // 不能 and_then 静默忽略后照样回 ok；normalize 里的 clamp 仍保留作保险。
    let log_retention_days = match crate::settings::parse_log_retention_patch(&patch) {
        Ok(v) => v,
        Err(e) => {
            return (
                axum::http::StatusCode::BAD_REQUEST,
                json!({"error": e}).to_string(),
            );
        }
    };
    // MAVLink 签名（GAP 5.10）：先严格校验签名字段（非法 key / 越界 link_id / 类型不对），
    // 在改任何字段之前就按既有 400 `{"error":...}` 约定拒绝，不落盘。
    let signing_patch = match crate::settings::parse_signing_patch(&patch) {
        Ok(v) => v,
        Err(e) => {
            return (
                axum::http::StatusCode::BAD_REQUEST,
                json!({"error": e}).to_string(),
            );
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
        return (
            axum::http::StatusCode::BAD_REQUEST,
            json!({"error": "启用 MAVLink 签名前需先设置 64 位十六进制密钥"}).to_string(),
        );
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
                                "签名设置已保存，但请求重连链路失败；将在下一次建链生效"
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
        Err(e) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            json!({"ok": false, "error": e}).to_string(),
        ),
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

pub async fn serve(cfg: ServerConfig, hub: Arc<Hub>) -> Result<(), ServerError> {
    // 先 bind 再初始化：端口被占用时不该先加载 pdef、建录制、起链路任务，
    // 然后才在最后一步失败——那些日志会让用户以为已经启动成功了。
    let listener = tokio::net::TcpListener::bind(cfg.listen)
        .await
        .map_err(|e| {
            tracing::error!(
                addr = %cfg.listen,
                error = %e,
                "无法监听 {0}：端口可能已被占用。换一个 --listen，或先关掉占用它的进程",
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
        info!(dir = %log_dir.display(), "日志分析目录");
    } else {
        warn!(dir = %log_dir.display(), "日志分析目录不存在，log.list 会返回空");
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
                    "瓦片代理已启用（/tile/*，磁盘缓存 + 并发下载）"
                );
                tokio::spawn(crate::tiles::run_prefetcher(store.clone(), rx));
                Some(store)
            }
            Err(e) => {
                warn!(error = %e, "瓦片代理未启用（地图将直连上游，没有本地缓存）");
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
        if let Ok(v) = tokio::task::spawn_blocking(move || {
            crate::log_ws::clean_older_than(&log, retention, false)
        })
        .await
        {
            let removed = v["removed"].as_array().map_or(0, Vec::len);
            if removed > 0 {
                info!(days = retention, removed, "启动时清理旧日志");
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
                let _ = tokio::task::spawn_blocking(move || {
                    crate::log_ws::clean_older_than(&log, days, false)
                })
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
                        warn!(skipped = n, "固件进度事件积压，跳过若干帧");
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
        info!("固件刷写已启用（/firmware/*）");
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
                        warn!(skipped = n, "DFU 进度事件积压，跳过若干帧");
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
            info!(dir = %dir.display(), "提供静态前端");
            let index = dir.join("index.html");
            app = app.fallback_service(ServeDir::new(dir).not_found_service(ServeFile::new(index)));
        } else {
            warn!(dir = %dir.display(), "前端目录不存在，跳过静态服务");
        }
    }

    // 响应在线压缩（brotli / gzip，按 Accept-Encoding 协商）：
    // 前端主入口 JS 2.17 MB 裸传在局域网 / iPad 上首屏很慢，压缩后只有 0.5–0.7 MB。
    // DefaultPredicate 已跳过图片、SSE、<32 B 响应与 gRPC；WebSocket 101 无响应体也不会被包装，
    // 所以整棵路由共用一层即可（REST/JSON 小响应顺带受益，各协议行为不变）。
    app = app.layer(CompressionLayer::new());

    info!(addr = %cfg.listen, "gcsd HTTP/WS 已启动");
    if cfg.listen.ip().is_loopback() {
        info!("仅回环监听：局域网设备无法访问（要开放请显式 --listen 0.0.0.0 并给 --token）");
    } else {
        if cfg.token.is_none() {
            warn!("已绑定非回环地址但没有 token —— 这是不安全配置");
        }
        // Windows 上即使服务在监听，外部设备也常被防火墙挡住（实测：三个配置文件全部
        // 启用、默认入站动作是 Block，且没有为本端口建规则）。用户只会看到「iPad 打不开」，
        // 很难想到是防火墙。启动时直接说清楚，省一轮排查。
        #[cfg(windows)]
        info!("若局域网设备打不开，请检查 Windows 防火墙是否放行了本端口");
        #[cfg(not(windows))]
        info!("若局域网设备打不开，请检查防火墙/安全组是否放行了本端口");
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

async fn client_loop(mut socket: WebSocket, st: AppState) {
    st.hub.clients.fetch_add(1, Ordering::Relaxed);
    let mut frames = st.hub.subscribe_frames();
    let mut control = st.hub.subscribe_control();
    let mut raw_rx = st.hub.subscribe_raw();
    // None = 未订阅原始消息，一个字节都不推
    let mut raw_gate: Option<RawGate> = None;
    let mut authed = st.token.is_none();
    // 只有主动发过 params.list / params.search 的客户端才收 1 Hz 参数进度，
    // 避免给不关心参数的页面平白加压。
    let mut params_subscribed = false;
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // 原生日志分析作业：每连接一个回送通道 + 运行中作业的取消句柄（req_id → flag）。
    // 非 domain-logtools 发行版里通道永远没有生产者（recv 永久 pending），这样 select! 的
    // 分支无需 cfg 属性——tokio::select! 不接受分支级 #[cfg]。
    #[allow(unused_variables)]
    let (analysis_tx, mut analysis_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut analysis_jobs: std::collections::HashMap<String, Arc<std::sync::atomic::AtomicBool>> =
        std::collections::HashMap::new();

    if authed {
        if !send_hello(&mut socket, &st.hub).await {
            st.hub.clients.fetch_sub(1, Ordering::Relaxed);
            return;
        }
    } else {
        let _ = send_text(
            &mut socket,
            &crate::frames::Frame::AuthRequired { proto: 1 }.to_text(),
        )
        .await;
    }

    loop {
        tokio::select! {
            biased;

            // ---- 客户端 → 服务端 ----
            incoming = socket.recv() => {
                match incoming {
                    None => break,
                    Some(Err(e)) => { debug!(error = %e, "ws 接收错误"); break }
                    Some(Ok(Message::Close(_))) => break,
                    Some(Ok(Message::Text(txt))) => {
                        let v: Value = match serde_json::from_str(txt.as_str()) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };

                        // ---- 参数控制帧（proto/params.md，全走 JSON，不进二进制数据面）----
                        if v
                            .get("type")
                            .and_then(|x| x.as_str())
                            .is_some_and(|t| t.starts_with("params."))
                        {
                            // 不在这里静默 continue：未鉴权的情况由下面统一的前置检查
                            // 回 auth_failed（否则前端只看到"发了没反应"）。
                            if !authed {
                                let out = json!({"type":"error","code":"auth_failed",
                                    "message":"需要先发送 auth 帧"});
                                if send_text(&mut socket, &out.to_string()).await.is_err() {
                                    break;
                                }
                                continue;
                            }
                            let Some(handle) = st.params.clone() else {
                                let err = params_ws::error_frame(
                                    "bad_request",
                                    "本进程未启用参数通道（gcsd --no-params）",
                                );
                                if send_text(&mut socket, &err.to_string()).await.is_err() {
                                    break;
                                }
                                continue;
                            };
                            match params_ws::parse_client_msg(&v) {
                                Err(e) => {
                                    let err = params_ws::error_frame("bad_request", e.message());
                                    if send_text(&mut socket, &err.to_string()).await.is_err() {
                                        break;
                                    }
                                }
                                Ok(None) => {
                                    let err = params_ws::error_frame(
                                        "bad_request",
                                        "未知的参数帧，只支持 params.list / params.search / params.set",
                                    );
                                    if send_text(&mut socket, &err.to_string()).await.is_err() {
                                        break;
                                    }
                                }
                                Ok(Some(ParamClientMsg::List)) => {
                                    // 没拉全就顺手触发一次（gcsd 的链路任务消费这个请求位）。
                                    // 已经在拉的时候不重复触发：否则飞控会把列表从头再推一遍，
                                    // 前端进度条会莫名其妙归零。
                                    if handle.requires_all() && !handle.fetching() {
                                        handle.request_all();
                                    }
                                    params_subscribed = true;
                                    if params_ws::stream_list(&mut socket, &handle)
                                        .await
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                                Ok(Some(ParamClientMsg::Search { q, limit })) => {
                                    params_subscribed = true;
                                    if params_ws::stream_search(&mut socket, &handle, &q, limit)
                                        .await
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                                Ok(Some(ParamClientMsg::MetaUpdate { kind })) => {
                                    //
                                    // 软件内更新元数据：下载 + 校验 + 替换。
                                    //
                                    // **放在 spawn_blocking 里**：ureq 是同步的，一次几 MB + 文件 IO
                                    // 会堵住这个连接的读循环（也就堵住这条连接的所有帧）。
                                    //
                                    // 目录取当前元数据文件所在目录——
                                    // 用户用 `--pdef` 指过别处时，新文件也该落在同一处。
                                    let dir = handle
                                        .meta_source()
                                        .path
                                        .rsplit_once(['/', '\\'])
                                        .map(|(d, _)| d.to_string())
                                        .unwrap_or_else(|| "data".to_string());
                                    let dir = if dir.is_empty() { "data".to_string() } else { dir };
                                    let label = kind.label();
                                    info!(which = label, dir = %dir, "params.meta-update 开始下载");
                                    let res = tokio::task::spawn_blocking(move || {
                                        params::meta_update::update(std::path::Path::new(&dir), kind)
                                    })
                                    .await;
                                    let reply = match res {
                                        Ok(Ok(o)) => {
                                            info!(
                                                which = %label,
                                                bytes = o.bytes,
                                                count = o.count,
                                                version = %o.version,
                                                "元数据已更新",
                                            );
                                            json!({
                                                "type": "params.meta-updated",
                                                "ok": true,
                                                "label": o.kind.label(),
                                                "bytes": o.bytes,
                                                "count": o.count,
                                                "version": o.version,
                                                "backup": o.backup.map(|b| b.display().to_string()),
                                                // 元数据在启动时加载一次，换文件要重启才生效
                                                "restart_required": true,
                                            })
                                        }
                                        Ok(Err(e)) => json!({
                                            "type": "params.meta-updated",
                                            "ok": false,
                                            "label": label,
                                            "error": e,
                                        }),
                                        Err(e) => json!({
                                            "type": "params.meta-updated",
                                            "ok": false,
                                            "label": label,
                                            "error": format!("任务失败：{e}"),
                                        }),
                                    };
                                    if send_text(&mut socket, &reply.to_string()).await.is_err() {
                                        break;
                                    }
                                }
                                Ok(Some(ParamClientMsg::Set { name, value })) => {
                                    // 阶段 2：入队（**串行**执行，见 proto/params.md §6）。
                                    // 结果通过 params.ack 广播回来，用 id 对上。
                                    let reply = match st.hub.submit_param_write(name.clone(), value) {
                                        Ok(id) => {
                                            info!(id, name = %name, ?value, "参数请求已入队");
                                            json!({
                                                "type": "params.ack",
                                                "id": id,
                                                "status": crate::param_write::status::QUEUED,
                                                "name": name,
                                                "value": value,
                                            })
                                        }
                                        Err(code) => {
                                            let msg = match code.as_str() {
                                                "busy" => "写入队列已满（参数写入是串行的，请等前一条完成）",
                                                "not_writable" => "当前数据源不支持写入（回放模式）",
                                                _ => "无法写入",
                                            };
                                            params_ws::error_frame(&code, msg)
                                        }
                                    };
                                    if send_text(&mut socket, &reply.to_string()).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            continue;
                        }

                        // 未鉴权的请求一律明确回 auth_failed，而不是静默忽略。
                        // 静默忽略会让前端"发了没反应"，用户分不清是缺 token、版本不匹配、
                        // 还是服务端卡住了 —— 这与前面几处"看起来正常其实没做事"是同一类问题。
                        {
                            let ty = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
                            if !authed && ty != "auth" && ty != "ping" {
                                let out = crate::frames::Frame::Error {
                                    code: "auth_failed",
                                    message: Some(
                                        "需要先发送 auth 帧（{\"type\":\"auth\",\"token\":\"...\"}）"
                                            .to_string(),
                                    ),
                                };
                                if send_text(&mut socket, &out.to_text()).await.is_err() {
                                    break;
                                }
                                continue;
                            }
                        }

                        match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
                            "auth" => {
                                let got = v.get("token").and_then(|x| x.as_str()).unwrap_or("");
                                if st.token.as_deref() == Some(got) {
                                    authed = true;
                                    if !send_hello(&mut socket, &st.hub).await { break }
                                } else {
                                    let _ = send_text(
                                        &mut socket,
                                        &crate::frames::Frame::Error {
                                            code: "auth_failed",
                                            message: Some("token 不正确".to_string()),
                                        }
                                        .to_text(),
                                    )
                                    .await;
                                }
                            }
                            "ping" => {
                                let t = v.get("t").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                let pong = crate::frames::Frame::Pong {
                                    t,
                                    server_t: st.hub.uptime_s(),
                                };
                                if send_text(&mut socket, &pong.to_text()).await.is_err() { break }
                            }
                            "raw.subscribe" => {
                                if !authed { continue }
                                let names: Option<std::collections::HashSet<String>> = v
                                    .get("names")
                                    .and_then(|x| x.as_array())
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(|n| n.as_str().map(str::to_owned))
                                            .collect()
                                    })
                                    .filter(|s: &std::collections::HashSet<String>| !s.is_empty());
                                //
                                // `max_hz: 0` = **不限流**（全量推送，proto/raw.md §2）。
                                //
                                // 原先硬夹在 1..=50，理由是「68 msg/s 全量的 JSON 会把 WS 打满」——
                                // 在浏览器里跑前端的那套假设成立，但这台地面站是本机回环 + 原生客户端，
                                // 全量 68 msg/s 约 40 KB/s，连 1% 的千兆链路都不到。默认全量，
                                // 谁嫌吵谁自己往下调，而不是替用户砍掉数据。
                                //
                                // 上限给 2000 而不是干脆不夹：留一个上界防呆（手误传 999999），
                                // 2000 Hz 已经远高于任何 MAVLink 链路的物理上限。
                                let max_hz = match v.get("max_hz").and_then(|x| x.as_u64()) {
                                    Some(0) => 0,
                                    Some(n) => n.clamp(1, 2000) as u32,
                                    None => 10,
                                };
                                raw_gate = Some(RawGate::new(names, max_hz));
                                let ack = json!({"type":"raw.subscribed","max_hz":max_hz});
                                if send_text(&mut socket, &ack.to_string()).await.is_err() { break }
                            }
                            "raw.unsubscribe" => {
                                raw_gate = None;
                                let ack = json!({"type":"raw.unsubscribed"});
                                if send_text(&mut socket, &ack.to_string()).await.is_err() { break }
                            }
                            // ---- 回放时间轴（proto/replay.md）----
                            "replay.info" => {
                                if !authed { continue }
                                let out = match st.hub.replay() {
                                    Some(ctl) => {
                                        let s = ctl.snapshot().await;
                                        json!({
                                            "type": "replay.info",
                                            "duration_s": s.duration_ns as f64 / 1e9,
                                            "position_s": s.position_ns as f64 / 1e9,
                                            "playing": s.playing,
                                            "rate": s.rate,
                                            "frames": s.frames,
                                        })
                                    }
                                    None => serde_json::to_value(
                                        crate::frames::Frame::Error {
                                            code: "not_replay",
                                            message: Some("当前数据源不是回放".to_string()),
                                        }
                                        .clone(),
                                    )
                                    .expect("帧序列化"),
                                };
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            "replay.play" | "replay.pause" => {
                                if !authed { continue }
                                if let Some(ctl) = st.hub.replay() {
                                    if v.get("type").and_then(|x| x.as_str()) == Some("replay.play") {
                                        ctl.play().await;
                                    } else {
                                        ctl.pause().await;
                                    }
                                    let s = ctl.snapshot().await;
                                    let out = json!({"type":"replay.state","playing":s.playing,
                                                     "position_s": s.position_ns as f64 / 1e9,
                                                     "rate": s.rate});
                                    if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                } else {
                                    let _ = send_text(
                                        &mut socket,
                                        &crate::frames::Frame::Error {
                                            code: "not_replay",
                                            message: None,
                                        }
                                        .to_text(),
                                    )
                                    .await;
                                }
                            }
                            // ---- 运行期切换数据源（连接管理）----
                            // 不重启进程就能从 SITL 换到串口、从串口换到 UDP。
                            // 回放模式不支持，会回 not_switchable。
                            "link.connect" => {
                                let src = v.get("source").and_then(|x| x.as_str()).unwrap_or("").trim();
                                if src.is_empty() {
                                    let e = crate::frames::Frame::LinkError {
                                        code: "bad_request",
                                        message: "source 不能为空，例如 tcp:127.0.0.1:5760 / serial:COM7:57600 / udpin:0.0.0.0:14550".to_string(),
                                    };
                                    if send_text(&mut socket, &e.to_text()).await.is_err() { break }
                                    continue;
                                }
                                // 语法校验交给 gcsd 的链路循环（server 不依赖 transport，避免耦合）。
                                // 非法端点会经 link.error/bad_endpoint 回来，UI 照样能看到原因。
                                match st.hub.switch_link(src.to_string()) {
                                    Ok(()) => {
                                        let out = crate::frames::Frame::LinkSwitching {
                                            endpoint: src.to_string(),
                                        };
                                        st.hub.broadcast_control(out.to_text());
                                    }
                                    Err(code) => {
                                        let msg = match code {
                                            "busy" => "上一次切换还没处理完",
                                            _ => "当前数据源不支持切换（回放模式）",
                                        };
                                        let out = crate::frames::Frame::LinkError {
                                            code,
                                            message: msg.to_string(),
                                        };
                                        if send_text(&mut socket, &out.to_text()).await.is_err() { break }
                                    }
                                }
                            }
                            // ---- 主动断开（不等自动重连）----
                            "link.disconnect" => {
                                match st.hub.disconnect_link() {
                                    Ok(()) => {
                                        let out = crate::frames::Frame::LinkDisconnected;
                                        st.hub.broadcast_control(out.to_text());
                                    }
                                    Err(code) => {
                                        let msg = match code {
                                            "busy" => "上一次链路操作还没处理完",
                                            _ => "当前数据源不支持断开（回放模式）",
                                        };
                                        let out = crate::frames::Frame::LinkError {
                                            code,
                                            message: msg.to_string(),
                                        };
                                        if send_text(&mut socket, &out.to_text()).await.is_err() { break }
                                    }
                                }
                            }
                            // ---- 链路状态查询（页面刚打开时问一次）----
                            "link.status" => {
                                let out = st.hub.link_status_json();
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // ---- MAVLink 签名状态查询（proto/signing.md）----
                            // 只回给请求者：当前链路的签名开关、计数与状态摘要（不含密钥）。
                            // 前端在收到 hello 后主动要一次；计数变化时后端也会广播。
                            "signing.get" => {
                                let out = st.hub.signing_status_json();
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // ---- MAVLink v2 离线帧验签（前端签名页的验证器）----
                            // 纯计算：用请求里给的密钥重算 SHA-256/48 并比对帧尾签名。
                            // 密钥只用于本次计算，不回显、不落盘、不写日志；错误帧也只描述原因。
                            "signing.verify" => {
                                if !authed { continue }
                                let req_id = v.get("req_id").cloned();
                                let frame_hex = v.get("frame_hex").and_then(|x| x.as_str());
                                let key_hex = v.get("key_hex").and_then(|x| x.as_str());
                                let out = match (frame_hex, key_hex) {
                                    (Some(frame), Some(key)) => {
                                        match mav_core::signing::verify_v2_frame_hex(frame, key) {
                                            Ok(r) => {
                                                let hex6 = |b: &[u8; 6]| -> String {
                                                    b.iter().map(|x| format!("{x:02x}")).collect()
                                                };
                                                mission_with_req_id(json!({
                                                    "type": "signing.verify.result",
                                                    "signed": r.signed,
                                                    "valid": r.valid,
                                                    "sysid": r.sysid,
                                                    "compid": r.compid,
                                                    "msgid": r.msgid,
                                                    "sequence": r.sequence,
                                                    "payload_len": r.payload_len,
                                                    "incompat_flags": r.incompat_flags,
                                                    "compat_flags": r.compat_flags,
                                                    "link_id": r.link_id,
                                                    "timestamp": r.timestamp,
                                                    "signature": hex6(&r.signature),
                                                    "computed_signature": hex6(&r.computed_signature),
                                                }), &req_id)
                                            }
                                            Err(e) => mission_with_req_id(json!({
                                                "type": "signing.error",
                                                "code": "bad_request",
                                                "message": e,
                                            }), &req_id),
                                        }
                                    }
                                    (None, _) => mission_with_req_id(json!({
                                        "type": "signing.error",
                                        "code": "bad_request",
                                        "message": "缺 frame_hex（MAVLink v2 原始帧十六进制）",
                                    }), &req_id),
                                    (_, None) => mission_with_req_id(json!({
                                        "type": "signing.error",
                                        "code": "bad_request",
                                        "message": "缺 key_hex（64 位十六进制签名密钥）",
                                    }), &req_id),
                                };
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // ---- GNSS 完整性快照查询（GAP 5.9，proto/gnss.md）----
                            // 只回给请求者：最新 gnss.integrity（附 age_ms）或 available:false。
                            // 前端在收到 hello 后主动要一次；收到 GNSS_INTEGRITY 时后端也会广播。
                            "gnss.get" => {
                                if !authed { continue }
                                let out = st.hub.gnss_integrity_json();
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // ---- 扫 BLE 设备（蓝牙面板用）----
                            // 扫描要 3 秒，**必须 spawn**：在 select 循环里 await 会把
                            // 这个连接的所有控制帧（含别的标签页的）堵死 3 秒。
                            "bt.scan" => {
                                let hub = st.hub.clone();
                                tokio::spawn(async move {
                                    let secs = v
                                        .get("secs")
                                        .and_then(|x| x.as_f64())
                                        .unwrap_or(3.0) as f32;
                                    let out = match transport::ble::scan(secs).await {
                                        Ok(list) => json!({
                                            "type": "bt.devices",
                                            "devices": list.iter().map(|d| json!({
                                                "name": d.name, "addr": d.addr, "rssi": d.rssi
                                            })).collect::<Vec<_>>(),
                                        }),
                                        Err(e) => json!({"type":"bt.error","code":"ble",
                                            "message": e.to_string()}),
                                    };
                                    hub.broadcast_control(out.to_string());
                                });
                            }
                            "replay.seek" => {
                                if !authed { continue }
                                if let Some(ctl) = st.hub.replay() {
                                    let t = v.get("t").and_then(|x| x.as_f64()).unwrap_or(0.0).max(0.0);
                                    ctl.seek((t * 1e9) as u64).await;
                                    let out = json!({"type":"replay.state","playing":ctl.is_playing().await,
                                                     "position_s": ctl.position().await as f64 / 1e9,
                                                     "rate": ctl.snapshot().await.rate});
                                    if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                }
                            }
                            "replay.rate" => {
                                if !authed { continue }
                                if let Some(ctl) = st.hub.replay() {
                                    let r = v.get("rate").and_then(|x| x.as_f64()).unwrap_or(1.0) as f32;
                                    let applied = ctl.set_rate(r).await;
                                    let out = json!({"type":"replay.state","playing":ctl.is_playing().await,
                                                     "position_s": ctl.position().await as f64 / 1e9,
                                                     "rate": applied});
                                    if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                }
                            }
                            // ---- 手动控制（虚拟摇杆）----
                            // **高频、无回执**：不排队、不回 ack。前端 20 Hz 发，
                            // 丢一帧无所谓（50 ms 后下一帧就来）。
                            "manual.control" => {
                                if !authed { continue }
                                // 安全：只在已解锁时接受手动输入。
                                // 未解锁时满舵输入会让飞控在解锁瞬间直接翻——
                                // 这不是"用户自己负责"的事，是地面站该拦的。
                                if !st.hub.is_armed().await {
                                    let out = json!({"type":"manual.error","code":"not_armed",
                                        "message":"未解锁，手动控制已忽略"});
                                    if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                    continue;
                                }
                                match crate::manual_cmd::validate(&v) {
                                    Ok(input) => {
                                        if let Err(code) = st.hub.submit_manual(input) {
                                            let out = json!({"type":"manual.error","code":code,
                                                "message":"当前数据源不支持手动控制"});
                                            if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                        }
                                    }
                                    Err(e) => {
                                        let out = json!({"type":"manual.error","code":"forbidden","message":e});
                                        if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                    }
                                }
                            }
                            // ---- 执行器测试（MAV_CMD_ACTUATOR_TEST 310）----
                            // **高频、无回执**：滑块按住时前端 10 Hz 重发，和 manual.control 同理。
                            // 不走 command 队列，理由见 crate::actuator_cmd 的头注释。
                            "actuator.test" => {
                                if !authed { continue }
                                match crate::actuator_cmd::parse(&v) {
                                    Ok(test) => {
                                        if let Err(code) = st.hub.submit_actuator(test) {
                                            let out = json!({"type":"actuator.error","code":code,
                                                "message":"当前数据源不支持执行器测试"});
                                            if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                        }
                                    }
                                    Err(e) => {
                                        let out = json!({"type":"actuator.error","code":"forbidden","message":e});
                                        if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                    }
                                }
                            }
                            // ---- GUIDED 位置目标（"点击飞到此处"）----
                            // 单帧请求，不是高频流：用户点一次发一次。
                            //
                            // **必须先确认处在 GUIDED**：非 GUIDED 下飞控会静默忽略
                            // SET_POSITION_TARGET_GLOBAL_INT，用户看到的就是"点了没反应"。
                            // 返回错误码而不是静默丢弃，前端才能提示"请先切到 GUIDED"。
                            "guided.goto" => {
                                if !authed { continue }
                                let reply = match st.hub.custom_mode().await {
                                    None => json!({"type":"guided.error","code":"no_telemetry",
                                        "message":"还没收到飞控心跳，无法确认飞行模式"}),
                                    Some(m) if !crate::guided_cmd::is_guided(m) => {
                                        // vehicle_info 是同步的、返回 Arc<Value>；
                                        // 没收到 AUTOPILOT_VERSION 时按 ArduPilot 措辞（多数用户）
                                        let ap = st.hub.vehicle_info()
                                            .and_then(|v| {
                                                v.get("autopilot")
                                                    .and_then(|x| x.as_u64())
                                                    .map(|x| x as u8)
                                            })
                                            .unwrap_or(3);
                                        json!({"type":"guided.error","code":"not_guided",
                                            "message":format!(
                                                "{}（当前 custom_mode={m:.0}）",
                                                crate::guided_cmd::guided_mode_hint(ap))})
                                    }
                                    Some(_) => match crate::guided_cmd::validate(&v) {
                                        Err(e) => json!({"type":"guided.error","code":"bad_request",
                                            "message":e}),
                                        Ok(target) => match st.hub.submit_guided(target) {
                                            Ok(()) => json!({
                                                "type": "guided.ack",
                                                "lat": target.lat_deg,
                                                "lon": target.lon_deg,
                                                "alt": target.alt_m,
                                            }),
                                            Err(code) => {
                                                let msg = match code.as_str() {
                                                    "busy" => "上一个目标还排在队列里（位置目标是 1 Hz 重发的，请等一拍）",
                                                    "not_supported" => "当前数据源不支持控制动作（回放模式）",
                                                    _ => "无法发送位置目标",
                                                };
                                                json!({"type":"guided.error","code":code,"message":msg})
                                            }
                                        },
                                    },
                                };
                                if send_text(&mut socket, &reply.to_string()).await.is_err() { break }
                            }
                            // ---- 通用命令（阶段 3，proto/command.md）----
                            "command.send" => {
                                if !authed { continue }
                                let reply = match crate::command_cmd::parse(&v) {
                                    // DShot 电调配置（蜂鸣/旋向/3D）只能在未解锁时做：解锁中发出去
                                    // 轻则无效，重则改变解锁电调状态；在服务端直接挡下。
                                    Ok((311, _)) if st.hub.is_armed().await => {
                                        json!({"type":"command.error","code":"armed","message":"已解锁：DShot 电调配置命令只能在未解锁状态发送"})
                                    }
                                    Ok((command, params)) => match st.hub.submit_command(command, params) {
                                        Ok(id) => json!({"type":"command.queued","id":id,"command":command}),
                                        Err(code) => {
                                            let msg = match code.as_str() {
                                                "busy" => "上一条命令还没回执",
                                                "not_supported" => "当前数据源不支持控制动作（回放模式）",
                                                _ => "无法执行",
                                            };
                                            json!({"type":"command.error","code":code,"message":msg})
                                        }
                                    },
                                    Err(e) => json!({"type":"command.error","code":"forbidden","message":e}),
                                };
                                if send_text(&mut socket, &reply.to_string()).await.is_err() { break }
                            }
                            // ---- OSD 屏幕（osd.*：离线校验/元数据 + 经 gcsd 链路的槽位读写）----
                            // 在线结果由 gcsd 链路任务广播（osd.progress / osd.read.result /
                            // osd.write.result / osd.error）；这里只做入队与离线命令应答。
                            // 写入必须带 confirm:true，由 osd::ws_dispatch 拒绝无确认请求。
                            "osd.get" | "osd.set" | "osd.meta" | "osd.read" | "osd.write" => {
                                if !authed { continue }
                                let reply = crate::osd::ws_dispatch(&v, &st.hub);
                                if send_text(&mut socket, &reply).await.is_err() { break }
                            }
                            // ---- 枚举本机串口（数据源表单用）----
                            // 无副作用、无阻塞（available_ports 是本机调用，微秒级），
                            // 但**不要求 authed**：它只暴露端口名，不含任何飞控数据。
                            "serial.list" => {
                                // kind 让界面能把「蓝牙 SPP 口」单独分一组：
                                // 现场最常卡住的地方就是用户找不到那个配对后冒出来的 COM 口。
                                let ports: Vec<serde_json::Value> =
                                    transport::list_serial_ports()
                                        .into_iter()
                                        .map(|p| {
                                            json!({"name": p.name, "desc": p.desc, "kind": p.kind})
                                        })
                                        .collect();
                                let out = json!({"type":"serial.ports","ports":ports});
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // ---- 日志文件重命名（proto/log.md）：仅本机日志目录；正在解析的不可改 ----
                            "log.rename" => {
                                if !authed { continue }
                                let from = v.get("from").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let to = v.get("to").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let store = st.files.clone();
                                let open = open_log_name(&st);
                                let res = tokio::task::spawn_blocking(move || {
                                    store.rename(crate::files_ws::ROOT_LOGS, &from, &to, open.as_deref())
                                })
                                .await;
                                let out = match res {
                                    Ok(Ok(v)) => json!({"type":"log.renamed","from": v["from"], "to": v["to"]}),
                                    Ok(Err((c, m))) => {
                                        let code = match c { 404 => "not_found", 409 => "conflict", _ => "bad_request" };
                                        json!({"type":"log.error","code": code, "message": m})
                                    }
                                    Err(_) => json!({"type":"log.error","code":"internal","message":"重命名任务异常"}),
                                };
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // ---- 应用数据文件管理（proto/files.md，全部走白名单根目录 + 阻塞线程）----
                            "files.list" => {
                                if !authed { continue }
                                let store = st.files.clone();
                                let open = open_log_name(&st);
                                let out = tokio::task::spawn_blocking(move || store.list(open.as_deref()))
                                    .await
                                    .unwrap_or_else(|_| json!({"type":"files.error","code":"internal","message":"文件列表任务异常"}));
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            "files.delete" => {
                                if !authed { continue }
                                let root = v.get("root").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let names: Vec<String> = v
                                    .get("names")
                                    .and_then(|x| x.as_array())
                                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
                                    .unwrap_or_default();
                                let store = st.files.clone();
                                let open = open_log_name(&st);
                                let out = tokio::task::spawn_blocking(move || store.delete(&root, &names, open.as_deref()))
                                    .await
                                    .unwrap_or_else(|_| json!({"type":"files.error","code":"internal","message":"删除任务异常"}));
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            "files.clean" => {
                                if !authed { continue }
                                let root = v.get("root").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let days = v.get("days").and_then(|x| x.as_u64()).unwrap_or(0).min(3650) as u32;
                                let store = st.files.clone();
                                let open = open_log_name(&st);
                                let res = tokio::task::spawn_blocking(move || store.clean(&root, days, open.as_deref())).await;
                                let out = match res {
                                    Ok(Ok(f)) => f,
                                    Ok(Err((_, m))) => json!({"type":"files.error","code":"bad_request","message": m}),
                                    Err(_) => json!({"type":"files.error","code":"internal","message":"清理任务异常"}),
                                };
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            "files.rename" => {
                                if !authed { continue }
                                let root = v.get("root").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let from = v.get("from").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let to = v.get("to").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let store = st.files.clone();
                                let open = open_log_name(&st);
                                let res = tokio::task::spawn_blocking(move || store.rename(&root, &from, &to, open.as_deref())).await;
                                let out = match res {
                                    Ok(Ok(f)) => f,
                                    Ok(Err((c, m))) => {
                                        let code = match c { 404 => "not_found", 409 => "conflict", _ => "bad_request" };
                                        json!({"type":"files.error","code": code, "message": m})
                                    }
                                    Err(_) => json!({"type":"files.error","code":"internal","message":"重命名任务异常"}),
                                };
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // ---- 日志分析（阶段 4，proto/log.md）----
                            // 关闭 domain-logtools 时没有 logparse/log_ws：明确回 not_supported，
                            // 而不是静默丢帧让前端一直等。机载日志下载（log.remote.*）不受影响。
                            #[cfg(not(feature = "domain-logtools"))]
                            "log.list" | "log.delete" | "log.clean" | "log.open" | "log.series" | "log.measure"
                            | "log.track" | "log.params" | "log.close" | "log.analysis"
                            | "log.analyze" | "log.analyze.cancel" | "log.qgc.list"
                            | "log.qgc.open" => {
                                if !authed { continue }
                                let out = json!({
                                    "type": "log.error",
                                    "code": "not_supported",
                                    "message": "此发行版未包含日志分析功能（domain-logtools）",
                                });
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            #[cfg(feature = "domain-logtools")]
                            "log.list" => {
                                if !authed { continue }
                                let out = crate::log_ws::list_files(&st.log);
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // 删除日志文件。**这是唯一会真的删用户文件的帧**，
                            // 所以参数校验与扩展名白名单都在 log_ws 里写死：
                            // 默认删 app 日志目录（log_ws::delete_files，白名单 .bin/.ulg/.tlog/.mcap，
                            // 响应形状不变）；可选 "source":"qgc" 删 QGroundControl/Logs 里显式选中的
                            // .ulg/.bin 原文件（log_ws::delete_qgc_files，响应带 source:"qgc"）。
                            // 两种都不允许删当前打开的日志；删除本身是 i/o，放阻塞线程。
                            #[cfg(feature = "domain-logtools")]
                            "log.delete" => {
                                if !authed { continue }
                                let names: Vec<String> = v
                                    .get("names")
                                    .and_then(|x| x.as_array())
                                    .map(|a| {
                                        a.iter()
                                            .filter_map(|x| x.as_str().map(str::to_owned))
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                let source = v
                                    .get("source")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                let log = st.log.clone();
                                let out = tokio::task::spawn_blocking(move || {
                                    if source == "qgc" {
                                        crate::log_ws::delete_qgc_files(&log, &names)
                                    } else {
                                        crate::log_ws::delete_files(&log, &names)
                                    }
                                })
                                .await
                                .unwrap_or_else(|_| {
                                    serde_json::json!({"type":"log.error","code":"internal",
                                        "message":"删除任务失败"})
                                });
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // 按保留天数清理旧日志。`dry_run` 只列候选，让前端先确认。
                            #[cfg(feature = "domain-logtools")]
                            "log.clean" => {
                                if !authed { continue }
                                let days = v
                                    .get("days")
                                    .and_then(|x| x.as_u64())
                                    .map_or(0, |x| u32::try_from(x).unwrap_or(u32::MAX));
                                let dry_run = v
                                    .get("dry_run")
                                    .and_then(|x| x.as_bool())
                                    .unwrap_or(false);
                                let log = st.log.clone();
                                let out = tokio::task::spawn_blocking(move || {
                                    crate::log_ws::clean_older_than(&log, days, dry_run)
                                })
                                .await
                                .unwrap_or_else(|_| {
                                    json!({"type":"log.error","code":"internal",
                                        "message":"清理任务失败"})
                                });
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            #[cfg(feature = "domain-logtools")]
                            "log.open" => {
                                if !authed { continue }
                                let path = v.get("path").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let log = st.log.clone();
                                // 解析放阻塞线程：4MB/40ms 放在 async 任务里会卡住整个 WS
                                let out = match tokio::task::spawn_blocking(move || {
                                    crate::log_ws::open(&log, &path)
                                }).await {
                                    Ok(v) => v,
                                    Err(_) => json!({"type":"log.error","code":"busy","message":"解析线程异常"}),
                                };
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // ---- QGC Logs 只读接入（不复制/不移动/不删除原文件）----
                            // 目录由服务端自动识别（RGCS_QGC_LOG_DIR 优先，否则用户 Documents 下），
                            // 客户端只传列表里的纯文件名；列目录与解析都走 spawn_blocking。
                            #[cfg(feature = "domain-logtools")]
                            "log.qgc.list" => {
                                if !authed { continue }
                                let log = st.log.clone();
                                let out = match tokio::task::spawn_blocking(move || {
                                    crate::log_ws::list_qgc(&log)
                                }).await {
                                    Ok(v) => v,
                                    Err(_) => json!({"type":"log.error","code":"busy",
                                        "message":"读取 QGC 日志目录失败"}),
                                };
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            #[cfg(feature = "domain-logtools")]
                            "log.qgc.open" => {
                                if !authed { continue }
                                // 非字符串/缺字段按空名处理：open_qgc 回 bad_request，不 panic。
                                let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let log = st.log.clone();
                                // 解析放阻塞线程：和 log.open 一样，别卡住遥测推送。
                                let out = match tokio::task::spawn_blocking(move || {
                                    crate::log_ws::open_qgc(&log, &name)
                                }).await {
                                    Ok(v) => v,
                                    Err(_) => json!({"type":"log.error","code":"busy","message":"解析线程异常"}),
                                };
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            #[cfg(feature = "domain-logtools")]
                            "log.measure" => {
                                if !authed { continue }
                                let log = st.log.clone();
                                let id = v["req_id"].as_u64();
                                let out = tokio::task::spawn_blocking(move || crate::log_ws::measure(&log, &v))
                                    .await.unwrap_or_else(|_| json!({"type":"log.measure.data","req_id":id,"rows":[],"error":"统计线程异常"}));
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            #[cfg(feature = "domain-logtools")]
                            "log.series" => {
                                if !authed { continue }
                                let msg = v.get("msg").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let fields: Vec<String> = v.get("fields").and_then(|x| x.as_array())
                                    .map(|a| a.iter().filter_map(|f| f.as_str().map(str::to_owned)).collect())
                                    .unwrap_or_default();
                                let max_points = v.get("max_points").and_then(|x| x.as_u64()).unwrap_or(2000) as usize;
                                // 视口窗口（可选）：给了就只返回这一段，窗口内点数
                                // 不超过预算时原样返回 —— 放大后看到的是真实采样
                                let t0 = v.get("t0").and_then(|x| x.as_u64());
                                let t1 = v.get("t1").and_then(|x| x.as_u64());
                                let window = match (t0, t1) {
                                    (Some(a), Some(b)) if b > a => Some((a, b)),
                                    _ => None,
                                };
                                let log = st.log.clone();
                                let out = match tokio::task::spawn_blocking(move || {
                                    crate::log_ws::series_window(&log, &msg, &fields, max_points, window)
                                }).await {
                                    Ok(v) => v,
                                    Err(_) => json!({"type":"log.error","code":"busy","message":"解析线程异常"}),
                                };
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // 日志航迹（给地图用）：抽稀后的 [{lat,lon,alt,t}]
                            #[cfg(feature = "domain-logtools")]
                            "log.track" => {
                                if !authed { continue }
                                let max_points = v.get("max_points").and_then(|x| x.as_u64()).unwrap_or(2000) as usize;
                                // 可选时间窗口：日志框选后地图只显示那一段（时间联动）
                                let t0 = v.get("t0").and_then(|x| x.as_u64());
                                let t1 = v.get("t1").and_then(|x| x.as_u64());
                                let window = match (t0, t1) {
                                    (Some(a), Some(b)) if b > a => Some((a, b)),
                                    _ => None,
                                };
                                let log = st.log.clone();
                                let out = match tokio::task::spawn_blocking(move || {
                                    crate::log_ws::track(&log, max_points, window)
                                }).await {
                                    Ok(v) => v,
                                    Err(_) => json!({"type":"log.error","code":"busy","message":"解析线程异常"}),
                                };
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // 日志参数变化历史（Log Viewer 的「参数」页签）
                            #[cfg(feature = "domain-logtools")]
                            "log.params" => {
                                if !authed { continue }
                                let log = st.log.clone();
                                let out = match tokio::task::spawn_blocking(move || {
                                    crate::log_ws::params(&log)
                                }).await {
                                    Ok(v) => v,
                                    Err(_) => json!({"type":"log.error","code":"busy","message":"解析线程异常"}),
                                };
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            #[cfg(feature = "domain-logtools")]
                            "log.close" => {
                                if !authed { continue }
                                let out = crate::log_ws::close(&st.log);
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // 飞行概要（proto/log.md §2 log.analysis.data）。
                            // 要遍历几万条记录，放阻塞线程；事件最多 1000 条，帧不大。
                            #[cfg(feature = "domain-logtools")]
                            "log.analysis" => {
                                if !authed { continue }
                                let log = st.log.clone();
                                let out = match tokio::task::spawn_blocking(move || {
                                    crate::log_ws::analysis(&log)
                                }).await {
                                    Ok(Ok(frame)) => frame.to_text(),
                                    Ok(Err(v)) => v.to_string(),
                                    Err(_) => json!({"type":"log.error","code":"busy",
                                        "message":"解析线程异常"}).to_string(),
                                };
                                if send_text(&mut socket, &out).await.is_err() { break }
                            }
                            // ---- 原生日志分析作业（proto/analysis.md）----
                            // 计算在 spawn_blocking 里跑；进度/结果经每连接 mpsc 通道回到 select 的
                            // analysis_rx 分支再发送，所以长分析不会堵住该连接的接收循环。
                            #[cfg(feature = "domain-logtools")]
                            "log.analyze" => {
                                if !authed { continue }
                                let tool = v.get("tool").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let Some(req_id) = crate::log_analysis::normalize_req_id(&v) else {
                                    let out = crate::log_analysis::error_frame(
                                        "", &tool, "bad_params", "缺少 req_id（非空字符串或数字）",
                                    );
                                    if send_text(&mut socket, &out).await.is_err() { break }
                                    continue;
                                };
                                let params = v.get("params").cloned().unwrap_or_else(|| json!({}));
                                // 取当前日志快照后立刻释放日志锁：分析期间用户可切/关日志而不串数据。
                                let snapshot = st.log.snapshot();
                                let (log, log_name) = match snapshot {
                                    Some((l, n)) => (Some(l), Some(n)),
                                    None => (None, None),
                                };
                                let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
                                analysis_jobs.insert(req_id.clone(), cancel.clone());
                                // log_finder 扫描日志目录；目录来自 LogState（启动参数/默认 data/logs），不接受客户端路径。
                                let log_dir = st.log.dir().to_path_buf();
                                let tx = analysis_tx.clone();
                                let req_for_job = req_id.clone();
                                let tool_for_job = tool.clone();
                                let req_for_msg = req_id.clone();
                                let tool_for_msg = tool.clone();
                                tokio::spawn(async move {
                                    let tx_for_job = tx.clone();
                                    let out = tokio::task::spawn_blocking(move || {
                                        crate::log_analysis::execute(
                                            &req_for_job, &tool_for_job, &params, log, log_name.as_deref(),
                                            Some(log_dir.as_path()), &cancel, &tx_for_job,
                                        )
                                    })
                                    .await;
                                    let line = match out {
                                        Ok(line) => line,
                                        Err(_) => crate::log_analysis::error_frame(
                                            &req_for_msg, &tool_for_msg, "internal", "分析线程异常",
                                        ),
                                    };
                                    let _ = tx.send(line);
                                });
                            }
                            #[cfg(feature = "domain-logtools")]
                            "log.analyze.cancel" => {
                                if !authed { continue }
                                if let Some(req_id) = crate::log_analysis::normalize_req_id(&v)
                                    && let Some(flag) = analysis_jobs.get(&req_id)
                                {
                                    flag.store(true, std::sync::atomic::Ordering::Relaxed);
                                }
                            }
                            // ---- 机载日志下载（LOG_REQUEST_* 那条协议）----
                            //
                            // 命令要交给**持有链路会话的一端**（gcsd 的链路任务）：
                            // target_system 与 MAVLink 版本只有它知道。
                            "log.remote.list" | "log.remote.download" | "log.remote.cancel"
                            | "log.remote.erase" => {
                                if !authed { continue }
                                let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
                                let cmd = match kind {
                                    "log.remote.list" => crate::log_remote::LogRemoteCmd::List,
                                    "log.remote.cancel" => crate::log_remote::LogRemoteCmd::Cancel,
                                    k => {
                                        let id = v.get("id").and_then(|x| x.as_u64()).unwrap_or(u64::MAX);
                                        if id > u64::from(u16::MAX) {
                                            let out = json!({"type":"log.error","code":"not_found",
                                                "message":"日志编号不合法"});
                                            if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                            continue;
                                        }
                                        if k == "log.remote.erase" {
                                            crate::log_remote::LogRemoteCmd::Erase { id: id as u16 }
                                        } else {
                                            crate::log_remote::LogRemoteCmd::Download { id: id as u16 }
                                        }
                                    }
                                };
                                if let Err(code) = st.hub.submit_log_remote(cmd) {
                                    let message = match code {
                                        "busy" => "上一个日志请求还没处理完",
                                        _ => "当前数据源不是活链路（回放模式），下载不了机载日志",
                                    };
                                    let out = json!({"type":"log.error","code":code,"message":message});
                                    if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                }
                            }
                            // ---- 任务统计 / 变换（纯计算，不碰飞控链路）----
                            //
                            // 与 log.analysis 同型：前端把 items 发过来，这里调 mission crate 的
                            // 纯函数算完，把结果作为**定向答复帧**发回这一个客户端（不广播——
                            // 别的客户端正在编辑自己的草稿，收到别人的变换结果会串台）。
                            "mission.stats" => {
                                if !authed { continue }
                                let req_id = v.get("req_id").cloned();
                                let v = v.clone();
                                // 解析 + CPU 计算整体在阻塞线程里完成，闭包只捕获 owned 数据（含 req_id）。
                                let out = run_mission_compute(req_id, move || -> Value {
                                    let items = match crate::mission_cmd::parse_items_field(&v) {
                                        Ok(x) => x,
                                        Err(e) => return json!({"type":"mission.error","code":"bad_request","message":e}),
                                    };
                                    let home = mission_home(&v);
                                    let st = mission::stats::mission_stats(&items, home, crate::mission_cmd::stats_input(&v));
                                    json!({
                                        "type":"mission.stats.result",
                                        "waypoints": st.waypoints,
                                        "distance_m": st.distance_m,
                                        "max_home_m": st.max_home_m,
                                        "climb_m": st.climb_m,
                                        "descend_m": st.descend_m,
                                        "time_s": st.time_s,
                                        "energy_mah": st.energy_mah,
                                        "batteries": st.batteries,
                                        "note": st.note,
                                    })
                                }).await;
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            "mission.transform" => {
                                if !authed { continue }
                                let req_id = v.get("req_id").cloned();
                                let v = v.clone();
                                let out = run_mission_compute(req_id, move || -> Value {
                                    let items = match crate::mission_cmd::parse_items_field(&v) {
                                        Ok(x) => x,
                                        Err(e) => return json!({"type":"mission.error","code":"bad_request","message":e}),
                                    };
                                    let (op, center) = match crate::mission_cmd::parse_transform(&v) {
                                        Ok(x) => x,
                                        Err(e) => return json!({"type":"mission.error","code":"bad_request","message":e}),
                                    };
                                    let home = mission_home(&v);
                                    // transform 返回 Result：越界等业务错误回 bad_request（req_id 由外层统一回显）。
                                    match mission::stats::transform(&items, op, center, home) {
                                        Ok(items) => json!({"type":"mission.transform.result","items": crate::mission_cmd::items_json(&items)}),
                                        Err(e) => json!({"type":"mission.error","code":"bad_request","message":e}),
                                    }
                                }).await;
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // ---- 地形跟随重算（GAP 3.4）：按剖面高程抬高航点，纯计算 ----
                            //
                            // 前端把地形剖面看到的 samples/ground 原样回传，这里只做高度换算，
                            // 不重查地形：保证「看到的剖面」与「重算用的高程」是同一份数据。
                            "mission.follow_terrain" => {
                                if !authed { continue }
                                let req_id = v.get("req_id").cloned();
                                let v = v.clone();
                                let out = run_mission_compute(req_id, move || -> Value {
                                    let items = match crate::mission_cmd::parse_items_field(&v) {
                                        Ok(x) => x,
                                        Err(e) => return json!({"type":"mission.error","code":"bad_request","message":e}),
                                    };
                                    let (samples, ground, home_alt, agl, margin, mode) =
                                        match crate::mission_cmd::parse_follow_terrain(&v) {
                                            Ok(x) => x,
                                            Err(e) => return json!({"type":"mission.error","code":"bad_request","message":e}),
                                        };
                                    match mission::stats::follow_terrain(
                                        &items, &samples, &ground, home_alt, agl, margin, mode,
                                    ) {
                                        Ok(r) => json!({
                                            "type":"mission.follow_terrain.result",
                                            "items": crate::mission_cmd::items_json(&r.items),
                                            "changed": r.changed,
                                            "missing": r.missing,
                                            "note": r.note,
                                        }),
                                        Err(e) => json!({"type":"mission.error","code":"bad_request","message":e}),
                                    }
                                }).await;
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // ---- 任务模板（GAP 3.7）：目录与参数化生成，纯计算 ----
                            //
                            // 与 transformation 同型但返回的是新航线：模板逻辑在
                            // mission::template（按机型筛选、大圆几何、越界报错）。
                            "mission.templates" => {
                                if !authed { continue }
                                let req_id = v.get("req_id").cloned();
                                let v = v.clone();
                                let out = run_mission_compute(req_id, move || -> Value {
                                    let vehicle = match crate::mission_cmd::parse_vehicle(&v) {
                                        Ok(x) => x,
                                        Err(e) => return json!({"type":"mission.error","code":"bad_request","message":e}),
                                    };
                                    let list = mission::template::list(vehicle);
                                    json!({
                                        "type": "mission.templates.result",
                                        "vehicle": vehicle.map(|x| x.as_str()),
                                        "templates": list,
                                    })
                                }).await;
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            "mission.template.apply" => {
                                if !authed { continue }
                                let req_id = v.get("req_id").cloned();
                                let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let v = v.clone();
                                let out = run_mission_compute(req_id, move || -> Value {
                                    match (
                                        crate::mission_cmd::parse_vehicle(&v),
                                        crate::mission_cmd::parse_center(&v),
                                        crate::mission_cmd::parse_template_values(&v),
                                    ) {
                                        (Ok(Some(vehicle)), Ok(center), Ok(values)) => {
                                            match mission::template::instantiate(&id, vehicle, center, &values) {
                                                Ok(items) => json!({
                                                    "type": "mission.template.result",
                                                    "id": id,
                                                    "items": crate::mission_cmd::items_json(&items),
                                                }),
                                                Err(e) => json!({"type":"mission.error","code":"bad_request","message":e}),
                                            }
                                        }
                                        (Ok(None), _, _) => json!({"type":"mission.error","code":"bad_request",
                                            "message":"缺 vehicle（copter / plane / rover / sub）"}),
                                        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
                                            json!({"type":"mission.error","code":"bad_request","message":e})
                                        }
                                    }
                                }).await;
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // ---- 任务文件 / KML（纯计算，不碰飞控）----
                            //
                            // 导出与导入都只处理前端传来的草稿 items / 文件文本，
                            // 解析与生成在 mission::io（crates/mission/src/io.rs）。
                            "mission.export" => {
                                if !authed { continue }
                                let req_id = v.get("req_id").cloned();
                                let v = v.clone();
                                let out = run_mission_compute(req_id, move || -> Value {
                                    let format = match crate::mission_cmd::parse_io_format(&v) {
                                        Ok(f) => f,
                                        Err(e) => return json!({"type":"mission.error","code":"bad_request","message":e}),
                                    };
                                    let items = match crate::mission_cmd::parse_items_field(&v) {
                                        Ok(x) => x,
                                        Err(e) => return json!({"type":"mission.error","code":"bad_request","message":e}),
                                    };
                                    let home = match crate::mission_cmd::parse_home(&v) {
                                        Ok(x) => x,
                                        Err(e) => return json!({"type":"mission.error","code":"bad_request","message":e}),
                                    };
                                    let text = match format {
                                        "kml" => mission::io::export_kml(&items),
                                        "qgc_plan" => match v.get("qgc") {
                                            Some(raw) => serde_json::from_value::<mission::io::QgcAttachments>(raw.clone())
                                                .map_err(|e| format!("QGC 工程附件无效：{e}"))
                                                .and_then(|qgc| mission::io::export_qgc_project(&items, home, Some(&qgc))),
                                            None => mission::io::export_qgc_plan(&items, home),
                                        },
                                        "mp_waypoints" => mission::io::export_mp_waypoints(&items, home),
                                        _ => mission::io::export_json(&items),
                                    };
                                    match text {
                                        Ok(text) => json!({
                                            "type":"mission.export.result",
                                            "format": format,
                                            "text": text,
                                        }),
                                        Err(e) => json!({"type":"mission.error","code":"bad_request","message":e}),
                                    }
                                }).await;
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            "mission.import" => {
                                if !authed { continue }
                                let req_id = v.get("req_id").cloned();
                                let v = v.clone();
                                let out = run_mission_compute(req_id, move || -> Value {
                                    let format = match crate::mission_cmd::parse_io_format(&v) {
                                        Ok(f) => f,
                                        Err(e) => return json!({"type":"mission.error","code":"bad_request","message":e}),
                                    };
                                    let text = match v.get("text").and_then(|x| x.as_str()) {
                                        Some(x) => x.to_string(),
                                        None => return json!({"type":"mission.error","code":"bad_request",
                                            "message":"缺 text（文件内容）"}),
                                    };
                                    // 任务文件是用户给的，先卡大小：10 MB 足够放下 1 万条航点，
                                    // 再大就不是任务文件了。
                                    if text.len() > 10 * 1024 * 1024 {
                                        return json!({"type":"mission.error","code":"bad_request",
                                            "message":"任务文件超过 10 MB 上限"});
                                    }
                                    // KML 超量 / 多边形等由 import_kml 返回 Err，统一回 bad_request（外层回显 req_id）。
                                    let parsed = match format {
                                        "kml" => mission::io::import_kml(&text)
                                            .map(|r| (r.items, r.note, None)),
                                        "qgc_plan" => mission::io::import_qgc_plan(&text)
                                            .map(|r| (r.items, r.note, r.qgc)),
                                        "mp_waypoints" => mission::io::import_mp_waypoints(&text)
                                            .map(|r| (r.items, r.note, None)),
                                        _ => mission::io::import_json(&text)
                                            .map(|items| (items, String::new(), None)),
                                    };
                                    match parsed {
                                        Ok((items, note, qgc)) => json!({
                                            "type":"mission.import.result",
                                            "format": format,
                                            "items": crate::mission_cmd::items_json(&items),
                                            "note": note,
                                            "qgc": qgc,
                                        }),
                                        Err(e) => json!({"type":"mission.error","code":"bad_request","message":e}),
                                    }
                                }).await;
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // ---- 任务（阶段 3）----
                            "mission.download" | "mission.current" | "mission.upload" => {
                                if !authed { continue }
                                let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
                                let cmd = match kind {
                                    "mission.download" => crate::mission_cmd::MissionCmd::Download,
                                    "mission.upload" => match crate::mission_cmd::parse_items(&v) {
                                        Ok(items) => crate::mission_cmd::MissionCmd::Upload(items),
                                        Err(e) => {
                                            let out = json!({"type":"mission.error","code":"bad_request","message":e});
                                            if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                            continue;
                                        }
                                    },
                                    _ => crate::mission_cmd::MissionCmd::Current,
                                };
                                if let Err(code) = st.hub.submit_mission(cmd) {
                                    let msg = match code.as_str() {
                                        "busy" => "已有任务传输在进行",
                                        "not_supported" => "当前数据源不支持任务操作（回放模式）",
                                        _ => "无法执行",
                                    };
                                    let out = json!({"type":"mission.error","code":code,"message":msg});
                                    if send_text(&mut socket, &out.to_string()).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            // ---- 集结点（proto/rally.md）----
                            "rally.get" | "rally.upload" | "rally.clear" => {
                                if !authed { continue }
                                let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
                                let cmd = match kind {
                                    "rally.get" => crate::rally_cmd::RallyCmd::Download,
                                    "rally.clear" => crate::rally_cmd::RallyCmd::Clear,
                                    _ => match crate::rally_cmd::parse_points(&v) {
                                        Ok(points) => crate::rally_cmd::RallyCmd::Upload(points),
                                        Err(e) => {
                                            let out = json!({"type":"rally.error","code":"bad_request","message":e});
                                            if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                            continue;
                                        }
                                    },
                                };
                                if let Err(code) = st.hub.submit_rally(cmd) {
                                    let msg = match code.as_str() {
                                        "busy" => "已有集结点操作在进行",
                                        "not_supported" => "当前数据源不是活链路（回放模式）",
                                        _ => "无法执行",
                                    };
                                    let out = json!({"type":"rally.error","code":code,"message":msg});
                                    if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                }
                            }
                            // ---- 多边形围栏（proto/fence.md）----
                            "fence.polygon.get" | "fence.polygon.set" | "fence.polygon.clear" => {
                                if !authed { continue }
                                let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
                                let cmd = match kind {
                                    "fence.polygon.get" => crate::fence_cmd::FenceCmd::Download,
                                    "fence.polygon.clear" => crate::fence_cmd::FenceCmd::Clear,
                                    _ => match crate::fence_cmd::parse_polygon(&v) {
                                        Ok(fence) => crate::fence_cmd::FenceCmd::Set(fence),
                                        Err(e) => {
                                            let out = json!({"type":"fence.error","code":"bad_request","message":e});
                                            if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                            continue;
                                        }
                                    },
                                };
                                if let Err(code) = st.hub.submit_fence(cmd) {
                                    let msg = match code.as_str() {
                                        "busy" => "已有围栏操作在进行",
                                        "not_supported" => "当前数据源不是活链路（回放模式）",
                                        _ => "无法执行",
                                    };
                                    let out = json!({"type":"fence.error","code":code,"message":msg});
                                    if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                }
                            }
                            // ---- MAVLink Console（proto/console.md）----
                            "console.exec" | "console.clear" => {
                                if !authed { continue }
                                let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
                                let cmd = if kind == "console.clear" {
                                    crate::console_cmd::ConsoleCmd::Clear
                                } else {
                                    // 原样透传：不分类、不拦截（旧客户端附带的 confirm 字段直接忽略）
                                    let text = v.get("cmd").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                    crate::console_cmd::ConsoleCmd::Exec { cmd: text }
                                };
                                if let Err(code) = st.hub.submit_console(cmd) {
                                    let msg = match code.as_str() {
                                        "busy" => "控制台还有命令在排队",
                                        "not_supported" => "当前数据源不是活链路（回放模式）",
                                        _ => "无法执行",
                                    };
                                    let out = json!({"type":"console.error","code":code,"message":msg});
                                    if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                }
                            }
                            // ---- 视频控制面（proto/video.md）：/ws JSON 帧，数据面走独立的 /video/ws ----
                            // ---- 串口直通 / DShot（BLHeli 4way）直通（proto/passthrough.md）----
                            // ---- 独立串口 4way（本地 COM/tty 直连电调，不经飞控链路）----
                            // proto/passthrough.md §2.7：打开本地串口后，请求/回复与 `blheli.*`
                            // 同一套 4way 帧，事件带 source:"serial"。
                            "escserial.list" | "escserial.open" | "escserial.close"
                            | "escserial.get" | "escserial.request" => {
                                let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
                                // 端口枚举与 serial.list 一样只暴露本机端口名、不含飞控数据，不要求 authed
                                if kind == "escserial.list" {
                                    let ports: Vec<Value> = transport::list_serial_ports()
                                        .into_iter()
                                        .map(|p| json!({"name": p.name, "desc": p.desc, "kind": p.kind}))
                                        .collect();
                                    let out = json!({"type":"escserial.ports","ports":ports});
                                    if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                    continue;
                                }
                                if !authed { continue }
                                // list 已在上方提前应答并 continue；此处只处理 open/close/get/request
                                let serial_err = |code: &str, id: u64, message: String| {
                                    json!({"type":"blheli.error","source":"serial","id":id,"code":code,"message":message})
                                };
                                let reply = match kind {
                                    "escserial.open" => {
                                        let port = v.get("port").and_then(|x| x.as_str()).unwrap_or("");
                                        let baud = v.get("baud").and_then(|x| x.as_u64()).unwrap_or(u64::from(crate::esc_serial::DEFAULT_BAUD));
                                        let dtr_reset = v.get("dtrReset").and_then(|x| x.as_bool()).unwrap_or(false);
                                        match u32::try_from(baud) {
                                            Ok(b) => match st.esc_serial.open(port.to_string(), b, dtr_reset) {
                                                Ok(()) => continue,
                                                Err(msg) => serial_err("bad_request", 0, msg),
                                            },
                                            Err(_) => serial_err("bad_request", 0, "baud 超出 u32".to_string()),
                                        }
                                    }
                                    "escserial.close" => match st.esc_serial.close() {
                                        Ok(()) => continue,
                                        Err(msg) => serial_err("link_down", 0, msg),
                                    },
                                    "escserial.get" => match st.esc_serial.get() {
                                        Ok(()) => continue,
                                        Err(msg) => serial_err("link_down", 0, msg),
                                    },
                                    "escserial.request" => {
                                        let id = v.get("id").and_then(|x| x.as_u64());
                                        let parsed = (|| -> Result<crate::esc_serial::Request, (u64, &'static str, String)> {
                                            let id = id.ok_or((0, "bad_request", "缺少整数字段 id".to_string()))?;
                                            let cmd = v.get("cmd").and_then(|x| x.as_u64())
                                                .ok_or((id, "bad_request", "缺少整数字段 cmd".to_string()))?;
                                            let cmd = u8::try_from(cmd).map_err(|_| (id, "bad_request", "cmd 超出 u8".to_string()))?;
                                            let address = v.get("address").and_then(|x| x.as_u64()).unwrap_or(0);
                                            let address = u16::try_from(address).map_err(|_| (id, "bad_request", "address 超出 u16".to_string()))?;
                                            let payload = match v.get("payloadHex").and_then(|x| x.as_str()) {
                                                Some(h) => crate::passthrough_cmd::decode_hex(h).map_err(|(c, m)| (id, c, m))?,
                                                None => Vec::new(),
                                            };
                                            if payload.len() > 256 {
                                                return Err((id, "bad_request", "payload 超过 256 字节".to_string()));
                                            }
                                            let timeout_ms = v.get("timeoutMs").and_then(|x| x.as_u64()).unwrap_or(1000);
                                            Ok(crate::esc_serial::Request { id, cmd, address, payload, timeout_ms })
                                        })();
                                        match parsed {
                                            Ok(req) => {
                                                let rid = req.id;
                                                match st.esc_serial.submit(req) {
                                                    Ok(()) => continue,
                                                    Err(msg) => serial_err("link_down", rid, msg),
                                                }
                                            }
                                            Err((rid, code, msg)) => serial_err(code, rid, msg),
                                        }
                                    }
                                    _ => continue,
                                };
                                if send_text(&mut socket, &reply.to_string()).await.is_err() { break }
                            }
                            "passthrough.get" | "passthrough.open" | "passthrough.close"
                            | "passthrough.clear" | "passthrough.send" | "blheli.get"
                            | "blheli.open" | "blheli.close" | "blheli.request"
                            | "blheli.px4.get" | "blheli.px4.open" | "blheli.px4.close"
                            | "blheli.px4.request" => {
                                if !authed { continue }
                                let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
                                type PErr = (&'static str, String);
                                let parsed: Result<crate::passthrough_cmd::PassthroughCmd, PErr> = (|| {
                                    use crate::passthrough_cmd::PassthroughCmd as C;
                                    let num = |key: &str| -> Result<u64, PErr> {
                                        v.get(key).and_then(|x| x.as_u64()).ok_or(("bad_request", format!("缺少整数字段 {key}")))
                                    };
                                    match kind {
                                        "passthrough.get" => Ok(C::SerialGet),
                                        "passthrough.close" => Ok(C::SerialClose),
                                        "passthrough.clear" => Ok(C::SerialClear),
                                        "passthrough.open" => {
                                            let device = num("device")?;
                                            let baud = v.get("baud").and_then(|x| x.as_u64()).unwrap_or(0);
                                            let timeout = v.get("timeoutMs").and_then(|x| x.as_u64()).unwrap_or(0).min(u64::from(u16::MAX));
                                            let exclusive = v.get("exclusive").and_then(|x| x.as_bool()).unwrap_or(true);
                                            Ok(C::SerialOpen {
                                                device: u16::try_from(device).map_err(|_| ("bad_request", "device 超出 u16".to_string()))?,
                                                baud: u32::try_from(baud).map_err(|_| ("bad_request", "baud 超出 u32".to_string()))?,
                                                timeout: timeout as u16,
                                                exclusive,
                                            })
                                        }
                                        "passthrough.send" => {
                                            let hex = v.get("hex").and_then(|x| x.as_str()).ok_or(("bad_request", "缺少字符串字段 hex".to_string()))?;
                                            let data = crate::passthrough_cmd::decode_hex(hex)?;
                                            if data.is_empty() || data.len() > 8192 {
                                                return Err(("bad_request", "单次发送需为 1..8192 字节".to_string()));
                                            }
                                            Ok(C::SerialSend { data })
                                        }
                                        "blheli.get" => Ok(C::BlheliGet),
                                        "blheli.open" => Ok(C::BlheliOpen),
                                        "blheli.close" => Ok(C::BlheliClose),
                                        "blheli.request" => {
                                            let id = num("id")?;
                                            let cmd = num("cmd")?;
                                            let address = v.get("address").and_then(|x| x.as_u64()).unwrap_or(0);
                                            let payload = match v.get("payloadHex").and_then(|x| x.as_str()) {
                                                Some(h) => crate::passthrough_cmd::decode_hex(h)?,
                                                None => Vec::new(),
                                            };
                                            if payload.len() > 256 {
                                                return Err(("bad_request", "payload 超过 256 字节".to_string()));
                                            }
                                            let timeout_ms = v.get("timeoutMs").and_then(|x| x.as_u64()).unwrap_or(1000);
                                            Ok(C::BlheliRequest {
                                                id,
                                                cmd: u8::try_from(cmd).map_err(|_| ("bad_request", "cmd 超出 u8".to_string()))?,
                                                address: u16::try_from(address).map_err(|_| ("bad_request", "address 超出 u16".to_string()))?,
                                                payload,
                                                timeout_ms,
                                            })
                                        }
                                        "blheli.px4.get" => Ok(C::Px4EscGet),
                                        "blheli.px4.close" => Ok(C::Px4EscClose),
                                        "blheli.px4.open" => {
                                            let channel = num("channel")?;
                                            if channel > 7 {
                                                return Err(("bad_request", "channel 必须是 0–7".to_string()));
                                            }
                                            Ok(C::Px4EscOpen { channel: channel as u8 })
                                        }
                                        "blheli.px4.request" => {
                                            let id = num("id")?;
                                            let cmd = num("cmd")?;
                                            let address = v.get("address").and_then(|x| x.as_u64()).unwrap_or(0);
                                            let payload = match v.get("payloadHex").and_then(|x| x.as_str()) {
                                                Some(h) => crate::passthrough_cmd::decode_hex(h)?,
                                                None => Vec::new(),
                                            };
                                            if payload.len() > 256 {
                                                return Err(("bad_request", "payload 超过 256 字节".to_string()));
                                            }
                                            let timeout_ms = v.get("timeoutMs").and_then(|x| x.as_u64()).unwrap_or(1000);
                                            Ok(C::Px4EscRequest {
                                                id,
                                                cmd: u8::try_from(cmd).map_err(|_| ("bad_request", "cmd 超出 u8".to_string()))?,
                                                address: u16::try_from(address).map_err(|_| ("bad_request", "address 超出 u16".to_string()))?,
                                                payload,
                                                timeout_ms,
                                            })
                                        }
                                        _ => Err(("bad_request", "未知的直通命令".to_string())),
                                    }
                                })();
                                let failure = match parsed {
                                    Err((code, msg)) => Some((code.to_string(), msg)),
                                    Ok(cmd) => match st.hub.submit_passthrough(cmd) {
                                        Ok(()) => None,
                                        Err(code) => Some((
                                            code.clone(),
                                            match code.as_str() {
                                                "busy" => "直通命令队列已满，请稍后重试".to_string(),
                                                "not_supported" => "当前数据源不是活链路（回放模式）".to_string(),
                                                _ => "直通命令未被接受".to_string(),
                                            },
                                        )),
                                    },
                                };
                                if let Some((code, msg)) = failure {
                                    let out = json!({"type":"passthrough.error","code":code,"message":msg});
                                    if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                }
                            }

                            // ---- 内置 ROS 2（Foxglove Bridge）数据源（proto/ros.md，仅拓展版）----
                            "ros.configure" | "ros.disconnect" | "ros.subscribe" | "ros.get" => {
                                if !authed { continue }
                                let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
                                let parsed: Result<crate::ros_cmd::RosCmd, (String, String)> = (|| {
                                    use crate::ros_cmd::RosCmd as C;
                                    match kind {
                                        "ros.configure" => {
                                            let url = v
                                                .get("url")
                                                .and_then(|x| x.as_str())
                                                .ok_or(("bad_request".to_string(), "缺少字符串字段 url".to_string()))?;
                                            Ok(C::Configure { url: url.to_string() })
                                        }
                                        "ros.disconnect" => Ok(C::Disconnect),
                                        "ros.get" => Ok(C::Get),
                                        "ros.subscribe" => {
                                            let id = v
                                                .get("channelId")
                                                .and_then(|x| x.as_u64())
                                                .and_then(|n| u32::try_from(n).ok())
                                                .ok_or(("bad_request".to_string(), "缺少合法 channelId".to_string()))?;
                                            let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true);
                                            Ok(C::Subscribe { channel_id: id, enabled })
                                        }
                                        _ => Err(("bad_request".to_string(), "未知 ROS 命令".to_string())),
                                    }
                                })();
                                match parsed {
                                    Err((code, msg)) => {
                                        let out = json!({"type":"ros.error","code":code,"message":msg});
                                        if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                    }
                                    Ok(cmd) => {
                                        if let Err(code) = st.hub.submit_ros(cmd) {
                                            let msg = if code == "busy" { "ROS 命令队列已满，请稍后重试" } else { "仅拓展版（domain-ros）支持内置 ROS 数据源" };
                                            let out = json!({"type":"ros.error","code":code,"message":msg});
                                            if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                        }
                                    }
                                }
                            }

                            "video.configure" => {
                                if !authed { continue }
                                match v.get("url").and_then(|x| x.as_str()) {
                                    Some(url) => {
                                        // 空字符串 = 停止并断开；更新设置并落盘在 VideoManager 里完成。
                                        // 状态变化经 hub.broadcast_control 广播 video.state（已脱敏）。
                                        st.video.configure(url);
                                    }
                                    None => {
                                        let err = crate::frames::Frame::Error {
                                            code: "bad_request",
                                            message: Some("video.configure 需要字符串字段 url".to_string()),
                                        };
                                        if send_text(&mut socket, &err.to_text()).await.is_err() { break }
                                    }
                                }
                            }
                            // video.get：只回给请求者当前状态（不广播、不触发上游动作）
                            "video.get" => {
                                if !authed { continue }
                                let out = st.video.state_json();
                                if send_text(&mut socket, &out).await.is_err() { break }
                            }
                            // NMEA 0183 UDP 输出（proto/nmea.md）：只改内存状态，默认关闭。
                            "nmea.configure" => {
                                if !authed { continue }
                                let enabled = v.get("enabled").and_then(|x| x.as_bool());
                                let target = v.get("target").and_then(|x| x.as_str());
                                let rate = v.get("rateHz").and_then(|x| x.as_u64());
                                let parsed = target.map(crate::nmea::parse_target).transpose();
                                let result = match (enabled, parsed, rate) {
                                    (None, Ok(None), None) => Err("nmea.configure 至少要给 enabled / target / rateHz 之一".to_string()),
                                    (_, Err(e), _) => Err(e),
                                    (_, _, Some(r)) if !(1..=10).contains(&r) => Err(format!("rateHz 必须在 1..10，收到 {r}")),
                                    (en, Ok(t), rt) => {
                                        let mut g = st.nmea.lock().unwrap_or_else(|e| e.into_inner());
                                        if let Some(en) = en { g.enabled = en }
                                        if let Some(t) = t { g.target = Some(t) }
                                        if let Some(r) = rt { g.rate_hz = r as u8 }
                                        // 配置了目标但没显式给 enabled：自动开启，符合"填完就能用"的直觉。
                                        if en.is_none() && g.target.is_some() { g.enabled = true }
                                        if g.enabled && g.target.is_none() {
                                            Err("启用 NMEA 前必须先配置 target".to_string())
                                        } else {
                                            Ok(g.status_json())
                                        }
                                    }
                                };
                                let out = match result {
                                    Ok(status) => json!({"type":"nmea.state","data":status}),
                                    Err(msg) => json!({"type":"nmea.error","code":"bad_request","message":msg}),
                                };
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            "nmea.get" => {
                                if !authed { continue }
                                let status = st.nmea.lock().unwrap_or_else(|e| e.into_inner()).status_json();
                                let out = json!({"type":"nmea.state","data":status});
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            // 天线跟踪器（proto/tracker.md）：只改内存状态，默认关闭。
                            "tracker.configure" => {
                                if !authed { continue }
                                let enabled = v.get("enabled").and_then(|x| x.as_bool());
                                let lat = v.get("lat").and_then(|x| x.as_f64());
                                let lon = v.get("lon").and_then(|x| x.as_f64());
                                let alt = v.get("alt").and_then(|x| x.as_f64());
                                if enabled.is_none() && lat.is_none() && lon.is_none() && alt.is_none() {
                                    let out = json!({"type":"tracker.error","code":"bad_request","message":"tracker.configure 至少要给 enabled / lat / lon / alt 之一"});
                                    if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                                    continue;
                                }
                                let status = {
                                    let mut g = st.tracker.lock().unwrap_or_else(|e| e.into_inner());
                                    if let Some(e) = enabled { g.enabled = e }
                                    if let Some(x) = lat { g.lat = x }
                                    if let Some(x) = lon { g.lon = x }
                                    if let Some(x) = alt { g.alt = x }
                                    // 坐标非法时保留配置但标错误、不清空飞行器解算（避免画面跳动）。
                                    g.last_error = if crate::tracker::valid_latlon(g.lat, g.lon) {
                                        None
                                    } else {
                                        Some("跟踪器坐标无效（经纬度为 0 或超范围）".to_string())
                                    };
                                    g.status_json()
                                };
                                let out = json!({"type":"tracker.state","data":status});
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            "tracker.get" => {
                                if !authed { continue }
                                let status = st.tracker.lock().unwrap_or_else(|e| e.into_inner()).status_json();
                                let out = json!({"type":"tracker.state","data":status});
                                if send_text(&mut socket, &out.to_string()).await.is_err() { break }
                            }
                            "snapshot" => {
                                if !authed { continue }
                                let snap = st.hub.snapshot().await;
                                if send_binary(&mut socket, snap).await.is_err() { break }
                            }
                            other => {
                                debug!(kind = other, "忽略未知控制帧");
                            }
                        }
                    }
                    Some(Ok(_)) => {}
                }
            }

            // ---- 数据帧 ----
            f = frames.recv() => {
                match f {
                    Ok(frame) => {
                        if !authed { continue }
                        if send_binary(&mut socket, frame).await.is_err() { break }
                    }
                    Err(RecvError::Lagged(n)) => {
                        // 慢客户端：丢最旧帧，绝不阻塞广播（PITFALLS F2）
                        st.hub.drop_frames.fetch_add(n, Ordering::Relaxed);
                    }
                    Err(RecvError::Closed) => break,
                }
            }

            // ---- 原始消息（只有订阅了才 poll）----
            r = raw_rx.recv(), if raw_gate.is_some() => {
                match r {
                    Ok(m) => {
                        let accept = raw_gate.as_mut().map(|g| g.accept(&m)).unwrap_or(false);
                        if accept && send_text(&mut socket, &m.json).await.is_err() { break }
                    }
                    Err(RecvError::Lagged(_)) => {
                        // 限流在客户端闸门里做；广播这层攒下的延迟直接丢
                    }
                    Err(RecvError::Closed) => break,
                }
            }

            // ---- 控制帧广播（status 等）----
            c = control.recv() => {
                match c {
                    Ok(txt) => {
                        if !authed { continue }
                        if send_text(&mut socket, &txt).await.is_err() { break }
                    }
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                }
            }

            // ---- 原生日志分析作业的进度/结果（每连接通道）----
            msg = analysis_rx.recv() => {
                if let Some(msg) = msg {
                    if let Ok(v) = serde_json::from_str::<Value>(&msg) {
                        let ty = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
                        if (ty == "log.analyze.result" || ty == "log.analyze.error")
                            && let Some(id) = v.get("req_id").and_then(|x| x.as_str())
                        {
                            analysis_jobs.remove(id);
                        }
                    }
                    if send_text(&mut socket, &msg).await.is_err() { break }
                }
            }

            // ---- 1 Hz stats ----
            _ = ticker.tick() => {
                if !authed { continue }
                // 原始消息限流统计（proto/raw.md §3 raw.dropped）：有丢弃才发
                if let Some(g) = raw_gate.as_mut() {
                    if g.dropped > 0 {
                        let dropped = std::mem::take(&mut g.dropped);
                        let msg = json!({"type":"raw.dropped","dropped":dropped,"window_s":1});
                        if send_text(&mut socket, &msg.to_string()).await.is_err() { break }
                    }
                }
                // 回放进度（1 Hz）：前端时间轴靠它走
                if let Some(ctl) = st.hub.replay() {
                    let s = ctl.snapshot().await;
                    let prog = json!({
                        "type": "replay.progress",
                        "position_s": s.position_ns as f64 / 1e9,
                        "duration_s": s.duration_ns as f64 / 1e9,
                        "playing": s.playing,
                        "rate": s.rate,
                    });
                    if send_text(&mut socket, &prog.to_string()).await.is_err() { break }
                }
                let mut stats = json!({
                    "type": "stats",
                    "rx_msgs": st.hub.rx_frames.load(Ordering::Relaxed),
                    "pushed": st.hub.push_count.load(Ordering::Relaxed),
                    "drop_frames": st.hub.drop_frames.load(Ordering::Relaxed),
                    "clients": st.hub.clients.load(Ordering::Relaxed),
                    "uptime_s": st.hub.uptime_s(),
                    // 最近 1 秒的 MAVLink 线缆流量与发帧率（全部消息类型；断链为零）。
                    // rx = 飞控→地面（下行），tx = 地面→飞控（上行）；字节含 header/CRC。
                    "rx_bytes_per_s": st.hub.rx_bytes_per_s.load(Ordering::Relaxed),
                    "rx_frames_per_s": st.hub.rx_frames_per_s.load(Ordering::Relaxed),
                    "tx_bytes_per_s": st.hub.tx_bytes_per_s.load(Ordering::Relaxed),
                    "tx_frames_per_s": st.hub.tx_frames_per_s.load(Ordering::Relaxed),
                });
                // 高精度位置搭这班车（1 Hz）：画轨迹用 f32 字段会是一格一格的锯齿，
                // 而 1 Hz + f64 就是 Mission Planner 那种平滑线。
                if let Some((lat, lon)) = st.hub.last_pos()
                    && let Some(o) = stats.as_object_mut()
                {
                    o.insert("lat".into(), json!(lat));
                    o.insert("lon".into(), json!(lon));
                }
                if send_text(&mut socket, &stats.to_string()).await.is_err() { break }
                // 拉取期间按 1 Hz 推参数进度（proto/params.md §2：1 Hz 或每 100 条）
                if params_subscribed && let Some(handle) = st.params.as_ref() {
                    let prog = params_ws::progress_frame(&handle.progress());
                    if send_text(&mut socket, &prog.to_string()).await.is_err() { break }
                    // 覆盖率（pdef VS 飞控实际参数表）搭同一班车：
                    // 参数是分批到达的，只在 params.list 收尾时算一次会让数字停在
                    // 「参数还没拉全」的那一刻；跟着 1 Hz 进度一起刷，界面上看到的就是
                    // 当前的匹配度。每秒一次、每次约 6k 次哈希查找（见 ParamsHandle::coverage），
                    // 相对这条 20–50 Hz 的遥测流可以忽略。
                    //
                    // 只在**订阅过参数**的连接上发：不关心参数的页面不该为它付带宽。
                    let cov = params_ws::coverage_frame(&handle.coverage());
                    if send_text(&mut socket, &cov.to_string()).await.is_err() { break }
                }
            }
        }
    }

    st.hub.clients.fetch_sub(1, Ordering::Relaxed);
    debug!("ws 客户端断开");
}

/// 单个客户端的原始消息闸门（`proto/raw.md` §2）。
///
/// 两条约束都在这里：按消息名过滤 + 每秒条数上限。
/// 超限**直接丢弃并计数**，不排队——调试面板不需要完整性，需要的是不拖垮实时链路。
struct RawGate {
    names: Option<std::collections::HashSet<String>>,
    max_hz: u32,
    window_start: std::time::Instant,
    count: u32,
    dropped: u64,
}

impl RawGate {
    fn new(names: Option<std::collections::HashSet<String>>, max_hz: u32) -> Self {
        Self {
            names,
            max_hz,
            window_start: std::time::Instant::now(),
            count: 0,
            dropped: 0,
        }
    }

    fn accept(&mut self, m: &hub::RawMsg) -> bool {
        if let Some(names) = &self.names {
            if !names.contains(&m.name) {
                return false;
            }
        }
        // `max_hz == 0` = 不限流：连 Instant::now() 都不取，全量放行。
        // 这就是「地面站性能够，别替用户砍数据」的那一档。
        if self.max_hz == 0 {
            return true;
        }
        let now = std::time::Instant::now();
        if now.duration_since(self.window_start) >= Duration::from_secs(1) {
            self.window_start = now;
            self.count = 0;
        }
        if self.count >= self.max_hz {
            self.dropped += 1;
            return false;
        }
        self.count += 1;
        true
    }
}

async fn send_hello(socket: &mut WebSocket, hub: &Arc<Hub>) -> bool {
    // 飞控身份（vehicle.info）随 hello 带一份：AUTOPILOT_VERSION 每条链路只请求一次，
    // 只在收到时广播的话，刷新页面重连的客户端会一直看不到那行信息。
    //
    // `streams` 是我们**请求**的数据流表（msgid / 名字 / 期望 Hz）。
    // 前端拿它和实际收到的频率对比——这是「改完流速率有没有把链路打满」的唯一可算依据。
    //
    // **不能用 `SRn_*` 参数**：ArduCopter 4.6+ 已经把那些参数移除了（实测 4.7.2 里
    // `SRn_*` 一个都没有，只剩 `SRTL_*` 那是 SmartRTL 的）。我们本来就用
    // `MAV_CMD_SET_MESSAGE_INTERVAL` 逐条请求，所以真值是这张表而不是参数。
    // BLE 用降速流表，目标频率必须报实际发出的那张表——否则前端拿它和实测比
    // 会把「故意降到 15 Hz」误读成丢包。端点字符串由 gcsd 规范化成 btle:...。
    let rates = if hub.link_endpoint().starts_with("btle:") {
        mav_core::streams::BLE_STREAM_RATES
    } else {
        mav_core::streams::STREAM_RATES
    };
    let streams: Vec<Value> = mav_core::streams::stream_table_for(rates)
        .into_iter()
        .map(|(id, name, hz)| json!({"id": id, "name": name, "hz": hz}))
        .collect();
    let mut hello = json!({
        "type": "hello",
        "proto": 1,
        "server": SERVER_ID,
        "edition": EDITION,
        "fields": hub.field_meta(),
        "streams": streams,
    });
    if let Some(v) = hub.vehicle_info()
        && let Some(o) = hello.as_object_mut()
    {
        o.insert("vehicle".into(), (*v).clone());
    }
    // 签名状态也随 hello 带一份（无密钥）：刷新页面后不必等下一帧 signing.status。
    if let Some(o) = hello.as_object_mut() {
        o.insert("signing".into(), hub.signing_status_json());
    }
    // 链路状态也随 hello 走一份：刷新页面后不用等下一次阶段变化，
    // 才知道现在到底连没连上、连的是哪个端点。
    if let Some(o) = hello.as_object_mut() {
        let st = hub.link_status_json();
        if let Some(inner) = st.as_object() {
            o.insert("link".into(), Value::Object(inner.clone()));
        }
    }
    if send_text(socket, &hello.to_string()).await.is_err() {
        return false;
    }
    let snap = hub.snapshot().await;
    send_binary(socket, snap).await.is_ok()
}

fn mission_with_req_id(mut frame: Value, req_id: &Option<Value>) -> Value {
    if let (Some(id), Some(obj)) = (req_id, frame.as_object_mut()) {
        obj.insert("req_id".to_string(), id.clone());
    }
    frame
}

/// 把一条 mission.* 纯计算请求整段（解析 + 计算 + 组帧）丢到阻塞线程池，
/// 不在 async runtime 的工作线程上跑 CPU 重的统计/变换/导入导出。
/// 业务错误也由闭包返回成帧；JoinError（panic/cancel）回 internal 错误帧（同样回显 req_id）。
async fn run_mission_compute<F>(req_id: Option<Value>, f: F) -> Value
where
    F: FnOnce() -> Value + Send + 'static,
{
    let echo = req_id.clone();
    match tokio::task::spawn_blocking(move || mission_with_req_id(f(), &req_id)).await {
        Ok(frame) => frame,
        Err(_) => mission_with_req_id(
            json!({"type":"mission.error","code":"internal","message":"计算任务异常"}),
            &echo,
        ),
    }
}

/// mission.stats / mission.transform 的可选 home：只有经纬度都在范围内才认。
fn mission_home(v: &Value) -> Option<(f64, f64)> {
    let h = v.get("home")?;
    let la = h.get("lat")?.as_f64()?;
    let lo = h.get("lon")?.as_f64()?;
    if (-90.0..=90.0).contains(&la) && (-180.0..=180.0).contains(&lo) {
        Some((la, lo))
    } else {
        None
    }
}

async fn send_text(socket: &mut WebSocket, s: &str) -> Result<(), axum::Error> {
    socket.send(Message::Text(s.to_string().into())).await
}

async fn send_binary(socket: &mut WebSocket, b: Arc<Bytes>) -> Result<(), axum::Error> {
    socket.send(Message::Binary(b.as_ref().clone())).await
}
