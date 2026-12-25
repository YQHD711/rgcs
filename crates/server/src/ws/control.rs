//! 飞行控制安全相关帧：`manual.control` / `actuator.test` / `guided.goto` / `command.send`。
//!
//! 来源：`crates/server/src/lib.rs` 原 L1709–L1828。这些分支是服务端安全边界（见
//! `docs/ARCHITECTURE.md` §3）：armed / GUIDED / 参数范围校验与错误文案必须逐字保持。

use axum::extract::ws::WebSocket;
use serde_json::{Value, json};

use super::session::{ClientSession, Closed, send_value};

pub(super) async fn handle(
    sess: &mut ClientSession,
    socket: &mut WebSocket,
    v: &Value,
) -> Result<(), Closed> {
    match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
        // ---- 手动控制（虚拟摇杆）----
        // **高频、无回执**：不排队、不回 ack。前端 20 Hz 发，
        // 丢一帧无所谓（50 ms 后下一帧就来）。
        "manual.control" => {
            // 安全：只在已解锁时接受手动输入。
            // 未解锁时满舵输入会让飞控在解锁瞬间直接翻——
            // 这不是"用户自己负责"的事，是地面站该拦的。
            if !sess.st.hub.is_armed().await {
                let out = json!({"type":"manual.error","code":"not_armed",
                    "message": i18n::tr!("be.srv_ws.control.manual_not_armed")});
                send_value(socket, &out).await?;
                return Ok(());
            }
            match crate::manual_cmd::validate(v) {
                Ok(input) => {
                    if let Err(code) = sess.st.hub.submit_manual(input) {
                        let out = json!({"type":"manual.error","code":code,
                            "message": i18n::tr!("be.srv_ws.control.manual_not_supported")});
                        send_value(socket, &out).await?;
                    }
                }
                Err(e) => {
                    let out = json!({"type":"manual.error","code":"forbidden","message":e});
                    send_value(socket, &out).await?;
                }
            }
        }
        // ---- 执行器测试（MAV_CMD_ACTUATOR_TEST 310）----
        // **高频、无回执**：滑块按住时前端 10 Hz 重发，和 manual.control 同理。
        // 不走 command 队列，理由见 crate::actuator_cmd 的头注释。
        "actuator.test" => match crate::actuator_cmd::parse(v) {
            Ok(test) => {
                if let Err(code) = sess.st.hub.submit_actuator(test) {
                    let out = json!({"type":"actuator.error","code":code,
                            "message": i18n::tr!("be.srv_ws.control.actuator_not_supported")});
                    send_value(socket, &out).await?;
                }
            }
            Err(e) => {
                let out = json!({"type":"actuator.error","code":"forbidden","message":e});
                send_value(socket, &out).await?;
            }
        },
        // ---- GUIDED 位置目标（"点击飞到此处"）----
        // 单帧请求，不是高频流：用户点一次发一次。
        //
        // **必须先确认处在 GUIDED**：非 GUIDED 下飞控会静默忽略
        // SET_POSITION_TARGET_GLOBAL_INT，用户看到的就是"点了没反应"。
        // 返回错误码而不是静默丢弃，前端才能提示"请先切到 GUIDED"。
        "guided.goto" => {
            let reply = match sess.st.hub.custom_mode().await {
                None => json!({"type":"guided.error","code":"no_telemetry",
                    "message": i18n::tr!("be.srv_ws.control.no_heartbeat")}),
                Some(m) if !crate::guided_cmd::is_guided(m) => {
                    // vehicle_info 是同步的、返回 Arc<Value>；
                    // 没收到 AUTOPILOT_VERSION 时按 ArduPilot 措辞（多数用户）
                    let ap = sess
                        .st
                        .hub
                        .vehicle_info()
                        .and_then(|v| v.get("autopilot").and_then(|x| x.as_u64()).map(|x| x as u8))
                        .unwrap_or(3);
                    json!({"type":"guided.error","code":"not_guided",
                        "message": i18n::tr!(
                            "be.srv_ws.control.guided_hint_with_mode",
                            "hint" => crate::guided_cmd::guided_mode_hint(ap),
                            "m" => format!("{m:.0}"))})
                }
                Some(_) => match crate::guided_cmd::validate(v) {
                    Err(e) => json!({"type":"guided.error","code":"bad_request",
                        "message":e}),
                    Ok(target) => match sess.st.hub.submit_guided(target) {
                        Ok(()) => json!({
                            "type": "guided.ack",
                            "lat": target.lat_deg,
                            "lon": target.lon_deg,
                            "alt": target.alt_m,
                        }),
                        Err(code) => {
                            let msg = match code.as_str() {
                                "busy" => i18n::tr!("be.srv_ws.control.guided_busy"),
                                "not_supported" => {
                                    i18n::tr!("be.srv_ws.control.control_not_supported")
                                }
                                _ => i18n::tr!("be.srv_ws.control.guided_send_failed"),
                            };
                            json!({"type":"guided.error","code":code,"message":msg})
                        }
                    },
                },
            };
            send_value(socket, &reply).await?;
        }
        // ---- 通用命令（阶段 3，proto/command.md）----
        "command.send" => {
            let reply = match crate::command_cmd::parse(v) {
                // DShot 电调配置（蜂鸣/旋向/3D）只能在未解锁时做：解锁中发出去
                // 轻则无效，重则改变解锁电调状态；在服务端直接挡下。
                Ok((311, _)) if sess.st.hub.is_armed().await => {
                    json!({"type":"command.error","code":"armed","message": i18n::tr!("be.srv_ws.control.dshot_requires_disarmed")})
                }
                Ok((command, params)) => match sess.st.hub.submit_command(command, params) {
                    Ok(id) => json!({"type":"command.queued","id":id,"command":command}),
                    Err(code) => {
                        let msg = match code.as_str() {
                            "busy" => i18n::tr!("be.srv_ws.control.command_busy"),
                            "not_supported" => {
                                i18n::tr!("be.srv_ws.control.control_not_supported")
                            }
                            _ => i18n::tr!("be.srv_ws.common.cannot_execute"),
                        };
                        json!({"type":"command.error","code":code,"message":msg})
                    }
                },
                Err(e) => json!({"type":"command.error","code":"forbidden","message":e}),
            };
            send_value(socket, &reply).await?;
        }
        _ => {}
    }
    Ok(())
}
