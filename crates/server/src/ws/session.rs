//! 每连接状态、select 主循环与 `/ws` 连接生命周期（拆自 `lib.rs::client_loop`）。
//!
//! 结构：`ClientSession` 持有除 `socket` 外的全部每连接状态；`socket` 留在 [`run`] 的
//! 栈上。各域 handler 统一收 `(&mut ClientSession, &mut WebSocket, &Value)`，
//! 从而使 socket 与状态的借用彻底分离。`run` 里的 `tokio::select!` 保持原顺序与
//! `biased;`；futures 在 `match` 之前 drop，所以 arm 内可以再次可变借用 `socket`/`sess`。
//!
//! 行为要点：`None`/接收错误/`Close`/发送失败 → `break`；初始 `send_hello` 失败直接
//! `fetch_sub` 后 return（不打印断开日志）；未鉴权时 `auth_required` 的发送失败被忽略。
//! 连接结束时（含提前 return、panic unwind）由 `Drop for ClientSession` 把
//! `analysis_jobs` 中仍未完成任务的 cancel 标志置 true（`log.analyze.cancel` 语义不变）。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use bytes::Bytes;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc};
use tokio::time::Interval;
use tracing::debug;

use super::raw::RawGate;
use super::{dispatch, tick};
use crate::AppState;
use crate::hub::{Hub, RawMsg};

/// 原 `break`：应结束本连接循环（发送失败等）。`Ok(())` = 原 `continue`/自然走完。
#[derive(Debug, Clone, Copy)]
pub(super) struct Closed;

pub(super) struct ClientSession {
    pub(super) st: AppState,
    pub(super) frames: broadcast::Receiver<Arc<Bytes>>,
    pub(super) control: broadcast::Receiver<Arc<String>>,
    pub(super) raw_rx: broadcast::Receiver<RawMsg>,
    /// None = 未订阅原始消息，一个字节都不推
    pub(super) raw_gate: Option<RawGate>,
    pub(super) authed: bool,
    /// 本连接的界面语言（`lang.set` 帧更新；默认 zh-CN）；WS 帧处理在 `i18n::scope(locale, ..)` 中执行。
    pub(super) locale: i18n::Locale,
    /// 只有主动发过 params.list / params.search 的客户端才收 1 Hz 参数进度，
    /// 避免给不关心参数的页面平白加压。
    pub(super) params_subscribed: bool,
    pub(super) ticker: Interval,
    /// 原生日志分析作业：每连接一个回送通道 + 运行中作业的取消句柄（req_id → flag）。
    /// 非 domain-logtools 发行版里通道永远没有生产者（recv 永久 pending），这样 select! 的
    /// 分支无需 cfg 属性——tokio::select! 不接受分支级 #[cfg]。
    #[cfg_attr(not(feature = "domain-logtools"), allow(dead_code))]
    pub(super) analysis_tx: mpsc::UnboundedSender<String>,
    pub(super) analysis_rx: mpsc::UnboundedReceiver<String>,
    /// 未完成的分析作业表（req_id → cancel flag）；**Drop 时统一置取消**。
    pub(super) analysis_jobs: AnalysisJobs,
}

/// 每连接未完成的分析作业表。
///
/// 连接结束时（正常断开 / 发送失败 / 初始 hello 失败 / panic unwind）本类型被 drop，
/// 把仍在表里的 cancel 标志全部置 true，让 detached 的 `log.analyze` 计算尽早退出。
/// 已收到结果/错误的任务在 `analysis_rx` 分支已 `remove`，不会被重复标记；
/// `log.analyze.cancel` 仍按原语义只置 flag、不 remove。
#[derive(Default)]
pub(super) struct AnalysisJobs(HashMap<String, Arc<AtomicBool>>);

#[cfg_attr(not(feature = "domain-logtools"), allow(dead_code))]
impl AnalysisJobs {
    pub(super) fn insert(&mut self, id: String, flag: Arc<AtomicBool>) {
        self.0.insert(id, flag);
    }

    pub(super) fn get(&self, id: &str) -> Option<&Arc<AtomicBool>> {
        self.0.get(id)
    }

    pub(super) fn remove(&mut self, id: &str) {
        self.0.remove(id);
    }
}

impl Drop for AnalysisJobs {
    fn drop(&mut self) {
        for flag in self.0.values() {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

impl ClientSession {
    pub(super) fn new(st: AppState) -> Self {
        let frames = st.hub.subscribe_frames();
        let control = st.hub.subscribe_control();
        let raw_rx = st.hub.subscribe_raw();
        let authed = st.token.is_none();
        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let (analysis_tx, analysis_rx) = mpsc::unbounded_channel::<String>();
        Self {
            st,
            frames,
            control,
            raw_rx,
            raw_gate: None,
            authed,
            locale: i18n::Locale::default(),
            params_subscribed: false,
            ticker,
            analysis_tx,
            analysis_rx,
            analysis_jobs: AnalysisJobs::default(),
        }
    }
}

/// 发送一条 JSON 帧；失败 = 原 `break`。
pub(super) async fn send_value(socket: &mut WebSocket, v: &Value) -> Result<(), Closed> {
    send_text(socket, &v.to_string()).await.map_err(|_| Closed)
}

/// 发送已序列化文本；失败 = 原 `break`。
pub(super) async fn send_str(socket: &mut WebSocket, s: &str) -> Result<(), Closed> {
    send_text(socket, s).await.map_err(|_| Closed)
}

/// 发送二进制帧；失败 = 原 `break`。
pub(super) async fn send_bin(socket: &mut WebSocket, b: Arc<Bytes>) -> Result<(), Closed> {
    send_binary(socket, b).await.map_err(|_| Closed)
}

/// `/ws` 连接主循环（原 `lib.rs::client_loop` L1198–L3033）。
pub(super) async fn run(mut socket: WebSocket, st: AppState) {
    st.hub.clients.fetch_add(1, Ordering::Relaxed);
    let mut sess = ClientSession::new(st);

    if sess.authed {
        if !send_hello(&mut socket, &sess.st.hub).await {
            sess.st.hub.clients.fetch_sub(1, Ordering::Relaxed);
            return;
        }
    } else {
        let _ = send_text(
            &mut socket,
            &crate::frames::Frame::AuthRequired { proto: 1 }.to_text(),
        )
        .await;
    }

    loop {
        tokio::select! {
            biased;

            // ---- 客户端 → 服务端 ----
            incoming = socket.recv() => {
                match incoming {
                    None => break,
                    Some(Err(e)) => { debug!(error = %e, "ws receive error"); break }
                    Some(Ok(Message::Close(_))) => break,
                    Some(Ok(Message::Text(txt))) => {
                        let loc = sess.locale;
                        if i18n::scope(loc, dispatch::handle_text(&mut sess, &mut socket, txt.as_str()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Some(Ok(_)) => {}
                }
            }

            // ---- 数据帧 ----
            f = sess.frames.recv() => {
                match f {
                    Ok(frame) => {
                        if !sess.authed { continue; }
                        if send_binary(&mut socket, frame).await.is_err() { break; }
                    }
                    Err(RecvError::Lagged(n)) => {
                        // 慢客户端：丢最旧帧，绝不阻塞广播（PITFALLS F2）
                        sess.st.hub.drop_frames.fetch_add(n, Ordering::Relaxed);
                    }
                    Err(RecvError::Closed) => break,
                }
            }

            // ---- 原始消息（只有订阅了才 poll）----
            r = sess.raw_rx.recv(), if sess.raw_gate.is_some() => {
                match r {
                    Ok(m) => {
                        let accept = sess.raw_gate.as_mut().map(|g| g.accept(&m)).unwrap_or(false);
                        if accept && send_text(&mut socket, &m.json).await.is_err() { break; }
                    }
                    Err(RecvError::Lagged(_)) => {
                        // 限流在客户端闸门里做；广播这层攒下的延迟直接丢
                    }
                    Err(RecvError::Closed) => break,
                }
            }

            // ---- 控制帧广播（status 等）----
            c = sess.control.recv() => {
                match c {
                    Ok(txt) => {
                        if !sess.authed { continue; }
                        if send_text(&mut socket, &txt).await.is_err() { break; }
                    }
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                }
            }

            // ---- 原生日志分析作业的进度/结果（每连接通道）----
            msg = sess.analysis_rx.recv() => {
                if let Some(msg) = msg {
                    if let Ok(v) = serde_json::from_str::<Value>(&msg) {
                        let ty = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
                        if (ty == "log.analyze.result" || ty == "log.analyze.error")
                            && let Some(id) = v.get("req_id").and_then(|x| x.as_str())
                        {
                            sess.analysis_jobs.remove(id);
                        }
                    }
                    if send_text(&mut socket, &msg).await.is_err() { break; }
                }
            }

            // ---- 1 Hz stats ----
            _ = sess.ticker.tick() => {
                if tick::on_tick(&mut sess, &mut socket).await.is_err() { break; }
            }
        }
    }

    sess.st.hub.clients.fetch_sub(1, Ordering::Relaxed);
    debug!("ws client disconnected");
}

/// 发送 hello 文本帧 + 当前遥测快照（二进制）。任一步失败返回 false。
pub(super) async fn send_hello(socket: &mut WebSocket, hub: &Arc<Hub>) -> bool {
    // 飞控身份（vehicle.info）随 hello 带一份：AUTOPILOT_VERSION 每条链路只请求一次，
    // 只在收到时广播的话，刷新页面重连的客户端会一直看不到那行信息。
    //
    // `streams` 是我们**请求**的数据流表（msgid / 名字 / 期望 Hz）。
    // 前端拿它和实际收到的频率对比——这是「改完流速率有没有把链路打满」的唯一可算依据。
    //
    // **不能用 `SRn_*` 参数**：ArduCopter 4.6+ 已经把那些参数移除了（实测 4.7.2 里
    // `SRn_*` 一个都没有，只剩 `SRTL_*` 那是 SmartRTL 的）。我们本来就用
    // `MAV_CMD_SET_MESSAGE_INTERVAL` 逐条请求，所以真值是这张表而不是参数。
    // BLE 用降速流表，目标频率必须报实际发出的那张表——否则前端拿它和实测比
    // 会把「故意降到 15 Hz」误读成丢包。端点字符串由 gcsd 规范化成 btle:...。
    let rates = if hub.link_endpoint().starts_with("btle:") {
        mav_core::streams::BLE_STREAM_RATES
    } else {
        mav_core::streams::STREAM_RATES
    };
    let streams: Vec<Value> = mav_core::streams::stream_table_for(rates)
        .into_iter()
        .map(|(id, name, hz)| json!({"id": id, "name": name, "hz": hz}))
        .collect();
    let mut hello = json!({
        "type": "hello",
        "proto": 1,
        "server": crate::SERVER_ID,
        "edition": crate::EDITION,
        "fields": hub.field_meta(),
        "streams": streams,
    });
    if let Some(v) = hub.vehicle_info()
        && let Some(o) = hello.as_object_mut()
    {
        o.insert("vehicle".into(), (*v).clone());
    }
    // 签名状态也随 hello 带一份（无密钥）：刷新页面后不必等下一帧 signing.status。
    if let Some(o) = hello.as_object_mut() {
        o.insert("signing".into(), hub.signing_status_json());
    }
    // 链路状态也随 hello 走一份：刷新页面后不用等下一次阶段变化，
    // 才知道现在到底连没连上、连的是哪个端点。
    if let Some(o) = hello.as_object_mut() {
        let st = hub.link_status_json();
        if let Some(inner) = st.as_object() {
            o.insert("link".into(), Value::Object(inner.clone()));
        }
    }
    if send_text(socket, &hello.to_string()).await.is_err() {
        return false;
    }
    let snap = hub.snapshot().await;
    send_binary(socket, snap).await.is_ok()
}

pub(super) async fn send_text(socket: &mut WebSocket, s: &str) -> Result<(), axum::Error> {
    socket.send(Message::Text(s.to_string().into())).await
}

pub(super) async fn send_binary(socket: &mut WebSocket, b: Arc<Bytes>) -> Result<(), axum::Error> {
    socket.send(Message::Binary(b.as_ref().clone())).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_analysis_jobs_cancels_only_pending_ones() {
        let done = Arc::new(AtomicBool::new(false));
        let pending = Arc::new(AtomicBool::new(false));
        let mut jobs = AnalysisJobs::default();
        jobs.insert("done".to_string(), done.clone());
        jobs.insert("pending".to_string(), pending.clone());
        jobs.remove("done");
        assert!(jobs.get("done").is_none());
        drop(jobs);
        assert!(
            !done.load(Ordering::Relaxed),
            "a removed job must not be marked cancelled"
        );
        assert!(
            pending.load(Ordering::Relaxed),
            "pending jobs must be marked cancelled when the connection ends"
        );
    }
}
