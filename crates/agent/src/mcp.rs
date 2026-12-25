//! MCP 协议层：JSON-RPC 2.0 over stdio（以及一个无状态的 HTTP 分支）。
//!
//! 只实现三个方法：initialize / tools/list / tools/call。
//! 这不是简化版 MCP，而是 MCP 的**最小完备子集**：tools 能力之外的东西
//! （resources / prompts / sampling）我们暂时不需要，多实现只会多一条要维护的协议。
//!
//! stdio 传输就是 NDJSON：一行一条消息。这是规范里最稳、最容易验证的部分，
//! 用 cat 和 echo 就能手工测。

use crate::{Ctx, call, tool_defs};
use serde_json::{Value, json};
use std::io::{BufRead, Write};

pub const PROTOCOL_VERSION: &str = "2024-11-05";

/// 处理一条消息。返回 None 表示这是通知（不需要响应）。
pub fn handle(ctx: &Ctx, req: &Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req
        .get("method")
        .and_then(|m| m.as_str())
        .unwrap_or_default();

    // 通知：没有 id，不回任何东西（回了会被客户端当协议错误）
    id.as_ref()?;
    let id = id.expect("id was checked to exist above");

    let result: Result<Value, (i32, String)> = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "rgcs", "version": env!("CARGO_PKG_VERSION") },
            "instructions": i18n::tr!("be.agent.mcp.instructions")
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_defs() })),
        "tools/call" => {
            let name = req
                .pointer("/params/name")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let args = req
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let r = call(ctx, name, &args);
            Ok(json!({
                "content": [{ "type": "text", "text": r.text }],
                "isError": r.is_error,
            }))
        }
        other => Err((-32601, format!("method not found: {other}"))),
    };

    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, msg)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": msg }
        }),
    })
}

/// 一条 JSON 字符串进，一条 JSON 字符串出（HTTP 分支用）。
pub fn handle_line(ctx: &Ctx, line: &str) -> Option<String> {
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return Some(
                json!({
                    "jsonrpc": "2.0", "id": Value::Null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") }
                })
                .to_string(),
            );
        }
    };
    handle(ctx, &req).map(|v| v.to_string())
}

/// 阻塞式 stdio 循环。EOF 即退出。
pub fn serve_stdio(ctx: Ctx) -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(out) = handle_line(&ctx, &line) {
            writeln!(stdout, "{out}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::Audit;
    use crate::policy::Policy;
    use std::sync::Arc;

    struct Mock;
    impl crate::Backend for Mock {
        fn snapshot(&self) -> Value {
            json!({"t": 1.0, "fields": {"roll": {"v": 0.0, "unit": "rad"}}})
        }
        fn params(&self) -> Vec<(String, f64)> {
            vec![("ATC_ANG_RLL_P".into(), 4.5)]
        }
        fn firmware(&self) -> tuning::Firmware {
            tuning::Firmware::ArduPilot
        }
        fn link_status(&self) -> Value {
            json!({"phase": "connected"})
        }
        fn submit_command(&self, _c: u16, _p: [f32; 7]) -> Result<u64, String> {
            Ok(7)
        }
        fn armed(&self) -> bool {
            false
        }
        fn log_dir(&self) -> std::path::PathBuf {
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
    fn initialize_reports_tools_capability() {
        let r = handle(
            &ctx(),
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
        )
        .unwrap();
        assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert!(r["result"]["capabilities"]["tools"].is_object());
        let expected = i18n::tr!("be.agent.mcp.instructions");
        assert_eq!(
            r["result"]["instructions"].as_str(),
            Some(expected.as_str())
        );
    }

    #[test]
    fn notification_gets_no_response() {
        let r = handle(
            &ctx(),
            &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        );
        assert!(r.is_none(), "notifications must not get a response");
    }

    #[test]
    fn tools_list_is_stable() {
        let r = handle(
            &ctx(),
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        )
        .unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        // 20 个基础工具 + 16 个原生分析工具。
        assert_eq!(
            tools.len(),
            36,
            "tool count changed: update the docs and tests together"
        );
        let names: std::collections::HashSet<&str> =
            tools.iter().filter_map(|t| t["name"].as_str()).collect();
        for n in [
            "param.progress",
            "param.sync",
            "actuator.stop_all",
            "cancel_command",
        ] {
            assert!(names.contains(n), "P0 tool {n} is missing from tools/list");
        }
        for id in crate::analysis::TOOL_IDS {
            assert!(
                names.contains(crate::analysis::mcp_name(id).as_str()),
                "analysis tool {} is missing from tools/list",
                id
            );
        }
        // 每个分析工具都要有 schema、且描述非空——模型靠它们选工具。
        for t in tools.iter().filter(|t| {
            t["name"]
                .as_str()
                .is_some_and(|n| n.starts_with("analysis."))
        }) {
            assert!(
                t["description"].as_str().is_some_and(|d| !d.is_empty()),
                "{} is missing a description",
                t["name"]
            );
            assert!(
                t["inputSchema"]["type"].as_str() == Some("object"),
                "{} is missing inputSchema",
                t["name"]
            );
        }
    }

    #[test]
    fn dangerous_command_returns_confirm_token() {
        let r = handle(
            &ctx(),
            &json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
                "name":"command.send","arguments":{"command":400,"param1":1}}}),
        )
        .unwrap();
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("confirm_required"),
            "unlock must require a confirmation token first: {text}"
        );
    }

    #[test]
    fn unknown_method_is_an_error() {
        let r = handle(&ctx(), &json!({"jsonrpc":"2.0","id":4,"method":"nope"})).unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }
}
