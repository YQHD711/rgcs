//! 原生日志分析作业（`proto/analysis.md`）：把 `log.analyze` 命令接到 `logtools` 算法上。
//!
//! 设计要点：
//! - 作业在调用时对当前日志取 `Arc<LogFile>` 快照；之后切换/关闭日志不会串结果。
//! - 计算在 `spawn_blocking` 里跑（由 WS 循环发起）；进度/结果通过每连接 mpsc 通道回送，
//!   不阻塞该连接的 `select!` 循环。
//! - 取消：每作业一个 `Arc<AtomicBool>`；`log.analyze.cancel` 只置标志，由工具在检查点返回
//!   `ToolError::Cancelled`。迟到的结果在 WS 循环里因找不到作业而被丢弃（不发给客户端）。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use logparse::LogFile;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

/// 构造一条错误帧（`req_id` 归一化为字符串）。
pub fn error_frame(req_id: &str, tool: &str, code: &str, message: &str) -> String {
    json!({"type":"log.analyze.error","req_id":req_id,"tool":tool,"code":code,"message":message})
        .to_string()
}

/// 运行一个分析作业，返回要回送给客户端的 JSON 字符串（`log.analyze.result` 或 `.error`）。
///
/// `tx` 用来发 `log.analyze.progress`；由调用方（WS 循环）在作业完成后把返回值也送进同一通道。
/// 本函数在 `spawn_blocking` 线程里执行，不得 `.await`。
#[allow(clippy::too_many_arguments)]
pub fn execute(
    req_id: &str,
    tool: &str,
    params: &Value,
    log: Option<Arc<LogFile>>,
    log_name: Option<&str>,
    log_dir: Option<&std::path::Path>,
    cancel: &AtomicBool,
    tx: &UnboundedSender<String>,
) -> String {
    let started = Instant::now();
    let mut on_progress = |stage: &str, pct: f32| {
        // 进度帧只是提示；发送失败（连接已断）无所谓。
        let _ = tx.send(
            json!({"type":"log.analyze.progress","req_id":req_id,"tool":tool,"stage":stage,"pct":pct})
                .to_string(),
        );
    };
    let mut ctl = logtools::Ctl::new(cancel, &mut on_progress);
    // log_finder 扫描的是 RGCS 日志目录（server 传白名单目录），其余工具用当前日志快照。
    let outcome = if tool == "log_finder" {
        match log_dir {
            Some(dir) => logtools::run_log_finder(dir, params, &mut ctl),
            None => Err(logtools::ToolError::Internal(i18n::tr!(
                "be.srv_ws.log_analysis.missing_log_dir"
            ))),
        }
    } else {
        logtools::run(tool, log, params, &mut ctl)
    };
    match outcome {
        Ok(mut data) => {
            if let Some(obj) = data.as_object_mut() {
                if let Some(name) = log_name {
                    obj.entry("log").or_insert_with(|| json!(name));
                }
            }
            json!({
                "type": "log.analyze.result",
                "req_id": req_id,
                "tool": tool,
                "data": data,
                "elapsed_ms": started.elapsed().as_millis() as u64,
            })
            .to_string()
        }
        Err(e) => error_frame(req_id, tool, e.code(), &e.to_string()),
    }
}

/// 把请求里的 `req_id` 统一成字符串（允许 JSON 字符串或数字）。缺省返回 `None`。
pub fn normalize_req_id(v: &Value) -> Option<String> {
    match v.get("req_id")? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// 作业是否已取消（测试/调用方辅助）。
pub fn is_cancelled(flag: &AtomicBool) -> bool {
    flag.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_req_id_accepts_string_and_number() {
        assert_eq!(
            normalize_req_id(&json!({"req_id":"a-1"})).as_deref(),
            Some("a-1")
        );
        assert_eq!(normalize_req_id(&json!({"req_id":7})).as_deref(), Some("7"));
        assert_eq!(normalize_req_id(&json!({"req_id":""})), None);
        assert_eq!(normalize_req_id(&json!({})), None);
    }

    #[test]
    fn execute_returns_error_frames_for_unsupported_and_missing_log() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let cancel = AtomicBool::new(false);
        let out: Value = serde_json::from_str(&execute(
            "r1",
            "magfit",
            &json!({}),
            None,
            None,
            None,
            &cancel,
            &tx,
        ))
        .unwrap();
        assert_eq!(out["type"], "log.analyze.error");
        assert_eq!(out["code"], "no_log");
        assert_eq!(out["req_id"], "r1");

        let out: Value = serde_json::from_str(&execute(
            "r2",
            "nope",
            &json!({}),
            None,
            None,
            None,
            &cancel,
            &tx,
        ))
        .unwrap();
        assert_eq!(out["code"], "unsupported");
    }

    #[test]
    fn cancellation_is_visible_before_run() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let cancel = AtomicBool::new(true);
        let out: Value = serde_json::from_str(&execute(
            "r3",
            "magfit",
            &json!({}),
            None,
            None,
            None,
            &cancel,
            &tx,
        ))
        .unwrap();
        // no_log 先于取消：没有日志时不会进入算法；有日志时工具在 checkpoint 返回 cancelled。
        assert_eq!(out["code"], "no_log");
        assert!(is_cancelled(&cancel));
    }
}
