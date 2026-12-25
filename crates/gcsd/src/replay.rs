//! MCAP 回放数据源。
//!
//! 设计要点（docs/STUDIO.md §3）：
//!
//! **回放放在后端，前端一行都不用改。** 因为数据源换了，推给前端的帧格式与 live 完全相同
//! —— 同一个 `Hub`、同一套定长二进制帧。前端不知道（也不需要知道）数据是从链路来的还是
//! 从文件来的。
//!
//! 这也是 `--record` 与 `--source mcap:` 形成"录 → 回放"闭环的原因。

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use server::hub::Hub;
use server::replay_ctl::ReplayCtl;
use tracing::{info, warn};

/// 一个可回放的片段：预加载到内存。
///
/// 不流式读是因为：一份 10 分钟的录制（10 Hz × 600 s = 6000 帧 × ~700 B）约 4 MB，
/// 全部放内存换来的是**任意 seek 都是 O(1)**，比边读边跳简单得多。
/// 真正的长日志（小时级）才需要索引 + 流式，那时再说。
pub struct Clip {
    /// (相对片段起点的纳秒偏移, 本帧要写入的字段)
    pub frames: Vec<(u64, Vec<(u16, f32)>)>,
    pub duration: Duration,
    /// MCAP 里出现过的通道名（用于日志与排错）
    pub topics: Vec<String>,
}

const TELEMETRY_TOPIC: &str = "/gcs/telemetry";

pub fn load(path: &Path) -> Result<Clip> {
    // mcap 0.26 的 MessageStream 从内存切片读（不是流式 Reader）。
    // 一份几 MB 的录制读进内存是最简单的正确做法。
    let bytes = std::fs::read(path)
        .with_context(|| i18n::tr!("be.gcsd.replay.open_mcap_failed", "path" => path.display()))?;
    let mut frames: Vec<(u64, Vec<(u16, f32)>)> = Vec::new();
    let mut topics: Vec<String> = Vec::new();
    let mut base: Option<u64> = None;
    let mut skipped_non_telemetry = 0usize;
    let mut unknown_fields = std::collections::BTreeSet::<String>::new();

    let stream =
        mcap::MessageStream::new(&bytes).context(i18n::tr!("be.gcsd.replay.parse_mcap_failed"))?;

    for msg in stream {
        let msg = msg.context(i18n::tr!("be.gcsd.replay.read_mcap_message_failed"))?;
        let topic = msg.channel.topic.clone();
        if !topics.contains(&topic) {
            topics.push(topic.clone());
        }
        if topic != TELEMETRY_TOPIC {
            skipped_non_telemetry += 1;
            continue;
        }

        let value: serde_json::Value = serde_json::from_slice(&msg.data)
            .context(i18n::tr!("be.gcsd.replay.payload_not_json"))?;
        let Some(obj) = value.as_object() else {
            continue;
        };

        let mut fields = Vec::with_capacity(obj.len());
        for (k, v) in obj {
            let Some(id) = telemetry::fields::id_by_name(k) else {
                unknown_fields.insert(k.clone());
                continue;
            };
            // MCAP 里 JSON 的 null 表示"该字段当时无效"（见 proto/foxglove.md 实测修正），
            // 回放时跳过，不要写成 0 —— 那会把"没数据"变成"数据是 0"。
            let Some(num) = v.as_f64() else { continue };
            fields.push((id, num as f32));
        }
        if fields.is_empty() {
            continue;
        }

        let t = msg.log_time;
        let start = *base.get_or_insert(t);
        frames.push((t.saturating_sub(start), fields));
    }

    frames.sort_by_key(|(t, _)| *t);
    let duration = frames
        .last()
        .map(|(t, _)| Duration::from_nanos(*t))
        .unwrap_or_default();

    info!(
        path = %path.display(),
        frames = frames.len(),
        skipped_non_telemetry,
        duration_s = duration.as_secs_f32(),
        topics = ?topics,
        "MCAP loaded"
    );
    if !unknown_fields.is_empty() {
        warn!(fields = ?unknown_fields, "MCAP contains fields unknown to the current field table (skipped)");
    }
    if frames.is_empty() {
        anyhow::bail!(
            "{}",
            i18n::tr!("be.gcsd.replay.telemetry_topic_missing", "topic" => TELEMETRY_TOPIC)
        );
    }

    Ok(Clip {
        frames,
        duration,
        topics,
    })
}

/// 由 `ReplayCtl` 驱动的回放循环。
///
/// 为什么不做"预先算好每帧该睡多久"：那样 seek / 变速都要推倒重来。
/// 这里改成 **每 10 ms 推进一次时钟**，然后发出所有"已经到点"的帧——
/// seek 只是重定位索引，变速只是改推进斜率，两者都不影响循环结构。
pub async fn run(
    clip: Clip,
    hub: Arc<Hub>,
    ctl: Arc<ReplayCtl>,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) {
    info!(
        frames = clip.frames.len(),
        duration_s = clip.duration.as_secs_f32(),
        topics = ?clip.topics,
        "replay started"
    );

    // 索引推进到"第一个 offset >= 当前位置"的帧
    let mut emitted = 0usize;
    let mut last = Instant::now();
    let tick = Duration::from_millis(10);

    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        tokio::select! {
            biased;
            // 关停：退出回放循环，释放 clip/hub/ctl（之前是无限 loop，只能随进程退出）。
            _ = shutdown_rx.changed() => break,
            _ = tokio::time::sleep(tick) => {}
        }
        let now = Instant::now();
        let dt = now.saturating_duration_since(last);
        last = now;

        if let Some(t) = ctl.take_seek().await {
            emitted = clip.frames.partition_point(|(o, _)| *o < t);
            // seek 之后必须重发一帧**全量**：正常推送只发变化的字段，
            // 而跳到另一个时刻时前端手里的值是旧时刻的，未变化的字段不会被重新确认
            // （实测：不这么做时 seek 后只推 11 个字段，画面会停在原地）。
            hub.set_fields(|st| st.mark_all_dirty()).await;
        }

        let pos = ctl.advance(dt).await;

        if emitted < clip.frames.len() {
            hub.set_fields(|st| {
                while emitted < clip.frames.len() && clip.frames[emitted].0 <= pos {
                    for (id, v) in &clip.frames[emitted].1 {
                        st.set(*id, *v);
                    }
                    emitted += 1;
                }
            })
            .await;
        }

        // 播到末尾就自动停住（否则位置会一直顶在 duration 上空转）
        if emitted >= clip.frames.len()
            && ctl.position().await >= clip.duration.as_nanos() as u64
            && ctl.is_playing().await
        {
            ctl.pause().await;
            info!("replay finished");
        }
    }
}
