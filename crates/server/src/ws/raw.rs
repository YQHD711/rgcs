//! `raw.*`：原始消息闸门与订阅控制帧（`proto/raw.md`）。
//!
//! 来源：`crates/server/src/lib.rs` 的 `RawGate`（原 L3035–L3081）与
//! `raw.subscribe` / `raw.unsubscribe` 两个分支（原 L1451–L1486）。
//! 每次 tick 的 `raw.dropped` 由 `tick` 调用 [`RawGate::take_dropped`] 取出。

use std::collections::HashSet;
use std::time::{Duration, Instant};

use axum::extract::ws::WebSocket;
use serde_json::{Value, json};

use super::session::{ClientSession, Closed, send_value};
use crate::hub;

/// 单个客户端的原始消息闸门（`proto/raw.md` §2）。
///
/// 两条约束都在这里：按消息名过滤 + 每秒条数上限。
/// 超限**直接丢弃并计数**，不排队——调试面板不需要完整性，需要的是不拖垮实时链路。
pub(super) struct RawGate {
    names: Option<HashSet<String>>,
    max_hz: u32,
    window_start: Instant,
    count: u32,
    dropped: u64,
}

impl RawGate {
    pub(super) fn new(names: Option<HashSet<String>>, max_hz: u32) -> Self {
        Self {
            names,
            max_hz,
            window_start: Instant::now(),
            count: 0,
            dropped: 0,
        }
    }

    pub(super) fn accept(&mut self, m: &hub::RawMsg) -> bool {
        if let Some(names) = &self.names {
            if !names.contains(&m.name) {
                return false;
            }
        }
        // `max_hz == 0` = 不限流：连 Instant::now() 都不取，全量放行。
        // 这就是「地面站性能够，别替用户砍数据」的那一档。
        if self.max_hz == 0 {
            return true;
        }
        let now = Instant::now();
        if now.duration_since(self.window_start) >= Duration::from_secs(1) {
            self.window_start = now;
            self.count = 0;
        }
        if self.count >= self.max_hz {
            self.dropped += 1;
            return false;
        }
        self.count += 1;
        true
    }

    /// 取出本窗口累计的丢弃数（0 表示没有丢弃，返回 `None`）。
    /// 与原先 ticker 里 `if g.dropped > 0 { mem::take(&mut g.dropped) }` 等价。
    pub(super) fn take_dropped(&mut self) -> Option<u64> {
        if self.dropped > 0 {
            Some(std::mem::take(&mut self.dropped))
        } else {
            None
        }
    }
}

/// `raw.subscribe` / `raw.unsubscribe` 的定向应答（不发回广播）。
pub(super) async fn handle(
    sess: &mut ClientSession,
    socket: &mut WebSocket,
    v: &Value,
) -> Result<(), Closed> {
    match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
        "raw.subscribe" => {
            let names: Option<HashSet<String>> = v
                .get("names")
                .and_then(|x| x.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|n| n.as_str().map(str::to_owned))
                        .collect()
                })
                .filter(|s: &HashSet<String>| !s.is_empty());
            //
            // `max_hz: 0` = **不限流**（全量推送，proto/raw.md §2）。
            //
            // 原先硬夹在 1..=50，理由是「68 msg/s 全量的 JSON 会把 WS 打满」——
            // 在浏览器里跑前端的那套假设成立，但这台地面站是本机回环 + 原生客户端，
            // 全量 68 msg/s 约 40 KB/s，连 1% 的千兆链路都不到。默认全量，
            // 谁嫌吵谁自己往下调，而不是替用户砍掉数据。
            //
            // 上限给 2000 而不是干脆不夹：留一个上界防呆（手误传 999999），
            // 2000 Hz 已经远高于任何 MAVLink 链路的物理上限。
            let max_hz = match v.get("max_hz").and_then(|x| x.as_u64()) {
                Some(0) => 0,
                Some(n) => n.clamp(1, 2000) as u32,
                None => 10,
            };
            sess.raw_gate = Some(RawGate::new(names, max_hz));
            let ack = json!({"type":"raw.subscribed","max_hz":max_hz});
            send_value(socket, &ack).await?;
        }
        "raw.unsubscribe" => {
            sess.raw_gate = None;
            let ack = json!({"type":"raw.unsubscribed"});
            send_value(socket, &ack).await?;
        }
        _ => {}
    }
    Ok(())
}
