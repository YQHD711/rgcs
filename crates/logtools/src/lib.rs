//! `logtools` — RGCS 原生日志分析算法（对标 ArduPilot WebTools 的效果，不内嵌其实现）。
//!
//! ## 边界
//!
//! - 纯计算：不依赖 server/axum/前端，不写飞控、不碰网络、不读写日志目录（`log_finder` 除外，由 server
//!   传入目录白名单后只读）。
//! - 每个工具一个模块；输入是 `logparse::LogFile`（已解好的 DataFlash 日志）+ `serde_json::Value` 参数，
//!   输出是工具专属 JSON（`data`）。
//! - 协议与验收见 `proto/analysis.md` 与 `docs/NATIVE-ANALYSIS.md`。
//!
//! ## 算法来源与许可
//!
//! 算法口径参考 ArduPilot WebTools（GPL-3.0-only，https://github.com/ArduPilot/WebTools ，固定上游
//! commit 见 docs/NATIVE-ANALYSIS.md）。RGCS 为 GPL-3.0-or-later；本 crate 为 Rust 重写，文件头记录
//! 参考的源文件与修改说明。

pub mod airspeed_fit;
pub mod analytic_tune;
mod autotune;
pub mod filter_review;
pub mod filter_tool;
pub mod geofence_generator;
pub mod hardware_report;
pub mod kinematic_tool;
pub mod log_finder;
pub mod magfit;
mod outer_gain;
pub mod pid_review;
pub mod px4_review;
mod rate_model;
mod rate_tracking;
pub mod rotation_check;
pub mod scurve_tool;
pub mod stream_stats;
pub mod thrust_expo;
// 三期模块在同一约定下添加。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use logparse::{FileKind, LogFile};
use serde_json::Value;

/// 已实现、可经 `log.analyze` 调用的工具 id。
pub const TOOLS: &[&str] = &[
    "magfit",
    "filter_review",
    "pid_review",
    "rate_tracking",
    "filter_tool",
    "hardware_report",
    "log_finder",
    // 二期
    "stream_stats",
    "rotation_check",
    "scurve_tool",
    "kinematic_tool",
    "airspeed_fit",
    "geofence_generator",
    "thrust_expo",
    "analytic_tune",
    // PX4 ULog 日志回顾（v0.4.0 之后新增；仅 .ulg）
    "px4_review",
];

/// 分析错误；`code()` 直接映射 `log.analyze.error.code`（见 proto/analysis.md）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolError {
    #[error("{}", i18n::tr!("be.lt_review.err.unknown_tool", "name" => .0))]
    UnknownTool(String),
    #[error("{}", i18n::tr!("be.lt_review.err.needs_log"))]
    NeedsLog,
    #[error("{}", i18n::tr!("be.lt_review.err.not_dataflash", "kind" => .0))]
    NotDataFlash(String),
    #[error("{}", i18n::tr!("be.lt_review.err.not_ulog", "kind" => .0))]
    NotUlog(String),
    #[error("{0}")]
    BadParams(String),
    #[error("{}", i18n::tr!("be.lt_review.err.cancelled"))]
    Cancelled,
    #[error("{}", i18n::tr!("be.lt_review.err.internal", "detail" => .0))]
    Internal(String),
}

impl ToolError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownTool(_) => "unsupported",
            Self::NeedsLog => "no_log",
            Self::NotDataFlash(_) => "not_bin",
            Self::NotUlog(_) => "not_ulog",
            Self::BadParams(_) => "bad_params",
            Self::Cancelled => "cancelled",
            Self::Internal(_) => "internal",
        }
    }
}

/// 工具运行控制：取消标志 + 进度回调。工具在长循环里调用 `checkpoint()` / `report()`。
pub struct Ctl<'a> {
    cancel: &'a AtomicBool,
    progress: &'a mut dyn FnMut(&str, f32),
}

impl<'a> Ctl<'a> {
    pub fn new(cancel: &'a AtomicBool, progress: &'a mut dyn FnMut(&str, f32)) -> Self {
        Self { cancel, progress }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn checkpoint(&self) -> Result<(), ToolError> {
        if self.is_cancelled() {
            Err(ToolError::Cancelled)
        } else {
            Ok(())
        }
    }

    /// `pct` 0–100；负值/超界会被夹紧。
    pub fn report(&mut self, stage: &str, pct: f32) {
        (self.progress)(stage, pct.clamp(0.0, 100.0));
    }
}

/// 取一份 DataFlash 日志快照并要求 `kind == dataflash`。
pub fn require_dataflash(log: Option<Arc<LogFile>>) -> Result<Arc<LogFile>, ToolError> {
    let lf = log.ok_or(ToolError::NeedsLog)?;
    if lf.kind != FileKind::DataFlash {
        return Err(ToolError::NotDataFlash(lf.kind.as_str().to_string()));
    }
    Ok(lf)
}

/// 取一份 PX4 ULog 日志快照并要求 `kind == ulog`（仅 PX4 飞行回顾使用）。
pub fn require_ulog(log: Option<Arc<LogFile>>) -> Result<Arc<LogFile>, ToolError> {
    let lf = log.ok_or(ToolError::NeedsLog)?;
    if lf.kind != FileKind::Ulog {
        return Err(ToolError::NotUlog(lf.kind.as_str().to_string()));
    }
    Ok(lf)
}

/// 运行「日志查找器」：它不走当前日志快照，而是扫描 RGCS 日志目录（白名单目录由 server 传入）。
pub fn run_log_finder(
    dir: &std::path::Path,
    params: &Value,
    ctl: &mut Ctl<'_>,
) -> Result<Value, ToolError> {
    if !params.is_object() && !params.is_null() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_review.err.params_must_be_object"
        )));
    }
    let params = if params.is_null() {
        &serde_json::json!({})
    } else {
        params
    };
    log_finder::scan(dir, params, ctl)
}

/// 运行一个工具。`log` 为当前日志快照（无日志工具可为 `None`）。
/// 注：`log_finder` 不走这个入口（它需要日志目录，见 [`run_log_finder`]）；server 的 `execute` 会
/// 按工具名分派。这里保留一个兜底分支（在 crate 根目录扫描）仅用于直接调用/测试。
pub fn run(
    tool: &str,
    log: Option<Arc<LogFile>>,
    params: &Value,
    ctl: &mut Ctl<'_>,
) -> Result<Value, ToolError> {
    if !params.is_object() && !params.is_null() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_review.err.params_must_be_object"
        )));
    }
    let params = if params.is_null() {
        &serde_json::json!({})
    } else {
        params
    };
    match tool {
        "magfit" => {
            let lf = require_dataflash(log)?;
            magfit::run(&lf, params, ctl)
        }
        "filter_review" => {
            let lf = require_dataflash(log)?;
            filter_review::run(&lf, params, ctl)
        }
        "rate_tracking" => {
            let lf = log.ok_or(ToolError::NeedsLog)?;
            rate_tracking::run(&lf, params, ctl)
        }
        "pid_review" => {
            let lf = require_dataflash(log)?;
            pid_review::run(&lf, params, ctl)
        }
        "hardware_report" => {
            // .bin 走当前日志；.param 文本由前端读文件后经 params.param_text 传入。
            if let Some(text) = params.get("param_text").and_then(|x| x.as_str()) {
                hardware_report::run_param_text(text, params, ctl)
            } else {
                let lf = require_dataflash(log)?;
                hardware_report::run(&lf, params, ctl)
            }
        }
        "filter_tool" => filter_tool::run(log.as_deref(), params, ctl),
        // ---- 二期：8 个 ----
        "stream_stats" => {
            let lf = require_dataflash(log)?;
            stream_stats::run(&lf, params, ctl)
        }
        "airspeed_fit" => {
            let lf = require_dataflash(log)?;
            airspeed_fit::run(&lf, params, ctl)
        }
        "analytic_tune" => {
            let lf = require_dataflash(log)?;
            analytic_tune::run(&lf, params, ctl)
        }
        "rotation_check" => rotation_check::run(log.as_deref(), params, ctl),
        "scurve_tool" => scurve_tool::run(log.as_deref(), params, ctl),
        "kinematic_tool" => kinematic_tool::run(log.as_deref(), params, ctl),
        "thrust_expo" => thrust_expo::run(log.as_deref(), params, ctl),
        "geofence_generator" => geofence_generator::run(log.as_deref(), params, ctl),
        // ---- PX4 ULog 飞行回顾（仅 .ulg）----
        "px4_review" => {
            let lf = require_ulog(log)?;
            px4_review::run(&lf, params, ctl)
        }
        "log_finder" => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_review.err.log_finder_needs_dir"
        ))),
        other => Err(ToolError::UnknownTool(other.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_tool_and_error_codes() {
        let cancel = AtomicBool::new(false);
        let mut prog = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut prog);
        let err = run("nope", None, &json!({}), &mut ctl).unwrap_err();
        assert_eq!(err.code(), "unsupported");
        let err = run("magfit", None, &json!({}), &mut ctl).unwrap_err();
        assert_eq!(err.code(), "no_log");
        assert_eq!(
            run("magfit", None, &json!([]), &mut ctl)
                .unwrap_err()
                .code(),
            "bad_params"
        );
    }
}
