//! 解析错误类型。
//!
//! 设计取舍：DataFlash 是"环形缓冲区里直接写出来的裸字节流"，现实中的 .bin
//! 常见末尾被截断、开头带一段被覆盖过的旧数据。所以"可恢复的问题"（失步、
//! 未知 type、末尾截断）一律**不返回 Err**，而是记录到 `ParseStats` 后继续解析；
//! 只有"整个文件根本不是 DataFlash"这类无法继续的情况才返回 Err。

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum LogError {
    /// 读文件失败（不存在 / 无权限）。
    #[error("{}", i18n::tr!("be.logparse.error.io", "path" => .path.display(), "source" => .source))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// 缓冲区里找不到任何一条合法记录（连一条 FMT 都没有）。
    /// 真实日志至少会有一条 `FMT`，所以走到这里等于"文件不是 DataFlash"。
    #[error("{}", i18n::tr!("be.logparse.error.not_dataflash", "scanned" => .scanned))]
    NotDataFlash { scanned: usize },

    /// FMT 记录自身损坏（载荷不足 86 字节）。
    #[error("{}", i18n::tr!("be.logparse.error.malformed_format", "need" => .need, "got" => .got))]
    MalformedFormat { need: usize, got: usize },

    /// 文件头不是 ULog 魔数（`ULog\x01\x12\x35`）。
    #[error("{}", i18n::tr!("be.logparse.error.not_ulog", "scanned" => .scanned))]
    NotUlog { scanned: usize },

    /// 三种已知格式都对不上（DataFlash / ULog / tlog）。
    #[error("{}", i18n::tr!("be.logparse.error.not_any_log", "scanned" => .scanned))]
    NotAnyLog { scanned: usize },
}

pub type Result<T> = std::result::Result<T, LogError>;
