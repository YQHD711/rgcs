//! `GET /video/ws`：视频数据面 WebSocket（proto/video.md）。
//!
//! * 鉴权与 `/ws` 同一套 token：`state.token == None`（仅回环且未设 token）直接通过；
//!   否则接受两种方式：连接 URL 的 `?token=<token>`，或连接后发送的文本帧
//!   `{"type":"auth","token":"..."}`。两条路径任一通过即可；已鉴权后收到的
//!   `auth` 文本帧被安全忽略（不会断开、也不会降级）。
//! * 鉴权通过后服务端只发**二进制**帧（DV 协议：16 字节头 + 载荷）；
//!   未通过鉴权前不发送任何媒体数据。
//! * 文本错误帧（仅认证失败时）：`{"type":"error","code":"auth_failed","message":"..."}`。
//! * 新连接立即收到当前 config（若已有流）；之后只从关键帧开始转发。
//! * 慢客户端：broadcast 队列溢出 → 丢弃积压、立即重发当前 config、重新等待下一个关键帧。

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::IntoResponse;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tracing::{debug, info};

use crate::AppState;
use crate::video::Media;

/// `/video/ws` 的查询参数。前端有 token 时会带 `?token=<token>`。
#[derive(Debug, serde::Deserialize)]
pub struct VideoWsQuery {
    token: Option<String>,
}

pub(crate) async fn handler(
    ws: WebSocketUpgrade,
    State(st): State<AppState>,
    Query(q): Query<VideoWsQuery>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| video_client_loop(socket, st, q.token))
}

fn text_err(code: &str, message: &str) -> Message {
    Message::Text(
        json!({"type": "error", "code": code, "message": message})
            .to_string()
            .into(),
    )
}

async fn video_client_loop(mut socket: WebSocket, st: AppState, query_token: Option<String>) {
    let mut authed = match st.token.as_deref() {
        None => true,
        Some(want) => query_token.as_deref() == Some(want),
    };
    // 先订阅再读当前 config，避免「读 config 与订阅之间」到达的帧丢失/乱序。
    let mut rx = st.video.subscribe();
    // 已发送给本连接的最后一个 config id（同 id 不重复发）。
    let mut last_config_id: Option<u64> = None;
    // 是否在等待关键帧：新连接、上游切换、lag 之后都为 true。
    let mut need_keyframe = true;

    if authed {
        if let Some(cfg) = st.video.current_config() {
            if socket
                .send(Message::Binary(cfg.wire.clone()))
                .await
                .is_err()
            {
                return;
            }
            last_config_id = Some(cfg.id);
        }
    }
    info!(authed, "video ws client connected");

    'outer: loop {
        tokio::select! {
            biased;
            incoming = socket.recv() => {
                match incoming {
                    None => break,
                    Some(Err(e)) => {
                        debug!(error = %e, "video ws receive error");
                        break;
                    }
                    Some(Ok(Message::Close(_))) => break,
                    Some(Ok(Message::Text(txt))) => {
                        let Ok(v) = serde_json::from_str::<Value>(txt.as_str()) else {
                            continue;
                        };
                        // 只处理 auth 文本帧；其余文本帧（包括 ping）一律忽略：数据面只发二进制。
                        let ty = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
                        if ty == "auth" {
                            if authed {
                                // 无 token 模式、或已通过 query / 之前的 auth 帧鉴权：安全忽略。
                                continue;
                            }
                            let got = v.get("token").and_then(|x| x.as_str()).unwrap_or("");
                            if st.token.as_deref() == Some(got) {
                                authed = true;
                                if let Some(cfg) = st.video.current_config() {
                                    if socket.send(Message::Binary(cfg.wire.clone())).await.is_err() {
                                        break;
                                    }
                                    last_config_id = Some(cfg.id);
                                }
                            } else {
                                let _ = socket
                                    .send(text_err(
                                        "auth_failed",
                                        &i18n::tr!("be.srv_http.system.invalid_token"),
                                    ))
                                    .await;
                            }
                        }
                    }
                    // 客户端主动发来的二进制/Pong/Ping 均忽略。
                    Some(Ok(_)) => {}
                }
            }
            m = rx.recv() => {
                match m {
                    Ok(msg) => {
                        if !authed {
                            continue;
                        }
                        match msg.as_ref() {
                            Media::Reset => {
                                // 上游切换/停止：旧 config 已作废，重新等 config + 关键帧。
                                last_config_id = None;
                                need_keyframe = true;
                            }
                            Media::Config(cfg) => {
                                if last_config_id == Some(cfg.id) {
                                    continue;
                                }
                                if socket.send(Message::Binary(cfg.wire.clone())).await.is_err() {
                                    break 'outer;
                                }
                                last_config_id = Some(cfg.id);
                            }
                            Media::Frame(frame) => {
                                if need_keyframe && !frame.keyframe {
                                    // 中途加入/断档恢复期间丢弃非关键帧，避免花屏。
                                    continue;
                                }
                                if socket.send(Message::Binary(frame.wire.clone())).await.is_err() {
                                    break 'outer;
                                }
                                if frame.keyframe {
                                    need_keyframe = false;
                                }
                            }
                            Media::Audio(wire) => {
                                // 音频独立解码：不受视频关键帧门控影响。
                                if socket.send(Message::Binary((**wire).clone())).await.is_err() {
                                    break 'outer;
                                }
                            }
                        }
                    }
                    Err(RecvError::Lagged(n)) => {
                        // 慢客户端：积压帧已丢弃。重新发 config，并从下一个关键帧恢复。
                        debug!(skipped = n, "video ws client is lagging; dropping the backlog and waiting for the next keyframe");
                        if !authed {
                            continue;
                        }
                        need_keyframe = true;
                        last_config_id = None;
                        if let Some(cfg) = st.video.current_config() {
                            if socket.send(Message::Binary(cfg.wire.clone())).await.is_err() {
                                break 'outer;
                            }
                            last_config_id = Some(cfg.id);
                        }
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        }
    }
    info!("video ws client disconnected");
}
