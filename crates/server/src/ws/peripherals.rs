//! 外设 / 旁路控制帧：`osd.*`、`console.*`、`escserial.*`、`passthrough.*` / `blheli.*` /
//! `blheli.px4.*`、`ros.*`、`video.*`、`nmea.*`、`tracker.*`。
//!
//! 来源：`crates/server/src/lib.rs` 原 L1833–L1840 与 L2549–L2896。所有 arm 都在全局
//! 鉴权闸门之后执行；`serial/escserial.list` 注释虽写“不要求 authed”，但原实现实际仍
//! 被闸门拦下，此处保持实际行为不变。

use axum::extract::ws::WebSocket;
use serde_json::{Value, json};

use super::session::{ClientSession, Closed, send_str, send_value};

pub(super) async fn handle(
    sess: &mut ClientSession,
    socket: &mut WebSocket,
    v: &Value,
) -> Result<(), Closed> {
    match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
        // ---- OSD 屏幕（osd.*：离线校验/元数据 + 经 gcsd 链路的槽位读写）----
        // 在线结果由 gcsd 链路任务广播（osd.progress / osd.read.result /
        // osd.write.result / osd.error）；这里只做入队与离线命令应答。
        // 写入必须带 confirm:true，由 osd::ws_dispatch 拒绝无确认请求。
        "osd.get" | "osd.set" | "osd.meta" | "osd.read" | "osd.write" => {
            let reply = crate::osd::ws_dispatch(v, &sess.st.hub);
            send_str(socket, &reply).await?;
        }
        // ---- MAVLink Console（proto/console.md）----
        "console.exec" | "console.clear" => {
            let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
            let cmd = if kind == "console.clear" {
                crate::console_cmd::ConsoleCmd::Clear
            } else {
                // 原样透传：不分类、不拦截（旧客户端附带的 confirm 字段直接忽略）
                let text = v
                    .get("cmd")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                crate::console_cmd::ConsoleCmd::Exec { cmd: text }
            };
            if let Err(code) = sess.st.hub.submit_console(cmd) {
                let msg = match code.as_str() {
                    "busy" => i18n::tr!("be.srv_ws.peripherals.console_queue_busy"),
                    "not_supported" => i18n::tr!("be.srv_ws.peripherals.not_live_link"),
                    _ => i18n::tr!("be.srv_ws.common.cannot_execute"),
                };
                let out = json!({"type":"console.error","code":code,"message":msg});
                send_value(socket, &out).await?;
            }
        }
        // ---- 串口直通 / DShot（BLHeli 4way）直通（proto/passthrough.md）----
        // ---- 独立串口 4way（本地 COM/tty 直连电调，不经飞控链路）----
        // proto/passthrough.md §2.7：打开本地串口后，请求/回复与 `blheli.*`
        // 同一套 4way 帧，事件带 source:"serial"。
        "escserial.list" | "escserial.open" | "escserial.close" | "escserial.get"
        | "escserial.request" => {
            let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
            // 端口枚举与 serial.list 一样只暴露本机端口名、不含飞控数据，不要求 authed
            if kind == "escserial.list" {
                let ports: Vec<Value> = transport::list_serial_ports()
                    .into_iter()
                    .map(|p| json!({"name": p.name, "desc": p.desc, "kind": p.kind}))
                    .collect();
                let out = json!({"type":"escserial.ports","ports":ports});
                send_value(socket, &out).await?;
                return Ok(());
            }
            // list 已在上方提前应答并返回；此处只处理 open/close/get/request
            let serial_err = |code: &str, id: u64, message: String| json!({"type":"blheli.error","source":"serial","id":id,"code":code,"message":message});
            let reply = match kind {
                "escserial.open" => {
                    let port = v.get("port").and_then(|x| x.as_str()).unwrap_or("");
                    let baud = v
                        .get("baud")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(u64::from(crate::esc_serial::DEFAULT_BAUD));
                    let dtr_reset = v.get("dtrReset").and_then(|x| x.as_bool()).unwrap_or(false);
                    match u32::try_from(baud) {
                        Ok(b) => match sess.st.esc_serial.open(port.to_string(), b, dtr_reset) {
                            Ok(()) => return Ok(()),
                            Err(msg) => serial_err("bad_request", 0, msg),
                        },
                        Err(_) => serial_err(
                            "bad_request",
                            0,
                            i18n::tr!("be.srv_ws.common.baud_out_of_u32"),
                        ),
                    }
                }
                "escserial.close" => match sess.st.esc_serial.close() {
                    Ok(()) => return Ok(()),
                    Err(msg) => serial_err("link_down", 0, msg),
                },
                "escserial.get" => match sess.st.esc_serial.get() {
                    Ok(()) => return Ok(()),
                    Err(msg) => serial_err("link_down", 0, msg),
                },
                "escserial.request" => {
                    let id = v.get("id").and_then(|x| x.as_u64());
                    let parsed =
                        (|| -> Result<crate::esc_serial::Request, (u64, &'static str, String)> {
                            let id = id.ok_or((
                                0,
                                "bad_request",
                                i18n::tr!("be.srv_ws.common.missing_integer_field", "key" => "id"),
                            ))?;
                            let cmd = v.get("cmd").and_then(|x| x.as_u64()).ok_or((
                                id,
                                "bad_request",
                                i18n::tr!("be.srv_ws.common.missing_integer_field", "key" => "cmd"),
                            ))?;
                            let cmd = u8::try_from(cmd).map_err(|_| {
                                (
                                    id,
                                    "bad_request",
                                    i18n::tr!("be.srv_ws.common.cmd_out_of_u8"),
                                )
                            })?;
                            let address = v.get("address").and_then(|x| x.as_u64()).unwrap_or(0);
                            let address = u16::try_from(address).map_err(|_| {
                                (
                                    id,
                                    "bad_request",
                                    i18n::tr!("be.srv_ws.common.address_out_of_u16"),
                                )
                            })?;
                            let payload = match v.get("payloadHex").and_then(|x| x.as_str()) {
                                Some(h) => crate::passthrough_cmd::decode_hex(h)
                                    .map_err(|(c, m)| (id, c, m))?,
                                None => Vec::new(),
                            };
                            if payload.len() > 256 {
                                return Err((
                                    id,
                                    "bad_request",
                                    i18n::tr!("be.srv_ws.common.payload_too_large"),
                                ));
                            }
                            let timeout_ms =
                                v.get("timeoutMs").and_then(|x| x.as_u64()).unwrap_or(1000);
                            Ok(crate::esc_serial::Request {
                                id,
                                cmd,
                                address,
                                payload,
                                timeout_ms,
                            })
                        })();
                    match parsed {
                        Ok(req) => {
                            let rid = req.id;
                            match sess.st.esc_serial.submit(req) {
                                Ok(()) => return Ok(()),
                                Err(msg) => serial_err("link_down", rid, msg),
                            }
                        }
                        Err((rid, code, msg)) => serial_err(code, rid, msg),
                    }
                }
                _ => return Ok(()),
            };
            send_value(socket, &reply).await?;
        }
        "passthrough.get" | "passthrough.open" | "passthrough.close" | "passthrough.clear"
        | "passthrough.send" | "blheli.get" | "blheli.open" | "blheli.close" | "blheli.request"
        | "blheli.px4.get" | "blheli.px4.open" | "blheli.px4.close" | "blheli.px4.request" => {
            let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
            type PErr = (&'static str, String);
            let parsed: Result<crate::passthrough_cmd::PassthroughCmd, PErr> = (|| {
                use crate::passthrough_cmd::PassthroughCmd as C;
                let num = |key: &str| -> Result<u64, PErr> {
                    v.get(key).and_then(|x| x.as_u64()).ok_or((
                        "bad_request",
                        i18n::tr!("be.srv_ws.common.missing_integer_field", "key" => key),
                    ))
                };
                match kind {
                    "passthrough.get" => Ok(C::SerialGet),
                    "passthrough.close" => Ok(C::SerialClose),
                    "passthrough.clear" => Ok(C::SerialClear),
                    "passthrough.open" => {
                        let device = num("device")?;
                        let baud = v.get("baud").and_then(|x| x.as_u64()).unwrap_or(0);
                        let timeout = v
                            .get("timeoutMs")
                            .and_then(|x| x.as_u64())
                            .unwrap_or(0)
                            .min(u64::from(u16::MAX));
                        let exclusive =
                            v.get("exclusive").and_then(|x| x.as_bool()).unwrap_or(true);
                        Ok(C::SerialOpen {
                            device: u16::try_from(device).map_err(|_| {
                                (
                                    "bad_request",
                                    i18n::tr!("be.srv_ws.peripherals.device_out_of_u16"),
                                )
                            })?,
                            baud: u32::try_from(baud).map_err(|_| {
                                ("bad_request", i18n::tr!("be.srv_ws.common.baud_out_of_u32"))
                            })?,
                            timeout: timeout as u16,
                            exclusive,
                        })
                    }
                    "passthrough.send" => {
                        let hex = v.get("hex").and_then(|x| x.as_str()).ok_or((
                            "bad_request",
                            i18n::tr!(
                                "be.srv_ws.peripherals.missing_string_field",
                                "field" => "hex"
                            ),
                        ))?;
                        let data = crate::passthrough_cmd::decode_hex(hex)?;
                        if data.is_empty() || data.len() > 8192 {
                            return Err((
                                "bad_request",
                                i18n::tr!("be.srv_ws.peripherals.send_size_range"),
                            ));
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
                            return Err((
                                "bad_request",
                                i18n::tr!("be.srv_ws.common.payload_too_large"),
                            ));
                        }
                        let timeout_ms =
                            v.get("timeoutMs").and_then(|x| x.as_u64()).unwrap_or(1000);
                        Ok(C::BlheliRequest {
                            id,
                            cmd: u8::try_from(cmd).map_err(|_| {
                                ("bad_request", i18n::tr!("be.srv_ws.common.cmd_out_of_u8"))
                            })?,
                            address: u16::try_from(address).map_err(|_| {
                                (
                                    "bad_request",
                                    i18n::tr!("be.srv_ws.common.address_out_of_u16"),
                                )
                            })?,
                            payload,
                            timeout_ms,
                        })
                    }
                    "blheli.px4.get" => Ok(C::Px4EscGet),
                    "blheli.px4.close" => Ok(C::Px4EscClose),
                    "blheli.px4.open" => {
                        let channel = num("channel")?;
                        if channel > 7 {
                            return Err((
                                "bad_request",
                                i18n::tr!("be.srv_ws.peripherals.channel_range"),
                            ));
                        }
                        Ok(C::Px4EscOpen {
                            channel: channel as u8,
                        })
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
                            return Err((
                                "bad_request",
                                i18n::tr!("be.srv_ws.common.payload_too_large"),
                            ));
                        }
                        let timeout_ms =
                            v.get("timeoutMs").and_then(|x| x.as_u64()).unwrap_or(1000);
                        Ok(C::Px4EscRequest {
                            id,
                            cmd: u8::try_from(cmd).map_err(|_| {
                                ("bad_request", i18n::tr!("be.srv_ws.common.cmd_out_of_u8"))
                            })?,
                            address: u16::try_from(address).map_err(|_| {
                                (
                                    "bad_request",
                                    i18n::tr!("be.srv_ws.common.address_out_of_u16"),
                                )
                            })?,
                            payload,
                            timeout_ms,
                        })
                    }
                    _ => Err((
                        "bad_request",
                        i18n::tr!("be.srv_ws.peripherals.unknown_passthrough_cmd"),
                    )),
                }
            })();
            let failure = match parsed {
                Err((code, msg)) => Some((code.to_string(), msg)),
                Ok(cmd) => match sess.st.hub.submit_passthrough(cmd) {
                    Ok(()) => None,
                    Err(code) => Some((
                        code.clone(),
                        match code.as_str() {
                            "busy" => {
                                i18n::tr!("be.srv_ws.peripherals.passthrough_queue_full")
                            }
                            "not_supported" => i18n::tr!("be.srv_ws.peripherals.not_live_link"),
                            _ => i18n::tr!("be.srv_ws.peripherals.passthrough_rejected"),
                        },
                    )),
                },
            };
            if let Some((code, msg)) = failure {
                let out = json!({"type":"passthrough.error","code":code,"message":msg});
                send_value(socket, &out).await?;
            }
        }
        // ---- 内置 ROS 2（Foxglove Bridge）数据源（proto/ros.md，仅拓展版）----
        "ros.configure" | "ros.disconnect" | "ros.subscribe" | "ros.get" => {
            let kind = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
            let parsed: Result<crate::ros_cmd::RosCmd, (String, String)> = (|| {
                use crate::ros_cmd::RosCmd as C;
                match kind {
                    "ros.configure" => {
                        let url = v.get("url").and_then(|x| x.as_str()).ok_or((
                            "bad_request".to_string(),
                            i18n::tr!(
                                "be.srv_ws.peripherals.missing_string_field",
                                "field" => "url"
                            ),
                        ))?;
                        Ok(C::Configure {
                            url: url.to_string(),
                        })
                    }
                    "ros.disconnect" => Ok(C::Disconnect),
                    "ros.get" => Ok(C::Get),
                    "ros.subscribe" => {
                        let id = v
                            .get("channelId")
                            .and_then(|x| x.as_u64())
                            .and_then(|n| u32::try_from(n).ok())
                            .ok_or((
                                "bad_request".to_string(),
                                i18n::tr!("be.srv_ws.peripherals.missing_channel_id"),
                            ))?;
                        let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true);
                        Ok(C::Subscribe {
                            channel_id: id,
                            enabled,
                        })
                    }
                    _ => Err((
                        "bad_request".to_string(),
                        i18n::tr!("be.srv_ws.peripherals.unknown_ros_cmd"),
                    )),
                }
            })();
            match parsed {
                Err((code, msg)) => {
                    let out = json!({"type":"ros.error","code":code,"message":msg});
                    send_value(socket, &out).await?;
                }
                Ok(cmd) => {
                    if let Err(code) = sess.st.hub.submit_ros(cmd) {
                        let msg = if code == "busy" {
                            i18n::tr!("be.srv_ws.peripherals.ros_queue_full")
                        } else {
                            i18n::tr!("be.srv_ws.peripherals.ros_domain_required")
                        };
                        let out = json!({"type":"ros.error","code":code,"message":msg});
                        send_value(socket, &out).await?;
                    }
                }
            }
        }
        "video.configure" => {
            match v.get("url").and_then(|x| x.as_str()) {
                Some(url) => {
                    // 空字符串 = 停止并断开；更新设置并落盘在 VideoManager 里完成。
                    // 状态变化经 hub.broadcast_control 广播 video.state（已脱敏）。
                    sess.st.video.configure(url);
                }
                None => {
                    let err = crate::frames::Frame::Error {
                        code: "bad_request",
                        message: Some(i18n::tr!("be.srv_ws.peripherals.video_url_required")),
                    };
                    send_str(socket, &err.to_text()).await?;
                }
            }
        }
        // video.get：只回给请求者当前状态（不广播、不触发上游动作）
        "video.get" => {
            let out = sess.st.video.state_json();
            send_str(socket, &out).await?;
        }
        // NMEA 0183 UDP 输出（proto/nmea.md）：只改内存状态，默认关闭。
        "nmea.configure" => {
            let enabled = v.get("enabled").and_then(|x| x.as_bool());
            let target = v.get("target").and_then(|x| x.as_str());
            let rate = v.get("rateHz").and_then(|x| x.as_u64());
            let parsed = target.map(crate::nmea::parse_target).transpose();
            let result = match (enabled, parsed, rate) {
                (None, Ok(None), None) => {
                    Err(i18n::tr!("be.srv_ws.peripherals.nmea_config_required"))
                }
                (_, Err(e), _) => Err(e),
                (_, _, Some(r)) if !(1..=10).contains(&r) => Err(i18n::tr!(
                    "be.srv_ws.peripherals.nmea_rate_range",
                    "r" => r
                )),
                (en, Ok(t), rt) => {
                    let mut g = sess.st.nmea.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(en) = en {
                        g.enabled = en
                    }
                    if let Some(t) = t {
                        g.target = Some(t)
                    }
                    if let Some(r) = rt {
                        g.rate_hz = r as u8
                    }
                    // 配置了目标但没显式给 enabled：自动开启，符合"填完就能用"的直觉。
                    if en.is_none() && g.target.is_some() {
                        g.enabled = true
                    }
                    if g.enabled && g.target.is_none() {
                        Err(i18n::tr!("be.srv_ws.peripherals.nmea_target_required"))
                    } else {
                        Ok(g.status_json())
                    }
                }
            };
            let out = match result {
                Ok(status) => json!({"type":"nmea.state","data":status}),
                Err(msg) => json!({"type":"nmea.error","code":"bad_request","message":msg}),
            };
            send_value(socket, &out).await?;
        }
        "nmea.get" => {
            let status = sess
                .st
                .nmea
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .status_json();
            let out = json!({"type":"nmea.state","data":status});
            send_value(socket, &out).await?;
        }
        // 天线跟踪器（proto/tracker.md）：只改内存状态，默认关闭。
        "tracker.configure" => {
            let enabled = v.get("enabled").and_then(|x| x.as_bool());
            let lat = v.get("lat").and_then(|x| x.as_f64());
            let lon = v.get("lon").and_then(|x| x.as_f64());
            let alt = v.get("alt").and_then(|x| x.as_f64());
            if enabled.is_none() && lat.is_none() && lon.is_none() && alt.is_none() {
                let out = json!({"type":"tracker.error","code":"bad_request","message": i18n::tr!("be.srv_ws.peripherals.tracker_config_required")});
                send_value(socket, &out).await?;
                return Ok(());
            }
            let status = {
                let mut g = sess.st.tracker.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(e) = enabled {
                    g.enabled = e
                }
                if let Some(x) = lat {
                    g.lat = x
                }
                if let Some(x) = lon {
                    g.lon = x
                }
                if let Some(x) = alt {
                    g.alt = x
                }
                // 坐标非法时保留配置但标错误、不清空飞行器解算（避免画面跳动）。
                g.last_error = if crate::tracker::valid_latlon(g.lat, g.lon) {
                    None
                } else {
                    Some(i18n::tr!("be.srv_ws.peripherals.tracker_invalid_coords"))
                };
                g.status_json()
            };
            let out = json!({"type":"tracker.state","data":status});
            send_value(socket, &out).await?;
        }
        "tracker.get" => {
            let status = sess
                .st
                .tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .status_json();
            let out = json!({"type":"tracker.state","data":status});
            send_value(socket, &out).await?;
        }
        _ => {}
    }
    Ok(())
}
