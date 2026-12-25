//! Foxglove Bridge（ROS 2）只读客户端与内置 ROS 数据源管理器（拓展版 `domain-ros`）。
//!
//! 协议：foxglove.websocket.v1 —— 文本帧 `advertise` / `unadvertise` / `serverInfo`，
//! 客户端发 `subscribe` / `unsubscribe`；二进制消息帧 `0x01 | subscription_id(u32 LE) |
//! timestamp_ns(u64 LE) | payload`。只订阅、不发布、不调用服务。
//!
//! 数据流：WebSocket → BridgeEvent → RosManager（合并频道、解码、按频道限速≤10Hz）→
//! 通过 `Hub::broadcast_control` 广播 `ros.state` / `ros.channels` / `ros.message` /
//! `ros.decodeError` 给页面；页面未打开也能在后台保持连接，新页面用 `ros.get` 取快照。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::ros2;
use server::hub::Hub;
use server::ros_cmd::RosCmd;

/// 单频道向页面广播的最高频率（更高频的样本直接丢弃，避免 WebSocket 洪泛）。
pub const UI_MAX_HZ: u64 = 10;
/// 同一频道解码错误事件的最小间隔。
const DECODE_ERROR_INTERVAL: Duration = Duration::from_secs(5);
/// 连接断开后的重连等待。
const RECONNECT_DELAY: Duration = Duration::from_secs(3);

/// Foxglove Bridge `advertise` 里的一个频道。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelInfo {
    pub id: u32,
    pub topic: String,
    pub encoding: String,
    pub schema_name: String,
    pub schema_encoding: String,
    pub schema: String,
}

impl ChannelInfo {
    fn summary_json(&self) -> Value {
        json!({
            "id": self.id,
            "topic": self.topic,
            "encoding": self.encoding,
            "schemaName": self.schema_name,
            "schemaEncoding": self.schema_encoding,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ServerEvent {
    ServerInfo { name: String },
    Advertise(Vec<ChannelInfo>),
    Unadvertise(Vec<u32>),
    Other(String),
}

fn parse_channel(v: &Value) -> Result<ChannelInfo, String> {
    let id = v
        .get("id")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| i18n::tr!("be.gcsd.ros_bridge.channel_missing_id"))?;
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Ok(ChannelInfo {
        id,
        topic: s("topic"),
        encoding: s("encoding"),
        schema_name: s("schemaName"),
        schema_encoding: s("schemaEncoding"),
        schema: s("schema"),
    })
}

/// 解析服务端文本帧（未知 op 返回 Other，由调用方忽略）。
fn parse_server_text(text: &str) -> Result<ServerEvent, String> {
    let v: Value = serde_json::from_str(text)
        .map_err(|e| i18n::tr!("be.gcsd.ros_bridge.text_not_json", "error" => e))?;
    let op = v.get("op").and_then(Value::as_str).unwrap_or("");
    match op {
        "serverInfo" => Ok(ServerEvent::ServerInfo {
            name: v
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("foxglove_bridge")
                .to_string(),
        }),
        "advertise" => {
            let mut channels = Vec::new();
            for c in v
                .get("channels")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                channels.push(parse_channel(c)?);
            }
            Ok(ServerEvent::Advertise(channels))
        }
        "unadvertise" => {
            let ids = v
                .get("channelIds")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .filter_map(|n| u32::try_from(n).ok())
                .collect();
            Ok(ServerEvent::Unadvertise(ids))
        }
        other => Ok(ServerEvent::Other(other.to_string())),
    }
}

/// 客户端订阅帧。`sub_id` 是本端生成的订阅标识，二进制回包按它路由。
pub fn subscribe_frame(sub_id: u32, channel_id: u32) -> String {
    json!({"op":"subscribe","subscriptions":[{"id":sub_id,"channelId":channel_id}]}).to_string()
}

pub fn unsubscribe_frame(sub_id: u32) -> String {
    json!({"op":"unsubscribe","subscriptionIds":[sub_id]}).to_string()
}

/// 一条已切出的 MessageData 二进制帧内容。
pub struct BinaryMessage<'a> {
    pub sub_id: u32,
    pub timestamp_ns: u64,
    pub payload: &'a [u8],
}

/// 解析服务端二进制消息帧。非 MessageData（如 Time）返回 None。
pub fn parse_binary_frame(data: &[u8]) -> Result<Option<BinaryMessage<'_>>, String> {
    let Some(&op) = data.first() else {
        return Err(i18n::tr!("be.gcsd.ros_bridge.empty_binary_frame"));
    };
    if op != 0x01 {
        // 0x02 = Time，其余保留；忽略未知非消息帧
        return Ok(None);
    }
    if data.len() < 13 {
        return Err(i18n::tr!(
            "be.gcsd.ros_bridge.message_frame_too_short",
            "len" => data.len()
        ));
    }
    let sub_id = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
    let ts = u64::from_le_bytes([
        data[5], data[6], data[7], data[8], data[9], data[10], data[11], data[12],
    ]);
    Ok(Some(BinaryMessage {
        sub_id,
        timestamp_ns: ts,
        payload: &data[13..],
    }))
}

/// 校验并规范化用户输入的桥地址：仅 `ws://`（不引 TLS 栈；wss 暂不支持）。
pub fn validate_url(input: &str) -> Result<String, String> {
    let t = input.trim();
    if t.is_empty() {
        return Err(i18n::tr!("be.gcsd.ros_bridge.url_empty"));
    }
    let rest = t
        .strip_prefix("ws://")
        .ok_or_else(|| i18n::tr!("be.gcsd.ros_bridge.url_only_ws"))?;
    let host_port = rest.split('/').next().unwrap_or("");
    if host_port.is_empty() {
        return Err(i18n::tr!("be.gcsd.ros_bridge.url_missing_host"));
    }
    if host_port
        .chars()
        .any(|c| c.is_whitespace() || c == '\r' || c == '\n')
    {
        return Err(i18n::tr!("be.gcsd.ros_bridge.url_whitespace"));
    }
    // 规整成 ws://host:port/ 形式（Foxglove 桥只服务根路径）
    Ok(format!("ws://{host_port}/"))
}

#[derive(Debug)]
enum ConnCmd {
    Subscribe { sub_id: u32, channel_id: u32 },
    Unsubscribe(u32),
}

#[derive(Debug)]
enum BridgeEvent {
    Connected {
        generation: u64,
        server_name: String,
    },
    Disconnected {
        generation: u64,
        error: String,
    },
    Channels {
        generation: u64,
        channels: Vec<ChannelInfo>,
    },
    Unadvertised {
        generation: u64,
        ids: Vec<u32>,
    },
    Message {
        generation: u64,
        sub_id: u32,
        timestamp_ns: u64,
        payload: Vec<u8>,
    },
    Fatal {
        generation: u64,
        error: String,
    },
}

async fn bridge_task(
    generation: u64,
    url: String,
    events: mpsc::Sender<BridgeEvent>,
    mut ctrl_rx: mpsc::Receiver<ConnCmd>,
) {
    let mut first = true;
    loop {
        if !first {
            tokio::time::sleep(RECONNECT_DELAY).await;
        }
        first = false;
        let ws = match tokio_tungstenite::connect_async(url.as_str()).await {
            Ok((ws, _resp)) => ws,
            Err(e) => {
                if events
                    .send(BridgeEvent::Disconnected {
                        generation,
                        error: i18n::tr!("be.gcsd.ros_bridge.connect_failed", "error" => e),
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                continue;
            }
        };
        let _ = events
            .send(BridgeEvent::Connected {
                generation,
                server_name: String::new(),
            })
            .await;
        let (mut write, mut read) = ws.split();
        loop {
            tokio::select! {
                cmd = ctrl_rx.recv() => {
                    let Some(cmd) = cmd else { return };
                    let text = match cmd {
                        ConnCmd::Subscribe { sub_id, channel_id } => subscribe_frame(sub_id, channel_id),
                        ConnCmd::Unsubscribe(id) => unsubscribe_frame(id),
                    };
                    if let Err(e) = write.send(Message::Text(text.into())).await {
                        let _ = events.send(BridgeEvent::Disconnected { generation, error: i18n::tr!("be.gcsd.ros_bridge.subscribe_send_failed", "error" => e) }).await;
                        break;
                    }
                }
                incoming = read.next() => {
                    match incoming {
                        Some(Ok(Message::Text(text))) => {
                            match parse_server_text(text.as_str()) {
                                Ok(ServerEvent::ServerInfo { name }) => {
                                    let _ = events.send(BridgeEvent::Connected { generation, server_name: name }).await;
                                }
                                Ok(ServerEvent::Advertise(channels)) => {
                                    let _ = events.send(BridgeEvent::Channels { generation, channels }).await;
                                }
                                Ok(ServerEvent::Unadvertise(ids)) => {
                                    let _ = events.send(BridgeEvent::Unadvertised { generation, ids }).await;
                                }
                                Ok(ServerEvent::Other(_)) => {}
                                Err(e) => { let _ = events.send(BridgeEvent::Fatal { generation, error: e }).await; }
                            }
                        }
                        Some(Ok(Message::Binary(data))) => {
                            match parse_binary_frame(&data) {
                                Ok(Some(m)) => {
                                    let _ = events.send(BridgeEvent::Message { generation, sub_id: m.sub_id, timestamp_ns: m.timestamp_ns, payload: m.payload.to_vec() }).await;
                                }
                                Ok(None) => {}
                                Err(e) => { let _ = events.send(BridgeEvent::Fatal { generation, error: e }).await; }
                            }
                        }
                        Some(Ok(Message::Close(_))) => {
                            let _ = events.send(BridgeEvent::Disconnected { generation, error: i18n::tr!("be.gcsd.ros_bridge.closed_by_bridge") }).await;
                            break;
                        }
                        Some(Ok(Message::Ping(p))) => { let _ = write.send(Message::Pong(p)).await; }
                        Some(Ok(_)) => {}
                        Some(Err(e)) => {
                            let _ = events.send(BridgeEvent::Disconnected { generation, error: i18n::tr!("be.gcsd.ros_bridge.connect_error", "error" => e) }).await;
                            break;
                        }
                        None => {
                            let _ = events.send(BridgeEvent::Disconnected { generation, error: i18n::tr!("be.gcsd.ros_bridge.connection_closed") }).await;
                            break;
                        }
                    }
                }
            }
        }
    }
}

struct UiState {
    generation: u64,
    url: String,
    status: &'static str,
    error: String,
    server_name: String,
    task: Option<tokio::task::JoinHandle<()>>,
    ctrl_tx: Option<mpsc::Sender<ConnCmd>>,
    channels: HashMap<u32, ChannelInfo>,
    sub_to_channel: HashMap<u32, u32>,
    subscribed_channels: HashSet<u32>,
    latest: HashMap<u32, Value>,
    latest_rich: HashMap<u32, Value>,
    counts: HashMap<u32, u64>,
    last_ui: HashMap<u32, Instant>,
    last_decode_error: HashMap<u32, Instant>,
    dropped_frames: u64,
    last_drop_notice: Option<Instant>,
}

impl UiState {
    fn new() -> Self {
        Self {
            generation: 0,
            url: String::new(),
            status: "idle",
            error: String::new(),
            server_name: String::new(),
            task: None,
            ctrl_tx: None,
            channels: HashMap::new(),
            sub_to_channel: HashMap::new(),
            subscribed_channels: HashSet::new(),
            latest: HashMap::new(),
            latest_rich: HashMap::new(),
            counts: HashMap::new(),
            last_ui: HashMap::new(),
            last_decode_error: HashMap::new(),
            dropped_frames: 0,
            last_drop_notice: None,
        }
    }

    fn state_json(&self) -> Value {
        let mut subscribed: Vec<u32> = self.subscribed_channels.iter().copied().collect();
        subscribed.sort_unstable();
        json!({
            "type": "ros.state",
            "url": self.url,
            "status": self.status,
            "error": self.error,
            "serverName": self.server_name,
            "channelCount": self.channels.len(),
            "subscribed": subscribed,
            "droppedFrames": self.dropped_frames,
        })
    }

    fn channels_json(&self) -> Value {
        let mut list: Vec<&ChannelInfo> = self.channels.values().collect();
        list.sort_by_key(|c| c.id);
        let channels: Vec<Value> = list
            .iter()
            .map(|c| {
                let mut v = c.summary_json();
                v["messageCount"] = json!(self.counts.get(&c.id).copied().unwrap_or(0));
                v
            })
            .collect();
        json!({"type": "ros.channels", "channels": channels})
    }

    fn stop(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
        self.ctrl_tx = None;
        self.sub_to_channel.clear();
        self.channels.clear();
        self.latest.clear();
        self.latest_rich.clear();
        self.counts.clear();
        self.last_ui.clear();
        self.last_decode_error.clear();
        self.last_drop_notice = None;
    }

    fn send_ctrl(&self, cmd: ConnCmd) {
        if let Some(tx) = &self.ctrl_tx {
            let _ = tx.try_send(cmd);
        }
    }
}

/// ROS 管理器主循环：接收 Web 命令、维护连接任务、解码并广播事件。
///
/// `shutdown_rx` 置 true 时退出循环并对当前连接任务 `state.stop()`（abort）。
/// 之前 manager 只有 `rx` 关闭才会退出，而 `Hub::ros` 持有 sender、manager 又持
/// `hub.clone()` —— 互相保活，进程退出前永不结束。
pub async fn run_manager(
    mut rx: mpsc::Receiver<RosCmd>,
    hub: std::sync::Arc<Hub>,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) {
    let mut state = UiState::new();
    let (ev_tx, mut ev_rx) = mpsc::channel::<BridgeEvent>(1024);
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        tokio::select! {
            biased;
            // 关停广播：退出并 abort 当前 ROS 连接任务（见循环后的 state.stop()）。
            _ = shutdown_rx.changed() => break,
            cmd = rx.recv() => {
                let Some(cmd) = cmd else { break };
                match cmd {
                    RosCmd::Configure { url } => {
                        state.stop();
                        state.generation += 1;
                        let generation = state.generation;
                        state.subscribed_channels.clear();
                        state.dropped_frames = 0;
                        state.server_name.clear();
                        match validate_url(&url) {
                            Err(e) => {
                                state.url = url;
                                state.status = "error";
                                state.error = e;
                                hub.broadcast_control(state.state_json().to_string());
                                hub.broadcast_control(state.channels_json().to_string());
                            }
                            Ok(url) => {
                                state.url = url.clone();
                                state.status = "connecting";
                                state.error.clear();
                                let (ctrl_tx, ctrl_rx2) = mpsc::channel::<ConnCmd>(64);
                                state.ctrl_tx = Some(ctrl_tx);
                                state.task = Some(tokio::spawn(bridge_task(generation, url, ev_tx.clone(), ctrl_rx2)));
                                hub.broadcast_control(state.state_json().to_string());
                                hub.broadcast_control(state.channels_json().to_string());
                            }
                        }
                    }
                    RosCmd::Disconnect => {
                        state.stop();
                        state.generation += 1;
                        state.url.clear();
                        state.status = "idle";
                        state.error.clear();
                        state.server_name.clear();
                        state.subscribed_channels.clear();
                        hub.broadcast_control(state.state_json().to_string());
                        hub.broadcast_control(state.channels_json().to_string());
                    }
                    RosCmd::Get => {
                        hub.broadcast_control(state.state_json().to_string());
                        hub.broadcast_control(state.channels_json().to_string());
                        for (ch, msg) in &state.latest {
                            if state.subscribed_channels.contains(ch) {
                                hub.broadcast_control(msg.to_string());
                            }
                        }
                        for (ch, rich) in &state.latest_rich {
                            if state.subscribed_channels.contains(ch) {
                                hub.broadcast_control(rich.to_string());
                            }
                        }
                    }
                    RosCmd::Subscribe { channel_id, enabled } => {
                        if enabled {
                            if !state.channels.contains_key(&channel_id) {
                                hub.broadcast_control(json!({"type":"ros.error","code":"no_channel","message": i18n::tr!("be.gcsd.ros_bridge.channel_not_found", "channel_id" => channel_id)}).to_string());
                                continue;
                            }
                            if state.subscribed_channels.insert(channel_id) {
                                let sub_id = channel_id;
                                state.sub_to_channel.insert(sub_id, channel_id);
                                state.send_ctrl(ConnCmd::Subscribe { sub_id, channel_id });
                            }
                        } else if state.subscribed_channels.remove(&channel_id) {
                            state.sub_to_channel.retain(|_, ch| *ch != channel_id);
                            state.send_ctrl(ConnCmd::Unsubscribe(channel_id));
                        }
                        hub.broadcast_control(state.state_json().to_string());
                    }
                }
            }
            ev = ev_rx.recv() => {
                let Some(ev) = ev else { break };
                match ev {
                    BridgeEvent::Connected { generation, server_name } => {
                        if generation != state.generation { continue; }
                        if !server_name.is_empty() { state.server_name = server_name; }
                        state.status = "connected";
                        state.error.clear();
                        hub.broadcast_control(state.state_json().to_string());
                    }
                    BridgeEvent::Disconnected { generation, error } => {
                        if generation != state.generation { continue; }
                        state.status = "reconnecting";
                        state.error = error;
                        hub.broadcast_control(state.state_json().to_string());
                    }
                    BridgeEvent::Fatal { generation, error } => {
                        if generation != state.generation { continue; }
                        state.error = error;
                        hub.broadcast_control(state.state_json().to_string());
                    }
                    BridgeEvent::Channels { generation, channels } => {
                        if generation != state.generation { continue; }
                        for c in channels { state.channels.insert(c.id, c); }
                        // 新/重连后的频道：为仍被订阅的频道重新发 subscribe
                        let ids: Vec<u32> = state.subscribed_channels.iter().copied().collect();
                        for ch in ids {
                            if state.channels.contains_key(&ch) {
                                state.sub_to_channel.insert(ch, ch);
                                state.send_ctrl(ConnCmd::Subscribe { sub_id: ch, channel_id: ch });
                            }
                        }
                        hub.broadcast_control(state.channels_json().to_string());
                    }
                    BridgeEvent::Unadvertised { generation, ids } => {
                        if generation != state.generation { continue; }
                        for id in ids { state.channels.remove(&id); }
                        hub.broadcast_control(state.channels_json().to_string());
                    }
                    BridgeEvent::Message { generation, sub_id, timestamp_ns, payload } => {
                        if generation != state.generation { continue; }
                        let Some(&channel_id) = state.sub_to_channel.get(&sub_id) else { continue };
                        if !state.subscribed_channels.contains(&channel_id) { continue; }
                        let now = Instant::now();
                        let min_gap = Duration::from_millis(1000 / UI_MAX_HZ);
                        if state.last_ui.get(&channel_id).is_some_and(|t| now.duration_since(*t) < min_gap) {
                            state.dropped_frames += 1;
                            // 丢弃计数最多 1 Hz 通知一次页面，不随被丢弃的帧洪泛
                            if state.last_drop_notice.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1)) {
                                state.last_drop_notice = Some(now);
                                hub.broadcast_control(state.state_json().to_string());
                            }
                            continue;
                        }
                        let Some(ch) = state.channels.get(&channel_id) else { continue };
                        match ros2::decode_channel(&ch.encoding, &ch.schema_encoding, &ch.schema_name, &ch.schema, &payload) {
                            Ok(value) => {
                                state.last_ui.insert(channel_id, now);
                                let truncated = ros2::value_truncated(&value);
                                let count = state.counts.entry(channel_id).or_insert(0);
                                *count += 1;
                                let seq = *count;
                                let msg = json!({
                                    "type": "ros.message",
                                    "channelId": channel_id,
                                    "topic": ch.topic,
                                    "seq": seq,
                                    "timestampNs": timestamp_ns,
                                    "truncated": truncated,
                                    "droppedFrames": state.dropped_frames,
                                    "value": value,
                                });
                                state.latest.insert(channel_id, msg.clone());
                                hub.broadcast_control(msg.to_string());
                                // 富数据专用视图（图像 / 栅格 / 扫描 / 点云）：与通用 Raw 同一 seq
                                match ros2::decode_rich(&ch.schema_name, &ch.schema_encoding, &ch.encoding, &payload) {
                                    Ok(Some(rich)) => {
                                        let rich_msg = json!({
                                            "type": "ros.rich",
                                            "channelId": channel_id,
                                            "seq": seq,
                                            "kind": rich.kind,
                                            "data": rich.data,
                                        });
                                        state.latest_rich.insert(channel_id, rich_msg.clone());
                                        hub.broadcast_control(rich_msg.to_string());
                                    }
                                    Ok(None) => {}
                                    Err(e) => {
                                        hub.broadcast_control(json!({"type":"ros.richError","channelId":channel_id,"seq":seq,"message":e}).to_string());
                                    }
                                }
                            }
                            Err(e) => {
                                state.last_ui.insert(channel_id, now);
                                let should = state.last_decode_error.get(&channel_id).is_none_or(|t| now.duration_since(*t) >= DECODE_ERROR_INTERVAL);
                                if should {
                                    state.last_decode_error.insert(channel_id, now);
                                    hub.broadcast_control(json!({"type":"ros.decodeError","channelId":channel_id,"topic":ch.topic,"message":e}).to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    state.stop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_advertise_and_unadvertise() {
        let text = r#"{"op":"advertise","channels":[{"id":2,"topic":"/chatter","encoding":"cdr","schemaName":"std_msgs/msg/String","schemaEncoding":"ros2msg","schema":"string data"}],"services":[]}"#;
        let ev = parse_server_text(text).unwrap();
        let ServerEvent::Advertise(ch) = ev else {
            panic!()
        };
        assert_eq!(ch.len(), 1);
        assert_eq!(ch[0].id, 2);
        assert_eq!(ch[0].topic, "/chatter");
        assert_eq!(ch[0].encoding, "cdr");
        let ev = parse_server_text(r#"{"op":"unadvertise","channelIds":[2,3]}"#).unwrap();
        assert_eq!(ev, ServerEvent::Unadvertise(vec![2, 3]));
    }

    #[test]
    fn subscribe_and_unsubscribe_frames_match_protocol() {
        let v: Value = serde_json::from_str(&subscribe_frame(7, 2)).unwrap();
        assert_eq!(v["op"], "subscribe");
        assert_eq!(v["subscriptions"][0]["id"], 7);
        assert_eq!(v["subscriptions"][0]["channelId"], 2);
        let v: Value = serde_json::from_str(&unsubscribe_frame(7)).unwrap();
        assert_eq!(v["op"], "unsubscribe");
        assert_eq!(v["subscriptionIds"][0], 7);
    }

    #[test]
    fn binary_frame_decodes_subscription_timestamp_and_payload() {
        let mut frame = vec![0x01];
        frame.extend_from_slice(&5u32.to_le_bytes());
        frame.extend_from_slice(&123456789u64.to_le_bytes());
        frame.extend_from_slice(b"payload");
        let m = parse_binary_frame(&frame).unwrap().unwrap();
        assert_eq!(m.sub_id, 5);
        assert_eq!(m.timestamp_ns, 123_456_789);
        assert_eq!(m.payload, b"payload");
        assert!(parse_binary_frame(&[0x02, 1, 2]).unwrap().is_none());
        assert!(parse_binary_frame(&[0x01, 0]).is_err());
    }

    #[test]
    fn validate_url_only_allows_plain_websocket() {
        assert_eq!(
            validate_url(" ws://127.0.0.1:8765 ").unwrap(),
            "ws://127.0.0.1:8765/"
        );
        assert_eq!(
            validate_url("ws://ros.local:8765/some/path").unwrap(),
            "ws://ros.local:8765/"
        );
        assert!(validate_url("http://x").is_err());
        assert!(validate_url("wss://x").is_err());
        assert!(validate_url("ws://").is_err());
        assert!(validate_url("ws://a b:1").is_err());
    }

    #[test]
    fn state_and_channels_json_are_ui_safe() {
        let mut s = UiState::new();
        let mut ch = ChannelInfo {
            id: 1,
            topic: "/imu".into(),
            encoding: "cdr".into(),
            schema_name: "sensor_msgs/Imu".into(),
            schema_encoding: "ros2msg".into(),
            schema: "secret schema text".into(),
        };
        s.channels.insert(1, ch.clone());
        s.counts.insert(1, 3);
        let j = s.channels_json();
        assert_eq!(j["channels"][0]["topic"], "/imu");
        assert_eq!(j["channels"][0]["messageCount"], 3);
        assert!(
            j["channels"][0].get("schema").is_none(),
            "UI channel list must not include the full schema text"
        );
        let st = s.state_json();
        assert_eq!(st["status"], "idle");
        ch.id = 2;
        let _ = ch;
    }

    fn cdr_string_payload(s: &str) -> Vec<u8> {
        let mut p = vec![0, 1, 0, 0];
        p.extend_from_slice(&((s.len() + 1) as u32).to_le_bytes());
        p.extend_from_slice(s.as_bytes());
        p.push(0);
        p
    }

    fn cdr_image_payload() -> Vec<u8> {
        fn pad4(p: &mut Vec<u8>) {
            while (p.len() - 4) % 4 != 0 {
                p.push(0);
            }
        }
        fn u32v(p: &mut Vec<u8>, v: u32) {
            pad4(p);
            p.extend_from_slice(&v.to_le_bytes());
        }
        fn strv(p: &mut Vec<u8>, s: &str) {
            u32v(p, (s.len() + 1) as u32);
            p.extend_from_slice(s.as_bytes());
            p.push(0);
        }
        let mut p = vec![0, 1, 0, 0];
        u32v(&mut p, 0);
        u32v(&mut p, 0);
        strv(&mut p, "camera"); // header
        u32v(&mut p, 2);
        u32v(&mut p, 2); // height, width
        strv(&mut p, "rgb8");
        p.push(0); // is_bigendian
        u32v(&mut p, 6); // step
        u32v(&mut p, 12);
        p.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 0]);
        p
    }
    const IMAGE_SCHEMA: &str = "std_msgs/Header header\nuint32 height\nuint32 width\nstring encoding\nuint8 is_bigendian\nuint32 step\nuint8[] data\n================================================================================\nMSG: std_msgs/Header\nbuiltin_interfaces/Time stamp\nstring frame_id\n================================================================================\nMSG: builtin_interfaces/Time\nint32 sec\nuint32 nanosec";
    fn binary_message(sub_id: u32, ts: u64, payload: &[u8]) -> Vec<u8> {
        let mut f = vec![0x01];
        f.extend_from_slice(&sub_id.to_le_bytes());
        f.extend_from_slice(&ts.to_le_bytes());
        f.extend_from_slice(payload);
        f
    }

    async fn collect_until(
        rx: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<String>>,
        timeout: Duration,
        mut pred: impl FnMut(&[Value]) -> bool,
    ) -> Vec<Value> {
        let start = Instant::now();
        let mut frames: Vec<Value> = Vec::new();
        loop {
            let left = timeout
                .checked_sub(start.elapsed())
                .unwrap_or(Duration::ZERO);
            if left.is_zero() {
                panic!(
                    "timed out waiting for event; received: {}",
                    serde_json::to_string(&frames).unwrap_or_default()
                );
            }
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(s)) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&s) {
                        frames.push(v);
                        if pred(&frames) {
                            return frames;
                        }
                    }
                }
                _ => panic!(
                    "timed out waiting for event or channel closed; received: {}",
                    serde_json::to_string(&frames).unwrap_or_default()
                ),
            }
        }
    }

    #[tokio::test]
    async fn end_to_end_with_fake_foxglove_bridge() {
        use futures::{SinkExt, StreamExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::tungstenite::Message;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let (mut write, mut read) = ws.split();
            write.send(Message::Text(json!({"op":"serverInfo","name":"fake_foxglove_bridge","capabilities":["subscribe"]}).to_string().into())).await.unwrap();
            write.send(Message::Text(json!({"op":"advertise","channels":[
                {"id":1,"topic":"/chatter","encoding":"cdr","schemaName":"std_msgs/msg/String","schemaEncoding":"ros2msg","schema":"string data"},
                {"id":2,"topic":"/custom","encoding":"json","schemaName":"","schemaEncoding":"","schema":""},
                {"id":3,"topic":"/idl_topic","encoding":"cdr","schemaName":"x/msg/Y","schemaEncoding":"ros2idl","schema":"module x { struct Y {}; };"},
                {"id":4,"topic":"/camera/image_raw","encoding":"cdr","schemaName":"sensor_msgs/msg/Image","schemaEncoding":"ros2msg","schema":IMAGE_SCHEMA}
            ],"services":[]}).to_string().into())).await.unwrap();
            let mut ts = 1_000u64;
            while let Some(Ok(msg)) = read.next().await {
                let Message::Text(text) = msg else { continue };
                let v: Value = serde_json::from_str(text.as_str()).unwrap();
                if v["op"] != "subscribe" {
                    continue;
                }
                for sub in v["subscriptions"].as_array().cloned().unwrap_or_default() {
                    let sub_id = sub["id"].as_u64().unwrap_or(0) as u32;
                    let ch = sub["channelId"].as_u64().unwrap_or(0);
                    match ch {
                        1 => {
                            for burst in 0..2 {
                                for i in 0..8 {
                                    ts += 1;
                                    let payload = cdr_string_payload(&format!("hello-{burst}-{i}"));
                                    write
                                        .send(Message::Binary(
                                            binary_message(sub_id, ts, &payload).into(),
                                        ))
                                        .await
                                        .unwrap();
                                }
                                tokio::time::sleep(Duration::from_millis(160)).await;
                            }
                        }
                        2 => {
                            let payload = br#"{"temperature":21.5,"ok":true}"#;
                            write
                                .send(Message::Binary(binary_message(sub_id, ts, payload).into()))
                                .await
                                .unwrap();
                        }
                        3 => {
                            write
                                .send(Message::Binary(
                                    binary_message(sub_id, ts, &[0, 1, 0, 0, 0]).into(),
                                ))
                                .await
                                .unwrap();
                        }
                        4 => {
                            let payload = cdr_image_payload();
                            write
                                .send(Message::Binary(binary_message(sub_id, ts, &payload).into()))
                                .await
                                .unwrap();
                        }
                        _ => {}
                    }
                }
            }
        });

        let hub = Hub::new(64);
        let mut rx = hub.subscribe_control();
        let (tx, mgr_rx) = mpsc::channel::<RosCmd>(16);
        let hub2 = hub.clone();
        let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let manager = tokio::spawn(async move { run_manager(mgr_rx, hub2, shutdown_rx).await });

        tx.send(RosCmd::Configure {
            url: format!("ws://{addr}"),
        })
        .await
        .unwrap();
        let frames = collect_until(&mut rx, Duration::from_secs(2), |f| {
            f.iter().any(|x| {
                x["type"] == "ros.channels"
                    && x["channels"].as_array().is_some_and(|a| a.len() == 4)
            })
        })
        .await;
        assert!(
            frames
                .iter()
                .any(|x| x["type"] == "ros.state" && x["status"] == "connected"),
            "{frames:?}"
        );
        // 频道列表不含 schema 正文
        let chframe = frames.iter().find(|x| x["type"] == "ros.channels").unwrap();
        assert!(chframe["channels"][0].get("schema").is_none());

        tx.send(RosCmd::Subscribe {
            channel_id: 1,
            enabled: true,
        })
        .await
        .unwrap();
        let frames = collect_until(&mut rx, Duration::from_secs(3), |f| {
            f.iter()
                .filter(|x| x["type"] == "ros.message" && x["channelId"] == 1)
                .count()
                >= 2
        })
        .await;
        let msgs: Vec<&Value> = frames
            .iter()
            .filter(|x| x["type"] == "ros.message" && x["channelId"] == 1)
            .collect();
        assert!(
            msgs.len() <= 4,
            "10 Hz rate limit should drop burst samples, got {}",
            msgs.len()
        );
        assert_eq!(msgs[0]["value"]["data"], "hello-0-0");
        assert_eq!(msgs[0]["topic"], "/chatter");
        assert_eq!(msgs[0]["truncated"], false);
        // 至少有一条来自第二批（160ms 后），且 droppedFrames 有累计
        assert!(
            frames.iter().any(|x| {
                x["type"] == "ros.message"
                    && x["channelId"] == 1
                    && x["value"]["data"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("hello-1-"))
            }),
            "{frames:?}"
        );
        assert!(frames.iter().any(|x| {
            x["type"] == "ros.message" && x["droppedFrames"].as_u64().unwrap_or(0) > 0
        }));

        // JSON 频道原样解码
        tx.send(RosCmd::Subscribe {
            channel_id: 2,
            enabled: true,
        })
        .await
        .unwrap();
        let frames = collect_until(&mut rx, Duration::from_secs(2), |f| {
            f.iter()
                .any(|x| x["type"] == "ros.message" && x["channelId"] == 2)
        })
        .await;
        let jm = frames
            .iter()
            .find(|x| x["type"] == "ros.message" && x["channelId"] == 2)
            .unwrap();
        assert_eq!(jm["value"]["temperature"], 21.5);
        assert_eq!(jm["value"]["ok"], true);

        // 不支持的 ros2idl 给出解码错误而不是断开/崩溃
        tx.send(RosCmd::Subscribe {
            channel_id: 3,
            enabled: true,
        })
        .await
        .unwrap();
        let frames = collect_until(&mut rx, Duration::from_secs(2), |f| {
            f.iter()
                .any(|x| x["type"] == "ros.decodeError" && x["channelId"] == 3)
        })
        .await;
        let de = frames
            .iter()
            .find(|x| x["type"] == "ros.decodeError" && x["channelId"] == 3)
            .unwrap();
        assert!(de["message"].as_str().unwrap_or("").contains("ros2idl"));

        // 图像富数据：通用 Raw 也拿到值，同时 ros.rich 携带完整像素 base64 供图像视图
        tx.send(RosCmd::Subscribe {
            channel_id: 4,
            enabled: true,
        })
        .await
        .unwrap();
        let frames = collect_until(&mut rx, Duration::from_secs(2), |f| {
            f.iter()
                .any(|x| x["type"] == "ros.rich" && x["channelId"] == 4)
        })
        .await;
        let rich = frames
            .iter()
            .find(|x| x["type"] == "ros.rich" && x["channelId"] == 4)
            .unwrap();
        assert_eq!(rich["kind"], "image");
        assert_eq!(rich["data"]["width"], 2);
        assert_eq!(rich["data"]["height"], 2);
        assert_eq!(rich["data"]["encoding"], "rgb8");
        assert_eq!(
            rich["data"]["dataBase64"].as_str().unwrap_or("").len(),
            16,
            "12 raw pixel bytes -> 16 base64 characters"
        );
        let img_msg = frames
            .iter()
            .find(|x| x["type"] == "ros.message" && x["channelId"] == 4)
            .unwrap();
        assert_eq!(img_msg["seq"], rich["seq"]);
        assert_eq!(img_msg["value"]["width"], 2);
        assert_eq!(
            img_msg["value"]["data"].as_array().map(|a| a.len()),
            Some(12)
        );

        // 快照请求：state + channels + 已订阅频道最新消息
        tx.send(RosCmd::Get).await.unwrap();
        let frames = collect_until(&mut rx, Duration::from_secs(2), |f| {
            f.iter().any(|x| x["type"] == "ros.state")
                && f.iter().any(|x| x["type"] == "ros.channels")
                && f.iter()
                    .any(|x| x["type"] == "ros.message" && x["channelId"] == 2)
        })
        .await;
        let st = frames.iter().find(|x| x["type"] == "ros.state").unwrap();
        assert_eq!(st["serverName"], "fake_foxglove_bridge");
        assert_eq!(st["subscribed"], json!([1, 2, 3, 4]));

        // 断开：回到 idle 且频道清空
        tx.send(RosCmd::Disconnect).await.unwrap();
        let frames = collect_until(&mut rx, Duration::from_secs(2), |f| {
            f.iter()
                .any(|x| x["type"] == "ros.state" && x["status"] == "idle")
                && f.iter().any(|x| {
                    x["type"] == "ros.channels"
                        && x["channels"].as_array().is_some_and(|a| a.is_empty())
                })
        })
        .await;
        assert!(frames.iter().any(|x| x["type"] == "ros.channels"
            && x["channels"].as_array().is_some_and(|a| a.is_empty())));
        drop(tx);
        let _ = tokio::time::timeout(Duration::from_secs(2), manager).await;
        server.abort();
    }
}
