//! 1 Hz 定时推送（原 `client_loop` 的 `ticker.tick()` 分支，L2968–L3027）。
//!
//! 顺序固定（前端/测试依赖）：`raw.dropped` → `replay.progress` → `stats`（含 `last_pos`）
//! → `params.progress` + `params.coverage`。未鉴权连接整段跳过；任一发送失败返回
//! `Err(Closed)` 结束连接。
//!
//! 注意：`tokio::time::interval` 的首个 tick 立即就绪（`gcsd` 的 `params_coverage_ws_tests`
//! 依赖这一点），`ticker` 的创建仍在 `ClientSession::new` 中、hello 之前。

use std::sync::atomic::Ordering;

use axum::extract::ws::WebSocket;
use serde_json::json;

use super::session::{ClientSession, Closed, send_value};

pub(super) async fn on_tick(
    sess: &mut ClientSession,
    socket: &mut WebSocket,
) -> Result<(), Closed> {
    if !sess.authed {
        return Ok(());
    }
    // 原始消息限流统计（proto/raw.md §3 raw.dropped）：有丢弃才发
    if let Some(dropped) = sess.raw_gate.as_mut().and_then(|g| g.take_dropped()) {
        let msg = json!({"type":"raw.dropped","dropped":dropped,"window_s":1});
        send_value(socket, &msg).await?;
    }
    // 回放进度（1 Hz）：前端时间轴靠它走
    super::replay::push_progress(sess, socket).await?;
    let mut stats = json!({
        "type": "stats",
        "rx_msgs": sess.st.hub.rx_frames.load(Ordering::Relaxed),
        "pushed": sess.st.hub.push_count.load(Ordering::Relaxed),
        "drop_frames": sess.st.hub.drop_frames.load(Ordering::Relaxed),
        "clients": sess.st.hub.clients.load(Ordering::Relaxed),
        "uptime_s": sess.st.hub.uptime_s(),
        // 最近 1 秒的 MAVLink 线缆流量与发帧率（全部消息类型；断链为零）。
        // rx = 飞控→地面（下行），tx = 地面→飞控（上行）；字节含 header/CRC。
        "rx_bytes_per_s": sess.st.hub.rx_bytes_per_s.load(Ordering::Relaxed),
        "rx_frames_per_s": sess.st.hub.rx_frames_per_s.load(Ordering::Relaxed),
        "tx_bytes_per_s": sess.st.hub.tx_bytes_per_s.load(Ordering::Relaxed),
        "tx_frames_per_s": sess.st.hub.tx_frames_per_s.load(Ordering::Relaxed),
    });
    // 高精度位置搭这班车（1 Hz）：画轨迹用 f32 字段会是一格一格的锯齿，
    // 而 1 Hz + f64 就是 Mission Planner 那种平滑线。
    if let Some((lat, lon)) = sess.st.hub.last_pos()
        && let Some(o) = stats.as_object_mut()
    {
        o.insert("lat".into(), json!(lat));
        o.insert("lon".into(), json!(lon));
    }
    send_value(socket, &stats).await?;
    // 拉取期间按 1 Hz 推参数进度（proto/params.md §2：1 Hz 或每 100 条）
    if sess.params_subscribed
        && let Some(handle) = sess.st.params.as_ref()
    {
        let prog = crate::params_ws::progress_frame(&handle.progress());
        send_value(socket, &prog).await?;
        // 覆盖率（pdef VS 飞控实际参数表）搭同一班车：
        // 参数是分批到达的，只在 params.list 收尾时算一次会让数字停在
        // 「参数还没拉全」的那一刻；跟着 1 Hz 进度一起刷，界面上看到的就是
        // 当前的匹配度。每秒一次、每次约 6k 次哈希查找（见 ParamsHandle::coverage），
        // 相对这条 20–50 Hz 的遥测流可以忽略。
        //
        // 只在**订阅过参数**的连接上发：不关心参数的页面不该为它付带宽。
        let cov = crate::params_ws::coverage_frame(&handle.coverage());
        send_value(socket, &cov).await?;
    }
    Ok(())
}
