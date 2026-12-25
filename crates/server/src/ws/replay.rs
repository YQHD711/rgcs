//! `replay.*`：回放时间轴控制与 1 Hz 进度推送（`proto/replay.md`）。
//!
//! 来源：`crates/server/src/lib.rs` 原 L1487–L1536（info/play/pause）、
//! L1687–L1711（seek/rate）与 L2979–L2989（ticker 里的 replay.progress）。

use axum::extract::ws::WebSocket;
use serde_json::{Value, json};

use super::session::{ClientSession, Closed, send_text, send_value};

/// `replay.info` / `replay.play` / `replay.pause` / `replay.seek` / `replay.rate`。
pub(super) async fn handle(
    sess: &mut ClientSession,
    socket: &mut WebSocket,
    v: &Value,
) -> Result<(), Closed> {
    match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
        "replay.info" => {
            let out = match sess.st.hub.replay() {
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
                        message: Some(i18n::tr!("be.srv_http.replay.not_replay")),
                    }
                    .clone(),
                )
                .expect("frame serialization"),
            };
            send_value(socket, &out).await?;
        }
        "replay.play" | "replay.pause" => {
            if let Some(ctl) = sess.st.hub.replay() {
                if v.get("type").and_then(|x| x.as_str()) == Some("replay.play") {
                    ctl.play().await;
                } else {
                    ctl.pause().await;
                }
                let s = ctl.snapshot().await;
                let out = json!({"type":"replay.state","playing":s.playing,
                                 "position_s": s.position_ns as f64 / 1e9,
                                 "rate": s.rate});
                send_value(socket, &out).await?;
            } else {
                let _ = send_text(
                    socket,
                    &crate::frames::Frame::Error {
                        code: "not_replay",
                        message: None,
                    }
                    .to_text(),
                )
                .await;
            }
        }
        "replay.seek" => {
            if let Some(ctl) = sess.st.hub.replay() {
                let t = v.get("t").and_then(|x| x.as_f64()).unwrap_or(0.0).max(0.0);
                ctl.seek((t * 1e9) as u64).await;
                let out = json!({"type":"replay.state","playing":ctl.is_playing().await,
                                 "position_s": ctl.position().await as f64 / 1e9,
                                 "rate": ctl.snapshot().await.rate});
                send_value(socket, &out).await?;
            }
        }
        "replay.rate" => {
            if let Some(ctl) = sess.st.hub.replay() {
                let r = v.get("rate").and_then(|x| x.as_f64()).unwrap_or(1.0) as f32;
                let applied = ctl.set_rate(r).await;
                let out = json!({"type":"replay.state","playing":ctl.is_playing().await,
                                 "position_s": ctl.position().await as f64 / 1e9,
                                 "rate": applied});
                send_value(socket, &out).await?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// 1 Hz 回放进度（原 ticker 的 replay.progress 片段）：无回放控制器时什么都不发。
pub(super) async fn push_progress(
    sess: &mut ClientSession,
    socket: &mut WebSocket,
) -> Result<(), Closed> {
    // 回放进度（1 Hz）：前端时间轴靠它走
    if let Some(ctl) = sess.st.hub.replay() {
        let s = ctl.snapshot().await;
        let prog = json!({
            "type": "replay.progress",
            "position_s": s.position_ns as f64 / 1e9,
            "duration_s": s.duration_ns as f64 / 1e9,
            "playing": s.playing,
            "rate": s.rate,
        });
        send_value(socket, &prog).await?;
    }
    Ok(())
}
