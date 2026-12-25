//! 连接基础帧与系统查询：`auth` / `ping` / `link.*` / `signing.*` / `gnss.get` /
//! `bt.scan` / `serial.list` / `snapshot`。
//!
//! 来源：`crates/server/src/lib.rs` 原 L1426–L1450、L1540–L1666、L1667–L1686、
//! L1841–L1854、L2897–L2901。`auth` 与 `ping` 是全局鉴权闸门放行的两个帧；其余分支
//! 只会在已鉴权连接上被 `dispatch` 调用。

use axum::extract::ws::WebSocket;
use serde_json::{Value, json};

use super::mission::mission_with_req_id;
use super::session::{
    ClientSession, Closed, send_bin, send_hello, send_str, send_text, send_value,
};

pub(super) async fn handle(
    sess: &mut ClientSession,
    socket: &mut WebSocket,
    v: &Value,
) -> Result<(), Closed> {
    match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
        "auth" => {
            let got = v.get("token").and_then(|x| x.as_str()).unwrap_or("");
            if sess.st.token.as_deref() == Some(got) {
                sess.authed = true;
                if !send_hello(socket, &sess.st.hub).await {
                    return Err(Closed);
                }
            } else {
                let _ = send_text(
                    socket,
                    &crate::frames::Frame::Error {
                        code: "auth_failed",
                        message: Some(i18n::tr!("be.srv_http.system.invalid_token")),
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
                server_t: sess.st.hub.uptime_s(),
            };
            send_str(socket, &pong.to_text()).await?;
        }
        // ---- 运行期切换数据源（连接管理）----
        // 不重启进程就能从 SITL 换到串口、从串口换到 UDP。
        // 回放模式不支持，会回 not_switchable。
        "link.connect" => {
            let src = v
                .get("source")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim();
            if src.is_empty() {
                let e = crate::frames::Frame::LinkError {
                    code: "bad_request",
                    message: "source must not be empty, e.g. tcp:127.0.0.1:5760 / serial:COM7:57600 / udpin:0.0.0.0:14550".to_string(),
                };
                send_str(socket, &e.to_text()).await?;
                return Ok(());
            }
            // 语法校验交给 gcsd 的链路循环（server 不依赖 transport，避免耦合）。
            // 非法端点会经 link.error/bad_endpoint 回来，UI 照样能看到原因。
            match sess.st.hub.switch_link(src.to_string()) {
                Ok(()) => {
                    let out = crate::frames::Frame::LinkSwitching {
                        endpoint: src.to_string(),
                    };
                    sess.st.hub.broadcast_control(out.to_text());
                }
                Err(code) => {
                    let msg = match code {
                        "busy" => "The previous link switch is still in progress",
                        _ => "The current data source does not support switching (replay mode)",
                    };
                    let out = crate::frames::Frame::LinkError {
                        code,
                        message: msg.to_string(),
                    };
                    send_str(socket, &out.to_text()).await?;
                }
            }
        }
        // ---- 主动断开（不等自动重连）----
        "link.disconnect" => match sess.st.hub.disconnect_link() {
            Ok(()) => {
                let out = crate::frames::Frame::LinkDisconnected;
                sess.st.hub.broadcast_control(out.to_text());
            }
            Err(code) => {
                let msg = match code {
                    "busy" => "The previous link operation is still in progress",
                    _ => "The current data source does not support disconnecting (replay mode)",
                };
                let out = crate::frames::Frame::LinkError {
                    code,
                    message: msg.to_string(),
                };
                send_str(socket, &out.to_text()).await?;
            }
        },
        // ---- 链路状态查询（页面刚打开时问一次）----
        "link.status" => {
            let out = sess.st.hub.link_status_json();
            send_value(socket, &out).await?;
        }
        // ---- MAVLink 签名状态查询（proto/signing.md）----
        // 只回给请求者：当前链路的签名开关、计数与状态摘要（不含密钥）。
        // 前端在收到 hello 后主动要一次；计数变化时后端也会广播。
        "signing.get" => {
            let out = sess.st.hub.signing_status_json();
            send_value(socket, &out).await?;
        }
        // ---- MAVLink v2 离线帧验签（前端签名页的验证器）----
        // 纯计算：用请求里给的密钥重算 SHA-256/48 并比对帧尾签名。
        // 密钥只用于本次计算，不回显、不落盘、不写日志；错误帧也只描述原因。
        "signing.verify" => {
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
                            mission_with_req_id(
                                json!({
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
                                }),
                                &req_id,
                            )
                        }
                        Err(e) => mission_with_req_id(
                            json!({
                                "type": "signing.error",
                                "code": "bad_request",
                                "message": e,
                            }),
                            &req_id,
                        ),
                    }
                }
                (None, _) => mission_with_req_id(
                    json!({
                        "type": "signing.error",
                        "code": "bad_request",
                        "message": i18n::tr!("be.srv_http.system.missing_frame_hex"),
                    }),
                    &req_id,
                ),
                (_, None) => mission_with_req_id(
                    json!({
                        "type": "signing.error",
                        "code": "bad_request",
                        "message": i18n::tr!("be.srv_http.system.missing_key_hex"),
                    }),
                    &req_id,
                ),
            };
            send_value(socket, &out).await?;
        }
        // ---- GNSS 完整性快照查询（GAP 5.9，proto/gnss.md）----
        // 只回给请求者：最新 gnss.integrity（附 age_ms）或 available:false。
        // 前端在收到 hello 后主动要一次；收到 GNSS_INTEGRITY 时后端也会广播。
        "gnss.get" => {
            let out = sess.st.hub.gnss_integrity_json();
            send_value(socket, &out).await?;
        }
        // ---- 扫 BLE 设备（蓝牙面板用）----
        // 扫描要 3 秒，**必须 spawn**：在 select 循环里 await 会把
        // 这个连接的所有控制帧（含别的标签页的）堵死 3 秒。
        "bt.scan" => {
            let hub = sess.st.hub.clone();
            let v = v.clone();
            tokio::spawn(async move {
                let secs = v.get("secs").and_then(|x| x.as_f64()).unwrap_or(3.0) as f32;
                let out = match transport::ble::scan(secs).await {
                    Ok(list) => json!({
                        "type": "bt.devices",
                        "devices": list.iter().map(|d| json!({
                            "name": d.name, "addr": d.addr, "rssi": d.rssi
                        })).collect::<Vec<_>>(),
                    }),
                    Err(e) => {
                        let detail = e.to_string();
                        json!({
                            "type": "bt.error",
                            "code": "ble",
                            // D-029：英文回退 + 稳定错误码/参数（前端用 errors.<code> 词典渲染）
                            "message": format!("BLE scan failed: {detail}"),
                            "error_code": "bt.scan_failed",
                            "error_params": { "detail": detail },
                        })
                    }
                };
                hub.broadcast_control(out.to_string());
            });
        }
        // ---- 枚举本机串口（数据源表单用）----
        // 无副作用、无阻塞（available_ports 是本机调用，微秒级），
        // 但**不要求 authed**：它只暴露端口名，不含任何飞控数据。
        // 注意：当前全局鉴权闸门仍会先拒绝未鉴权的 serial.list；此处保持原有实际行为。
        "serial.list" => {
            // kind 让界面能把「蓝牙 SPP 口」单独分一组：
            // 现场最常卡住的地方就是用户找不到那个配对后冒出来的 COM 口。
            let ports: Vec<serde_json::Value> = transport::list_serial_ports()
                .into_iter()
                .map(|p| json!({"name": p.name, "desc": p.desc, "kind": p.kind}))
                .collect();
            let out = json!({"type":"serial.ports","ports":ports});
            send_value(socket, &out).await?;
        }
        "snapshot" => {
            let snap = sess.st.hub.snapshot().await;
            send_bin(socket, snap).await?;
        }
        _ => {}
    }
    Ok(())
}
