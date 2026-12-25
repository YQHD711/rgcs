//! 会话层：把一对 (Reader, Writer) 变成可用的 MAVLink 端点。
//!
//! * 读取任务：`AsyncMavlinkReader::read_any_message`（v1/v2 自动识别，PITFALLS A1）
//! * 写入任务：独占 `Writer`，按协商版本封帧，seq 自增
//! * 心跳任务：1 Hz
//!
//! 外部主要看到：`send()`、`subscribe()`、`counters()`，以及可选的签名配置与计数。
//!
//! 签名（GAP 5.10）见 `crate::signing`：启用后出站一律 MAVLink v2 签名帧（即使观察到 v1
//! 也不降级），入站按 crate 语义校验；坏签名/重放/未签名被拒的帧只计数并跳过，读循环继续。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::Duration;

use mavlink::Message as _;
use mavlink::consts::v2::{IFLAG_SIGNED, SIGNATURE_VALUE_SIZE};
use mavlink::{MAVLinkMessageRaw, MAVLinkV2MessageRaw, SigningConfig, SigningData};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::counters::Counters;
use crate::heartbeat;
use crate::signing::{self, SigningCounters, SigningOptions};
use crate::{
    Frame, GCS_COMPID, GCS_SYSID, MavMessage, MavlinkVersion, version_from_u8, version_to_u8,
};

#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// 初始发送版本；链路观察到 v1 后自动降为 v1。
    pub initial_version: MavlinkVersion,
    /// 入站广播缓冲区；满了丢最旧（慢消费者绝不能阻塞链路）。
    pub broadcast_capacity: usize,
    /// 出站队列容量。
    pub outbox_capacity: usize,
    /// 心跳周期（A2 要求 1 Hz；可配置只为测试）。
    pub heartbeat_period: Duration,
    /// 建链后是否自动请求数据流。
    pub request_streams: bool,
    /// 自动请求的数据流频率表。默认 [`crate::streams::STREAM_RATES`]（有线/TCP/UDP）；
    /// BLE 等慢链路由调用方传 [`crate::streams::BLE_STREAM_RATES`]。
    pub stream_rates: &'static [(u32, f32)],
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            initial_version: MavlinkVersion::V2,
            broadcast_capacity: 2048,
            outbox_capacity: 256,
            heartbeat_period: Duration::from_secs(1),
            request_streams: true,
            stream_rates: crate::streams::STREAM_RATES,
        }
    }
}

/// 一条入站消息。
pub type Incoming = Frame;

pub struct MavSession {
    tx: mpsc::Sender<MavMessage>,
    /// 原始字节发送端：串口/BLHeli 直通绕过 MAVLink 封帧，直接写到底层链路。
    raw_tx: mpsc::UnboundedSender<Vec<u8>>,
    /// true 时丢弃普通 MAVLink 出站消息（直通占用链路期间不让心跳/遥测请求插入原始帧）。
    raw_active: Arc<AtomicBool>,
    rx: broadcast::Sender<Frame>,
    version: Arc<AtomicU8>,
    counters: Arc<Counters>,
    signing_counters: Arc<SigningCounters>,
    /// 签名开启时的时间戳水位（与写任务、gcsd 共享）；未开启为 None。
    signing_watermark: Option<Arc<AtomicU64>>,
    signing_enabled: bool,
    tasks: Vec<JoinHandle<()>>,
    /// 「延迟 200 ms 后请求数据流」那个任务的句柄。
    ///
    /// 它是从读循环里 spawn 出去的，拿不到 `tasks` 的可变借用，所以单独放一个槽，
    /// 由读循环写、`Drop` 读并 abort。不这么做的话会话销毁后它还会多活 200 ms，
    /// 并且手里攥着一份 `out_tx` 克隆 —— 链路已经重连，新会话的发送队列与它无关，
    /// 但旧任务仍会在到期后往一个已死的通道里发一轮。
    stream_task: Arc<std::sync::Mutex<Option<JoinHandle<()>>>>,
}

impl Drop for MavSession {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
        if let Ok(mut slot) = self.stream_task.lock() {
            if let Some(t) = slot.take() {
                t.abort();
            }
        }
    }
}

impl MavSession {
    pub fn start<R, W>(reader: R, writer: W, cfg: SessionConfig) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::start_with_signing(reader, writer, cfg, None)
    }

    /// 带可选的 MAVLink v2 签名配置启动会话。`None` 或 `enabled = false` 与 `start` 等价。
    pub fn start_with_signing<R, W>(
        reader: R,
        writer: W,
        cfg: SessionConfig,
        signing: Option<SigningOptions>,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::start_inner(reader, writer, cfg, signing, None)
    }

    /// 与 `start_with_signing` 相同，但由调用方提供“原始直通模式”共享标志：
    /// 读取包装（如 gcsd 的 RawTap）与写任务使用同一个 `AtomicBool`，保证进出直通模式原子可见。
    pub fn start_with_signing_and_raw<R, W>(
        reader: R,
        writer: W,
        cfg: SessionConfig,
        signing: Option<SigningOptions>,
        raw_active: Arc<AtomicBool>,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::start_inner(reader, writer, cfg, signing, Some(raw_active))
    }

    fn start_inner<R, W>(
        reader: R,
        writer: W,
        cfg: SessionConfig,
        signing: Option<SigningOptions>,
        raw_active: Option<Arc<AtomicBool>>,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out_tx, out_rx) = mpsc::channel::<MavMessage>(cfg.outbox_capacity);
        let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let raw_active = raw_active.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let (in_tx, _in_rx) = broadcast::channel::<Frame>(cfg.broadcast_capacity);
        let version = Arc::new(AtomicU8::new(version_to_u8(cfg.initial_version)));
        let counters = Arc::new(Counters::new());
        let signing_counters = Arc::new(SigningCounters::new());
        let active_signing: Option<Arc<ActiveSigning>> = signing
            .filter(|s| s.enabled)
            .map(ActiveSigning::from_options);
        let signing_enabled = active_signing.is_some();
        let signing_watermark = active_signing.as_ref().map(|s| s.watermark.clone());
        let mut tasks = Vec::new();
        let stream_task: Arc<std::sync::Mutex<Option<JoinHandle<()>>>> =
            Arc::new(std::sync::Mutex::new(None));

        // ---- 读取任务 ----
        let streams_requested = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let in_tx = in_tx.clone();
            let counters = counters.clone();
            let signing_counters = signing_counters.clone();
            let version = version.clone();
            let streams_done = streams_requested.clone();
            let streams_tx = out_tx.clone();
            let stream_task = stream_task.clone();
            let want_streams = cfg.request_streams;
            let stream_rates = cfg.stream_rates;
            let active_signing = active_signing.clone();
            let mut reader = mavlink::AsyncMavlinkReader::new(reader);
            tasks.push(tokio::spawn(async move {
                loop {
                    // 用 raw 读法而不是 read_any_message：只有 raw 保留了
                    // **这一帧**到底是 v1 还是 v2（PITFALLS A1），而版本必须
                    // 逐帧知道——发送侧要跟着链路走，混用版本飞控会丢包。
                    match reader.read_any_raw_message::<MavMessage>().await {
                        Ok(raw) => {
                            let v = raw.version();
                            // MAVLink 线上真实长度：v1/v2 头、CRC 与可选签名都算，
                            // 不能用 payload+12 一刀切（v1 只有 +8）。链路流量 HUD 读这个。
                            let wire_len = match &raw {
                                MAVLinkMessageRaw::V1(m) => m.raw_bytes().len(),
                                MAVLinkMessageRaw::V2(m) => m.raw_bytes().len(),
                            };
                            // 签名开启时出站固定 v2，不让入站观察到的 v1 把发送版本降级。
                            if active_signing.is_none() {
                                version.store(version_to_u8(v), Ordering::Relaxed);
                            }
                            // ---- 签名分类（crate 语义：v1 与未签名 v2 看 allow_unsigned；
                            //      签名 v2 用 SigningData::verify_signature 验签 + 流内防重放）。
                            // 注意：read_any_raw_message 已由 crate 做过 CRC 过滤；这里只统计
                            // 通过 CRC 的帧。校验失败的帧与 read_*_signed 一样被跳过并继续读。
                            if let Some(active) = active_signing.as_deref() {
                                let signed_v2 = matches!(
                                    &raw,
                                    MAVLinkMessageRaw::V2(m)
                                        if m.incompatibility_flags() & IFLAG_SIGNED != 0
                                );
                                let accepted = match &raw {
                                    MAVLinkMessageRaw::V1(_) => active.allow_unsigned,
                                    MAVLinkMessageRaw::V2(m) if signed_v2 => {
                                        active.verifier.verify_signature(m)
                                    }
                                    MAVLinkMessageRaw::V2(_) => active.allow_unsigned,
                                };
                                if signed_v2 {
                                    if accepted {
                                        signing_counters.rx_signed.fetch_add(1, Ordering::Relaxed);
                                    } else {
                                        signing_counters.rx_bad.fetch_add(1, Ordering::Relaxed);
                                        signing_counters
                                            .rx_rejected
                                            .fetch_add(1, Ordering::Relaxed);
                                    }
                                } else if accepted {
                                    signing_counters.rx_unsigned.fetch_add(1, Ordering::Relaxed);
                                } else {
                                    signing_counters.rx_rejected.fetch_add(1, Ordering::Relaxed);
                                }
                                if !accepted {
                                    debug!(
                                        version = ?v,
                                        sysid = raw.system_id(),
                                        compid = raw.component_id(),
                                        msgid = raw.message_id(),
                                        signed = signed_v2,
                                        "Signature verification failed or unsigned frame rejected; skipping frame"
                                    );
                                    continue;
                                }
                            }
                            let header = mavlink::MavHeader {
                                system_id: raw.system_id(),
                                component_id: raw.component_id(),
                                sequence: raw.sequence(),
                            };
                            match MavMessage::parse(v, raw.message_id(), raw.payload()) {
                                Ok(msg) => {
                                    counters.on_rx(wire_len, &msg).await;
                                    // 数据流请求必须**在收到飞控心跳之后**发：此刻才知道目标 sysid，
                                    // 而且 ArduPilot 只对已识别的 GCS 开放流率设置。
                                    if want_streams
                                        && matches!(msg, MavMessage::HEARTBEAT(_))
                                        && !streams_done.swap(true, Ordering::Relaxed)
                                    {
                                        let tx = streams_tx.clone();
                                        let target = header.system_id as u8;
                                        // 句柄存进槽里，`Drop` 才 abort 得到（见字段注释）
                                        let handle = tokio::spawn(async move {
                                            // 稍等一下，别和飞控刚连接时的参数同步抢带宽
                                            tokio::time::sleep(Duration::from_millis(200)).await;
                                            for m in crate::streams::stream_request_commands_for(
                                                target,
                                                0,
                                                stream_rates,
                                            ) {
                                                if tx.send(m).await.is_err() {
                                                    return;
                                                }
                                            }
                                            info!(
                                                target_system = target,
                                                "Requested data streams via MAV_CMD_SET_MESSAGE_INTERVAL"
                                            );
                                        });
                                        if let Ok(mut slot) = stream_task.lock() {
                                            // 理论上只会有一次（streams_done 已置位），
                                            // 真出现第二次就把前一个先停掉，不留并行任务
                                            if let Some(old) = slot.take() {
                                                old.abort();
                                            }
                                            *slot = Some(handle);
                                        }
                                    }
                                    debug!(
                                        sysid = header.system_id,
                                        compid = header.component_id,
                                        name = msg.message_name(),
                                        version = ?v,
                                        "rx"
                                    );
                                    // 没有订阅者时 send 会失败，这不是错误。
                                    let _ = in_tx.send(Frame {
                                        header,
                                        msg,
                                        version: v,
                                    });
                                }
                                Err(e) => {
                                    counters.bad_frames.fetch_add(1, Ordering::Relaxed);
                                    debug!(error = %e, "Unknown msgid (outside the dialect)");
                                }
                            }
                        }
                        Err(e) => {
                            counters.bad_frames.fetch_add(1, Ordering::Relaxed);
                            warn!(error = %e, "mavlink read error -- ending read task, leaving reconnect to the upper layer");
                            return;
                        }
                    }
                }
            }));
        }

        // ---- 写入任务 ----
        {
            let mut out_rx = out_rx;
            let counters = counters.clone();
            let signing_counters = signing_counters.clone();
            let version = version.clone();
            let mut writer = writer;
            let mut seq: u8 = 0;
            let active_signing = active_signing.clone();
            let raw_active_w = raw_active.clone();
            tasks.push(tokio::spawn(async move {
                let mut raw_open = true;
                loop {
                    // 原始直通字节优先：串口/BLHeli 事务必须按写入顺序到达，不能被心跳插队。
                    let msg = tokio::select! {
                        biased;
                        raw = raw_rx.recv(), if raw_open => {
                            match raw {
                                Some(bytes) => {
                                    if writer.write_all(&bytes).await.is_err() || writer.flush().await.is_err() {
                                        warn!("raw passthrough write error -- ending write task");
                                        return;
                                    }
                                    continue;
                                }
                                None => { raw_open = false; continue; }
                            }
                        }
                        m = out_rx.recv() => match m {
                            Some(m) => m,
                            None => return,
                        },
                    };
                    if raw_active_w.load(Ordering::Acquire) {
                        // 直通会话占用链路：丢弃普通 MAVLink 出站帧（含心跳），避免污染原始字节流。
                        continue;
                    }
                    let header = mavlink::MavHeader {
                        system_id: u32::from(GCS_SYSID),
                        component_id: GCS_COMPID,
                        sequence: seq,
                    };
                    seq = seq.wrapping_add(1);
                    let result: Result<usize, String> = if let Some(active) = active_signing.as_deref() {
                        // 启用签名：无论观察到的链路版本如何，一律 v2 签名帧。
                        write_signed_frame(
                            &mut writer,
                            header,
                            &msg,
                            &active.key,
                            active.link_id,
                            &active.watermark,
                        )
                        .await
                    } else {
                        let v = version_from_u8(version.load(Ordering::Relaxed));
                        // 先序列化到 Vec 才知道真正写出的帧长度（含 header/CRC）：
                        // 上行流量要的是**写成功**的字节，不是估算或尝试次数。
                        let mut frame = Vec::new();
                        match mavlink::write_versioned_msg(&mut frame, v, header, &msg) {
                            Ok(_) => match writer.write_all(&frame).await {
                                Ok(()) => Ok(frame.len()),
                                Err(e) => Err(e.to_string()),
                            },
                            Err(e) => Err(e.to_string()),
                        }
                    };
                    match result {
                        Ok(bytes) => {
                            counters.on_tx(bytes);
                            if active_signing.is_some() {
                                signing_counters.tx_signed.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        Err(e) => {
                            warn!(error = %e, "mavlink write error -- ending write task");
                            return;
                        }
                    }
                }
            }));
        }

        // ---- 心跳任务 ----
        {
            let tx = out_tx.clone();
            let period = cfg.heartbeat_period;
            tasks.push(tokio::spawn(heartbeat::run(tx, period)));
        }

        Self {
            tx: out_tx,
            raw_tx,
            raw_active,
            rx: in_tx,
            version,
            counters,
            signing_counters,
            signing_watermark,
            signing_enabled,
            tasks,
            stream_task,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Frame> {
        self.rx.subscribe()
    }

    pub fn counters(&self) -> Arc<Counters> {
        self.counters.clone()
    }

    /// 签名收发计数（未启用签名时恒为 0）。
    pub fn signing_counters(&self) -> Arc<SigningCounters> {
        self.signing_counters.clone()
    }

    /// 本会话是否启用了签名。
    pub fn signing_enabled(&self) -> bool {
        self.signing_enabled
    }

    /// 最近一次签名写出的时间戳水位（未启用为 None）。
    pub fn latest_signing_timestamp(&self) -> Option<u64> {
        self.signing_watermark
            .as_ref()
            .map(|w| w.load(Ordering::Acquire))
    }

    pub async fn send(&self, msg: MavMessage) -> bool {
        self.tx.send(msg).await.is_ok()
    }

    pub fn sender(&self) -> mpsc::Sender<MavMessage> {
        self.tx.clone()
    }

    /// 原始字节发送端（串口/BLHeli 直通）。写入的字节不封 MAVLink 帧。
    pub fn raw_sender(&self) -> mpsc::UnboundedSender<Vec<u8>> {
        self.raw_tx.clone()
    }

    /// 进出原始直通模式：true 时普通 MAVLink 出站帧被丢弃，读取侧是否改道由调用方的读取包装决定。
    pub fn set_raw_mode(&self, on: bool) {
        self.raw_active.store(on, Ordering::Release);
    }

    /// 直通模式共享标志（读取包装与写任务用同一个）。
    pub fn raw_mode_flag(&self) -> Arc<AtomicBool> {
        self.raw_active.clone()
    }

    pub fn version(&self) -> MavlinkVersion {
        version_from_u8(self.version.load(Ordering::Relaxed))
    }
}

/// 一条会话实际使用的签名材料。
///
/// * `verifier`：crate 的 `SigningData`，按 (link_id, sysid, compid) 维护已见时间戳，拒绝重放；
/// * `key` / `link_id`：出站封签用；
/// * `watermark`：出站时间戳水位，`next = max(prev + 1, now)`，gcsd 周期性落盘。
struct ActiveSigning {
    verifier: SigningData,
    key: [u8; 32],
    link_id: u8,
    allow_unsigned: bool,
    watermark: Arc<AtomicU64>,
}

impl ActiveSigning {
    fn from_options(opts: SigningOptions) -> Arc<Self> {
        let watermark = opts
            .timestamp
            .unwrap_or_else(|| Arc::new(AtomicU64::new(0)));
        // 从持久化水位恢复：只抬高、不降低（用 fetch_max，避免并发会话互相覆盖）。
        watermark.fetch_max(opts.min_timestamp, Ordering::AcqRel);
        Arc::new(Self {
            // 接收侧 allow_unsigned 由我们自己按帧类别判断；这里传给 crate 的值不影响分支。
            verifier: SigningData::from_config(SigningConfig::new(
                opts.key,
                opts.link_id,
                true,
                opts.allow_unsigned,
            )),
            key: opts.key,
            link_id: opts.link_id,
            allow_unsigned: opts.allow_unsigned,
            watermark,
        })
    }
}

/// 以 MAVLink v2 签名格式写出一帧。
///
/// 步骤与 crate 的 `SigningData::sign_message` 相同（serialize_message_for_signing →
/// 写 link id 与 48-bit 时间戳 → calculate_signature → 写 6 字节签名），唯一区别是
/// 时间戳来自共享水位，严格递增且可被上层持久化。
async fn write_signed_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    header: mavlink::MavHeader,
    msg: &MavMessage,
    key: &[u8; 32],
    link_id: u8,
    watermark: &AtomicU64,
) -> Result<usize, String> {
    let mut frame = MAVLinkV2MessageRaw::new();
    frame.serialize_message_for_signing(header, msg);
    let ts = signing::next_timestamp(watermark);
    let ts_bytes = ts.to_le_bytes();
    frame
        .signature_timestamp_bytes_mut()
        .copy_from_slice(&ts_bytes[..6]);
    *frame.signature_link_id_mut() = link_id;
    let mut sig = [0u8; SIGNATURE_VALUE_SIZE];
    frame.calculate_signature(key, &mut sig);
    frame.signature_value_mut().copy_from_slice(&sig);
    let bytes = frame.raw_bytes().len();
    writer
        .write_all(frame.raw_bytes())
        .await
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}
