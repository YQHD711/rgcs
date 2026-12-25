//! 遥测枢纽：聚合状态 + 定频推送。
//!
//! 架构（对应 PITFALLS F2 与 proto/frames.md §4）：
//!
//! * 只有一个 `Aggregator`，被所有客户端共享；**每帧只编码一次**，广播给所有人。
//! * 推送走 `broadcast`，慢客户端拿到 `Lagged` 时**丢最旧帧**而不是阻塞链路。
//! * 没有订阅者时仍然聚合（dirty 会被及时清掉），不会积累。

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use bytes::Bytes;
use mav_core::mavlink::Message as _;
use telemetry::Aggregator;
use tokio::sync::{Mutex, broadcast};
use tracing::warn;

use crate::protocol::{Entry, encode_telemetry, entries_from_mask};

#[derive(Debug, Clone, serde::Serialize)]
pub struct FieldMeta {
    pub id: u16,
    pub name: &'static str,
    pub unit: &'static str,
}

/// 一条原始 MAVLink 消息（Raw Messages 面板用，见 `proto/raw.md`）。
///
/// `json` 是**已经组装好的整帧文本**：多个客户端共享同一份，
/// 所以序列化只做一次（每个连接各序列化一次是 CPU 灾难）。
#[derive(Clone, Debug)]
pub struct RawMsg {
    pub name: String,
    pub sysid: u8,
    pub compid: u8,
    pub t: f64,
    pub json: Arc<String>,
}

/// raw 帧的线上形状（`proto/raw.md`）。直接 `#[derive(Serialize)]` 写成文本，
/// 不再经 `json!` 搭一棵 Value 树再 `to_string()` —— 那条路径在 50 Hz 下每条消息
/// 都要多分配并释放一整棵中间树。
#[derive(serde::Serialize)]
struct RawPayload<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    msg: &'a str,
    sysid: u8,
    compid: u8,
    seq: u8,
    t: f64,
    fields: &'a serde_json::Map<String, serde_json::Value>,
}

/// 链路控制命令。
///
/// 为什么不是「只发一个 source 字符串」：断开和连接是同一类命令。
/// 把断开实现成发空串或魔法串，链路循环里就会多出一条只能靠注释解释的分支。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkCmd {
    /// 换到（或重连）某个端点：tcp:... / serial:... / btle:... / auto
    Connect(String),
    /// 主动断开：断开后**不再自动重连**，直到下一条 Connect
    Disconnect,
}

/// 链路当前处于哪一步 —— 界面上「连接状态」的唯一真值来源。
///
/// 故意把 connecting / connected / disconnected / idle 分开：
/// connected 只代表字节流通了（串口打开、socket 建好），飞控在不在说话
/// 要看 hb_age_s。两者混为一谈，正是「看着连着、其实没连上」的来源。
#[derive(Debug, Clone)]
struct LinkState {
    phase: &'static str,
    endpoint: String,
    since: Instant,
    /// 最近一次失败原因（连不上 / 端点解析不了）。成功建链时清空。
    /// 放在状态里而不是只广播一次：刷新页面的人也要能看到上次为什么失败。
    /// 英文回退文案（兼容旧前端/日志）；界面展示用 `error_code` + `error_params` 查词典（D-029）。
    error: String,
    /// 稳定错误码（`link.*` / `bt.*`；空串 = 无错误）。
    error_code: String,
    /// 错误码参数（JSON 对象；无参数时 `{}`）。
    error_params: serde_json::Value,
    /// 统一连接管理器提供的附加状态（来源 / 重试 / 探测进度 / 候选 / 最近使用）。
    meta: LinkMeta,
}

/// 统一连接管理器写入 Hub 的附加状态（link.status 的新增字段来源）。
///
/// 为什么放 Hub：link.status 是前端「连接状态」的唯一真值；管理器只负责更新它，
/// WebSocket / hello / 1 Hz 广播 / 前端都从同一份快照读取，不再各自维护一份。
#[derive(Debug, Clone, Default)]
pub struct LinkMeta {
    /// 当前目标怎么来的："auto"（自动探测）/ "manual"（手动指定）/ ""（无）。
    pub source: &'static str,
    /// 掉线重连序列：0 = 不在重连；1 = 第 1 次重试（等待中或进行中），再失败递增。
    pub retry_attempt: u32,
    /// 当前生效的重试间隔（秒）；0 = 只试一轮、不自动重试。
    pub retry_interval_s: f64,
    /// 下一次重试的时间点；仅 phase=disconnected 等待中为 Some。
    pub retry_at: Option<Instant>,
    /// auto 探测进度（已完成/总数）；非探测时 None。
    pub probe_done: Option<u32>,
    pub probe_total: Option<u32>,
    /// 上次成功建链的端点。
    pub last_ok: String,
    /// 最近使用过的端点（最多 20 条，最近在前）。
    pub recent: Vec<String>,
    /// 本轮 auto 目标的实际候选端点（去重后按优先级扁平）。
    pub candidates: Vec<String>,
}

impl Default for LinkState {
    fn default() -> Self {
        Self {
            phase: "idle",
            endpoint: String::new(),
            since: Instant::now(),
            error: String::new(),
            error_code: String::new(),
            error_params: serde_json::json!({}),
            meta: LinkMeta::default(),
        }
    }
}

/// 一条链路的全部下行通道。
///
/// 为什么合成一个结构：以前这里是 9 个平行的 `std::sync::Mutex<Option<Sender<…>>>`，
/// 每个都要 `lock().expect("… poisoned")`——28 处 panic 点；而且「注入了 6 个、
/// 漏了 3 个」这种**半初始化状态**没有任何东西能发现，症状是某个功能默默回
/// `not_supported`，看起来像"回放模式不支持"。
///
/// 现在一把锁一个结构：注入走 `Hub::channels()`，读取也全部经它。断开链路时
/// 可以整体清空（见 `clear_link_channels`），不会漏。
///
/// 为什么仍然用 `std::sync::Mutex` 而不是 tokio 的：临界区只有 clone / try_send /
/// 赋值，没有 await。用 tokio 的反而容易在 `select!` 分支里被跨 await 持有。
#[derive(Default)]
struct Channels {
    /// 参数写入队列（阶段 2）。None = 链路不支持写入（回放模式）
    write: Option<crate::param_write::WriteTx>,
    /// 任务命令队列（阶段 3）
    mission: Option<crate::mission_cmd::MissionTx>,
    /// 集结点命令队列（proto/rally.md）
    rally: Option<crate::rally_cmd::RallyTx>,
    /// 多边形围栏命令队列（proto/fence.md）
    fence: Option<crate::fence_cmd::FenceTx>,
    /// MAVLink Console 命令队列（proto/console.md）
    console: Option<crate::console_cmd::ConsoleTx>,
    /// 串口直通 / DShot(BLHeli 4way) 直通命令队列（proto/passthrough.md）
    passthrough: Option<crate::passthrough_cmd::PassthroughTx>,
    /// 通用命令队列（proto/command.md）
    command: Option<crate::command_cmd::CommandTx>,
    /// OSD 屏幕读写队列（osd.read / osd.write）：由持有链路的 gcsd 消费。
    osd: Option<crate::osd::OsdTx>,
    /// 手动控制（虚拟摇杆）。与命令队列分开：高频无回执，不排队。
    manual: Option<tokio::sync::mpsc::Sender<crate::manual_cmd::ManualInput>>,
    /// 执行器测试（310）的高频通道。与 manual 同理：不排队、满了丢帧。
    actuator: Option<tokio::sync::mpsc::Sender<crate::actuator_cmd::ActuatorTest>>,
    /// GUIDED 位置目标（"点击飞到此处"）。同样不排队等 ACK。
    guided: Option<tokio::sync::mpsc::Sender<crate::guided_cmd::GotoTarget>>,
    /// RTCM 差分流：NTRIP 客户端 → pump → `GPS_RTCM_DATA`。
    ///
    /// 容量小（32 片）是刻意的：RTCM 是可丢的流，积压只会增加延迟。
    rtcm: Option<tokio::sync::mpsc::Sender<crate::rtk::RtcmPacket>>,
    /// 运行期链路控制：server 收 link.connect / link.disconnect → 投递命令 →
    /// gcsd 重建/断开链路。用 mpsc 而不是 watch：这些是有序命令。
    link: Option<tokio::sync::mpsc::Sender<LinkCmd>>,
    /// 机载日志下载（proto/log.md 的 log.remote.*）。
    ///
    /// 与前几个通道同一套理由：下载协议必须由**持有会话的一端**发出去，
    /// 而收命令的是 server。容量 4 就够（列表/下载/取消，都是人手点的）。
    log_remote: Option<crate::log_remote::LogRemoteTx>,
    /// 自动连接探测的取消开关。新命令一来就置 true，探测立刻收工。
    link_cancel: Option<tokio::sync::watch::Sender<bool>>,
}

/// HEARTBEAT 里学到的链路身份（`status` 帧要带出去）。
#[derive(Default, Clone)]
struct LinkIdentity {
    mavlink_version: u8,
    sysid: u8,
    compid: u8,
}

pub struct Hub {
    state: Mutex<Aggregator>,
    frames: broadcast::Sender<Arc<Bytes>>,
    control: broadcast::Sender<Arc<String>>,
    /// 原始消息广播（容量小：只在有人订阅时才有内容）
    raw: broadcast::Sender<RawMsg>,
    /// 序列化次数（用于统计：确认"没有订阅者时不序列化"）
    pub raw_serialized: AtomicU64,
    /// 回放时间轴；live 模式下为 `None`（控制帧会回 `not_replay`）
    replay: std::sync::Mutex<Option<Arc<crate::replay_ctl::ReplayCtl>>>,
    /// 这条链路的全部通道（一把锁）。断开时整体清空。
    channels: std::sync::Mutex<Channels>,
    /// 内置 ROS 数据源命令队列（拓展版 domain-ros）。它与飞控链路无关，不随链路切换清空。
    ros: std::sync::Mutex<Option<crate::ros_cmd::RosTx>>,
    /// 最后一次识别出的飞控身份（`vehicle.info` 帧）。
    ///
    /// 为什么要存：AUTOPILOT_VERSION 每条链路只请求一次，而前端随时可能刷新页面
    /// 重连。只广播不存，后连的客户端就永远看不到这行信息，只能等下次重连飞控。
    /// 存的是**已经组装好的 JSON**：新连接直接抄走，不需要重新解析。
    vehicle_info: std::sync::Mutex<Option<Arc<serde_json::Value>>>,
    command_seq: AtomicU64,
    /// 写入请求号分配器
    write_seq: AtomicU64,
    pub seq: AtomicU32,
    started: Instant,
    pub rx_frames: AtomicU64,
    /// 最近 1 秒窗口的 MAVLink 上下行字节数与帧数（gcsd 每秒更新；断链清零）。
    /// 流量是**线缆字节**（header/CRC/签名都含），不是 payload；口径见 proto/frames.md `stats`。
    pub rx_bytes_per_s: AtomicU64,
    pub rx_frames_per_s: AtomicU64,
    pub tx_bytes_per_s: AtomicU64,
    pub tx_frames_per_s: AtomicU64,
    /// pump 内部 100 ms 定时器累计拍数。看门狗用它区分「链路暂时没有 MAVLink 帧」（如
    /// BLHeli 原始直通期间暂停心跳）与「pump 循环真的卡死」；只在 pump 循环仍在跑时递增。
    pub pump_ticks: AtomicU64,
    pub push_count: AtomicU64,
    pub drop_frames: AtomicU64,
    pub clients: AtomicU64,
    no_subscriber_logged: std::sync::atomic::AtomicBool,
    /// 推送循环是否已启动。`spawn_pusher` 用它做幂等，避免重复调用启动多个循环。
    pusher_started: std::sync::atomic::AtomicBool,
    /// 链路阶段（idle / connecting / connected / disconnected）。
    link_state: std::sync::Mutex<LinkState>,
    /// 链路身份（MAVLink 版本 / sysid / compid）。心跳学到之前全是 0。
    identity: std::sync::Mutex<LinkIdentity>,
    /// 最近一次 HEARTBEAT 的时刻。None = 这条链路上还一条心跳都没收到。
    last_hb: std::sync::Mutex<Option<Instant>>,
    /// 最近一次 MAVLink 签名状态快照（signing.status，已脱敏、无密钥）。
    /// gcsd 的链路 pump 在会话计数变化时更新；hello / signing.get / 后连客户端都读它。
    signing_status: std::sync::Mutex<serde_json::Value>,
    /// 最近一次 GNSS_INTEGRITY 控制帧快照及其到达时刻（GAP 5.9，proto/gnss.md）。
    /// None = 本进程尚未收到过任何 GNSS_INTEGRITY；`gnss.get` 此时回 available:false。
    /// 到达时刻用于给后连客户端计算 `age_ms`，避免把断开前的旧快照当成刚收到的数据。
    gnss_integrity: std::sync::Mutex<Option<(serde_json::Value, Instant)>>,
    /// 最近一次 OSD 读/写后的状态快照（`osd.state` 的 body）：gcsd 在结果出来时更新，
    /// 新连上的客户端用 `osd.get` 取回；链路清空时一并清掉。
    osd_state: std::sync::Mutex<Option<Arc<serde_json::Value>>>,
    /// 因队列满被丢掉的 RTCM 字节数
    rtcm_dropped: AtomicU64,
    ///
    /// 最近一次的**高精度**位置（度，f64），来自 `GLOBAL_POSITION_INT` 的 int32 原值。
    ///
    /// 为什么要单独存一份：遥测字段是 `[f32; 64]`，f32 表示 118.xxxx 的分辨率是
    /// ~7.6e-6 度 ≈ **0.85 m** —— 每帧位置都被量化到接近 1 米的网格上，
    /// 画成轨迹就是一格一格的锯齿，而 Mission Planner 是平滑的（它用 f64）。
    /// 这里保留 f64 原值，由 1 Hz 的 `stats` 帧带给前端画轨迹。
    /// 飞机图标仍可用 f32（1 米的抖动看不出来），轨迹不行。
    last_pos: std::sync::Mutex<Option<(f64, f64)>>,
    /// 解锁状态的无锁镜像（字段 36）。
    ///
    /// 为什么要有：agent 的 `Backend::armed()` 是**同步** trait，而危险动作的判定
    /// （电机测试必须在未解锁时、校准/重启不能在解锁时）不能容忍任何陈旧窗口 ——
    /// 用户刚推油门解锁，模型恰好发出 `actuator.test`，电机就带着桨转起来。
    /// `update()` 是唯一的摄入点，在那里顺手写一次，读侧完全不需要锁。
    armed_now: std::sync::atomic::AtomicBool,
    /// 最近通过执行器测试发过「非停止值」的功能号（最多 64 个，旧→新）。
    ///
    /// 为什么需要：`actuator.test` 是 10 Hz 的流式滑块，飞控/电调只认「有超时」的测试帧。
    /// 用户松手/掉线/误操作后要能一键停掉「我们发过测试值的那些功能」—— 只能在这里
    /// 跟踪（QGC 的 ActuatorTesting 也是同样的做法）。发 NaN 停止帧即移除。
    active_actuators: std::sync::Mutex<Vec<u32>>,
    /// `cancel_command` 的请求序号：每次请求 +1。gcsd 的链路任务在自己的 tick 里
    /// 比较这个值，发现变化就取消 pending/排队命令与 guided 续发。
    ///
    /// 为什么用 epoch 而不是 mpsc：取消必须能被**每条链路的循环**看到，且不能因为
    /// 命令通道满（排队中）而丢；一个原子计数器最省事、无锁、可幂等观察。
    cancel_epoch: AtomicU64,
}

/// Hub 跟踪的活动执行器功能号上限（防止长时间乱点把内存撑大）。
const MAX_ACTIVE_ACTUATORS: usize = 64;

impl Hub {
    pub fn new(capacity: usize) -> Arc<Self> {
        let (frames, _) = broadcast::channel(capacity);
        let (control, _) = broadcast::channel(64);
        let (raw, _) = broadcast::channel(512);
        Arc::new(Self {
            state: Mutex::new(Aggregator::new()),
            frames,
            control,
            raw,
            raw_serialized: AtomicU64::new(0),
            replay: std::sync::Mutex::new(None),
            channels: std::sync::Mutex::new(Channels::default()),
            ros: std::sync::Mutex::new(None),
            vehicle_info: std::sync::Mutex::new(None),
            command_seq: AtomicU64::new(1),
            write_seq: AtomicU64::new(1),
            seq: AtomicU32::new(0),
            started: Instant::now(),
            rx_frames: AtomicU64::new(0),
            rx_bytes_per_s: AtomicU64::new(0),
            rx_frames_per_s: AtomicU64::new(0),
            tx_bytes_per_s: AtomicU64::new(0),
            tx_frames_per_s: AtomicU64::new(0),
            pump_ticks: AtomicU64::new(0),
            push_count: AtomicU64::new(0),
            drop_frames: AtomicU64::new(0),
            clients: AtomicU64::new(0),
            no_subscriber_logged: std::sync::atomic::AtomicBool::new(false),
            pusher_started: std::sync::atomic::AtomicBool::new(false),
            link_state: std::sync::Mutex::new(LinkState::default()),
            identity: std::sync::Mutex::new(LinkIdentity::default()),
            last_hb: std::sync::Mutex::new(None),
            signing_status: std::sync::Mutex::new(serde_json::json!({
                "type": "signing.status",
                "enabled": false,
                "link_id": 0,
                "allow_unsigned": false,
                "key_set": false,
                "rx_signed": 0,
                "rx_unsigned": 0,
                "rx_bad": 0,
                "rx_rejected": 0,
                "tx_signed": 0,
                "state": "disabled"
            })),
            gnss_integrity: std::sync::Mutex::new(None),
            osd_state: std::sync::Mutex::new(None),
            rtcm_dropped: AtomicU64::new(0),
            last_pos: std::sync::Mutex::new(None),
            armed_now: std::sync::atomic::AtomicBool::new(false),
            active_actuators: std::sync::Mutex::new(Vec::new()),
            cancel_epoch: AtomicU64::new(0),
        })
    }

    /// 通道集合的唯一入口。
    ///
    /// poison（持锁线程 panic）时**恢复**而不是 panic：这些字段只是
    /// `Option<Sender>`，没有跨字段不变量，把 `PoisonError` 里的数据取出来继续用
    /// 是安全的；而让一次 panic 连锁成"整个地面站再也发不出命令"不安全。
    fn channels(&self) -> std::sync::MutexGuard<'_, Channels> {
        self.channels.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 由 gcsd 在启动时注入：接收链路控制命令。
    pub fn set_link_sender(&self, tx: tokio::sync::mpsc::Sender<LinkCmd>) {
        self.channels().link = Some(tx);
    }

    fn send_link_cmd(&self, cmd: LinkCmd) -> Result<(), &'static str> {
        let ch = self.channels();
        let Some(tx) = ch.link.as_ref() else {
            return Err("not_switchable");
        };
        tx.try_send(cmd).map_err(|_| "busy")?;
        // 新命令 = 当前正在跑的自动探测作废。置 true 后探测会立刻返回，
        // 主循环随即处理这条命令（而不是等它把十几个端点试完）。
        if let Some(c) = ch.link_cancel.as_ref() {
            let _ = c.send(true);
        }
        Ok(())
    }

    /// 由 gcsd 注入：自动探测的取消开关。
    pub fn set_link_canceller(&self, tx: tokio::sync::watch::Sender<bool>) {
        self.channels().link_cancel = Some(tx);
    }

    /// 断开链路时**整体清空**通道集合。
    ///
    /// 这是合成一个结构的第二个理由：以前每个通道各自 `= None`，新加一个通道
    /// 忘了在这里清，症状是「切到回放之后仍然往旧链路发命令」，而且只在
    /// 切换的那一刻复现。现在漏不了。
    pub fn clear_link_channels(&self) {
        let mut ch = self.channels();
        ch.write = None;
        ch.mission = None;
        ch.rally = None;
        ch.fence = None;
        ch.console = None;
        ch.passthrough = None;
        ch.command = None;
        ch.osd = None;
        ch.manual = None;
        ch.actuator = None;
        ch.guided = None;
        ch.rtcm = None;
        ch.log_remote = None;
        *self.osd_state.lock().unwrap_or_else(|e| e.into_inner()) = None;
        // 执行器测试的「最近发过非停止值的 function」也属于这条链路。
        // 不清的话：断开后列表残留旧功能号，下一次 stop_all 会去停一个不属于
        // 新链路的功能号；而 submit_actuator 若在断开后返回成功，还会把从未
        // 真正入队的 function 记进来。持 channels 锁一并清，和 submit_actuator
        // 的「发送 + 记账」串行化（两者都先拿 channels 锁）。
        self.active_actuators
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// 请求切换数据源。回 Err 表示当前没有可切换的链路（回放模式）。
    pub fn switch_link(&self, source: String) -> Result<(), &'static str> {
        self.send_link_cmd(LinkCmd::Connect(source))
    }

    /// 主动断开链路（断开后不自动重连）。
    pub fn disconnect_link(&self) -> Result<(), &'static str> {
        self.send_link_cmd(LinkCmd::Disconnect)
    }

    /// 记录链路阶段。阶段变化时立刻广播一帧，用户点了「连接」不用等下一个心跳周期。
    pub fn set_link_phase(&self, phase: &'static str, endpoint: &str) {
        let changed = {
            let mut st = self.link_state.lock().unwrap_or_else(|e| e.into_inner());
            let changed = st.phase != phase || st.endpoint != endpoint;
            if changed {
                st.phase = phase;
                st.endpoint = endpoint.to_string();
                st.since = Instant::now();
                // 连上了就说明上次的错误不再是现状
                if phase == "connected" {
                    st.error.clear();
                    st.error_code.clear();
                    st.error_params = serde_json::json!({});
                }
                // 离开对应阶段时自动清掉进度/重试截止点，避免残留的倒计时或探测进度
                if phase != "connecting" {
                    st.meta.probe_done = None;
                    st.meta.probe_total = None;
                }
                if phase != "disconnected" {
                    st.meta.retry_at = None;
                }
            }
            changed
        };
        // 重新建链时把心跳年龄清掉：否则新链路会被旧心跳「照亮」成 vehicle=true
        if changed && phase != "connected" {
            *self.last_hb.lock().unwrap_or_else(|e| e.into_inner()) = None;
            // 断链后上一秒的流量数字不能继续亮着（UI 以 phase=connected 才显示）。
            self.rx_bytes_per_s.store(0, Ordering::Relaxed);
            self.rx_frames_per_s.store(0, Ordering::Relaxed);
            self.tx_bytes_per_s.store(0, Ordering::Relaxed);
            self.tx_frames_per_s.store(0, Ordering::Relaxed);
        }
        if changed {
            self.broadcast_control(self.link_status_json().to_string());
            // 老帧也照发：`status` 是 proto/frames.md §2.1 的既有契约，
            // 前端的数据源判定（live / replay）读的是它。新增 link.status
            // 是叠加，不是替换。
            let legacy = match phase {
                "connected" => "connected",
                "connecting" => "connecting",
                _ => "disconnected",
            };
            let id = self
                .identity
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            self.broadcast_control(
                crate::frames::Frame::Status {
                    link: legacy,
                    endpoint: endpoint.to_string(),
                    mavlink_version: id.mavlink_version,
                    sysid: id.sysid,
                    compid: id.compid,
                    mode: None,
                }
                .to_text(),
            );
        }
    }

    /// 记录一次失败：稳定错误码 + 参数 + 英文回退文案（D-029）。阶段不变也广播：用户刚点了「连接」，
    /// 界面要尽快看到「为什么没连上」，而不是等下一个 1 Hz 心跳。
    pub fn set_link_error(&self, code: &str, params: serde_json::Value, msg: &str) {
        {
            let mut st = self.link_state.lock().unwrap_or_else(|e| e.into_inner());
            st.error = msg.to_string();
            st.error_code = code.to_string();
            st.error_params = params;
        }
        self.broadcast_control(self.link_status_json().to_string());
    }

    /// 写入统一连接管理器的附加状态（不主动广播：阶段变化由 `set_link_phase` 立即推，
    /// 其余字段由 1 Hz `link.status` 推送带上最新值）。
    pub fn set_link_meta(&self, meta: LinkMeta) {
        self.link_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .meta = meta;
    }

    /// 更新 auto 探测进度（已完成/总数）；`None` = 当前不在自动探测。
    /// 不广播（避免 10 Hz 刷控制帧），由 1 Hz `link.status` 与阶段变化帧带出。
    pub fn set_link_probe(&self, probe: Option<(u32, u32)>) {
        let mut st = self.link_state.lock().unwrap_or_else(|e| e.into_inner());
        st.meta.probe_done = probe.map(|(d, _)| d);
        st.meta.probe_total = probe.map(|(_, t)| t);
    }

    /// 记录链路身份（由 gcsd 收到 HEARTBEAT 时调用）。
    pub fn set_link_identity(&self, mavlink_version: u8, sysid: u8, compid: u8) {
        let mut id = self.identity.lock().unwrap_or_else(|e| e.into_inner());
        id.mavlink_version = mavlink_version;
        id.sysid = sysid;
        id.compid = compid;
    }

    /// 收到一条 HEARTBEAT。
    pub fn note_heartbeat(&self) {
        *self.last_hb.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }

    /// 更新并（仅在内容变化时）广播 `signing.status`。内容绝不含密钥。
    pub fn set_signing_status(&self, status: serde_json::Value) {
        let changed = {
            let mut cur = self
                .signing_status
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if *cur == status {
                false
            } else {
                *cur = status.clone();
                true
            }
        };
        if changed {
            self.broadcast_control(status.to_string());
        }
    }

    /// 当前 `signing.status` 快照（hello / signing.get 用）。
    pub fn signing_status_json(&self) -> serde_json::Value {
        self.signing_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 记录一条 GNSS_INTEGRITY 并广播 `gnss.integrity`（GAP 5.9，proto/gnss.md）。
    /// 每次收到都广播（接收机通常 1 Hz）；同内容也刷新快照时刻，供 `gnss.get` 计算 `age_ms`。
    pub fn set_gnss_integrity(&self, frame: serde_json::Value) {
        {
            let mut slot = self
                .gnss_integrity
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *slot = Some((frame.clone(), Instant::now()));
        }
        self.broadcast_control(frame.to_string());
    }

    /// 当前 `gnss.integrity` 快照（`gnss.get` 用）：附 `age_ms` 表示该快照距今多久。
    /// 无数据时回 `{"type":"gnss.integrity","available":false}`。
    pub fn gnss_integrity_json(&self) -> serde_json::Value {
        let slot = self
            .gnss_integrity
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match slot.as_ref() {
            Some((value, at)) => {
                let mut out = value.clone();
                if let Some(obj) = out.as_object_mut() {
                    let age_ms = u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX);
                    obj.insert("age_ms".into(), serde_json::json!(age_ms));
                }
                out
            }
            None => serde_json::json!({"type": "gnss.integrity", "available": false}),
        }
    }

    /// 距上一条心跳的秒数。None = 这条链路还没收到心跳。
    pub fn heartbeat_age_s(&self) -> Option<f64> {
        self.last_hb
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|t| t.elapsed().as_secs_f64())
    }

    /// link.status 控制帧：阶段 + 端点 + 心跳年龄。
    ///
    /// vehicle 是派生量而不是独立状态：3 秒内有心跳就算飞控在线。
    /// 单独维护一个 bool 迟早会和 hb_age 不一致。
    pub fn link_status_frame(&self) -> crate::frames::Frame {
        let st = self
            .link_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let hb = self.heartbeat_age_s();
        let meta = st.meta.clone();
        let retry_in_s = if st.phase == "disconnected" {
            meta.retry_at
                .map(|t| t.saturating_duration_since(Instant::now()).as_secs_f64())
        } else {
            None
        };
        crate::frames::Frame::LinkStatus {
            phase: st.phase,
            endpoint: st.endpoint,
            since_s: st.since.elapsed().as_secs_f64(),
            hb_age_s: hb,
            vehicle: hb.map(|a| a < 3.0).unwrap_or(false),
            error: st.error,
            error_code: st.error_code,
            error_params: st.error_params,
            source: meta.source,
            retry_attempt: meta.retry_attempt,
            retry_in_s,
            retry_interval_s: meta.retry_interval_s,
            probe_done: meta.probe_done,
            probe_total: meta.probe_total,
            last_ok: meta.last_ok,
            recent: meta.recent,
            candidates: meta.candidates,
        }
    }

    /// 已识别出的固件类型（MAV_AUTOPILOT_*：3=ArduPilot、12=PX4）。None = 还不知道。
    ///
    /// 日志下载要用它选路径：ArduPilot 是 `/APM/LOGS/<id>.BIN`，
    /// PX4 是 `@MAV_LOG/<日期>/<文件>.ulg` —— 猜错就是 open 失败。
    pub fn vehicle_autopilot(&self) -> Option<u8> {
        self.vehicle_info
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|v| v.get("autopilot"))
            .and_then(|v| v.as_u64())
            .map(|v| v as u8)
    }

    /// 当前链路阶段（idle / connecting / connected / disconnected）。
    ///
    /// 刷固件前要「断开并等它真的断」，靠的就是这里连轮询 ——
    /// 不看阶段直接开串口，会撞上「读线程还攥着 COM 口」的 PermissionDenied。
    pub fn link_phase(&self) -> &'static str {
        self.link_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .phase
    }

    /// 当前链路的端点字符串（`serial:COM7:57600` 这种）。空串 = 还没有端点。
    pub fn link_endpoint(&self) -> String {
        self.link_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .endpoint
            .clone()
    }

    /// 同上，但给需要「往对象里插一份」的调用方（`hello` 帧的 `link` 字段）。
    pub fn link_status_json(&self) -> serde_json::Value {
        serde_json::to_value(self.link_status_frame()).expect("frame serialization")
    }

    /// gcsd 每秒调用：把刚冻结的 1 秒 MAVLink 窗口写进 `stats` 的数据源。
    /// 方向按报文流：rx = 飞控→地面（下行），tx = 地面→飞控（上行）。
    pub fn set_link_traffic(&self, rx_bytes: u64, rx_frames: u64, tx_bytes: u64, tx_frames: u64) {
        self.rx_bytes_per_s.store(rx_bytes, Ordering::Relaxed);
        self.rx_frames_per_s.store(rx_frames, Ordering::Relaxed);
        self.tx_bytes_per_s.store(tx_bytes, Ordering::Relaxed);
        self.tx_frames_per_s.store(tx_frames, Ordering::Relaxed);
    }

    /// 记录一次高精度位置（由链路任务在收到 `GLOBAL_POSITION_INT` 时调用）。
    pub fn set_last_pos(&self, lat: f64, lon: f64) {
        if let Ok(mut g) = self.last_pos.lock() {
            *g = Some((lat, lon));
        }
    }

    /// 最近一次的高精度位置；没收到过就是 None（界面上不该当 (0,0) 处理）。
    pub fn last_pos(&self) -> Option<(f64, f64)> {
        self.last_pos.lock().ok().and_then(|g| *g)
    }

    pub fn uptime_s(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// 喂一条聚合结果（由 gcsd 的读消息循环调用）。
    pub async fn update(&self, msg: &mav_core::MavMessage) {
        let mut st = self.state.lock().await;
        st.on_message(msg);
        self.sync_armed(&st);
        self.rx_frames.fetch_add(1, Ordering::Relaxed);
    }

    /// 把解锁状态刷进无锁镜像。持锁时顺手调，不额外加锁。
    fn sync_armed(&self, st: &Aggregator) {
        let armed = st.is_valid(36) && st.value(36) > 0.5;
        self.armed_now
            .store(armed, std::sync::atomic::Ordering::Relaxed);
    }

    /// 只读访问聚合器（`recorder` 做 `/gcs/telemetry` 全量镜像时用）。
    ///
    /// 为什么需要这个而不是让调用方先把定长帧 encode 出去再 decode 回来：
    /// 那是白走一趟 encode→decode，而且**会丢掉"哪些字段曾经有效"的信息**——
    /// 没收到过的字段是 0.0，解码方无法区分"真的是 0"和"还没收到"。
    pub async fn with_aggregator<R>(&self, f: impl FnOnce(&Aggregator) -> R) -> R {
        let st = self.state.lock().await;
        f(&st)
    }

    pub async fn set_fields(&self, f: impl FnOnce(&mut Aggregator)) {
        let mut st = self.state.lock().await;
        f(&mut st);
        self.sync_armed(&st);
    }

    pub fn subscribe_frames(&self) -> broadcast::Receiver<Arc<Bytes>> {
        self.frames.subscribe()
    }

    pub fn subscribe_control(&self) -> broadcast::Receiver<Arc<String>> {
        self.control.subscribe()
    }

    /// 挂上回放控制器（`gcsd --source mcap:` 时调用）。
    ///
    /// 用 `std::sync::Mutex` 而不是 tokio 的：临界区只有一次赋值/克隆，没有 await。
    pub fn set_replay(&self, ctl: Arc<crate::replay_ctl::ReplayCtl>) {
        *self.replay.lock().unwrap_or_else(|e| e.into_inner()) = Some(ctl);
    }

    pub fn replay(&self) -> Option<Arc<crate::replay_ctl::ReplayCtl>> {
        self.replay
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 注册参数写入队列（`gcsd` 在 live 链路下调用）。
    pub fn set_param_writer(&self, tx: crate::param_write::WriteTx) {
        self.channels().write = Some(tx);
    }

    /// 提交一次写入。返回分配到的请求号。
    ///
    /// 队列满说明前面还有一堆未完成的写（串行队列），此时**直接拒绝**而不是排队等——
    /// 让用户知道"现在发不进去"，比静默积压好。
    pub fn submit_param_write(&self, name: String, value: Option<f64>) -> Result<u64, String> {
        let tx = self.channels().write.clone();
        let Some(tx) = tx else {
            return Err("not_writable".into());
        };
        let id = self.write_seq.fetch_add(1, Ordering::Relaxed);
        let cmd = crate::param_write::WriteCmd { id, name, value };
        tx.try_send(cmd).map_err(|e| match e {
            tokio::sync::mpsc::error::TrySendError::Full(_) => "busy".to_string(),
            tokio::sync::mpsc::error::TrySendError::Closed(_) => "not_writable".to_string(),
        })?;
        Ok(id)
    }

    /// 手动控制通道。**刻意与 command_tx 分开**：
    ///
    /// `COMMAND_LONG` 是排队 + 等 ACK 的（一次一条），
    /// 而 `MANUAL_CONTROL` 是**高频无回执**的流（20 Hz，丢一帧无所谓）。
    /// 塞进命令队列会把队列打满，导致用户的解锁/切模式命令全被拒。
    pub fn set_manual(&self, tx: tokio::sync::mpsc::Sender<crate::manual_cmd::ManualInput>) {
        self.channels().manual = Some(tx);
    }

    /// 注入执行器测试通道（由 gcsd 的链路任务设置）。
    /// 由 gcsd 在每条链路建立时注入 RTCM 通道。
    pub fn set_rtcm(&self, tx: tokio::sync::mpsc::Sender<crate::rtk::RtcmPacket>) {
        self.channels().rtcm = Some(tx);
    }

    /// 投一片（已按 QGC 规则分好片的）RTCM 给链路。
    ///
    /// 返回 true = 已进队；false = 当前没有链路或通道满（满时记一次丢弃字节数）。
    /// 两种情况都只记指标，不向上报错：RTCM 是可丢的流，积压只会让改正数变旧。
    pub fn submit_rtcm(&self, packet: crate::rtk::RtcmPacket) -> bool {
        let n = packet.data.len() as u64;
        let tx = self.channels().rtcm.clone();
        match tx {
            Some(tx) => match tx.try_send(packet) {
                Ok(()) => true,
                Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                    self.rtcm_dropped.fetch_add(n, Ordering::Relaxed);
                    false
                }
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => false,
            },
            None => false,
        }
    }

    pub fn note_rtcm_drop(&self, n: u64) {
        self.rtcm_dropped.fetch_add(n, Ordering::Relaxed);
    }

    pub fn rtcm_dropped_bytes(&self) -> u64 {
        self.rtcm_dropped.load(Ordering::Relaxed)
    }

    pub fn set_actuator(&self, tx: tokio::sync::mpsc::Sender<crate::actuator_cmd::ActuatorTest>) {
        self.channels().actuator = Some(tx);
    }

    /// 提交一帧执行器测试。**不排队**：滑块按住时 10 Hz 重发，丢一帧无所谓。
    ///
    /// 同时跟踪「最近发过非停止值的 function」，供 `actuator.stop_all` 紧急停止：
    /// 非 NaN 值 → 加入（去重、移到最新，最近最多 64 个）；NaN（QGC 停止帧）→ 移除。
    ///
    /// **队列状态必须诚实**：
    /// * `Closed`（接收端已 drop，通常是链路已经断开 / 旧通道）：返回
    ///   `Err("not_supported")`，且**不改** `active_actuators` —— 否则界面会以为
    ///   测试已发出、于是不再重试，悬停的滑块看起来像没反应，还会让 `stop_all`
    ///   去停一个从未发出的功能号；
    /// * `Full`：这是 10 Hz 流式滑块，按设计丢当前帧（下一拍 50–100 ms 后重发），
    ///   保持既有语义：返回 `Ok(())`，仍按既有逻辑记账。
    pub fn submit_actuator(&self, test: crate::actuator_cmd::ActuatorTest) -> Result<(), String> {
        // 持 channels 锁做 try_send + 记账：clear_link_channels 也持同一把锁清
        // 通道与 active_actuators，避免「清空之后又记进一个旧链路的 function」。
        let ch = self.channels();
        let Some(tx) = ch.actuator.as_ref() else {
            return Err("not_supported".into());
        };
        match tx.try_send(test) {
            Ok(()) | Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                let mut g = self
                    .active_actuators
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let f = test.function.round() as u32;
                g.retain(|x| *x != f);
                if !test.value.is_nan() {
                    g.push(f);
                    if g.len() > MAX_ACTIVE_ACTUATORS {
                        let drop_n = g.len() - MAX_ACTIVE_ACTUATORS;
                        g.drain(0..drop_n);
                    }
                }
                Ok(())
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => Err("not_supported".into()),
        }
    }

    /// 当前被跟踪为「有活动执行器测试」的功能号（旧→新）。
    pub fn active_actuator_functions(&self) -> Vec<u32> {
        self.active_actuators
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 紧急停止：对当前跟踪到的每个活动功能号发一帧停止帧（value=NaN, timeout_s=0，QGC 约定），
    /// 并清空活动集合。返回 `{functions, sent}`（无活动时附 note）。
    ///
    /// **无执行器通道 → Err("not_supported…")**：回放/未连接时不能假装已发送。
    /// 注意：`sent` 只表示停止帧成功进入出站队列，不代表物理上已停转 —— 飞控/电调行为需人工确认。
    pub fn stop_all_actuators(&self) -> Result<serde_json::Value, String> {
        let tx = self.channels().actuator.clone();
        let Some(tx) = tx else {
            return Err(i18n::tr!("be.srv_ws.hub.actuator_channel_unavailable"));
        };
        let active: Vec<u32> = {
            let mut g = self
                .active_actuators
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *g)
        };
        let mut sent_functions: Vec<u32> = Vec::new();
        let mut failed: Vec<u32> = Vec::new();
        for f in &active {
            let frame = crate::actuator_cmd::ActuatorTest {
                function: *f as f32,
                value: f32::NAN,
                timeout_s: 0.0,
            };
            match tx.try_send(frame) {
                Ok(()) => sent_functions.push(*f),
                Err(_) => failed.push(*f),
            }
        }
        if !failed.is_empty() {
            // 没入队的留在活动集合里，下次 stop_all 还能重试（放回最前，保持旧→新）。
            let mut g = self
                .active_actuators
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut merged = failed.clone();
            merged.append(&mut g);
            merged.truncate(MAX_ACTIVE_ACTUATORS);
            *g = merged;
        }
        if active.is_empty() {
            return Ok(serde_json::json!({
                "functions": [],
                "sent": 0,
                "note": i18n::tr!("be.srv_ws.hub.stop_all_no_active_note"),
            }));
        }
        let mut out = serde_json::json!({
            "functions": sent_functions,
            "sent": sent_functions.len(),
        });
        if !failed.is_empty() {
            out["failed_functions"] = serde_json::json!(failed);
            out["note"] = serde_json::json!(i18n::tr!("be.srv_ws.hub.stop_all_partial_note"));
        }
        Ok(out)
    }

    /// 当前取消请求序号（每次 `request_cancel_command` +1；初始 0）。
    pub fn cancel_epoch(&self) -> u64 {
        self.cancel_epoch.load(Ordering::SeqCst)
    }

    /// 请求取消：epoch + 1 并返回新值。gcsd 的链路任务在 tick 里观察 epoch 变化并执行取消。
    pub fn request_cancel_command(&self) -> u64 {
        self.cancel_epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// 当前是否有可取消的目标（命令通道或 guided 通道存在 = 有活动链路）。
    /// 回放/未连接时通道已被 `clear_link_channels` 清空 → false。
    pub fn cancel_supported(&self) -> bool {
        let ch = self.channels();
        ch.command.is_some() || ch.guided.is_some()
    }

    /// 提交一帧手动控制。**不排队**：满了就丢当前帧（下一帧 50 ms 后就来）。
    pub fn submit_manual(&self, input: crate::manual_cmd::ManualInput) -> Result<(), String> {
        let tx = self.channels().manual.clone();
        let Some(tx) = tx else {
            return Err("not_supported".into());
        };
        // Full：手动控制不能阻塞，也不能积压（积压会让摇杆动作延迟），按设计丢当前帧。
        // Closed：接收端已经没了（链路断开/旧通道），必须报 not_supported，不能对
        // 已断开的链路回 Ok 让前端以为摇杆输入还在生效。
        match tx.try_send(input) {
            Ok(()) | Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => Ok(()),
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => Err("not_supported".into()),
        }
    }

    /// GUIDED 位置目标通道（"点击飞到此处"）。**与 `command_tx` 分开**：
    ///
    /// `SET_POSITION_TARGET_GLOBAL_INT`(86) 是**独立消息**，不是 `COMMAND_LONG`——
    /// 飞控不回 ACK，而且需要 ~1 Hz 重发（ArduPilot 的位置目标有 3 s 超时）。
    /// 它塞进命令队列会占死队列，让解锁 / 切模式全被拒（同 `set_manual`）。
    pub fn set_guided(&self, tx: tokio::sync::mpsc::Sender<crate::guided_cmd::GotoTarget>) {
        self.channels().guided = Some(tx);
    }

    /// 提交一次"飞到此处"。
    ///
    /// 与 `submit_manual` 不同：这里**返回队列状态**而不是静默丢弃——
    /// 用户点一次就是一次明确意图，丢了他只会觉得"点了没反应"。
    pub fn submit_guided(&self, target: crate::guided_cmd::GotoTarget) -> Result<(), String> {
        let tx = self.channels().guided.clone();
        let Some(tx) = tx else {
            // 回放模式没有 MAVLink 链路 —— 预期行为，不是接线漏了。
            tracing::debug!("submit_guided: no link on the current data source (replay mode)");
            return Err("not_supported".into());
        };
        tx.try_send(target).map_err(|e| match e {
            tokio::sync::mpsc::error::TrySendError::Full(_) => "busy".to_string(),
            tokio::sync::mpsc::error::TrySendError::Closed(_) => "not_supported".to_string(),
        })
    }

    pub fn set_command(&self, tx: crate::command_cmd::CommandTx) {
        self.channels().command = Some(tx);
    }

    pub fn submit_command(&self, command: u16, params: [f32; 7]) -> Result<u64, String> {
        let tx = self.channels().command.clone();
        let Some(tx) = tx else {
            return Err("not_supported".into());
        };
        let id = self.command_seq.fetch_add(1, Ordering::Relaxed);
        tx.try_send(crate::command_cmd::CommandCmd {
            id,
            command,
            params,
        })
        .map_err(|e| match e {
            tokio::sync::mpsc::error::TrySendError::Full(_) => "busy".to_string(),
            tokio::sync::mpsc::error::TrySendError::Closed(_) => "not_supported".to_string(),
        })?;
        Ok(id)
    }

    /// 由 gcsd 在每条链路启动时注入 OSD 命令队列（断开时随通道集合一起清空）。
    pub fn set_osd(&self, tx: crate::osd::OsdTx) {
        self.channels().osd = Some(tx);
    }

    /// 提交一条 OSD 读/写命令。没有链路（回放/未连接）→ not_supported；队列满 → busy。
    pub fn submit_osd(&self, cmd: crate::osd::OsdCmd) -> Result<(), String> {
        let tx = self.channels().osd.clone();
        let Some(tx) = tx else {
            return Err("not_supported".into());
        };
        tx.try_send(cmd).map_err(|e| match e {
            tokio::sync::mpsc::error::TrySendError::Full(_) => "busy".to_string(),
            tokio::sync::mpsc::error::TrySendError::Closed(_) => "not_supported".to_string(),
        })
    }

    /// 当前链路是否接上了 OSD 通道（前端据此区分“回放/未连接”与“已连接可读写”）。
    pub fn osd_available(&self) -> bool {
        self.channels().osd.is_some()
    }

    /// 最近一次 OSD 读/写后的状态快照（`osd.state` 帧，不含 available 的实时修正）。
    pub fn osd_state(&self) -> Option<Arc<serde_json::Value>> {
        self.osd_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// gcsd 更新 OSD 状态快照；`None` 清空。
    pub fn set_osd_state(&self, state: Option<serde_json::Value>) {
        *self.osd_state.lock().unwrap_or_else(|e| e.into_inner()) = state.map(Arc::new);
    }

    pub fn set_mission(&self, tx: crate::mission_cmd::MissionTx) {
        self.channels().mission = Some(tx);
    }

    pub fn submit_mission(&self, cmd: crate::mission_cmd::MissionCmd) -> Result<(), String> {
        let tx = self.channels().mission.clone();
        let Some(tx) = tx else {
            // 回放模式没有 MAVLink 链路，自然没有任务通道 —— 这是预期行为，
            // 不是"接线漏了"。用户看到的应该是 not_supported 而不是一条惊悚的 warn。
            tracing::debug!("submit_mission: no link on the current data source (replay mode)");
            return Err("not_supported".into());
        };
        tx.try_send(cmd).map_err(|e| match e {
            tokio::sync::mpsc::error::TrySendError::Full(_) => "busy".to_string(),
            tokio::sync::mpsc::error::TrySendError::Closed(_) => "not_supported".to_string(),
        })
    }

    pub fn set_rally(&self, tx: crate::rally_cmd::RallyTx) {
        self.channels().rally = Some(tx);
    }

    pub fn submit_rally(&self, cmd: crate::rally_cmd::RallyCmd) -> Result<(), String> {
        let tx = self.channels().rally.clone();
        let Some(tx) = tx else {
            tracing::debug!("submit_rally: no link on the current data source (replay mode)");
            return Err("not_supported".into());
        };
        tx.try_send(cmd).map_err(|e| match e {
            tokio::sync::mpsc::error::TrySendError::Full(_) => "busy".to_string(),
            tokio::sync::mpsc::error::TrySendError::Closed(_) => "not_supported".to_string(),
        })
    }

    pub fn set_fence(&self, tx: crate::fence_cmd::FenceTx) {
        self.channels().fence = Some(tx);
    }

    pub fn submit_fence(&self, cmd: crate::fence_cmd::FenceCmd) -> Result<(), String> {
        let tx = self.channels().fence.clone();
        let Some(tx) = tx else {
            tracing::debug!("submit_fence: no link on the current data source (replay mode)");
            return Err("not_supported".into());
        };
        tx.try_send(cmd).map_err(|e| match e {
            tokio::sync::mpsc::error::TrySendError::Full(_) => "busy".to_string(),
            tokio::sync::mpsc::error::TrySendError::Closed(_) => "not_supported".to_string(),
        })
    }

    pub fn set_console(&self, tx: crate::console_cmd::ConsoleTx) {
        self.channels().console = Some(tx);
    }

    pub fn submit_console(&self, cmd: crate::console_cmd::ConsoleCmd) -> Result<(), String> {
        let tx = self.channels().console.clone();
        let Some(tx) = tx else {
            tracing::debug!("submit_console: no link on the current data source (replay mode)");
            return Err("not_supported".into());
        };
        tx.try_send(cmd).map_err(|e| match e {
            tokio::sync::mpsc::error::TrySendError::Full(_) => "busy".to_string(),
            tokio::sync::mpsc::error::TrySendError::Closed(_) => "not_supported".to_string(),
        })
    }

    /// 由 gcsd 在启动时注入 ROS 管理器通道。
    pub fn set_ros(&self, tx: crate::ros_cmd::RosTx) {
        if let Ok(mut g) = self.ros.lock() {
            *g = Some(tx);
        }
    }

    pub fn submit_ros(&self, cmd: crate::ros_cmd::RosCmd) -> Result<(), String> {
        let tx = self.ros.lock().ok().and_then(|g| g.clone());
        let Some(tx) = tx else {
            tracing::debug!(
                "submit_ros: the ROS data source is not enabled in this edition (extended only)"
            );
            return Err("not_supported".into());
        };
        tx.try_send(cmd).map_err(|e| match e {
            tokio::sync::mpsc::error::TrySendError::Full(_) => "busy".to_string(),
            tokio::sync::mpsc::error::TrySendError::Closed(_) => "not_supported".to_string(),
        })
    }

    pub fn set_passthrough(&self, tx: crate::passthrough_cmd::PassthroughTx) {
        self.channels().passthrough = Some(tx);
    }

    pub fn submit_passthrough(
        &self,
        cmd: crate::passthrough_cmd::PassthroughCmd,
    ) -> Result<(), String> {
        let tx = self.channels().passthrough.clone();
        let Some(tx) = tx else {
            tracing::debug!("submit_passthrough: no link on the current data source (replay mode)");
            return Err("not_supported".into());
        };
        tx.try_send(cmd).map_err(|e| match e {
            tokio::sync::mpsc::error::TrySendError::Full(_) => "busy".to_string(),
            tokio::sync::mpsc::error::TrySendError::Closed(_) => "not_supported".to_string(),
        })
    }

    ///
    /// 当前是否已解锁。
    ///
    /// 从**最新一帧遥测**里读（字段 36 = armed），不使用 `latest()` 之外的推导——
    /// 摇杆每 50 ms 调一次，不能再加锁读更多东西。
    pub async fn is_armed(&self) -> bool {
        let g = self.state.lock().await;
        g.is_valid(36) && g.value(36) > 0.5
    }

    /// 同步读解锁状态（无锁、实时）。
    ///
    /// 危险动作的判定必须走这个，不要走任何带延迟的缓存：见 `armed_now` 字段的说明。
    pub fn armed_now(&self) -> bool {
        self.armed_now.load(std::sync::atomic::Ordering::Relaxed)
    }

    ///
    /// 当前飞行模式编号（遥测字段 37 = `custom_mode`）。`None` = 还没收到心跳。
    ///
    /// 与 `is_armed` 同一条路径：只读聚合器，不加额外状态。
    /// "点飞到此处"必须先确认模式——非 GUIDED 下飞控会**静默忽略**
    /// `SET_POSITION_TARGET_GLOBAL_INT`，用户看到的是"点了没反应"。
    pub async fn custom_mode(&self) -> Option<f32> {
        let g = self.state.lock().await;
        if g.is_valid(37) {
            Some(g.value(37))
        } else {
            None
        }
    }

    /// 读侧快照：给 agent / REST 用。**纯读**，不加任何新状态。
    ///
    /// 与 WS 二进制帧是同一份数据的两种投影：帧为了省带宽（只发 dirty 字段），
    /// 快照为了可读（全量 + 显示单位 + 字段 id）。
    ///
    /// 单位用 `disp_unit` 而不是 SI：内部算 rad 是对的，但把 rad 交给模型
    /// 等于让它自己乘 57.3 —— 那是错误来源，不是它的工作。
    pub async fn snapshot_json(&self) -> serde_json::Value {
        let g = self.state.lock().await;
        let mut fields = serde_json::Map::new();
        let mut n = 0usize;
        for f in telemetry::fields::FIELDS {
            if !g.is_valid(f.id) {
                continue;
            }
            n += 1;
            fields.insert(
                f.name.into(),
                serde_json::json!({
                    "v": g.value(f.id),
                    "u": f.disp_unit,
                    "id": f.id,
                    "stat": format!("{:?}", f.stat).to_lowercase(),
                }),
            );
        }
        serde_json::json!({
            "t": self.uptime_s(),
            "link": self.link_status_json(),
            "vehicle": self
                .vehicle_info
                .lock()
                .ok()
                .and_then(|v| v.as_ref().map(|a| (**a).clone())),
            "field_count": n,
            "fields": fields,
            "counters": {
                "rx_frames": self.rx_frames.load(std::sync::atomic::Ordering::Relaxed),
                "drop_frames": self.drop_frames.load(std::sync::atomic::Ordering::Relaxed),
                "clients": self.clients.load(std::sync::atomic::Ordering::Relaxed),
                "raw_serialized": self.raw_serialized.load(std::sync::atomic::Ordering::Relaxed),
                "push_count": self.push_count.load(std::sync::atomic::Ordering::Relaxed),
                "uptime_s": (self.uptime_s() * 10.0).round() / 10.0,
            },
        })
    }

    /// 记录并广播一次飞控身份（`vehicle.info`，见 [`crate::vehicle_info`]）。
    ///
    /// 两件事一起做：存一份给后连的客户端（见字段注释），并广播给当前在线的人。
    /// 内容由 gcsd 在收到 AUTOPILOT_VERSION 后组装——这里不解析 MAVLink。
    /// 由 gcsd 在（每条）链路建立时注入：接收机载日志下载命令。
    pub fn set_log_remote(&self, tx: crate::log_remote::LogRemoteTx) {
        self.channels().log_remote = Some(tx);
    }

    /// 投递一条机载日志操作。
    ///
    /// 三种拒绝原因对用户是完全不同的三件事，所以不合并：
    /// * `not_supported` —— 当前数据源不是活链路（回放模式）；
    /// * `busy` —— 队列满（连点了几次）；
    /// * `closed` —— 链路刚断，队列接收端没了。
    pub fn submit_log_remote(
        &self,
        cmd: crate::log_remote::LogRemoteCmd,
    ) -> Result<(), &'static str> {
        let ch = self.channels();
        let Some(tx) = ch.log_remote.as_ref() else {
            return Err(crate::log_remote::ERR_NOT_SUPPORTED);
        };
        tx.try_send(cmd).map_err(|e| match e {
            tokio::sync::mpsc::error::TrySendError::Full(_) => crate::log_remote::ERR_BUSY,
            tokio::sync::mpsc::error::TrySendError::Closed(_) => {
                crate::log_remote::ERR_NOT_SUPPORTED
            }
        })
    }

    pub fn set_vehicle_info(&self, frame: serde_json::Value) {
        let text = frame.to_string();
        *self.vehicle_info.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(frame));
        let _ = self.control.send(Arc::new(text));
    }

    /// 最后一次识别出的飞控身份；`None` = 还没收到 AUTOPILOT_VERSION。
    ///
    /// 给新连接用（`hello` 里带一份），前端不必等到下一次广播。
    pub fn vehicle_info(&self) -> Option<Arc<serde_json::Value>> {
        self.vehicle_info
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn subscribe_raw(&self) -> broadcast::Receiver<RawMsg> {
        self.raw.subscribe()
    }

    /// 发布一条原始消息。**没有订阅者时直接返回，不序列化**——
    /// 这是 `proto/raw.md` §4 的规则 1，也是不给正常使用付代价的关键。
    ///
    /// **STATUSTEXT 是例外**：它是飞控对用户的回话（"Arming failed: ..."、
    /// "EKF variance"），不该要求用户先订阅 raw 才能看到。
    /// 所以这条单独推到 control 通道，所有 WS 客户端无条件收到。
    pub fn publish_raw(&self, header: &mav_core::mavlink::MavHeader, msg: &mav_core::MavMessage) {
        // 先处理 STATUSTEXT：它的广播与 raw 订阅无关，必须在 early-return 之前。
        if let mav_core::MavMessage::STATUSTEXT(d) = msg {
            let t = now_unix();
            // severities 0..7，见 MAV_SEVERITY；未知值原样带出去让前端自己决定怎么染色。
            let text = d
                .text
                .to_str()
                .unwrap_or("")
                .trim_end_matches('\0')
                .to_string();
            let frame = serde_json::json!({
                "type": "statustext",
                "severity": d.severity as u8,
                "text": text,
                "sysid": header.system_id.min(255),
                "compid": header.component_id,
                "t": t,
            });
            self.broadcast_control(frame.to_string());
        }

        //
        // ## 校准相关的入站消息
        //
        // 三样东西，都是**飞控主动说**的，地面站等不到就只能瞎猜：
        //
        //   1. COMMAND_LONG(42429)  ArduPilot 六面加速度计：飞控**反过来**告诉地面站
        //      「我现在要你摆第 N 面」。QGC 就是靠这条（APMSensorsComponentController
        //      ::_handleCmdLongAccelcalVehiclePos）。没有它，六面引导只能靠猜日志。
        //   2. MAG_CAL_PROGRESS  ArduPilot 罗盘校准的进度（MAG_CAL_START 之后才有）。
        //   3. MAG_CAL_REPORT    每个罗盘的最终结果（cal_status + fitness）。
        //
        // 这三条和 STATUSTEXT 一样**不看 raw 订阅**：它们是引导流程的输入。
        match msg {
            // 只转发校准引导真正需要的那一条命令。
            //
            // 飞控也会用 COMMAND_LONG 发别的东西（请求数据流、请求消息），
            // 全量转发等于给每个浏览器都灌一份无用的帧。
            //
            // 42429 = ACCELCAL_VEHICLE_POS：ArduPilot 用它告诉地面站
            // 「现在请摆第 N 面」，是六面引导的唯一可靠来源。
            //
            // 用 match guard 而不是在分支里 return —— return 会连下面的 raw
            // 订阅广播一起跳过，raw 面板就再也看不到 COMMAND_LONG 了。
            mav_core::MavMessage::COMMAND_LONG(d) if (d.command as u16) == 42429 => {
                let t = now_unix();
                let frame = serde_json::json!({
                    "type": "command.long",
                    "command": d.command as u16,
                    "param1": d.param1,
                    "param2": d.param2,
                    "param3": d.param3,
                    "param4": d.param4,
                    "param5": d.param5,
                    "param6": d.param6,
                    "param7": d.param7,
                    "sysid": header.system_id.min(255),
                    "compid": header.component_id,
                    "t": t,
                });
                self.broadcast_control(frame.to_string());
            }
            mav_core::MavMessage::MAG_CAL_PROGRESS(d) => {
                let t = now_unix();
                let frame = serde_json::json!({
                    "type": "magcal.progress",
                    "compass_id": d.compass_id,
                    "cal_mask": d.cal_mask,
                    "completion_pct": d.completion_pct,
                    "cal_status": d.cal_status as u8,
                    "t": t,
                });
                self.broadcast_control(frame.to_string());
            }
            mav_core::MavMessage::MAG_CAL_REPORT(d) => {
                let t = now_unix();
                let frame = serde_json::json!({
                    "type": "magcal.report",
                    "compass_id": d.compass_id,
                    "cal_mask": d.cal_mask,
                    "cal_status": d.cal_status as u8,
                    "fitness": d.fitness,
                    "ofs_x": d.ofs_x,
                    "ofs_y": d.ofs_y,
                    "ofs_z": d.ofs_z,
                    "autosaved": d.autosaved,
                    "t": t,
                });
                self.broadcast_control(frame.to_string());
            }
            _ => {}
        }

        if self.raw.receiver_count() == 0 {
            return;
        }
        // 这条路径在 50 Hz 消息流下每条都走，所以只做**两趟**：
        //   1. `to_value`：把消息摊成 Map —— 必须有这一趟，因为要摘掉 "type" 键；
        //   2. `to_string`：把组装好的结构体直接写成文本。
        // 原来这里还有 `as_object().clone()`（整份 Map 深拷贝）和 `json!` 重建
        // （再搭一棵 Value 树）再加 `.to_string()`，等于同一份数据转换四次。
        let Ok(value) = serde_json::to_value(msg) else {
            return;
        };
        let serde_json::Value::Object(mut obj) = value else {
            return;
        };
        // mavlink 的 serde 形状是扁平的，消息名放在 "type" 键里（见 mav-core/tests/json_shape.rs）。
        // 但我们的控制帧也用 "type"，所以这里取出来改名成 "msg"。
        let name = obj
            .remove("type")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| msg.message_name().to_string());
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let sysid = header.system_id.min(255) as u8;
        let payload = RawPayload {
            kind: "raw",
            msg: &name,
            sysid,
            compid: header.component_id,
            seq: header.sequence,
            t,
            fields: &obj,
        };
        let Ok(text) = serde_json::to_string(&payload) else {
            return;
        };
        self.raw_serialized.fetch_add(1, Ordering::Relaxed);
        let _ = self.raw.send(RawMsg {
            name,
            sysid,
            compid: header.component_id,
            t,
            json: Arc::new(text),
        });
    }

    /// 广播一条控制帧（JSON），例如队列里 `status` 变化。
    pub fn broadcast_control(&self, json: String) {
        let _ = self.control.send(Arc::new(json));
    }

    /// 完整快照（新客户端连上时用）。
    pub async fn snapshot(&self) -> Arc<Bytes> {
        let st = self.state.lock().await;
        let mut entries: Vec<Entry> = Vec::with_capacity(telemetry::FIELDS.len());
        entries_from_mask(st.all_valid(), |id| st.value(id), &mut entries);
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        Arc::new(encode_telemetry(seq, self.uptime_s() as f32, &entries))
    }

    /// 推送循环：定频把 dirty 字段编码成一帧广播。
    ///
    /// **幂等**：重复调用不会启动第二个循环。两个循环各自从同一个 dirty 掩码取数，
    /// 会让帧序号交错、推送频率翻倍，而症状是「帧率偶尔翻倍」这种很难定位的问题。
    pub fn spawn_pusher(self: &Arc<Self>, push_hz: f32) {
        if self.pusher_started.swap(true, Ordering::SeqCst) {
            warn!("Pusher loop already running; ignoring duplicate spawn_pusher");
            return;
        }
        let hub = self.clone();
        tokio::spawn(async move {
            let period = std::time::Duration::from_secs_f32(1.0 / push_hz.max(1.0));
            let mut ticker = tokio::time::interval(period);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut entries: Vec<Entry> = Vec::with_capacity(telemetry::FIELDS.len());
            loop {
                ticker.tick().await;
                let mask = {
                    let mut st = hub.state.lock().await;
                    st.take_dirty()
                };
                if mask == 0 {
                    continue;
                }
                let st = hub.state.lock().await;
                entries_from_mask(mask, |id| st.value(id), &mut entries);
                drop(st);
                let seq = hub.seq.fetch_add(1, Ordering::Relaxed);
                let frame = Arc::new(encode_telemetry(seq, hub.uptime_s() as f32, &entries));
                // 无订阅者时 send 失败：不是错误，继续跑（只提示一次，避免刷屏）。
                if hub.frames.send(frame).is_err()
                    && !hub.no_subscriber_logged.swap(true, Ordering::Relaxed)
                {
                    warn!(
                        "No WebSocket subscribers yet (still aggregating; pushing starts as soon as a client connects)"
                    );
                }
                hub.push_count.fetch_add(1, Ordering::Relaxed);
            }
        });
    }

    pub fn field_meta(&self) -> Vec<FieldMeta> {
        telemetry::FIELDS
            .iter()
            .map(|f| FieldMeta {
                id: f.id,
                name: f.name,
                unit: f.unit,
            })
            .collect()
    }
}

/// Unix 秒（带小数）。控制帧的时间戳统一用它，避免每处各写一遍
/// SystemTime -> f64 的咒语（写多了必然有人写成毫秒）。
fn now_unix() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|x| x.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// raw 帧的线上形状（`proto/raw.md` §3）。
    ///
    /// 这条路径为了性能从「`json!` 搭树 + to_string」改成了直接 `#[derive(Serialize)]`。
    /// 形状一变，Raw Messages 面板会静默坏掉（字段拿不到、或者消息名跑到 fields 里），
    /// 而这类错误在界面上只表现为「少了一列」——所以用测试把形状钉住。
    #[tokio::test]
    async fn raw_frame_keeps_its_wire_shape() {
        use mav_core::mavlink::dialects::all::{ATTITUDE_DATA, MavMessage};

        let hub = Hub::new(8);
        let mut rx = hub.subscribe_raw();
        let msg = MavMessage::ATTITUDE(ATTITUDE_DATA {
            time_boot_ms: 123,
            roll: 0.5,
            pitch: -0.25,
            yaw: 1.0,
            rollspeed: 0.0,
            pitchspeed: 0.0,
            yawspeed: 0.0,
        });
        let header = mav_core::mavlink::MavHeader {
            system_id: 7,
            component_id: 1,
            sequence: 42,
        };
        hub.publish_raw(&header, &msg);

        let got = rx.try_recv().expect("should receive one raw frame");
        assert_eq!(got.name, "ATTITUDE");
        assert_eq!(got.sysid, 7);
        assert_eq!(got.compid, 1);

        let v: serde_json::Value =
            serde_json::from_str(&got.json).expect("raw frame must be valid JSON");
        assert_eq!(
            v["type"], "raw",
            "top-level type must be raw (must not be overwritten by the message name)"
        );
        assert_eq!(
            v["msg"], "ATTITUDE",
            "the message name belongs under the msg key"
        );
        assert_eq!(v["sysid"], 7);
        assert_eq!(v["compid"], 1);
        assert_eq!(v["seq"], 42);
        assert!(v["t"].as_f64().is_some(), "t must be a number");
        // fields 里是**纯字段表**：消息名已经被摘走，不能再出现 type 键
        let fields = v["fields"].as_object().expect("fields must be an object");
        assert!(
            !fields.contains_key("type"),
            "fields must not contain a type key"
        );
        assert_eq!(fields.len(), 7, "ATTITUDE has 7 fields");
        assert!((fields["roll"].as_f64().unwrap() - 0.5).abs() < 1e-6);
        assert_eq!(fields["time_boot_ms"].as_u64(), Some(123));
    }

    /// 没有订阅者时**不序列化**（`proto/raw.md` §4 规则 1）。
    /// 计数器不增长就是这条规则的直接证据。
    #[tokio::test]
    async fn no_subscriber_means_no_serialization() {
        use mav_core::mavlink::dialects::all::{ATTITUDE_DATA, MavMessage};

        let hub = Hub::new(8);
        let msg = MavMessage::ATTITUDE(ATTITUDE_DATA::default());
        let header = mav_core::mavlink::MavHeader {
            system_id: 1,
            component_id: 1,
            sequence: 0,
        };
        hub.publish_raw(&header, &msg);
        assert_eq!(hub.raw_serialized.load(Ordering::Relaxed), 0);

        let _rx = hub.subscribe_raw();
        hub.publish_raw(&header, &msg);
        assert_eq!(hub.raw_serialized.load(Ordering::Relaxed), 1);
    }

    /// `armed_now()` 必须与聚合器里的字段 36 同步。
    ///
    /// 这是危险动作的判据（电机测试必须在未解锁时），它以前走 agent_bridge 的
    /// 100 ms 缓存 —— 用户在这 100 ms 里解锁，模型恰好发出 `actuator.test`，
    /// 电机就带着桨转。用测试钉住「写进去立刻读得到」。
    #[tokio::test]
    async fn armed_now_tracks_the_aggregator_without_lag() {
        let hub = Hub::new(8);
        assert!(
            !hub.armed_now(),
            "must not report armed before any telemetry has arrived"
        );

        hub.set_fields(|st| st.set(36, 1.0)).await;
        assert!(hub.armed_now(), "must be visible immediately after writing");
        assert!(hub.is_armed().await, "the two read paths must agree");

        hub.set_fields(|st| st.set(36, 0.0)).await;
        assert!(
            !hub.armed_now(),
            "must be visible immediately after locking"
        );
        assert!(!hub.is_armed().await);
    }

    /// GNSS_INTEGRITY 快照（GAP 5.9）：无数据时 available:false；收到后每次广播并刷新快照时刻，
    /// gnss.get 应答附 age_ms 且不改写已存字段。
    #[tokio::test]
    async fn gnss_snapshot_broadcasts_every_frame_and_reports_age() {
        let hub = Hub::new(8);
        let empty = hub.gnss_integrity_json();
        assert_eq!(empty["type"], "gnss.integrity");
        assert_eq!(empty["available"], false);
        assert!(empty.get("age_ms").is_none());

        let mut rx = hub.subscribe_control();
        let frame = serde_json::json!({
            "type": "gnss.integrity",
            "available": true,
            "id": 1,
            "jamming_state": 3,
            "spoofing_state": 1,
            "authentication_state": 3,
            "raim_state": 2,
            "system_errors": 8,
            "raim_hfom": 145,
            "raim_vfom": 287,
            "corrections_quality": 9,
            "system_status_summary": 8,
            "gnss_signal_quality": 7,
            "post_processing_quality": 6
        });
        hub.set_gnss_integrity(frame.clone());
        let got = rx.recv().await.expect("should broadcast gnss.integrity");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&got).unwrap(),
            frame
        );

        // 同内容再次上报也要广播（1 Hz 心跳式刷新），快照时刻随之更新
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        hub.set_gnss_integrity(frame.clone());
        let again = rx
            .recv()
            .await
            .expect("a repeated report should also broadcast");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&again).unwrap(),
            frame
        );

        let snap = hub.gnss_integrity_json();
        assert_eq!(snap["available"], true);
        assert_eq!(snap["jamming_state"], 3);
        assert_eq!(snap["system_errors"], 8);
        let age = snap["age_ms"]
            .as_u64()
            .expect("snapshot should carry age_ms");
        assert!(
            age < 5_000,
            "freshly written snapshot age should be small, got {age} ms"
        );
        // 快照是缓存值加 age_ms，不把 age_ms 写回缓存
        let snap2 = hub.gnss_integrity_json();
        assert_eq!(snap2["jamming_state"], 3);
    }

    /// 执行器急停：只跟踪非停止值；发 NaN 停止帧即移除；stop_all 清空活动集合并真正发停止帧。
    #[tokio::test]
    async fn actuator_stop_all_tracks_and_stops_active_functions() {
        let hub = Hub::new(8);
        let (tx, mut rx) = tokio::sync::mpsc::channel::<crate::actuator_cmd::ActuatorTest>(128);
        hub.set_actuator(tx);
        assert!(hub.active_actuator_functions().is_empty());

        let frame = |f: f32, v: f32, t: f32| crate::actuator_cmd::ActuatorTest {
            function: f,
            value: v,
            timeout_s: t,
        };
        hub.submit_actuator(frame(1033.0, 0.1, 2.0)).unwrap();
        hub.submit_actuator(frame(1034.0, 0.2, 2.0)).unwrap();
        hub.submit_actuator(frame(1035.0, 0.3, 2.0)).unwrap();
        assert_eq!(hub.active_actuator_functions(), vec![1033, 1034, 1035]);
        // 直接发 NaN 停止帧（前端松手）：该功能不再算活动
        hub.submit_actuator(frame(1034.0, f32::NAN, 0.0)).unwrap();
        assert_eq!(hub.active_actuator_functions(), vec![1033, 1035]);
        // 清掉前面这些测试帧，只看 stop_all 发出来的
        while rx.try_recv().is_ok() {}

        let out = hub
            .stop_all_actuators()
            .expect("should succeed with a channel");
        assert_eq!(out["functions"], serde_json::json!([1033, 1035]));
        assert_eq!(out["sent"], 2);
        assert!(
            hub.active_actuator_functions().is_empty(),
            "active set must be empty after stop_all"
        );
        for f in [1033.0f32, 1035.0] {
            let got = rx
                .try_recv()
                .expect("every active function should receive a stop frame");
            assert_eq!(got.function, f);
            assert!(got.value.is_nan(), "stop frame value must be NaN");
            assert_eq!(got.timeout_s, 0.0, "stop frame timeout_s must be 0");
        }
        // 再次 stop_all：没有活动 → functions:[], sent:0 + note（不报错）
        let out2 = hub.stop_all_actuators().unwrap();
        assert_eq!(out2["functions"], serde_json::json!([]));
        assert_eq!(out2["sent"], 0);
        assert_eq!(
            out2["note"],
            serde_json::json!(i18n::tr!("be.srv_ws.hub.stop_all_no_active_note"))
        );
    }

    #[tokio::test]
    async fn stop_all_without_channel_is_error_and_cap_is_64() {
        let hub = Hub::new(8);
        assert!(
            hub.stop_all_actuators().is_err(),
            "must honestly report an error when there is no channel"
        );
        // 修掉通道后：跟踪上限 64（保留最近）
        let (tx, mut rx) = tokio::sync::mpsc::channel::<crate::actuator_cmd::ActuatorTest>(128);
        hub.set_actuator(tx);
        for i in 0..70u32 {
            hub.submit_actuator(crate::actuator_cmd::ActuatorTest {
                function: (1000 + i) as f32,
                value: 0.1,
                timeout_s: 2.0,
            })
            .unwrap();
        }
        while rx.try_recv().is_ok() {}
        let active = hub.active_actuator_functions();
        assert_eq!(
            active.len(),
            64,
            "at most 64 active function numbers are tracked"
        );
        assert_eq!(
            active.first().copied(),
            Some(1006),
            "keep the most recent 64"
        );
        let out = hub.stop_all_actuators().unwrap();
        assert_eq!(out["sent"], 64);
        assert_eq!(out["functions"].as_array().unwrap().len(), 64);

        hub.clear_link_channels();
        assert!(
            hub.stop_all_actuators().is_err(),
            "should error after clearing the link channels"
        );
    }

    #[tokio::test]
    async fn cancel_epoch_is_monotonic_and_link_scoped() {
        let hub = Hub::new(8);
        assert_eq!(hub.cancel_epoch(), 0);
        assert!(
            !hub.cancel_supported(),
            "cancel is unavailable without a channel"
        );
        let (ctx, _crx) = tokio::sync::mpsc::channel::<crate::command_cmd::CommandCmd>(4);
        hub.set_command(ctx);
        assert!(hub.cancel_supported());
        assert_eq!(hub.request_cancel_command(), 1);
        assert_eq!(hub.request_cancel_command(), 2);
        assert_eq!(hub.cancel_epoch(), 2, "epoch increments by 1 per request");
        hub.clear_link_channels();
        assert!(
            !hub.cancel_supported(),
            "cancel is unsupported after clearing link channels"
        );
        assert_eq!(
            hub.cancel_epoch(),
            2,
            "clearing channels must not reset epoch (gcsd relies on monotonic change)"
        );
    }

    /// 执行器测试 / 手动控制的通道已关闭（接收端 drop）时必须诚实报错，
    /// 不能把从未入队的 function 记进 active_actuators（否则 stop_all 会去停
    /// 一个从未发出的功能号，界面也会误以为测试已生效）。
    #[tokio::test]
    async fn submit_actuator_closed_channel_is_error_and_not_tracked() {
        let hub = Hub::new(8);
        let (tx, rx) = tokio::sync::mpsc::channel::<crate::actuator_cmd::ActuatorTest>(4);
        hub.set_actuator(tx);
        drop(rx); // 模拟链路断开后旧通道的接收端已 drop

        let err = hub
            .submit_actuator(crate::actuator_cmd::ActuatorTest {
                function: 1033.0,
                value: 0.2,
                timeout_s: 2.0,
            })
            .expect_err("a Closed channel must return Err, not success");
        assert_eq!(err, "not_supported");
        assert!(
            hub.active_actuator_functions().is_empty(),
            "a function that was never queued must not be recorded in active_actuators"
        );

        // 手动控制同理：Closed → not_supported；Full 仍按设计丢帧返回 Ok。
        let (mtx, mrx) = tokio::sync::mpsc::channel::<crate::manual_cmd::ManualInput>(1);
        hub.set_manual(mtx);
        let input = crate::manual_cmd::ManualInput {
            x: 1.0,
            y: 2.0,
            z: 3.0,
            r: 4.0,
        };
        drop(mrx);
        assert_eq!(hub.submit_manual(input).unwrap_err(), "not_supported");
    }

    /// 断开/切换链路清空通道时，active_actuators 必须一起清掉；
    /// 清空之后 submit_actuator 必须返回 not_supported，且不会再记账。
    /// 同时钉住：队列 Full 仍返回 Ok、保持高频滑块「丢当前帧」的既有语义。
    #[tokio::test]
    async fn clear_link_channels_clears_active_actuators_and_full_stays_ok() {
        let hub = Hub::new(8);
        let (tx, _rx) = tokio::sync::mpsc::channel::<crate::actuator_cmd::ActuatorTest>(1);
        hub.set_actuator(tx);
        let frame = |f: f32| crate::actuator_cmd::ActuatorTest {
            function: f,
            value: 0.1,
            timeout_s: 2.0,
        };
        hub.submit_actuator(frame(1033.0)).unwrap();
        assert_eq!(hub.active_actuator_functions(), vec![1033]);

        // 通道容量已满：按既有语义丢当前帧但返回 Ok（下一拍重发），不影响已记录的函数。
        assert!(hub.submit_actuator(frame(1034.0)).is_ok());

        hub.clear_link_channels();
        assert!(
            hub.active_actuator_functions().is_empty(),
            "clear_link_channels must also clear active_actuators"
        );
        assert_eq!(
            hub.submit_actuator(frame(1035.0)).unwrap_err(),
            "not_supported",
            "after clearing, the old channel is gone and must not report success"
        );
        assert!(
            hub.active_actuator_functions().is_empty(),
            "a failed submit after clearing must not record the function again"
        );
    }
}
