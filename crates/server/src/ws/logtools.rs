//! 原生日志分析通道（`domain-logtools`）：`log.list/delete/clean/open/qgc.list/qgc.open/`
//! `measure/series/track/params/close/analysis/analyze/analyze.cancel`。
//!
//! 来源：`crates/server/src/lib.rs` 原 L1932–L2206。
//!
//! * `#[cfg(not(feature = "domain-logtools"))]`：同一批 14 个类型统一回 `log.error`
//!   `not_supported`（“此发行版未包含日志分析功能（domain-logtools）”），而不是静默丢帧；
//! * `#[cfg(feature = "domain-logtools")]`：逐类型调用 `crate::log_ws`。
//!
//! `log.analyze` 的作业句柄在 `ClientSession::analysis_jobs`（req_id → cancel flag），进度/结果
//! 经 `analysis_tx` → select 的 `analysis_rx` 分支回到 WS；连接结束时由 `ClientSession::drop`
//! 把仍在 `analysis_jobs` 里的 cancel 标志置 true（`log.analyze.cancel` 语义不变）。

use axum::extract::ws::WebSocket;
use serde_json::{Value, json};

#[cfg(feature = "domain-logtools")]
use super::session::send_str;
use super::session::{ClientSession, Closed, send_value};

/// 非 `domain-logtools` 发行版：统一回 not_supported。
#[cfg(not(feature = "domain-logtools"))]
pub(super) async fn handle(
    _sess: &mut ClientSession,
    socket: &mut WebSocket,
    _v: &Value,
) -> Result<(), Closed> {
    let out = json!({
        "type": "log.error",
        "code": "not_supported",
        "message": i18n::tr!("be.srv_ws.logtools.not_supported"),
    });
    send_value(socket, &out).await
}

/// 启用 `domain-logtools`：14 个日志分析类型的定向应答。
#[cfg(feature = "domain-logtools")]
pub(super) async fn handle(
    sess: &mut ClientSession,
    socket: &mut WebSocket,
    v: &Value,
) -> Result<(), Closed> {
    match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
        "log.list" => {
            let out = crate::log_ws::list_files(&sess.st.log);
            send_value(socket, &out).await?;
        }
        // 删除日志文件。**这是唯一会真的删用户文件的帧**，
        // 所以参数校验与扩展名白名单都在 log_ws 里写死：
        // 默认删 app 日志目录（log_ws::delete_files，白名单 .bin/.ulg/.tlog/.mcap，
        // 响应形状不变）；可选 "source":"qgc" 删 QGroundControl/Logs 里显式选中的
        // .ulg/.bin 原文件（log_ws::delete_qgc_files，响应带 source:"qgc"）。
        // 两种都不允许删当前打开的日志；删除本身是 i/o，放阻塞线程。
        "log.delete" => {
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
            let log = sess.st.log.clone();
            let out = i18n::blocking(move || {
                if source == "qgc" {
                    crate::log_ws::delete_qgc_files(&log, &names)
                } else {
                    crate::log_ws::delete_files(&log, &names)
                }
            })
            .await
            .unwrap_or_else(|_| {
                serde_json::json!({"type":"log.error","code":"internal",
                    "message": i18n::tr!("be.srv_ws.logtools.delete_task_failed")})
            });
            send_value(socket, &out).await?;
        }
        // 按保留天数清理旧日志。`dry_run` 只列候选，让前端先确认。
        "log.clean" => {
            let days = v
                .get("days")
                .and_then(|x| x.as_u64())
                .map_or(0, |x| u32::try_from(x).unwrap_or(u32::MAX));
            let dry_run = v.get("dry_run").and_then(|x| x.as_bool()).unwrap_or(false);
            let log = sess.st.log.clone();
            let out = i18n::blocking(move || crate::log_ws::clean_older_than(&log, days, dry_run))
                .await
                .unwrap_or_else(|_| {
                    json!({"type":"log.error","code":"internal",
                    "message": i18n::tr!("be.srv_ws.logtools.clean_task_failed")})
                });
            send_value(socket, &out).await?;
        }
        "log.open" => {
            let path = v
                .get("path")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let log = sess.st.log.clone();
            // 解析放阻塞线程：4MB/40ms 放在 async 任务里会卡住整个 WS
            let out = match i18n::blocking(move || crate::log_ws::open(&log, &path)).await {
                Ok(v) => v,
                Err(_) => {
                    json!({"type":"log.error","code":"busy","message": i18n::tr!("be.srv_ws.logtools.parse_thread_failed")})
                }
            };
            send_value(socket, &out).await?;
        }
        // ---- QGC Logs 只读接入（不复制/不移动/不删除原文件）----
        // 目录由服务端自动识别（RGCS_QGC_LOG_DIR 优先，否则用户 Documents 下），
        // 客户端只传列表里的纯文件名；列目录与解析都走 spawn_blocking。
        "log.qgc.list" => {
            let log = sess.st.log.clone();
            let out = match i18n::blocking(move || crate::log_ws::list_qgc(&log)).await {
                Ok(v) => v,
                Err(_) => json!({"type":"log.error","code":"busy",
                    "message": i18n::tr!("be.srv_ws.logtools.qgc_list_failed")}),
            };
            send_value(socket, &out).await?;
        }
        "log.qgc.open" => {
            // 非字符串/缺字段按空名处理：open_qgc 回 bad_request，不 panic。
            let name = v
                .get("name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let log = sess.st.log.clone();
            // 解析放阻塞线程：和 log.open 一样，别卡住遥测推送。
            let out = match i18n::blocking(move || crate::log_ws::open_qgc(&log, &name)).await {
                Ok(v) => v,
                Err(_) => {
                    json!({"type":"log.error","code":"busy","message": i18n::tr!("be.srv_ws.logtools.parse_thread_failed")})
                }
            };
            send_value(socket, &out).await?;
        }
        "log.measure" => {
            let log = sess.st.log.clone();
            let id = v["req_id"].as_u64();
            let v = v.clone();
            let out = i18n::blocking(move || crate::log_ws::measure(&log, &v))
                .await.unwrap_or_else(|_| json!({"type":"log.measure.data","req_id":id,"rows":[],"error": i18n::tr!("be.srv_ws.logtools.stats_thread_failed")}));
            send_value(socket, &out).await?;
        }
        "log.series" => {
            let msg = v
                .get("msg")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let fields: Vec<String> = v
                .get("fields")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|f| f.as_str().map(str::to_owned))
                        .collect()
                })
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
            let log = sess.st.log.clone();
            let out = match i18n::blocking(move || {
                crate::log_ws::series_window(&log, &msg, &fields, max_points, window)
            })
            .await
            {
                Ok(v) => v,
                Err(_) => {
                    json!({"type":"log.error","code":"busy","message": i18n::tr!("be.srv_ws.logtools.parse_thread_failed")})
                }
            };
            send_value(socket, &out).await?;
        }
        // 日志航迹（给地图用）：抽稀后的 [{lat,lon,alt,t}]
        "log.track" => {
            let max_points = v.get("max_points").and_then(|x| x.as_u64()).unwrap_or(2000) as usize;
            // 可选时间窗口：日志框选后地图只显示那一段（时间联动）
            let t0 = v.get("t0").and_then(|x| x.as_u64());
            let t1 = v.get("t1").and_then(|x| x.as_u64());
            let window = match (t0, t1) {
                (Some(a), Some(b)) if b > a => Some((a, b)),
                _ => None,
            };
            let log = sess.st.log.clone();
            let out = match i18n::blocking(move || crate::log_ws::track(&log, max_points, window))
                .await
            {
                Ok(v) => v,
                Err(_) => {
                    json!({"type":"log.error","code":"busy","message": i18n::tr!("be.srv_ws.logtools.parse_thread_failed")})
                }
            };
            send_value(socket, &out).await?;
        }
        // 日志参数变化历史（Log Viewer 的「参数」页签）
        "log.params" => {
            let log = sess.st.log.clone();
            let out = match i18n::blocking(move || crate::log_ws::params(&log)).await {
                Ok(v) => v,
                Err(_) => {
                    json!({"type":"log.error","code":"busy","message": i18n::tr!("be.srv_ws.logtools.parse_thread_failed")})
                }
            };
            send_value(socket, &out).await?;
        }
        "log.close" => {
            let out = crate::log_ws::close(&sess.st.log);
            send_value(socket, &out).await?;
        }
        // 飞行概要（proto/log.md §2 log.analysis.data）。
        // 要遍历几万条记录，放阻塞线程；事件最多 1000 条，帧不大。
        "log.analysis" => {
            let log = sess.st.log.clone();
            let out = match i18n::blocking(move || crate::log_ws::analysis(&log)).await {
                Ok(Ok(frame)) => frame.to_text(),
                Ok(Err(v)) => v.to_string(),
                Err(_) => json!({"type":"log.error","code":"busy",
                    "message": i18n::tr!("be.srv_ws.logtools.parse_thread_failed")})
                .to_string(),
            };
            send_str(socket, &out).await?;
        }
        // ---- 原生日志分析作业（proto/analysis.md）----
        // 计算在 spawn_blocking 里跑；进度/结果经每连接 mpsc 通道回到 select 的
        // analysis_rx 分支再发送，所以长分析不会堵住该连接的接收循环。
        "log.analyze" => {
            let tool = v
                .get("tool")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let Some(req_id) = crate::log_analysis::normalize_req_id(v) else {
                let out = crate::log_analysis::error_frame(
                    "",
                    &tool,
                    "bad_params",
                    &i18n::tr!("be.srv_ws.common.missing_req_id"),
                );
                send_str(socket, &out).await?;
                return Ok(());
            };
            let params = v.get("params").cloned().unwrap_or_else(|| json!({}));
            // 取当前日志快照后立刻释放日志锁：分析期间用户可切/关日志而不串数据。
            let snapshot = sess.st.log.snapshot();
            let (log, log_name) = match snapshot {
                Some((l, n)) => (Some(l), Some(n)),
                None => (None, None),
            };
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            sess.analysis_jobs.insert(req_id.clone(), cancel.clone());
            // log_finder 扫描日志目录；目录来自 LogState（启动参数/默认 data/logs），不接受客户端路径。
            let log_dir = sess.st.log.dir().to_path_buf();
            let tx = sess.analysis_tx.clone();
            let req_for_job = req_id.clone();
            let tool_for_job = tool.clone();
            let req_for_msg = req_id.clone();
            let tool_for_msg = tool.clone();
            tokio::spawn(async move {
                let tx_for_job = tx.clone();
                let out = i18n::blocking(move || {
                    crate::log_analysis::execute(
                        &req_for_job,
                        &tool_for_job,
                        &params,
                        log,
                        log_name.as_deref(),
                        Some(log_dir.as_path()),
                        &cancel,
                        &tx_for_job,
                    )
                })
                .await;
                let line = match out {
                    Ok(line) => line,
                    Err(_) => crate::log_analysis::error_frame(
                        &req_for_msg,
                        &tool_for_msg,
                        "internal",
                        &i18n::tr!("be.srv_ws.logtools.analysis_thread_failed"),
                    ),
                };
                let _ = tx.send(line);
            });
        }
        "log.analyze.cancel" => {
            if let Some(req_id) = crate::log_analysis::normalize_req_id(v)
                && let Some(flag) = sess.analysis_jobs.get(&req_id)
            {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        _ => {}
    }
    Ok(())
}
