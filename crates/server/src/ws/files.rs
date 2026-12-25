//! 应用数据文件管理（`files.*`，proto/files.md）与日志文件重命名（`log.rename`）。
//!
//! 来源：`crates/server/src/lib.rs` 原 L381–L391（`open_log_name`）与
//! L1854–L1931。全部走白名单根目录 + `spawn_blocking`；`open_log_name` 的结果传给
//! FileStore，用来拒绝删除/重命名/清理“当前正在解析的日志”。

use axum::extract::ws::WebSocket;
use serde_json::{Value, json};

use super::session::{ClientSession, Closed, send_value};
use crate::AppState;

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

pub(super) async fn handle(
    sess: &mut ClientSession,
    socket: &mut WebSocket,
    v: &Value,
) -> Result<(), Closed> {
    match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
        // ---- 日志文件重命名（proto/log.md）：仅本机日志目录；正在解析的不可改 ----
        "log.rename" => {
            let from = v
                .get("from")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let to = v
                .get("to")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let store = sess.st.files.clone();
            let open = open_log_name(&sess.st);
            let res = i18n::blocking(move || {
                store.rename(crate::files_ws::ROOT_LOGS, &from, &to, open.as_deref())
            })
            .await;
            let out = match res {
                Ok(Ok(v)) => json!({"type":"log.renamed","from": v["from"], "to": v["to"]}),
                Ok(Err((c, m))) => {
                    let code = match c {
                        404 => "not_found",
                        409 => "conflict",
                        _ => "bad_request",
                    };
                    json!({"type":"log.error","code": code, "message": m})
                }
                Err(_) => {
                    json!({"type":"log.error","code":"internal","message": i18n::tr!("be.srv_http.files.rename_task_failed")})
                }
            };
            send_value(socket, &out).await?;
        }
        // ---- 应用数据文件管理（proto/files.md，全部走白名单根目录 + 阻塞线程）----
        "files.list" => {
            let store = sess.st.files.clone();
            let open = open_log_name(&sess.st);
            let out = i18n::blocking(move || store.list(open.as_deref()))
                .await
                .unwrap_or_else(|_| json!({"type":"files.error","code":"internal","message": i18n::tr!("be.srv_http.files.list_task_failed")}));
            send_value(socket, &out).await?;
        }
        "files.delete" => {
            let root = v
                .get("root")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let names: Vec<String> = v
                .get("names")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let store = sess.st.files.clone();
            let open = open_log_name(&sess.st);
            let out = i18n::blocking(move || store.delete(&root, &names, open.as_deref()))
                .await
                .unwrap_or_else(
                    |_| json!({"type":"files.error","code":"internal","message": i18n::tr!("be.srv_http.files.delete_task_failed")}),
                );
            send_value(socket, &out).await?;
        }
        "files.clean" => {
            let root = v
                .get("root")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let days = v
                .get("days")
                .and_then(|x| x.as_u64())
                .unwrap_or(0)
                .min(3650) as u32;
            let store = sess.st.files.clone();
            let open = open_log_name(&sess.st);
            let res = i18n::blocking(move || store.clean(&root, days, open.as_deref())).await;
            let out = match res {
                Ok(Ok(f)) => f,
                Ok(Err((_, m))) => json!({"type":"files.error","code":"bad_request","message": m}),
                Err(_) => {
                    json!({"type":"files.error","code":"internal","message": i18n::tr!("be.srv_http.files.clean_task_failed")})
                }
            };
            send_value(socket, &out).await?;
        }
        "files.rename" => {
            let root = v
                .get("root")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let from = v
                .get("from")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let to = v
                .get("to")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let store = sess.st.files.clone();
            let open = open_log_name(&sess.st);
            let res =
                i18n::blocking(move || store.rename(&root, &from, &to, open.as_deref())).await;
            let out = match res {
                Ok(Ok(f)) => f,
                Ok(Err((c, m))) => {
                    let code = match c {
                        404 => "not_found",
                        409 => "conflict",
                        _ => "bad_request",
                    };
                    json!({"type":"files.error","code": code, "message": m})
                }
                Err(_) => {
                    json!({"type":"files.error","code":"internal","message": i18n::tr!("be.srv_http.files.rename_task_failed")})
                }
            };
            send_value(socket, &out).await?;
        }
        _ => {}
    }
    Ok(())
}
