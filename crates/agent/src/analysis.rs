//! 原生日志分析工具在 MCP 层的统一执行入口（16 个独立工具共用）。
//!
//! ## 边界
//!
//! **这里不写任何分析判据** —— 判据全在 `logtools`。本模块只做三件机械的事：
//!
//! 1. 把 MCP 参数里的 `path` 解析成 `Arc<LogFile>` 快照（与 `log.brief` /
//!    `log.series` 同一约定：MCP 是独立进程，没有 WS 会话的「当前日志」，
//!    日志路径要显式传）；
//! 2. 造一个不取消的 `Ctl`（MCP 是同步一次调用，没有 cancel 帧），顺手收集
//!    工具报出的 stage 供 agent 判断跑到哪一步；
//! 3. 把 `ToolError::code()` 原样映射成结构化错误，不自己发明错误码。
//!
//! 工具清单以 [`TOOL_IDS`] 为准；新增工具 = 改 logtools + 这张表 + `tool_defs`，
//! 三处必须同步（测试会校验数量）。

use crate::{Ctx, ToolResult};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

/// 已接入 MCP 的分析工具 id（与 `logtools::TOOLS` 一一对应）。
pub const TOOL_IDS: &[&str] = &[
    // 一期 6 个
    "magfit",
    "filter_review",
    "pid_review",
    "rate_tracking",
    "filter_tool",
    "hardware_report",
    "log_finder",
    // 二期 8 个
    "stream_stats",
    "rotation_check",
    "scurve_tool",
    "kinematic_tool",
    "airspeed_fit",
    "geofence_generator",
    "thrust_expo",
    "analytic_tune",
    // v0.4.0 后新增：PX4 飞行回顾（仅 .ulg）
    "px4_review",
];

/// 工具名前缀：MCP 侧统一叫 `analysis.<id>`，与 `tuning.analyze` 平行。
pub fn mcp_name(id: &str) -> String {
    format!("analysis.{id}")
}

fn resolve(p: &str) -> PathBuf {
    let pb = PathBuf::from(p);
    if pb.is_absolute() {
        pb
    } else {
        std::env::current_dir().unwrap_or_default().join(pb)
    }
}

/// 执行一个分析工具。`args` 形状：`{ "path"?: string, "params"?: object }`。
pub fn run(ctx: &Ctx, tool: &str, args: &Value) -> ToolResult {
    let started = Instant::now();
    if !TOOL_IDS.contains(&tool) {
        return ToolResult::err(
            json!({"tool": tool, "code": "unsupported", "message": i18n::tr!("be.agent.analysis.unknown_tool", "tool" => tool)})
                .to_string(),
        );
    }

    // params 必须是对象（logtools 也校验，这里提前挡一层以给出 MCP 侧一致的形状）。
    let params = match args.get("params") {
        None | Some(Value::Null) => json!({}),
        Some(v @ Value::Object(_)) => v.clone(),
        Some(_) => {
            return ToolResult::err(
                json!({"tool": tool, "code": "bad_params", "message": i18n::tr!("be.agent.analysis.params_must_be_object")})
                    .to_string(),
            );
        }
    };

    let cancel = AtomicBool::new(false);
    let mut stages: Vec<String> = Vec::new();
    let mut on_progress = |stage: &str, _pct: f32| {
        if stages.last().is_none_or(|s| s != stage) {
            stages.push(stage.to_string());
        }
    };
    let mut ctl = logtools::Ctl::new(&cancel, &mut on_progress);

    // log_finder 扫的是后端日志目录，不用当前日志快照（与 server 的 log.analyze 一致）。
    let outcome = if tool == "log_finder" {
        logtools::run_log_finder(&ctx.backend.log_dir(), &params, &mut ctl)
    } else {
        let log = match args.get("path").and_then(|v| v.as_str()) {
            Some(p) => match logparse::parse_any_file(&resolve(p)) {
                Ok(lf) => Some(Arc::new(lf)),
                Err(e) => {
                    return ToolResult::err(
                        json!({
                            "tool": tool, "code": "parse_error",
                            "message": i18n::tr!("be.agent.analysis.parse_failed", "path" => resolve(p).display(), "error" => e)
                        })
                        .to_string(),
                    );
                }
            },
            None => None,
        };
        logtools::run(tool, log, &params, &mut ctl)
    };

    match outcome {
        Ok(data) => ToolResult::ok(&json!({
            "tool": tool,
            "data": data,
            "stages": stages,
            "elapsed_ms": started.elapsed().as_millis() as u64,
            "note": i18n::tr!("be.agent.analysis.readonly_note")
        })),
        Err(e) => ToolResult::err(
            json!({
                "tool": tool,
                "code": e.code(),
                "message": e.to_string(),
            })
            .to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::Audit;
    use crate::policy::Policy;
    use serde_json::json;
    use std::sync::Arc;

    struct Mock;
    impl crate::Backend for Mock {
        fn snapshot(&self) -> Value {
            json!({})
        }
        fn params(&self) -> Vec<(String, f64)> {
            vec![]
        }
        fn firmware(&self) -> tuning::Firmware {
            tuning::Firmware::ArduPilot
        }
        fn link_status(&self) -> Value {
            json!({})
        }
        fn submit_command(&self, _c: u16, _p: [f32; 7]) -> Result<u64, String> {
            Ok(1)
        }
        fn armed(&self) -> bool {
            false
        }
        fn log_dir(&self) -> PathBuf {
            std::env::temp_dir()
        }
    }

    fn ctx() -> Ctx {
        Ctx {
            backend: Arc::new(Mock),
            policy: Arc::new(Policy::default()),
            audit: Arc::new(Audit::new(&std::env::temp_dir())),
        }
    }

    #[test]
    fn tool_ids_match_logtools() {
        // 两处清单必须同步：漏一个 = agent 调不到，多一个 = 运行期报 unsupported。
        for id in logtools::TOOLS {
            assert!(
                TOOL_IDS.contains(id),
                "logtools has {id} but the MCP layer does not"
            );
        }
        for id in TOOL_IDS {
            assert!(
                logtools::TOOLS.contains(id),
                "the MCP layer has {id} but logtools does not"
            );
        }
        assert_eq!(TOOL_IDS.len(), 16);
    }

    #[test]
    fn unknown_and_bad_params_are_structured_errors() {
        let c = ctx();
        let r = run(&c, "nope", &json!({}));
        assert!(r.is_error);
        assert_eq!(
            serde_json::from_str::<Value>(&r.text).unwrap()["code"],
            "unsupported"
        );

        let r = run(&c, "magfit", &json!({"params": []}));
        assert!(r.is_error);
        let v: Value = serde_json::from_str(&r.text).unwrap();
        assert_eq!(v["code"], "bad_params");
        assert_eq!(v["tool"], "magfit");
    }

    #[test]
    fn missing_log_maps_to_no_log() {
        // 需要日志的工具没传 path：logtools 自己返回 no_log，这里只做映射，不改写判据。
        let c = ctx();
        let r = run(&c, "magfit", &json!({}));
        assert!(r.is_error);
        assert_eq!(
            serde_json::from_str::<Value>(&r.text).unwrap()["code"],
            "no_log"
        );
    }

    #[test]
    fn param_only_tool_runs_without_log() {
        // scurve_tool 是纯参数工具，不该因为没 path 就报 no_log。
        let c = ctx();
        let r = run(&c, "scurve_tool", &json!({}));
        assert!(
            !r.is_error,
            "parameter-only tool should not error: {}",
            r.text
        );
        let v: Value = serde_json::from_str(&r.text).unwrap();
        assert_eq!(v["tool"], "scurve_tool");
        assert!(v["data"].is_object());
    }
}
