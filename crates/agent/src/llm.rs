//! 站内 AI：把确定性工具的输出当上下文，让模型**只做叙述**。
//!
//! ## 为什么不做 tool calling
//!
//! 让模型自己决定调哪个工具、传什么参数，需要模型侧的 function calling 能力，
//! 而且每一轮都是网络往返。这里的场景（飞手问「为什么悬停不稳」）是单轮的：
//! 后端先把 tuning.analyze + log.brief 跑完，把结果整块塞进上下文，
//! 模型只负责读和说。**这样模型的输出里不可能出现它自己算的数字。**
//!
//! ## 系统提示的三条硬约束
//!
//! 1. 只允许引用上下文里出现的数字，不许推算、不许补全。
//! 2. 上下文里没有的（比如角速度环带宽）就直接说算不出来，并说明缺什么。
//! 3. 不许给出角速度环 P/D 的具体新值 —— 那条环路调错会翻机。

use crate::Ctx;
use serde_json::{Value, json};
use std::io::Read;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct LlmCfg {
    /// OpenAI 兼容端点，例如 https://api.openai.com/v1 或本地网关
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub timeout_s: u64,
}

impl LlmCfg {
    /// 从环境变量读。**密钥不落盘**：落地读配置文件会把 key 写进用户目录，
    /// 而地面站经常装在共用电脑上。
    pub fn from_env() -> Option<Self> {
        let api_key = std::env::var("RGCS_AI_KEY").ok()?;
        if api_key.trim().is_empty() {
            return None;
        }
        Some(Self {
            base_url: std::env::var("RGCS_AI_BASE")
                .unwrap_or_else(|_| "https://api.openai.com/v1".into()),
            model: std::env::var("RGCS_AI_MODEL").unwrap_or_else(|_| "gpt-4o-mini".into()),
            api_key,
            timeout_s: std::env::var("RGCS_AI_TIMEOUT")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(60),
        })
    }

    pub fn describe(&self) -> Value {
        json!({ "model": self.model, "base_url": self.base_url, "key_present": !self.api_key.is_empty() })
    }
}

/// 一次问答的结果：话术 + 它看到的上下文（便于审计与复现）。
#[derive(Debug, Clone)]
pub struct Answer {
    pub text: String,
    pub model: String,
    /// 这次喂给模型的工具输出，原样保留
    pub context: Value,
}

/// 发一次 chat completions。同步阻塞，调用方要包在 spawn_blocking 里。
pub fn chat(cfg: &LlmCfg, system: &str, user: &str) -> Result<String, String> {
    let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
    let body = json!({
        "model": cfg.model,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user }
        ],
        "temperature": 0.2,
    })
    .to_string();

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(cfg.timeout_s)))
        .build()
        .into();

    let resp = agent
        .post(&url)
        .header("content-type", "application/json")
        .header("authorization", &format!("Bearer {}", cfg.api_key))
        .send(body.as_bytes())
        .map_err(|e| i18n::tr!("be.agent.llm.request_failed", "error" => e))?;

    let mut txt = String::new();
    resp.into_body()
        .into_reader()
        .take(2 * 1024 * 1024)
        .read_to_string(&mut txt)
        .map_err(|e| i18n::tr!("be.agent.llm.read_response_failed", "error" => e))?;

    parse_chat_response(&txt)
}

/// 解析 chat completions 响应。抽成纯函数是为了**能单测**：
/// 起一个假 HTTP 服务器去测这个等于在测 TCP，而真正会错的是字段路径。
fn parse_chat_response(txt: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(txt).map_err(|e| {
        i18n::tr!(
            "be.agent.llm.not_json",
            "error" => e,
            "preview" => txt.chars().take(200).collect::<String>()
        )
    })?;
    // 有些网关会在 200 里塞错误对象
    if let Some(e) = v.pointer("/error/message").and_then(|x| x.as_str()) {
        return Err(i18n::tr!("be.agent.llm.upstream_error", "error" => e));
    }
    v.pointer("/choices/0/message/content")
        .and_then(|c| c.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| {
            i18n::tr!(
                "be.agent.llm.missing_content",
                "preview" => txt.chars().take(200).collect::<String>()
            )
        })
}

/// 站内 AI 的主入口：先跑确定性工具，再让模型叙述。
pub fn ask(ctx: &Ctx, cfg: &LlmCfg, question: &str, log: Option<&str>) -> Result<Answer, String> {
    let t0 = std::time::Instant::now();
    let tuning = crate::tools::dispatch(
        ctx,
        "tuning.analyze",
        &match log {
            Some(p) => json!({ "log": p }),
            None => json!({}),
        },
    );
    let mut context = json!({
        "tuning": serde_json::from_str::<Value>(&tuning.text).unwrap_or(json!({"raw": tuning.text})),
    });
    if let Some(p) = log {
        let b = crate::tools::dispatch(ctx, "log.brief", &json!({ "path": p }));
        if !b.is_error {
            if let Ok(v) = serde_json::from_str::<Value>(&b.text) {
                context["brief"] = v;
            }
        }
    }
    ctx.audit.record(
        "ai.context",
        &json!({ "question": question, "log": log }),
        &crate::ToolResult {
            text: String::new(),
            is_error: false,
        },
        t0.elapsed(),
    );

    let user = i18n::tr!(
        "be.agent.llm.user_prompt",
        "question" => question,
        "context" => serde_json::to_string_pretty(&context).unwrap_or_default()
    );
    let system = i18n::tr!("be.agent.llm.system_prompt");
    let text = chat(cfg, &system, &user)?;
    Ok(Answer {
        text,
        model: cfg.model.clone(),
        context,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content() {
        let t = r#"{"choices":[{"message":{"role":"assistant","content":"Phase margin is 44 degrees."}}]}"#;
        assert_eq!(
            parse_chat_response(t).unwrap(),
            "Phase margin is 44 degrees."
        );
    }

    #[test]
    fn surfaces_upstream_error_object() {
        // 不少兼容网关在 200 里返错
        let t = r#"{"error":{"message":"insufficient quota"}}"#;
        let e = parse_chat_response(t).unwrap_err();
        assert!(
            e == "be.agent.llm.upstream_error" || e.contains("insufficient quota"),
            "{e}"
        );
    }

    #[test]
    fn missing_choice_is_an_error_not_empty_string() {
        let t = r#"{"choices":[]}"#;
        let e = parse_chat_response(t).unwrap_err();
        assert!(
            e == "be.agent.llm.missing_content" || e.contains("choices[0].message.content"),
            "{e}"
        );
    }

    #[test]
    fn non_json_is_reported_with_preview() {
        let e = i18n::with_locale(i18n::Locale::En, || {
            parse_chat_response("<html>502 Bad Gateway</html>")
        })
        .unwrap_err();
        assert!(
            e == "be.agent.llm.not_json"
                || (e.contains("not JSON") && e.contains("502 Bad Gateway")),
            "{e}"
        );
    }

    #[test]
    fn missing_key_means_no_ai() {
        // 不设环境变量时应返回 None，而不是 panic 或用空 key 去请求
        assert!(LlmCfg::from_env().is_none());
    }
}
