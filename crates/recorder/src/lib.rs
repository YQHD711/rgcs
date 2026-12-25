//! recorder —— 把实时遥测落成 `.mcap`，并把同一条流喂给 Foxglove Studio。
//!
//! 底座是 **Foxglove 官方 SDK**（`foxglove` crate），不是手写 mcap：
//! 一条接线同时解决「MCAP 归档」与「Studio 实时可视化」（WebSocketServer），
//! 而且 schema 落盘、chunk 划分、文件收尾（finish/footer）都由 SDK 管。
//!
//! # 为什么还要自己再做一层队列
//!
//! `RawChannel::log_with_meta()` 是**同步阻塞**的：它拿 McapSink 的锁，
//! 直接往 `BufWriter<File>` 里写。每帧 20 Hz 的推送循环如果直接调它，
//! 磁盘一慢就把实时链路拖死（PITFALLS F2：热路径禁止阻塞）。
//!
//! 所以结构是：
//!
//! ```text
//! 采样方(tokio 任务) --push--> [有界环形队列 4096，满则丢最旧] --pop_blocking--> [专属写盘线程] -> RawChannel::log
//! ```
//!
//! 生产者永不阻塞；写盘线程独占 MCAP 写入。丢帧计数见 `RecorderStats::dropped`，
//! 语义与 server 里慢客户端 `Lagged` 一致。
//!
//! # 通道
//!
//! | topic | encoding | 内容 |
//! |---|---|---|
//! | `/gcs/telemetry` | json | `{"<字段名>": <数值>, ...}`，字段名来自 `telemetry::FIELDS` |
//! | `/gcs/status` | json | 链路状态变化 `{"link":...,"endpoint":...,"mavlink_version":2}` |
//!
//! 原始 MAVLink 帧（/raw/mavlink）本轮**不做**：等真需要时再加，避免体积失控。

mod payload;
mod ring;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

use foxglove::{
    ChannelBuilder, Context, McapWriteOptions, McapWriter, McapWriterHandle, PartialMetadata,
    RawChannel, Schema,
};
use telemetry::Aggregator;

use crate::ring::BoundedRing;

pub const TOPIC_TELEMETRY: &str = "/gcs/telemetry";
pub const TOPIC_STATUS: &str = "/gcs/status";
/// MCAP 里的 channel.encoding / message encoding
pub const MESSAGE_ENCODING: &str = "json";
/// MCAP 里的 schema.encoding
pub const SCHEMA_ENCODING: &str = "jsonschema";
/// 写进 MCAP Header.profile，用来一眼认出这是 rgcs 产物
pub const MCAP_PROFILE: &str = "rgcs";
/// 队列容量。4096 × 约 700 B/帧 ≈ 2.8 MB 内存上界。
pub const QUEUE_CAPACITY: usize = 4096;

/// 真实 UTC 纳秒（MCAP `log_time` 的唯一合法来源）。
///
/// 系统时钟被往回拨时这里会返回非单调值，写盘线程会做单调钳制：
/// MCAP 同一通道内 log_time 必须非递减，否则 Foxglove 的播放条会错乱。
pub fn now_unix_ns() -> u64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as u64,
        // 时钟早于 1970 只可能是被人为改过；给 0 而不是 panic。
        Err(_) => 0,
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RecorderError {
    #[error("{}", i18n::tr!("be.mission_misc.recorder.io_failed", "err" => .0))]
    Io(#[from] std::io::Error),
    #[error("{}", i18n::tr!("be.mission_misc.recorder.foxglove_failed", "err" => .0))]
    Foxglove(#[from] foxglove::FoxgloveError),
    #[error("{}", i18n::tr!("be.mission_misc.recorder.thread_gone"))]
    ThreadGone,
}

#[derive(Debug, Clone)]
pub struct RecorderConfig {
    /// 输出路径。`None` = 不落盘，只做实时可视化。
    pub path: Option<PathBuf>,
    /// 队列容量，默认 `QUEUE_CAPACITY`。
    pub queue_capacity: usize,
    /// 源端点，写进 MCAP metadata 便于回溯这份日志是哪条链路录的。
    pub source: String,
    /// 会话的 MAVLink 版本。mav-core 的 `SessionConfig::default().initial_version` 是 V2，
    /// 所以默认 2（见 crates/mav-core/src/session.rs）。
    pub mavlink_version: u8,
    /// 构建时的 git 版本。没有就是 unknown。
    pub git_version: Option<String>,
    /// 额外写进 MCAP metadata 的键值。
    pub extra_metadata: Vec<(String, String)>,
}

impl RecorderConfig {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
            queue_capacity: QUEUE_CAPACITY,
            source: String::new(),
            mavlink_version: 2,
            git_version: None,
            extra_metadata: Vec::new(),
        }
    }

    /// 只做实时可视化，不落盘。
    pub fn live_only() -> Self {
        Self {
            path: None,
            ..Self::new(PathBuf::new())
        }
    }

    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }

    pub fn with_git_version(mut self, v: impl Into<String>) -> Self {
        self.git_version = Some(v.into());
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Telemetry,
    Status,
}

struct Sample {
    log_time: u64,
    kind: Kind,
    json: String,
}

struct Shared {
    ring: BoundedRing<Sample>,
    enqueued: AtomicU64,
    written: AtomicU64,
    mavlink_version: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecorderStats {
    /// 调用方交给 recorder 的条数
    pub enqueued: u64,
    /// 实际落进 MCAP 的条数
    pub written: u64,
    /// 因为队列满被丢掉的最旧条数
    pub dropped: u64,
    pub telemetry_messages: u64,
    pub status_messages: u64,
    /// 时间戳被钳制（系统时钟回拨）的次数
    pub clamped_timestamps: u64,
    pub file_bytes: u64,
    pub first_log_time_ns: Option<u64>,
    pub last_log_time_ns: Option<u64>,
}

/// 生产者侧句柄：可以自由 clone 进任意 tokio 任务，永不阻塞。
#[derive(Clone)]
pub struct RecorderHandle {
    shared: Arc<Shared>,
}

impl RecorderHandle {
    /// 记录一帧遥测。`values` 为 `(field_id, value)`，值必须是 SI 单位（PITFALLS B2）。
    ///
    /// 返回 `false` 表示队列满、丢了一条最旧的。
    pub fn record_telemetry(&self, log_time_ns: u64, values: &[(u16, f32)]) -> bool {
        self.push(
            Kind::Telemetry,
            log_time_ns,
            payload::telemetry_json(values),
        )
    }

    /// 记录一帧**全量有效字段**快照（只写 valid 位为 1 的字段）。
    ///
    /// 比 `record_telemetry` 多一次字段遍历，因此只在低频（≤10 Hz）采样时用。
    /// 一个有效字段都没有（链路还没上来）时**不落盘**：空对象进 MCAP 只是噪音。
    pub fn record_aggregator(&self, log_time_ns: u64, agg: &Aggregator) -> bool {
        let mask = agg.all_valid();
        if mask == 0 {
            return true;
        }
        let mut values: Vec<(u16, f32)> = Vec::with_capacity(telemetry::FIELDS.len());
        for f in telemetry::FIELDS {
            if mask & (1u128 << f.id) != 0 {
                values.push((f.id, agg.value(f.id)));
            }
        }
        self.record_telemetry(log_time_ns, &values)
    }

    /// 记录一条链路状态。
    pub fn record_status(&self, log_time_ns: u64, link: &str, endpoint: &str) -> bool {
        self.push(
            Kind::Status,
            log_time_ns,
            payload::status_json(link, endpoint, self.shared.mavlink_version),
        )
    }

    /// 直接吃 server 的控制帧 JSON（proto/frames.md §2.1 的 `status`）。
    ///
    /// 不是 status 帧就什么都不做并返回 true，方便 wiring 里无脑转发。
    pub fn record_control(&self, log_time_ns: u64, control_json: &str) -> bool {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(control_json) else {
            return true;
        };
        if v.get("type").and_then(|x| x.as_str()) != Some("status") {
            return true;
        }
        let link = v.get("link").and_then(|x| x.as_str()).unwrap_or("unknown");
        let endpoint = v.get("endpoint").and_then(|x| x.as_str()).unwrap_or("");
        self.record_status(log_time_ns, link, endpoint);
        true
    }

    fn push(&self, kind: Kind, log_time: u64, json: String) -> bool {
        self.shared.enqueued.fetch_add(1, Ordering::Relaxed);
        !self.shared.ring.push(Sample {
            log_time,
            kind,
            json,
        })
    }
}

struct Outcome {
    written: u64,
    telemetry_messages: u64,
    status_messages: u64,
    clamped: u64,
    first_log_time: Option<u64>,
    last_log_time: Option<u64>,
}

pub struct Recorder {
    shared: Arc<Shared>,
    handle: RecorderHandle,
    ctx: Arc<Context>,
    mcap: Option<McapWriterHandle<BufWriter<File>>>,
    ws: Mutex<Option<foxglove::WebSocketServerHandle>>,
    join: Option<JoinHandle<Outcome>>,
    path: Option<PathBuf>,
}

impl Recorder {
    /// 建 recorder：建文件（可选）+ 建通道 + 起写盘线程。
    pub fn create(cfg: RecorderConfig) -> Result<Self, RecorderError> {
        // 每个 recorder 一个独立 Context：多实例（单测并行、多链路录制）之间
        // 通道不会串，sink 也不会互相收到别人的消息。
        let ctx = Context::new();

        let mcap = match &cfg.path {
            Some(path) => Some(open_mcap(&ctx, path, &cfg)?),
            None => None,
        };

        let telemetry_ch = build_channel(
            &ctx,
            TOPIC_TELEMETRY,
            payload::telemetry_schema(),
            "rgcs.Telemetry",
        )?;
        let status_ch = build_channel(
            &ctx,
            TOPIC_STATUS,
            payload::status_schema(),
            "rgcs.LinkStatus",
        )?;

        let shared = Arc::new(Shared {
            ring: BoundedRing::new(cfg.queue_capacity.max(16)),
            enqueued: AtomicU64::new(0),
            written: AtomicU64::new(0),
            mavlink_version: cfg.mavlink_version,
        });

        let join = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("mcap-writer".into())
                .spawn(move || writer_loop(shared, telemetry_ch, status_ch))?
        };

        Ok(Self {
            handle: RecorderHandle {
                shared: shared.clone(),
            },
            shared,
            ctx,
            mcap,
            ws: Mutex::new(None),
            join: Some(join),
            path: cfg.path,
        })
    }

    pub fn handle(&self) -> RecorderHandle {
        self.handle.clone()
    }

    /// recorder 的 foxglove Context（起 WebSocketServer 时用同一个，才能看到这些通道）。
    pub fn context(&self) -> Arc<Context> {
        self.ctx.clone()
    }

    /// 起 Foxglove Studio 的实时数据源。返回实际监听端口。
    pub async fn start_websocket(&self, host: &str, port: u16) -> Result<u16, RecorderError> {
        let server = self
            .ctx
            .websocket_server()
            .name("rgcs")
            .bind(host, port)
            .start()
            .await?;
        let actual = server.port();
        *self.ws.lock().unwrap_or_else(|e| e.into_inner()) = Some(server);
        Ok(actual)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// 停采样 → 排空队列 → finish MCAP → sync。
    ///
    /// **必须**走这一步：McapWriterHandle 的 finish 负责写 footer/summary，
    /// 少了它文件是坏的（Foxglove 打不开）。
    pub fn finish(mut self) -> Result<RecorderStats, RecorderError> {
        self.shutdown()
    }

    fn shutdown(&mut self) -> Result<RecorderStats, RecorderError> {
        // 1) 关队列：写盘线程先把手上的写完，再退出
        self.shared.ring.close();
        let outcome = match self.join.take() {
            Some(j) => j.join().map_err(|_| RecorderError::ThreadGone)?,
            None => Outcome {
                written: 0,
                telemetry_messages: 0,
                status_messages: 0,
                clamped: 0,
                first_log_time: None,
                last_log_time: None,
            },
        };

        // 2) 关 MCAP：close() 会 finish（写 footer）+ 归还 BufWriter
        let mut file_bytes = 0;
        if let Some(mcap) = self.mcap.take() {
            let buf = mcap.close()?;
            let file = buf.into_inner().map_err(|e| {
                RecorderError::Io(std::io::Error::other(i18n::tr!(
                    "be.mission_misc.recorder.flush_failed",
                    "err" => e
                )))
            })?;
            file.sync_all()?;
            if let Some(p) = &self.path {
                file_bytes = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            }
        }

        Ok(RecorderStats {
            enqueued: self.shared.enqueued.load(Ordering::Relaxed),
            written: outcome.written,
            dropped: self.shared.ring.dropped(),
            telemetry_messages: outcome.telemetry_messages,
            status_messages: outcome.status_messages,
            clamped_timestamps: outcome.clamped,
            file_bytes,
            first_log_time_ns: outcome.first_log_time,
            last_log_time_ns: outcome.last_log_time,
        })
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        // 没显式 finish 也要把文件收尾，否则留下一个坏 mcap。
        if self.join.is_some() || self.mcap.is_some() {
            let _ = self.shutdown();
        }
    }
}

/// 写盘线程：唯一接触 MCAP 写入的地方。
fn writer_loop(
    shared: Arc<Shared>,
    telemetry_ch: Arc<RawChannel>,
    status_ch: Arc<RawChannel>,
) -> Outcome {
    let mut out = Outcome {
        written: 0,
        telemetry_messages: 0,
        status_messages: 0,
        clamped: 0,
        first_log_time: None,
        last_log_time: None,
    };
    let mut last_log = 0u64;

    while let Some(sample) = shared.ring.pop_blocking() {
        // MCAP 要求同一通道内 log_time 非递减（Foxglove 的播放条按它排序）。
        // 系统时钟回拨时钳住并计数——不掩盖问题，只是不让文件坏掉。
        let mut ts = sample.log_time;
        if ts < last_log {
            ts = last_log;
            out.clamped += 1;
        }
        last_log = ts;
        if out.first_log_time.is_none() {
            out.first_log_time = Some(ts);
        }
        out.last_log_time = Some(ts);

        let (ch, counter) = match sample.kind {
            Kind::Telemetry => (&telemetry_ch, &mut out.telemetry_messages),
            Kind::Status => (&status_ch, &mut out.status_messages),
        };
        ch.log_with_meta(sample.json.as_bytes(), PartialMetadata::with_log_time(ts));
        *counter += 1;
        out.written += 1;
        shared.written.fetch_add(1, Ordering::Relaxed);
    }
    out
}

fn open_mcap(
    ctx: &Arc<Context>,
    path: &Path,
    cfg: &RecorderConfig,
) -> Result<McapWriterHandle<BufWriter<File>>, RecorderError> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)?;
    }
    // 用 create（覆盖）而不是 create_new：gcsd 反复重启不该因为文件存在就失败。
    let file = File::create(path)?;
    let opts = McapWriteOptions::new().profile(MCAP_PROFILE);
    let mcap = McapWriter::with_options(opts)
        .context(ctx)
        .create(BufWriter::new(file))?;

    // 文件头 metadata：证明这是 rgcs 产物，并自带字段字典。
    // 以后拿到一个陌生 .mcap，不查代码也能还原每个字段的单位。
    let mut md: BTreeMap<String, String> = BTreeMap::new();
    md.insert("producer".into(), "rgcs recorder".into());
    md.insert("profile".into(), MCAP_PROFILE.into());
    md.insert("source".into(), cfg.source.clone());
    md.insert("mavlink_version".into(), cfg.mavlink_version.to_string());
    md.insert(
        "git".into(),
        cfg.git_version
            .clone()
            .unwrap_or_else(|| i18n::tr!("be.mission_misc.recorder.git_version_unknown")),
    );
    md.insert("created_at_unix_ns".into(), now_unix_ns().to_string());
    md.insert(
        "field_dict".into(),
        telemetry::FIELDS
            .iter()
            .map(|f| format!("{}={}({})", f.id, f.name, f.unit))
            .collect::<Vec<_>>()
            .join(";"),
    );
    md.insert(
        "channels".into(),
        format!("{TOPIC_TELEMETRY}(json), {TOPIC_STATUS}(json)"),
    );
    for (k, v) in &cfg.extra_metadata {
        md.insert(k.clone(), v.clone());
    }
    mcap.write_metadata("rgcs", md)?;
    Ok(mcap)
}

fn build_channel(
    ctx: &Arc<Context>,
    topic: &str,
    schema_json: String,
    schema_name: &str,
) -> Result<Arc<RawChannel>, RecorderError> {
    let schema = Schema::new(schema_name, SCHEMA_ENCODING, schema_json.into_bytes());
    let ch = ChannelBuilder::new(topic)
        .message_encoding(MESSAGE_ENCODING)
        .schema(Some(schema))
        .context(ctx)
        .build_raw()?;
    Ok(ch)
}
