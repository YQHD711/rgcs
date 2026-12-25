//! 审计日志：每次工具调用一行 JSONL。
//!
//! 为什么不是 tracing：这一行要能被**事后当证据用**（谁让 agent 发的命令、
//! 参数是什么、结果如何），所以必须是结构化的、追加的、不随日志级别被过滤。
//!
//! ## 字段（proto/agent.md §3）
//!
//! 每行至少有 `ts`（epoch 秒）、`ts_ms`（epoch 毫秒）、`who`、`tool`、`args`、
//! `ok`、`ms`、`bytes`、`level`（read/write/dangerous）、`armed_before`、`executed`。
//! 危险动作还会**显式扁平地**记录关键参数（不要求读的人再去翻嵌套 args）：
//! * `actuator.test` → `function`、`value`、`timeout_s`
//! * `command.send` → `command`、`params`（param1..param7 归一化成的 7 元数组）
//! * `guided.goto` → `lat`、`lon`、`alt_m`
//! * `actuator.stop_all` → `functions`
//! * `cancel_command` → 无额外参数
//!
//! `armed_before` 是**执行前**的解锁状态快照（在 dispatch 之前取，见 `lib::call`）。
//! `executed` 表示动作是否真的发出去了：`confirm_required`、参数校验失败、
//! armed 拒绝、令牌无效等都是 `false`；只有发送成功（或 cancel 请求被接受）才是 `true`。
//! 因此一次危险动作通常有两行：第一行 `confirm_required`（`executed:false`），
//! 第二行带令牌执行（`executed:true`）——两行都保留，缺一不可。
//!
//! `who`：MCP 调用（HTTP 与 agentd stdio）默认 `mcp`；设置面板改设置记 `web-settings`。
//! 写失败只告警，不影响工具调用结果（审计是旁路）。

use crate::ToolResult;
use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct Audit {
    path: PathBuf,
    lock: Mutex<()>,
}

impl Audit {
    pub fn new(dir: &Path) -> Self {
        let _ = std::fs::create_dir_all(dir);
        Self {
            path: dir.join("agent-audit.jsonl"),
            lock: Mutex::new(()),
        }
    }

    /// 旧签名：默认 `who=mcp`、无执行前 armed 快照（llm 内部调用等旁路场景）。
    /// 只记账，不参与决策。**写失败不能让工具调用失败**。
    pub fn record(&self, tool: &str, args: &Value, out: &ToolResult, d: std::time::Duration) {
        self.record_ctx(tool, args, out, d, "mcp", None);
    }

    /// 指定调用者身份（例如设置面板写设置用 `web-settings`）。
    pub fn record_as(
        &self,
        who: &str,
        tool: &str,
        args: &Value,
        out: &ToolResult,
        d: std::time::Duration,
    ) {
        self.record_ctx(tool, args, out, d, who, None);
    }

    /// 工具调用入口用：带 dispatch 之前取到的 `armed_before` 快照。
    pub fn record_call(
        &self,
        tool: &str,
        args: &Value,
        out: &ToolResult,
        d: std::time::Duration,
        armed_before: bool,
    ) {
        self.record_ctx(tool, args, out, d, "mcp", Some(armed_before));
    }

    fn record_ctx(
        &self,
        tool: &str,
        args: &Value,
        out: &ToolResult,
        d: std::time::Duration,
        who: &str,
        armed_before: Option<bool>,
    ) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let ts = now.as_secs_f64();
        let ts_ms = now.as_millis() as u64;
        let level = level_name(tool);
        let executed = infer_executed(tool, out);

        let mut line = Map::new();
        line.insert("ts".into(), json!(ts));
        line.insert("ts_ms".into(), json!(ts_ms));
        line.insert("who".into(), json!(who));
        line.insert("tool".into(), json!(tool));
        line.insert("args".into(), args.clone());
        line.insert("ok".into(), json!(!out.is_error));
        line.insert("ms".into(), json!((d.as_secs_f64() * 1000.0).round()));
        line.insert("bytes".into(), json!(out.text.len()));
        line.insert("level".into(), json!(level));
        line.insert("armed_before".into(), json!(armed_before));
        line.insert("executed".into(), json!(executed));
        // 危险动作：把关键参数显式摊平到顶层，事后检索不必解析 args/结果。
        if let Some(extra) = dangerous_fields(tool, args, out) {
            for (k, v) in extra {
                line.insert(k, v);
            }
        }
        let line = Value::Object(line);
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let res = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .and_then(|mut f| writeln!(f, "{line}"));
        if let Err(e) = res {
            tracing::warn!(error = %e, "failed to write the audit record (this call is unaffected)");
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// 审计里的权限级字符串。`settings.change` 不是工具，按 write 记（不是 unknown→dangerous）。
fn level_name(tool: &str) -> &'static str {
    if tool.starts_with("settings.") {
        "write"
    } else {
        crate::tools::level_of(tool).name()
    }
}

/// 结果 JSON 里的 status 字符串（若结果是 JSON 对象）。
fn status_of(out: &ToolResult) -> Option<String> {
    serde_json::from_str::<Value>(&out.text)
        .ok()
        .and_then(|v| v.get("status").and_then(|s| s.as_str()).map(str::to_owned))
}

/// `executed` = 动作是否真的发出去了。
///
/// 危险工具看结果 status：`confirm_required` / 校验失败 / armed 拒绝都是 false；
/// 只有真正发送成功（`sent` / `queued` / `stop_sent` / `cancel_requested`）才是 true。
/// 其它（读/写）工具以「调用成功」为准。
pub fn infer_executed(tool: &str, out: &ToolResult) -> bool {
    let status = status_of(out);
    let st = status.as_deref();
    match tool {
        "guided.goto" | "actuator.test" => !out.is_error && st == Some("sent"),
        "command.send" => !out.is_error && st == Some("queued"),
        "actuator.stop_all" => !out.is_error && st == Some("stop_sent"),
        "cancel_command" => !out.is_error && st == Some("cancel_requested"),
        _ => !out.is_error,
    }
}

/// 危险动作的显式扁平字段。非危险工具返回 None（不往每一行塞无意义的 null）。
fn dangerous_fields(tool: &str, args: &Value, out: &ToolResult) -> Option<Map<String, Value>> {
    let mut m = Map::new();
    match tool {
        "actuator.test" => {
            for k in ["function", "value", "timeout_s"] {
                m.insert(k.into(), args.get(k).cloned().unwrap_or(Value::Null));
            }
        }
        "command.send" => {
            m.insert(
                "command".into(),
                args.get("command").cloned().unwrap_or(Value::Null),
            );
            let params: Vec<f64> = (1..=7)
                .map(|i| {
                    args.get(format!("param{i}"))
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0)
                })
                .collect();
            m.insert("params".into(), json!(params));
        }
        "guided.goto" => {
            for k in ["lat", "lon", "alt_m"] {
                m.insert(k.into(), args.get(k).cloned().unwrap_or(Value::Null));
            }
        }
        "actuator.stop_all" => {
            // 优先记实际发出去的功能号（结果里）；没有结果（校验失败等）就记请求里的。
            let from_result = serde_json::from_str::<Value>(&out.text)
                .ok()
                .and_then(|v| v.get("functions").cloned());
            let functions = from_result
                .filter(|v| v.is_array())
                .or_else(|| args.get("functions").cloned())
                .unwrap_or_else(|| json!([]));
            m.insert("functions".into(), functions);
        }
        "cancel_command" => {}
        _ => return None,
    }
    Some(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    // 仅靠进程号 + 时钟可能撞在同一时间片（Windows 上两次调用可能拿到同一纳秒值），
    // 导致并行用例共用同一份 JSONL、写出交错行；加进程内自增序号保证目录唯一。
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    fn tmp() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "rgcs-audit-test-{}-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn read_lines(a: &Audit) -> Vec<Value> {
        std::fs::read_to_string(a.path())
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn confirm_then_execute_writes_two_lines_with_explicit_fields() {
        let dir = tmp();
        let a = Audit::new(&dir);
        let args = json!({"command": 400, "param1": 1});
        let first = ToolResult::ok(&json!({"status":"confirm_required","confirm_token":"x"}));
        a.record_call(
            "command.send",
            &args,
            &first,
            std::time::Duration::from_millis(2),
            false,
        );
        let second = ToolResult::ok(&json!({"status":"queued","id":1}));
        a.record_call(
            "command.send",
            &args,
            &second,
            std::time::Duration::from_millis(3),
            false,
        );
        let lines = read_lines(&a);
        assert_eq!(
            lines.len(),
            2,
            "both the first confirm_required and the second execution must be kept"
        );
        for l in &lines {
            assert_eq!(l["who"], "mcp");
            assert_eq!(l["level"], "dangerous");
            assert!(
                l["ts_ms"].as_u64().is_some(),
                "must have a millisecond timestamp"
            );
            assert!(l["ts"].as_f64().is_some());
            assert_eq!(l["command"], 400);
            assert_eq!(l["params"], json!([1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]));
            assert_eq!(l["armed_before"], false);
        }
        assert_eq!(
            lines[0]["executed"], false,
            "confirm_required does not count as sent"
        );
        assert_eq!(
            lines[1]["executed"], true,
            "executed=true only when the command is really queued with a token"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn actuator_and_guided_fields_are_flat() {
        let dir = tmp();
        let a = Audit::new(&dir);
        let targs = json!({"function": 1033, "value": 0.05, "timeout_s": 2.0});
        let sent = ToolResult::ok(&json!({"status":"sent"}));
        a.record_call(
            "actuator.test",
            &targs,
            &sent,
            std::time::Duration::from_millis(1),
            true,
        );
        let gargs = json!({"lat": 47.1, "lon": 8.5, "alt_m": 10.0});
        let greq = ToolResult::ok(&json!({"status":"confirm_required"}));
        a.record_call(
            "guided.goto",
            &gargs,
            &greq,
            std::time::Duration::from_millis(1),
            false,
        );
        let sargs = json!({});
        let stops = ToolResult::ok(&json!({"status":"stop_sent","functions":[1033],"sent":1}));
        a.record_call(
            "actuator.stop_all",
            &sargs,
            &stops,
            std::time::Duration::from_millis(1),
            true,
        );
        let c = ToolResult::ok(&json!({"status":"cancel_requested"}));
        a.record_call(
            "cancel_command",
            &sargs,
            &c,
            std::time::Duration::from_millis(1),
            false,
        );
        let lines = read_lines(&a);
        assert_eq!(lines[0]["function"], 1033);
        assert_eq!(lines[0]["value"], 0.05);
        assert_eq!(lines[0]["timeout_s"], 2.0);
        assert_eq!(lines[0]["executed"], true);
        assert_eq!(
            lines[0]["armed_before"], true,
            "records the armed snapshot before execution"
        );
        assert_eq!(lines[1]["lat"], 47.1);
        assert_eq!(lines[1]["alt_m"], 10.0);
        assert_eq!(lines[1]["executed"], false);
        assert_eq!(lines[2]["functions"], json!([1033]));
        assert_eq!(lines[2]["executed"], true);
        assert_eq!(lines[3]["executed"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_change_is_written_as_web_settings() {
        let dir = tmp();
        let a = Audit::new(&dir);
        let out = ToolResult {
            text: String::new(),
            is_error: false,
        };
        a.record_as(
            "web-settings",
            "settings.change",
            &json!({"autonomy":"full"}),
            &out,
            std::time::Duration::ZERO,
        );
        let lines = read_lines(&a);
        assert_eq!(lines[0]["who"], "web-settings");
        assert_eq!(lines[0]["level"], "write");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
