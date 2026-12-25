//! 任务纯计算帧：`mission.stats` / `mission.transform` / `mission.follow_terrain` /
//! `mission.templates` / `mission.template.apply` / `mission.export` / `mission.import`。
//!
//! 来源：`crates/server/src/lib.rs` 原 L2242–L2468；辅助 `mission_with_req_id`、
//! `run_mission_compute`、`mission_home` 来自原 L3136–L3170。解析 + CPU 计算 + 组帧
//! 整段走 `spawn_blocking`，不在 async worker 上跑重计算；业务错误由闭包返回成帧，
//! JoinError 回 `internal` 并回显 `req_id`。

use axum::extract::ws::WebSocket;
use serde_json::{Value, json};

use super::session::{ClientSession, Closed, send_value};

pub(super) async fn handle(
    _sess: &mut ClientSession,
    socket: &mut WebSocket,
    v: &Value,
) -> Result<(), Closed> {
    // ---- 任务统计 / 变换（纯计算，不碰飞控链路）----
    //
    // 与 log.analysis 同型：前端把 items 发过来，这里调 mission crate 的
    // 纯函数算完，把结果作为**定向答复帧**发回这一个客户端（不广播——
    // 别的客户端正在编辑自己的草稿，收到别人的变换结果会串台）。
    match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
        "mission.stats" => {
            let req_id = v.get("req_id").cloned();
            let v = v.clone();
            // 解析 + CPU 计算整体在阻塞线程里完成，闭包只捕获 owned 数据（含 req_id）。
            let out = run_mission_compute(req_id, move || -> Value {
                let items = match crate::mission_cmd::parse_items_field(&v) {
                    Ok(x) => x,
                    Err(e) => {
                        return json!({"type":"mission.error","code":"bad_request","message":e});
                    }
                };
                let home = mission_home(&v);
                let st = mission::stats::mission_stats(
                    &items,
                    home,
                    crate::mission_cmd::stats_input(&v),
                );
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
            })
            .await;
            send_value(socket, &out).await?;
        }
        "mission.transform" => {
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
            send_value(socket, &out).await?;
        }
        // ---- 地形跟随重算（GAP 3.4）：按剖面高程抬高航点，纯计算 ----
        //
        // 前端把地形剖面看到的 samples/ground 原样回传，这里只做高度换算，
        // 不重查地形：保证「看到的剖面」与「重算用的高程」是同一份数据。
        "mission.follow_terrain" => {
            let req_id = v.get("req_id").cloned();
            let v = v.clone();
            let out = run_mission_compute(req_id, move || -> Value {
                let items = match crate::mission_cmd::parse_items_field(&v) {
                    Ok(x) => x,
                    Err(e) => {
                        return json!({"type":"mission.error","code":"bad_request","message":e});
                    }
                };
                let (samples, ground, home_alt, agl, margin, mode) =
                    match crate::mission_cmd::parse_follow_terrain(&v) {
                        Ok(x) => x,
                        Err(e) => {
                            return json!({"type":"mission.error","code":"bad_request","message":e});
                        }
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
            })
            .await;
            send_value(socket, &out).await?;
        }
        // ---- 任务模板（GAP 3.7）：目录与参数化生成，纯计算 ----
        //
        // 与 transformation 同型但返回的是新航线：模板逻辑在
        // mission::template（按机型筛选、大圆几何、越界报错）。
        "mission.templates" => {
            let req_id = v.get("req_id").cloned();
            let v = v.clone();
            let out = run_mission_compute(req_id, move || -> Value {
                let vehicle = match crate::mission_cmd::parse_vehicle(&v) {
                    Ok(x) => x,
                    Err(e) => {
                        return json!({"type":"mission.error","code":"bad_request","message":e});
                    }
                };
                let list = mission::template::list(vehicle);
                json!({
                    "type": "mission.templates.result",
                    "vehicle": vehicle.map(|x| x.as_str()),
                    "templates": list,
                })
            })
            .await;
            send_value(socket, &out).await?;
        }
        "mission.template.apply" => {
            let req_id = v.get("req_id").cloned();
            let id = v
                .get("id")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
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
                            Err(e) => {
                                json!({"type":"mission.error","code":"bad_request","message":e})
                            }
                        }
                    }
                    (Ok(None), _, _) => json!({"type":"mission.error","code":"bad_request",
                        "message": i18n::tr!("be.srv_http.mission.missing_vehicle")}),
                    (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
                        json!({"type":"mission.error","code":"bad_request","message":e})
                    }
                }
            })
            .await;
            send_value(socket, &out).await?;
        }
        // ---- 任务文件 / KML（纯计算，不碰飞控）----
        //
        // 导出与导入都只处理前端传来的草稿 items / 文件文本，
        // 解析与生成在 mission::io（crates/mission/src/io.rs）。
        "mission.export" => {
            let req_id = v.get("req_id").cloned();
            let v = v.clone();
            let out = run_mission_compute(req_id, move || -> Value {
                let format = match crate::mission_cmd::parse_io_format(&v) {
                    Ok(f) => f,
                    Err(e) => {
                        return json!({"type":"mission.error","code":"bad_request","message":e});
                    }
                };
                let items = match crate::mission_cmd::parse_items_field(&v) {
                    Ok(x) => x,
                    Err(e) => {
                        return json!({"type":"mission.error","code":"bad_request","message":e});
                    }
                };
                let home = match crate::mission_cmd::parse_home(&v) {
                    Ok(x) => x,
                    Err(e) => {
                        return json!({"type":"mission.error","code":"bad_request","message":e});
                    }
                };
                let text = match format {
                    "kml" => mission::io::export_kml(&items),
                    "qgc_plan" => match v.get("qgc") {
                        Some(raw) => {
                            serde_json::from_value::<mission::io::QgcAttachments>(raw.clone())
                                .map_err(|e| {
                                    i18n::tr!(
                                        "be.srv_http.mission.qgc_attachments_invalid",
                                        "error" => e
                                    )
                                })
                                .and_then(|qgc| {
                                    mission::io::export_qgc_project(&items, home, Some(&qgc))
                                })
                        }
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
            })
            .await;
            send_value(socket, &out).await?;
        }
        "mission.import" => {
            let req_id = v.get("req_id").cloned();
            let v = v.clone();
            let out = run_mission_compute(req_id, move || -> Value {
                let format = match crate::mission_cmd::parse_io_format(&v) {
                    Ok(f) => f,
                    Err(e) => {
                        return json!({"type":"mission.error","code":"bad_request","message":e});
                    }
                };
                let text = match v.get("text").and_then(|x| x.as_str()) {
                    Some(x) => x.to_string(),
                    None => {
                        return json!({"type":"mission.error","code":"bad_request",
                        "message": i18n::tr!("be.srv_http.mission.missing_text")});
                    }
                };
                // 任务文件是用户给的，先卡大小：10 MB 足够放下 1 万条航点，
                // 再大就不是任务文件了。
                if text.len() > 10 * 1024 * 1024 {
                    return json!({"type":"mission.error","code":"bad_request",
                        "message": i18n::tr!("be.srv_http.mission.file_too_large")});
                }
                // KML 超量 / 多边形等由 import_kml 返回 Err，统一回 bad_request（外层回显 req_id）。
                let parsed = match format {
                    "kml" => mission::io::import_kml(&text).map(|r| (r.items, r.note, None)),
                    "qgc_plan" => {
                        mission::io::import_qgc_plan(&text).map(|r| (r.items, r.note, r.qgc))
                    }
                    "mp_waypoints" => {
                        mission::io::import_mp_waypoints(&text).map(|r| (r.items, r.note, None))
                    }
                    _ => mission::io::import_json(&text).map(|items| (items, String::new(), None)),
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
            })
            .await;
            send_value(socket, &out).await?;
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn mission_with_req_id(mut frame: Value, req_id: &Option<Value>) -> Value {
    if let (Some(id), Some(obj)) = (req_id, frame.as_object_mut()) {
        obj.insert("req_id".to_string(), id.clone());
    }
    frame
}

/// 把一条 mission.* 纯计算请求整段（解析 + 计算 + 组帧）丢到阻塞线程池，
/// 不在 async runtime 的工作线程上跑 CPU 重的统计/变换/导入导出。
/// 业务错误也由闭包返回成帧；JoinError（panic/cancel）回 internal 错误帧（同样回显 req_id）。
pub(super) async fn run_mission_compute<F>(req_id: Option<Value>, f: F) -> Value
where
    F: FnOnce() -> Value + Send + 'static,
{
    let echo = req_id.clone();
    match i18n::blocking(move || mission_with_req_id(f(), &req_id)).await {
        Ok(frame) => frame,
        Err(_) => mission_with_req_id(
            json!({"type":"mission.error","code":"internal","message": i18n::tr!("be.srv_http.mission.compute_task_failed")}),
            &echo,
        ),
    }
}

/// mission.stats / mission.transform 的可选 home：只有经纬度都在范围内才认。
pub(super) fn mission_home(v: &Value) -> Option<(f64, f64)> {
    let h = v.get("home")?;
    let la = h.get("lat")?.as_f64()?;
    let lo = h.get("lon")?.as_f64()?;
    if (-90.0..=90.0).contains(&la) && (-180.0..=180.0).contains(&lo) {
        Some((la, lo))
    } else {
        None
    }
}
