//! 任务传输 / 集结点 / 多边形围栏 / 机载日志下载：把客户端命令提交给 Hub 通道，
//! 成功不回即时 ack（结果/进度由 gcsd 链路任务以控制帧广播），失败回对应 `*.error`。
//!
//! 来源：`crates/server/src/lib.rs` 原 L2469–L2548（mission.download/current/upload、
//! rally.*、fence.polygon.*）与 L2211–L2246（log.remote.*）。

use axum::extract::ws::WebSocket;
use serde_json::{Value, json};

use super::session::{ClientSession, Closed, send_value};

pub(super) async fn handle(
    sess: &mut ClientSession,
    socket: &mut WebSocket,
    v: &Value,
) -> Result<(), Closed> {
    match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
        // ---- 任务（阶段 3）----
        "mission.download" | "mission.current" | "mission.upload" => {
            let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
            let cmd = match kind {
                "mission.download" => crate::mission_cmd::MissionCmd::Download,
                "mission.upload" => match crate::mission_cmd::parse_items(v) {
                    Ok(items) => crate::mission_cmd::MissionCmd::Upload(items),
                    Err(e) => {
                        let out = json!({"type":"mission.error","code":"bad_request","message":e});
                        send_value(socket, &out).await?;
                        return Ok(());
                    }
                },
                _ => crate::mission_cmd::MissionCmd::Current,
            };
            if let Err(code) = sess.st.hub.submit_mission(cmd) {
                let msg = match code.as_str() {
                    "busy" => i18n::tr!("be.srv_http.plan.mission_busy"),
                    "not_supported" => i18n::tr!("be.srv_http.plan.mission_not_supported"),
                    _ => i18n::tr!("be.srv_http.plan.cannot_execute"),
                };
                let out = json!({"type":"mission.error","code":code,"message":msg});
                send_value(socket, &out).await?;
            }
        }
        // ---- 集结点（proto/rally.md）----
        "rally.get" | "rally.upload" | "rally.clear" => {
            let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
            let cmd = match kind {
                "rally.get" => crate::rally_cmd::RallyCmd::Download,
                "rally.clear" => crate::rally_cmd::RallyCmd::Clear,
                _ => match crate::rally_cmd::parse_points(v) {
                    Ok(points) => crate::rally_cmd::RallyCmd::Upload(points),
                    Err(e) => {
                        let out = json!({"type":"rally.error","code":"bad_request","message":e});
                        send_value(socket, &out).await?;
                        return Ok(());
                    }
                },
            };
            if let Err(code) = sess.st.hub.submit_rally(cmd) {
                let msg = match code.as_str() {
                    "busy" => i18n::tr!("be.srv_http.plan.rally_busy"),
                    "not_supported" => i18n::tr!("be.srv_http.plan.not_live_link"),
                    _ => i18n::tr!("be.srv_http.plan.cannot_execute"),
                };
                let out = json!({"type":"rally.error","code":code,"message":msg});
                send_value(socket, &out).await?;
            }
        }
        // ---- 多边形围栏（proto/fence.md）----
        "fence.polygon.get" | "fence.polygon.set" | "fence.polygon.clear" => {
            let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
            let cmd = match kind {
                "fence.polygon.get" => crate::fence_cmd::FenceCmd::Download,
                "fence.polygon.clear" => crate::fence_cmd::FenceCmd::Clear,
                _ => match crate::fence_cmd::parse_polygon(v) {
                    Ok(fence) => crate::fence_cmd::FenceCmd::Set(fence),
                    Err(e) => {
                        let out = json!({"type":"fence.error","code":"bad_request","message":e});
                        send_value(socket, &out).await?;
                        return Ok(());
                    }
                },
            };
            if let Err(code) = sess.st.hub.submit_fence(cmd) {
                let msg = match code.as_str() {
                    "busy" => i18n::tr!("be.srv_http.plan.fence_busy"),
                    "not_supported" => i18n::tr!("be.srv_http.plan.not_live_link"),
                    _ => i18n::tr!("be.srv_http.plan.cannot_execute"),
                };
                let out = json!({"type":"fence.error","code":code,"message":msg});
                send_value(socket, &out).await?;
            }
        }
        // ---- 机载日志下载（LOG_REQUEST_* 那条协议）----
        //
        // 命令要交给**持有链路会话的一端**（gcsd 的链路任务）：
        // target_system 与 MAVLink 版本只有它知道。
        "log.remote.list" | "log.remote.download" | "log.remote.cancel" | "log.remote.erase" => {
            let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
            let cmd = match kind {
                "log.remote.list" => crate::log_remote::LogRemoteCmd::List,
                "log.remote.cancel" => crate::log_remote::LogRemoteCmd::Cancel,
                k => {
                    let id = v.get("id").and_then(|x| x.as_u64()).unwrap_or(u64::MAX);
                    if id > u64::from(u16::MAX) {
                        let out = json!({"type":"log.error","code":"not_found",
                            "message": i18n::tr!("be.srv_http.plan.invalid_log_id")});
                        send_value(socket, &out).await?;
                        return Ok(());
                    }
                    if k == "log.remote.erase" {
                        crate::log_remote::LogRemoteCmd::Erase { id: id as u16 }
                    } else {
                        crate::log_remote::LogRemoteCmd::Download { id: id as u16 }
                    }
                }
            };
            if let Err(code) = sess.st.hub.submit_log_remote(cmd) {
                let message = match code {
                    "busy" => i18n::tr!("be.srv_http.plan.log_busy"),
                    _ => i18n::tr!("be.srv_http.plan.log_replay_unsupported"),
                };
                let out = json!({"type":"log.error","code":code,"message":message});
                send_value(socket, &out).await?;
            }
        }
        _ => {}
    }
    Ok(())
}
