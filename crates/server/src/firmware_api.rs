//! 固件刷写的 HTTP 入口与链路编排（契约见 `proto/firmware.md`）。
//!
//! ## 为什么刷固件要动链路
//!
//! 刷写要**独占串口**。如果 gcsd 正拿着 `serial:COM7:57600` 读 MAVLink，
//! 再开一次同一个口只会得到 `Access denied`（Windows）或 `EBUSY`（Linux）。
//! 所以一次刷写的完整时序是：
//!
//! ```text
//! 1. 记下当前端点
//! 2. hub.disconnect_link()             —— 断开且**不自动重连**
//! 3. 轮询 link_phase 直到 idle/disconnected（最多 3 s）
//! 4. firmware::flash(...)              —— 独占串口：sync → 识别 → 擦 → 写 → CRC
//! 5. hub.switch_link(原端点)           —— 刷完自动连回来（可关）
//! ```
//!
//! 第 2 步用 `disconnect_link` 而不是 `switch_link` 是因为后者会自动重连，
//! 而重连会在刷写过程中把串口抢回去 —— 症状是「刷到 40% 突然不动」。
//!
//! ## 鉴权
//!
//! 写操作的规则与 `POST /logs/import` 一致：回环来源，或带对 `?token=`。
//! 刷固件比导入日志危险得多（刷错了要拆壳接 SWD），所以**默认只允许本机**。

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{ConnectInfo, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use tracing::{info, warn};

use crate::{AppState, Hub};

/// PX4 版本查询的查询参数。
#[derive(Debug, Deserialize, Default)]
pub(crate) struct Px4Q {
    pub token: Option<String>,
    /// 不给就用当前链路上飞控报的 board_id（与 ArduPilot 的 board_id 同一套）
    pub board_id: Option<u32>,
}

/// PX4 releases 的本地缓存有效期：GitHub 未认证只有 60 次/时，6 小时足够。
const PX4_CACHE_SECS: u64 = 6 * 3600;

/// 拉 GitHub releases（优先本地缓存）。
fn px4_releases(cache: &std::path::Path) -> Result<Value, String> {
    use std::time::{Duration, SystemTime};
    if let Ok(md) = std::fs::metadata(cache)
        && let Ok(t) = md.modified()
        && SystemTime::now()
            .duration_since(t)
            .is_ok_and(|d| d < Duration::from_secs(PX4_CACHE_SECS))
        && let Ok(txt) = std::fs::read_to_string(cache)
        && let Ok(v) = serde_json::from_str::<Value>(&txt)
    {
        return Ok(v);
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(12)))
        .timeout_recv_response(Some(Duration::from_secs(20)))
        .timeout_recv_body(Some(Duration::from_secs(60)))
        .build()
        .into();
    let txt = agent
        .get(firmware::px4_index::RELEASES_URL)
        .header("User-Agent", "rgcs")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| i18n::tr!("be.srv_http.firmware.px4_fetch_releases_failed", "error" => e))?
        .into_body()
        .read_to_string()
        .map_err(|e| i18n::tr!("be.srv_http.firmware.px4_read_releases_failed", "error" => e))?;
    let v: Value = serde_json::from_str(&txt)
        .map_err(|e| i18n::tr!("be.srv_http.firmware.px4_releases_invalid_json", "error" => e))?;
    let _ = std::fs::write(cache, &txt);
    Ok(v)
}

/// 从当前飞控身份里取 board_id（board_version 高 16 位，ArduPilot 与 PX4 同一套编号）。
fn board_id_of(hub: &std::sync::Arc<Hub>) -> Option<u32> {
    let v = hub.vehicle_info()?;
    let bv = v.get("board_version")?.as_u64()? as u32;
    let id = (bv >> 16) & 0xffff;
    (id != 0).then_some(id)
}

/// GET /firmware/px4?board_id=56 —— PX4 官方可刷版本（GitHub Releases）。
///
/// 与 ArduPilot 的 /firmware/manifest 是同一层：只给「有哪些可下」，
/// 真正的下载与刷写仍走 /firmware/download 与 /firmware/flash。
/// 板名映射查不到时不猜，返回 ok:false 与明确原因。
pub(crate) async fn px4_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<Px4Q>,
    State(st): State<AppState>,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    let Some(fw) = st.fw.clone() else {
        return no_service();
    };
    let board_id = q.board_id.or_else(|| board_id_of(&st.hub));
    let Some(board_id) = board_id else {
        return Json(json!({
            "ok": false,
            "error": i18n::tr!("be.srv_http.firmware.board_id_unknown")
        }))
        .into_response();
    };
    let Some(prefix) = firmware::px4_index::board_prefix(board_id) else {
        return Json(json!({
            "ok": false,
            "board_id": board_id,
            "error": i18n::tr!("be.srv_http.firmware.px4_board_not_found", "board_id" => board_id)
        }))
        .into_response();
    };
    let cache = fw
        .service
        .downloader()
        .cache_dir()
        .join("px4-releases.json");
    let prefix_owned = prefix.to_string();
    let out = i18n::blocking(move || {
        let v = px4_releases(&cache)?;
        Ok::<_, String>(firmware::px4_index::candidates(&v, &prefix_owned, 12))
    })
    .await;
    match out {
        Ok(Ok(list)) => {
            let versions: Vec<Value> = list
                .iter()
                .map(|c| {
                    json!({
                        "tag": c.tag,
                        "channel": c.channel,
                        "asset": c.asset,
                        "url": c.url,
                        "size": c.size,
                        "published": c.published,
                    })
                })
                .collect();
            Json(json!({
                "ok": true,
                "board_id": board_id,
                "board_name": prefix,
                "versions": versions,
            }))
            .into_response()
        }
        Ok(Err(e)) => Json(json!({"ok": false, "board_id": board_id, "error": e})).into_response(),
        Err(e) => {
            Json(json!({"ok": false, "error": i18n::tr!("be.srv_http.firmware.px4_index_task_failed", "error" => e)})).into_response()
        }
    }
}
#[derive(Debug, Deserialize, Default)]
pub(crate) struct TokenQ {
    pub token: Option<String>,
}

/// `want` = 服务端配置的 token（None = 未启用鉴权），`given` = 请求里带的。
///
/// 语义刻意是「回环永远放行」：本地开发者不该为了刷一次固件去配 token；
/// 而局域网来源必须凭 token —— 「能连上」不等于「允许刷固件」。
fn authed(addr: &SocketAddr, want: Option<&str>, given: Option<&str>) -> bool {
    if addr.ip().is_loopback() {
        return true;
    }
    match want {
        None => false,
        Some(w) => given == Some(w),
    }
}

fn forbidden() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({"ok": false, "error": i18n::tr!("be.srv_http.firmware.forbidden")})),
    )
        .into_response()
}

fn no_service() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({"ok": false, "error": i18n::tr!("be.srv_http.firmware.service_disabled")})),
    )
        .into_response()
}

/// `GET /firmware/status`
pub(crate) async fn status_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<TokenQ>,
    State(st): State<AppState>,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    let Some(fw) = &st.fw else {
        return no_service();
    };
    let mut body = fw.service.status_json();
    if let Some(obj) = body.as_object_mut() {
        obj.insert("ok".into(), json!(true));
        obj.insert("ports".into(), json!(ports_json()));
        obj.insert(
            "link".into(),
            json!({ "phase": st.hub.link_phase(), "endpoint": st.hub.link_endpoint() }),
        );
        let m = fw.manifest();
        obj.insert(
            "manifest".into(),
            json!({
                "loaded": m.is_some(),
                "entries": m.as_ref().map(|x| x.len()).unwrap_or(0),
                "fetched_unix": m.as_ref().map(|x| x.fetched_unix).unwrap_or(0),
                "url": fw.manifest_url,
            }),
        );
    }
    Json(body).into_response()
}

/// 本机串口（带描述与 USB 标记）。与 WS 的 `serial.ports` 同源，
/// 但这里是 REST —— 刷写面板不需要为此单独走一条 WS 请求。
pub(crate) fn ports_json() -> Vec<Value> {
    #[allow(unused_mut)]
    let mut out: Vec<Value> = transport::list_serial_ports()
        .into_iter()
        .map(|p| json!({"name": p.name, "desc": p.desc, "kind": p.kind}))
        .collect();
    // Android：没有 /dev/tty 可枚举，USB 由壳层的独占通道暴露（见 UsbSerialBridge.kt
    // 的 startFlashServer）。把它当成一个"USB 串口"报给前端，前端的串口下拉、
    // 刷写按钮、自动选端口全都不用改。
    #[cfg(target_os = "android")]
    out.push(json!({
        "name": "tcp:127.0.0.1:14551",
        "desc": i18n::tr!("be.srv_http.firmware.android_usb_desc"),
        "kind": "usb"
    }));
    out
}

/// `GET /firmware/ports`
pub(crate) async fn ports_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<TokenQ>,
    State(st): State<AppState>,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    Json(json!({"ok": true, "ports": ports_json()})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct DownloadReq {
    pub url: String,
}

/// `POST /firmware/download` —— 立刻返回，进度走 `firmware.progress`。
pub(crate) async fn download_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<TokenQ>,
    State(st): State<AppState>,
    Json(req): Json<DownloadReq>,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    let Some(fw) = st.fw.clone() else {
        return no_service();
    };
    if !req.url.starts_with("http://") && !req.url.starts_with("https://") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": i18n::tr!("be.srv_http.firmware.url_must_be_http")})),
        )
            .into_response();
    }
    let hub = st.hub.clone();
    let url = req.url.clone();
    tokio::spawn(async move {
        match fw.service.download(&url).await {
            Ok(d) => hub.broadcast_control(
                json!({
                    "type": "firmware.downloaded",
                    "ok": true,
                    "path": d.path.display().to_string(),
                    "bytes": d.bytes,
                    "from_cache": d.from_cache,
                    "source": d.source,
                    "url": d.url,
                    "elapsed_ms": d.elapsed_ms,
                })
                .to_string(),
            ),
            Err(e) => hub.broadcast_control(
                json!({"type": "firmware.error", "code": "download_failed", "message": e.to_string()})
                    .to_string(),
            ),
        }
    });
    Json(json!({"ok": true, "started": true})).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct FlashReq {
    /// 串口名。缺省 = 当前链路的串口（从 `serial:COM7:57600` 里取）
    pub port: Option<String>,
    pub baud: Option<u32>,
    /// 固件文件（缓存路径或本机绝对路径）
    pub file: String,
    pub board_id: Option<u32>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub full_erase: bool,
    /// 刷完是否把链路连回来（默认 true）
    #[serde(default = "default_true")]
    pub restore_link: bool,
    /// 断开链路**之前**先让飞控重启进 bootloader（MAV_CMD 246, param1=3）。
    ///
    /// 默认 false，但界面上默认勾选：飞控在正常运行时要靠这条命令才能进 bootloader，
    /// 否则用户得手动按 BOOT 键或拔插 USB。链路不是 MAVLink（回放模式）时自动跳过。
    #[serde(default)]
    pub reboot_to_bootloader: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub(crate) struct IdentifyReq {
    pub port: String,
    /// bootloader 的波特率；USB CDC 无所谓，默认 115200
    #[serde(default)]
    pub baud: Option<u32>,
    /// 先请飞控自己跳进 bootloader（发 MAV_CMD 246 param1=3）。
    /// 默认 true：飞控正常运行着固件时，USB 上永远是 MAVLink 流，握手不可能成功。
    #[serde(default = "default_true")]
    pub enter_bootloader: bool,
}

/// `POST /firmware/identify` —— **只读**识别：问 bootloader 它是谁。
///
/// 只发 `GET_SYNC` + `GET_DEVICE`，**一个字节都不写 flash**。
/// 它的用途是先把"独占通道 + bootloader 握手"这条链验证通，再去开写；
/// 手机（Android）上这就是唯一能验证的方式 —— 那边没有 /dev/tty 可试。
pub(crate) async fn identify_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<TokenQ>,
    State(st): State<AppState>,
    Json(req): Json<IdentifyReq>,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    let port = req.port.trim().to_string();
    if port.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(
                json!({"ok": false, "error": i18n::tr!("be.srv_http.firmware.port_not_specified")}),
            ),
        )
            .into_response();
    }
    let baud = req.baud.unwrap_or(115200);

    // ---- 先请飞控进 bootloader ----
    //
    // 顺序照抄 flash_handler：**必须在断开链路之前发**，因为这条命令要走那条
    // 还活着的 MAVLink 链路。发完等 1.5 s（够上车、也够飞控准备重启），再断链，
    // 让 USB 端点空出来给独占通道。
    let mut hint = String::new();
    if req.enter_bootloader {
        let hub = st.hub.clone();
        let link_ep = hub.link_endpoint();
        if !link_ep.is_empty() {
            match hub.submit_command(246, [3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]) {
                Ok(_) => {
                    info!(
                        "identify: requested the flight controller to reboot into the bootloader (246 param1=3)"
                    );
                    hint = i18n::tr!("be.srv_http.firmware.bootloader_requested");
                }
                Err(e) => warn!(
                    error = e,
                    "identify: cannot request bootloader entry; falling back to a direct handshake"
                ),
            }
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            let _ = hub.disconnect_link();
            for _ in 0..60 {
                if !matches!(hub.link_phase(), "connected" | "connecting") {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    }
    let p = port.clone();
    let res = i18n::blocking(move || -> Result<serde_json::Value, String> {
        // **45 秒窗口内反复试**：飞控进 bootloader 时 USB 会重新枚举成一个新设备，
        // Android 会为它弹一次系统授权框（"允许 rgcs 访问 PX4 FMU v6C 吗？"）。
        // 用户点确定之前，本地刷写通道根本没在监听（connect 被拒），握手窗口一过就永远失败。
        // 所以这里不能只试一次：等到用户授权完，链自然就通了。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
        // 初值不会被读到（循环里每条路径都先赋值），所以别写 "没有尝试" —— clippy 会指出这一点
        let mut last_err: String;
        loop {
            match firmware::port::open(&p, baud) {
                Ok(io) => {
                    let mut bl = firmware::Bootloader::new(io);
                    match bl.sync(4) {
                        Ok(()) => {
                            let info =
                                bl.identify()
                                .map_err(|e| i18n::tr!("be.srv_http.firmware.get_device_failed", "error" => e))?;
                            return Ok(json!({
                                "board_id": info.board_id,
                                "board_rev": info.board_rev,
                                "bl_rev": info.bl_rev,
                                "flash_size": info.flash_size,
                            }));
                        }
                        Err(e) => last_err = i18n::tr!("be.srv_http.firmware.no_bootloader_reply", "error" => e),
                    }
                }
                Err(e) => last_err = e,
            }
            if std::time::Instant::now() >= deadline {
                return Err(i18n::tr!(
                    "be.srv_http.firmware.bootloader_timeout",
                    "last_error" => last_err
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(600));
        }
    })
    .await;
    match res {
        Ok(Ok(v)) => {
            Json(json!({"ok": true, "port": port, "info": v, "hint": hint})).into_response()
        }
        Ok(Err(e)) => {
            Json(json!({"ok": false, "port": port, "error": e, "hint": hint})).into_response()
        }
        Err(e) => Json(json!({
            "ok": false,
            "error": i18n::tr!("be.srv_http.common.task_failed", "error" => e)
        }))
        .into_response(),
    }
}

/// 从 `serial:COM7:57600` 里取出 `(port, baud)`。
pub(crate) fn serial_from_endpoint(ep: &str) -> Option<(String, u32)> {
    let rest = ep.strip_prefix("serial:")?;
    let (port, baud) = rest.rsplit_once(':')?;
    let baud = baud.parse().ok()?;
    Some((port.to_string(), baud))
}

/// `POST /firmware/flash`
pub(crate) async fn flash_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<TokenQ>,
    State(st): State<AppState>,
    Json(req): Json<FlashReq>,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    let Some(fw) = st.fw.clone() else {
        return no_service();
    };
    // ---- 端口：显式给的优先，否则用链路端点的 ----
    let link_ep = st.hub.link_endpoint();
    let (port, baud) = match req.port.clone() {
        Some(p) => (p, req.baud.unwrap_or(115200)),
        None => match serial_from_endpoint(&link_ep) {
            Some((p, b)) => (p, req.baud.unwrap_or(b)),
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "ok": false,
                        "error": i18n::tr!("be.srv_http.firmware.serial_endpoint_not_given")
                    })),
                )
                    .into_response();
            }
        },
    };
    // 刷写期间必须独占串口：先断开链路
    let hub: Arc<Hub> = st.hub.clone();
    let restore = req.restore_link;
    let reboot_to_bl = req.reboot_to_bootloader;
    let flash_req = firmware::FlashRequest {
        port: port.clone(),
        baud,
        file: std::path::PathBuf::from(&req.file),
        board_id: req.board_id,
        force: req.force,
        full_erase: req.full_erase,
    };
    info!(port = %port, baud, file = %req.file, force = req.force, "starting flash");
    tokio::spawn(async move {
        // ---- 先请飞控自己跳进 bootloader（刷固件的第一半）----
        //
        // 顺序很重要：必须在断开链路**之前**发 —— 这条命令要走那条还活着的 MAVLink 链路。
        // 发完等 1.5 s：够命令上链路，也够飞控准备重启（ArduPilot 会先 ACK 再重启）。
        if reboot_to_bl && !link_ep.is_empty() {
            match hub.submit_command(246, [3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]) {
                Ok(id) => info!(
                    id,
                    "requested the flight controller to reboot into the bootloader (246 param1=3)"
                ),
                Err(e) => warn!(
                    error = e,
                    "cannot request bootloader entry (the link does not support it); falling back to a direct handshake -- you may need to press the BOOT button manually"
                ),
            }
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
        if !link_ep.is_empty() {
            if let Err(e) = hub.disconnect_link() {
                warn!(
                    error = e,
                    "failed to disconnect the link; continuing to flash (it may still be busy)"
                );
            }
            // 等读线程真的松手。轮询而不是 sleep 固定值：
            // 串口释放是异步的，快了会撞 Access denied，慢了白等。
            for _ in 0..60 {
                if !matches!(hub.link_phase(), "connected" | "connecting") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            hub.set_link_phase("firmware", &link_ep);
        }
        let res = fw.service.flash(flash_req).await;
        match &res {
            Ok(r) => hub.broadcast_control(
                json!({"type": "firmware.result", "ok": true, "report": r}).to_string(),
            ),
            Err(e) => hub.broadcast_control(
                json!({"type": "firmware.result", "ok": false, "code": "flash_failed", "message": e.to_string()})
                    .to_string(),
            ),
        }
        // 连回来：刷写完成后飞控要重新枚举 USB，COM 号可能变，
        // 所以这里给的是原端点；连不上是常态，让 supervisor 自己退避重试。
        if restore && !link_ep.is_empty() {
            let _ = hub.switch_link(link_ep);
        }
    });
    Json(json!({"ok": true, "started": true, "port": port, "baud": baud})).into_response()
}

/// `POST /firmware/upload?name=<文件名>` —— 把本机选的 `.apj` 交给后端。
///
/// **为什么需要**：浏览器拿不到本地文件的真实路径（`File.path` 不存在，
/// Web 端只能拿到 File 对象）。而刷写必须要一个后端能打开的路径，
/// 所以只能把字节传过来，落到缓存目录再由 `/firmware/flash` 引用。
///
/// 原始字节而不是 multipart：与 `POST /logs/import` 同一套理由，
/// 浏览器直接 `fetch(file)` 就能发，不需要 boundary。
pub(crate) async fn upload_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<UploadQ>,
    State(st): State<AppState>,
    body: axum::body::Bytes,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    let Some(fw) = &st.fw else {
        return no_service();
    };
    if body.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": i18n::tr!("be.srv_http.firmware.file_empty")})),
        )
            .into_response();
    }
    // 只取最后一段文件名，且限制扩展名 —— 不能让请求决定写哪个路径
    let raw = q.name.clone().unwrap_or_else(|| "upload.apj".into());
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("upload.apj");
    let ext = std::path::Path::new(base)
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "apj" | "px4" | "bin" | "hex") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": i18n::tr!("be.srv_http.firmware.unsupported_file_ext")})),
        )
            .into_response();
    }
    let safe: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let path = fw
        .service
        .downloader()
        .cache_dir()
        .join(format!("upload-{safe}"));
    if let Err(e) = std::fs::write(&path, &body) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "error": i18n::tr!("be.srv_http.common.write_file_failed", "error" => e)})),
        )
            .into_response();
    }
    info!(path = %path.display(), bytes = body.len(), "firmware uploaded to the cache directory");
    Json(json!({"ok": true, "path": path.display().to_string(), "bytes": body.len()}))
        .into_response()
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct UploadQ {
    pub token: Option<String>,
    pub name: Option<String>,
}

/// `POST /firmware/cancel`
pub(crate) async fn cancel_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<TokenQ>,
    State(st): State<AppState>,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    let Some(fw) = &st.fw else {
        return no_service();
    };
    fw.service.cancel();
    Json(json!({"ok": true, "cancelling": true})).into_response()
}

/// `GET /firmware/manifest?vehicle=&platform=&q=` —— 板子列表 / 版本列表
pub(crate) async fn manifest_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<ManifestQ>,
    State(st): State<AppState>,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    let Some(fw) = &st.fw else {
        return no_service();
    };
    let Some(m) = fw.manifest() else {
        return Json(
            json!({"ok": true, "loaded": false, "vehicles": [], "platforms": [], "entries": []}),
        )
        .into_response();
    };
    let platforms = if let Some(v) = &q.vehicle {
        m.platforms(v)
    } else {
        Vec::new()
    };
    let mut entries: Vec<Value> = Vec::new();
    let needle = q.q.as_deref().map(|s| s.to_ascii_lowercase());
    if let Some(n) = &needle
        && q.vehicle.is_none()
    {
        // 跨机型的模糊检索：几百块板子里找 `MatekF405`，靠下拉翻不动
        let mut list: Vec<&firmware::ManifestEntry> = m
            .entries
            .iter()
            .filter(|e| e.latest && e.is_apj())
            .filter(|e| {
                e.platform.to_ascii_lowercase().contains(n.as_str())
                    || e.brand_name.to_ascii_lowercase().contains(n.as_str())
                    || e.vehicletype.to_ascii_lowercase().contains(n.as_str())
            })
            .collect();
        list.sort_by(|a, b| a.platform.cmp(&b.platform));
        for e in list.iter().take(200) {
            entries.push(json!({
                "board_id": e.board_id,
                "url": e.url,
                "platform": e.platform,
                "vehicletype": e.vehicletype,
                "version": e.version,
                "latest": e.latest,
                "brand_name": e.brand_name,
                "label": e.label(),
                "usb_ids": e.usb_ids,
            }));
        }
    }
    if let Some(v) = &q.vehicle {
        let mut list: Vec<&firmware::ManifestEntry> = m
            .entries
            .iter()
            .filter(|e| e.vehicletype.eq_ignore_ascii_case(v) && e.is_apj())
            .filter(|e| match &q.platform {
                Some(p) => e.platform.eq_ignore_ascii_case(p),
                // 没给平台时只列「当前发布版本」，否则一块板子能刷出几十行历史版本
                None => e.latest,
            })
            .collect();
        list.sort_by(|a, b| b.latest.cmp(&a.latest).then(b.version.cmp(&a.version)));
        for e in list.iter().take(500) {
            entries.push(json!({
                "board_id": e.board_id,
                "url": e.url,
                "platform": e.platform,
                "vehicletype": e.vehicletype,
                "version": e.version,
                "latest": e.latest,
                "brand_name": e.brand_name,
                "label": e.label(),
                "usb_ids": e.usb_ids,
            }));
        }
    }
    Json(json!({
        "ok": true,
        "loaded": true,
        "entries_total": m.len(),
        "fetched_unix": m.fetched_unix,
        "vehicles": m.vehicles(),
        "platforms": platforms,
        "entries": entries,
    }))
    .into_response()
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct ManifestQ {
    pub token: Option<String>,
    pub vehicle: Option<String>,
    pub platform: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
}

/// `POST /firmware/manifest/refresh` —— 重新下载官方索引。
pub(crate) async fn manifest_refresh_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<TokenQ>,
    State(st): State<AppState>,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    let Some(fw) = st.fw.clone() else {
        return no_service();
    };
    let hub = st.hub.clone();
    tokio::spawn(async move {
        hub.broadcast_control(json!({"type": "firmware.manifest", "state": "loading"}).to_string());
        let url = fw.manifest_url.clone();
        let out = i18n::blocking(move || -> Result<(usize, u64), String> {
            let dl = fw.service.downloader().clone();
            let mut sink = |_: u64, _: u64| {};
            let no_cancel = || false;
            let d = dl
                .fetch(&url, &mut sink, &no_cancel)
                .map_err(|e| e.to_string())?;
            // 官方是 .gz；但我们自己缓存过的可能是明文（见 firmware::Manifest::to_json 的注释）
            let raw = std::fs::read(&d.path).map_err(|e| e.to_string())?;
            let m = firmware::Manifest::parse_gz(&raw)
                .or_else(|_| firmware::Manifest::from_path(&d.path))?;
            let n = m.len();
            let unix = m.fetched_unix;
            fw.set_manifest(m);
            Ok((n, unix))
        })
        .await;
        match out {
            Ok(Ok((n, unix))) => hub.broadcast_control(
                json!({"type": "firmware.manifest", "state": "ready", "entries": n, "fetched_unix": unix})
                    .to_string(),
            ),
            Ok(Err(e)) => hub.broadcast_control(
                json!({"type": "firmware.manifest", "state": "failed", "message": e}).to_string(),
            ),
            Err(e) => hub.broadcast_control(
                json!({"type": "firmware.manifest", "state": "failed", "message": e.to_string()})
                    .to_string(),
            ),
        }
    });
    Json(json!({"ok": true, "started": true})).into_response()
}

// ============================================================================
// 原生 USB DFU（proto/firmware.md §8）
// ----------------------------------------------------------------------------
// 与串口刷写（/firmware/flash）的关系：
//   * 鉴权相同：回环来源放行，非回环必须带 ?token=；
//   * 不走串口、不断开 MAVLink 链路；DFU 走 USB 控制传输；
//   * busy / cancel 独立：/firmware/cancel 只取消串口任务，DFU 用 /firmware/dfu/cancel；
//   * 进度复用 firmware.progress（StageEvent），结果复用 firmware.result，
//     成功时 report.transport = "dfu"，失败 code = dfu_failed / dfu_cancelled / dfu_busy。
// ============================================================================

/// `GET /firmware/dfu/devices` —— 枚举本机 USB DFU 接口（Runtime 与 DFU 模式都列出）。
///
/// 没发现设备是**成功**（`ok:true, devices:[]` + `hint`），不是错误；只有枚举本身失败才
/// `ok:false`（例如平台不支持或 USB 后端未编译）。
pub(crate) async fn dfu_devices_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<TokenQ>,
    State(st): State<AppState>,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    if st.fw.is_none() {
        return no_service();
    }
    let out = i18n::blocking(firmware::dfu_service::list_dfu_devices).await;
    let usb_available = firmware::dfu_service::usb_available();
    match out {
        Ok(Ok(devices)) => {
            let hint = if devices.is_empty() {
                i18n::tr!("be.srv_http.firmware.dfu_no_device_hint")
            } else {
                String::new()
            };
            Json(json!({
                "ok": true,
                "usb_available": usb_available,
                "devices": devices,
                "hint": hint,
            }))
            .into_response()
        }
        Ok(Err(e)) => Json(json!({
            "ok": false,
            "usb_available": usb_available,
            "devices": [],
            "error": e.to_string(),
        }))
        .into_response(),
        Err(e) => Json(json!({
            "ok": false,
            "usb_available": usb_available,
            "devices": [],
            "error": i18n::tr!("be.srv_http.firmware.dfu_enum_task_failed", "error" => e),
        }))
        .into_response(),
    }
}

/// `GET /firmware/dfu/status` —— 当前 DFU 任务阶段/进度/取消位/最近成功报告。
pub(crate) async fn dfu_status_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<TokenQ>,
    State(st): State<AppState>,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    if st.fw.is_none() {
        return no_service();
    }
    let mut body = st.dfu.status_json();
    if let Some(obj) = body.as_object_mut() {
        obj.insert("ok".into(), json!(true));
    }
    Json(body).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct DfuFlashReq {
    /// bootloader 镜像：本机 `.bin` / `.hex` 路径，或 `/firmware/upload` 返回的缓存路径。
    pub file: String,
    /// `GET /firmware/dfu/devices` 返回的 id；缺省 = 第一个 DFU 模式设备。
    #[serde(default)]
    pub device_id: Option<String>,
    /// DfuSe 起始地址覆盖（缺省：HEX 自带地址合法则用之，否则第一个可写段）。
    #[serde(default)]
    pub start_address: Option<u32>,
    /// 写完后 UPLOAD 回读逐字节校验（默认 true）。
    #[serde(default = "default_true")]
    pub verify: bool,
    /// 写完后发送 manifest 离开 DFU / 复位（默认 true）。
    #[serde(default = "default_true")]
    pub leave: bool,
}

/// `POST /firmware/dfu/flash` —— 开始 USB DFU 刷写；立刻返回，进度/结果走 WS。
///
/// 文件校验（存在、扩展名 `.bin`/`.hex`）在启动前同步做，返回 400；
/// 设备打开失败（未发现 DFU 设备、Runtime 模式、WinUSB/权限问题）走 `firmware.result` 的
/// `dfu_failed` 帧，message 是中文可操作提示。
pub(crate) async fn dfu_flash_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<TokenQ>,
    State(st): State<AppState>,
    Json(req): Json<DfuFlashReq>,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    if st.fw.is_none() {
        return no_service();
    }
    let file = req.file.trim().to_string();
    if file.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": i18n::tr!("be.srv_http.firmware.dfu_bootloader_path_missing")})),
        )
            .into_response();
    }
    let path = std::path::PathBuf::from(&file);
    if !path.is_file() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": i18n::tr!("be.srv_http.firmware.dfu_bootloader_file_missing", "file" => file)})),
        )
            .into_response();
    }
    let ext = path
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "bin" | "hex" | "ihx") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": i18n::tr!("be.srv_http.firmware.dfu_bad_bootloader_ext", "ext" => ext)
            })),
        )
            .into_response();
    }
    if st.dfu.is_busy() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"ok": false, "error": i18n::tr!("be.srv_http.firmware.dfu_task_busy")})),
        )
            .into_response();
    }
    let freq = firmware::DfuFlashRequest {
        file: path,
        device_id: req.device_id.clone(),
        start_address: req.start_address,
        verify: req.verify,
        leave: req.leave,
    };
    let mgr = st.dfu.clone();
    let hub = st.hub.clone();
    info!(file = %file, device = ?req.device_id, verify = req.verify, leave = req.leave, "starting USB DFU flashing");
    tokio::spawn(async move {
        let res = mgr.flash(freq).await;
        match &res {
            Ok(rep) => hub.broadcast_control(
                json!({"type": "firmware.result", "ok": true, "report": rep}).to_string(),
            ),
            Err(e) => {
                let code = match e {
                    firmware::DfuError::Cancelled => "dfu_cancelled",
                    firmware::DfuError::Busy(_) => "dfu_busy",
                    _ => "dfu_failed",
                };
                hub.broadcast_control(
                    json!({"type": "firmware.result", "ok": false, "code": code, "message": e.to_string()}).to_string(),
                );
            }
        }
    });
    Json(json!({"ok": true, "started": true, "file": file})).into_response()
}

/// `POST /firmware/dfu/cancel` —— 置 DFU 取消位；在下一个扇区/块边界生效，且不执行 manifest。
pub(crate) async fn dfu_cancel_handler(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Query(q): Query<TokenQ>,
    State(st): State<AppState>,
) -> Response {
    if !authed(&addr, st.token.as_deref(), q.token.as_deref()) {
        return forbidden();
    }
    if st.fw.is_none() {
        return no_service();
    }
    st.dfu.cancel();
    Json(json!({"ok": true, "cancelling": true, "busy": st.dfu.is_busy()})).into_response()
}
