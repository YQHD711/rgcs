//! logtools 集成测试的共享夹具路径 helper。
//!
//! 真实 DataFlash 日志的唯一真源位于 `tests/fixtures/_shared/logs/`（见该目录 `README.md`）；
//! 各工具的 golden / 参考 JSON 仍留在各自的 `tests/fixtures/<tool>/` 下。
//! 所有路径都通过 `CARGO_MANIFEST_DIR` 解析，因此不依赖 `cargo test` 的调用工作目录，
//! 也不需要联网或访问仓库的 `data/` 目录。
#![allow(dead_code)]

use std::path::PathBuf;

/// 共享日志目录（唯一真源）的绝对路径：`crates/logtools/tests/fixtures/_shared/logs`。
pub fn shared_logs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/_shared/logs")
}

/// 共享日志目录中某个文件的绝对路径，例如 `sample.bin`、`apm-copter.bin`。
pub fn shared_log(name: &str) -> PathBuf {
    shared_logs_dir().join(name)
}
