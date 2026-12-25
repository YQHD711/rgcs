//! `params.*` 参数控制帧（`proto/params.md`）：全走 JSON，不进二进制数据面。
//!
//! 来源：`crates/server/src/lib.rs` 原 L1248–L1403。它在全局鉴权闸门**之前**执行，
//! 因此未鉴权时回的是普通 JSON `{"type":"error","code":"auth_failed","message":"需要先发送 auth 帧"}`
//! （与其它帧走 `Frame::Error` 的完整提示不同）；`--no-params` 也在这里明确回 `params.error`。
//! `params.list` / `params.search` 会把 `ClientSession::params_subscribed` 置 true，
//! 使 1 Hz tick 追加 `params.progress` + `params.coverage`。

use axum::extract::ws::WebSocket;
use serde_json::{Value, json};
use tracing::info;

use super::session::{ClientSession, Closed, send_value};

pub(super) async fn handle(
    sess: &mut ClientSession,
    socket: &mut WebSocket,
    v: &Value,
) -> Result<(), Closed> {
    // 不在这里静默 continue：未鉴权的情况由这里统一回 auth_failed
    // （否则前端只看到"发了没反应"）。
    if !sess.authed {
        let out = json!({"type":"error","code":"auth_failed",
            "message": i18n::tr!("be.srv_ws.params.auth_required")});
        send_value(socket, &out).await?;
        return Ok(());
    }
    let Some(handle) = sess.st.params.clone() else {
        let err = crate::params_ws::error_frame(
            "bad_request",
            &i18n::tr!("be.srv_ws.params.channel_disabled"),
        );
        send_value(socket, &err).await?;
        return Ok(());
    };
    match crate::params_ws::parse_client_msg(v) {
        Err(e) => {
            let err = crate::params_ws::error_frame("bad_request", &e.message());
            send_value(socket, &err).await?;
        }
        Ok(None) => {
            let err = crate::params_ws::error_frame(
                "bad_request",
                &i18n::tr!("be.srv_ws.params.unknown_frame"),
            );
            send_value(socket, &err).await?;
        }
        Ok(Some(crate::params_ws::ParamClientMsg::List)) => {
            // 没拉全就顺手触发一次（gcsd 的链路任务消费这个请求位）。
            // 已经在拉的时候不重复触发：否则飞控会把列表从头再推一遍，
            // 前端进度条会莫名其妙归零。
            if handle.requires_all() && !handle.fetching() {
                handle.request_all();
            }
            sess.params_subscribed = true;
            if crate::params_ws::stream_list(socket, &handle)
                .await
                .is_err()
            {
                return Err(Closed);
            }
        }
        Ok(Some(crate::params_ws::ParamClientMsg::Search { q, limit })) => {
            sess.params_subscribed = true;
            if crate::params_ws::stream_search(socket, &handle, &q, limit)
                .await
                .is_err()
            {
                return Err(Closed);
            }
        }
        Ok(Some(crate::params_ws::ParamClientMsg::MetaUpdate { kind })) => {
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
            let dir = if dir.is_empty() {
                "data".to_string()
            } else {
                dir
            };
            let label = kind.label();
            info!(which = label, dir = %dir, "params.meta-update: starting download");
            let res = i18n::blocking(move || {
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
                        "metadata updated",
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
                    "error": i18n::tr!("be.srv_ws.params.task_failed", "e" => e),
                }),
            };
            send_value(socket, &reply).await?;
        }
        Ok(Some(crate::params_ws::ParamClientMsg::Set { name, value })) => {
            // 阶段 2：入队（**串行**执行，见 proto/params.md §6）。
            // 结果通过 params.ack 广播回来，用 id 对上。
            let reply = match sess.st.hub.submit_param_write(name.clone(), value) {
                Ok(id) => {
                    info!(id, name = %name, ?value, "parameter request queued");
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
                        "busy" => i18n::tr!("be.srv_ws.params.write_queue_full"),
                        "not_writable" => i18n::tr!("be.srv_ws.params.write_not_supported"),
                        _ => i18n::tr!("be.srv_ws.params.write_failed"),
                    };
                    crate::params_ws::error_frame(&code, &msg)
                }
            };
            send_value(socket, &reply).await?;
        }
    }
    Ok(())
}
