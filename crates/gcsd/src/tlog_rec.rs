//! `.tlog` 录制：把**收到的每一帧原始 MAVLink** 写成 QGC/MAVProxy 兼容的 tlog。
//!
//! 为什么要有这个：
//!
//! * `.bin`（DataFlash）是**飞控**写的，回答"飞控内部发生了什么"；
//! * `.tlog` 是**地面站**写的，回答"当时地面站到底看到了什么"。
//!
//! 排查"显示异常但飞控正常"这类问题时只有后者有用。而我们自己的 `--record` 只录 MCAP，
//! 所以加一个 tlog 录制——顺便给 `logparse::tlog` 一个真实样本来源。
//!
//! 格式：每条记录 = **大端 u64 微秒（Unix 墙钟）** + 一个完整 MAVLink 帧。

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use mav_core::MavMessage;
use mav_core::MavlinkVersion;
use mav_core::mavlink::MavHeader;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

pub struct TlogRecorder {
    file: Mutex<tokio::fs::File>,
    /// 已写记录数（用于日志与退出时汇报）
    pub written: std::sync::atomic::AtomicU64,
}

impl TlogRecorder {
    pub async fn create(path: &Path) -> std::io::Result<Self> {
        if let Some(dir) = path.parent() {
            tokio::fs::create_dir_all(dir).await.ok();
        }
        let file = tokio::fs::File::create(path).await?;
        Ok(Self {
            file: Mutex::new(file),
            written: std::sync::atomic::AtomicU64::new(0),
        })
    }

    /// 写一条。`version` 用收到的那一帧的版本（不要把 v1 帧写成 v2）。
    pub async fn write(
        &self,
        version: MavlinkVersion,
        header: &MavHeader,
        msg: &MavMessage,
    ) -> std::io::Result<()> {
        let mut frame = Vec::with_capacity(280);
        // 同步 API 写进 Vec：mavlink 的 write_versioned_msg 要求 std::io::Write
        mav_core::mavlink::write_versioned_msg(&mut frame, version, *header, msg).map_err(|e| {
            std::io::Error::other(i18n::tr!("be.gcsd.tlog_rec.serialize_failed", "error" => e))
        })?;

        let us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_micros() as u64)
            .unwrap_or(0);

        let mut f = self.file.lock().await;
        f.write_all(&us.to_be_bytes()).await?;
        f.write_all(&frame).await?;
        self.written
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    pub async fn flush(&self) {
        let mut f = self.file.lock().await;
        let _ = f.flush().await;
    }
}
