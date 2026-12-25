//! 危险动作的确认协议。
//!
//! 白名单防「乱发命令」，不防「命令是对的但时机是错的」（没拆桨就测电机、
//! 电池 12% 就刷固件）。所以危险命令要两步：先要令牌，再带令牌执行。
//!
//! 令牌绑定 (tool, args_hash)，60 秒过期。绑定参数是为了防
//! 「批准了 param1=0 的降落、实际发出 param1=1」这种偷换。
//!
//! ## 2026-12-16 起：full 不再绕过危险确认
//!
//! `guided.goto` / `actuator.test` / `command.send` **在任何自主级别（包括 full）
//! 都必须两步确认**。`dangerous_allowed` 只保留作兼容 API，不再作为危险工具的
//! 免确认开关（`tools.rs` 里已没有任何绕过分支）；`full` 最多只影响 `param.set`
//! 这类可恢复写操作。`NEEDS_CONFIRM` 仍保留：它用于提示/文档，
//! 但 `command.send` 现在**所有**调用都要令牌，不再只限这张表。

use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 需要两步确认的 MAV_CMD。
///
/// 与 command_cmd::ALLOWED 不重复：那张表是「允许发什么」，
/// 这张是「允许发的里面哪些还要再确认一次」。
/// 现在 `command.send` 的**所有**调用都强制 confirm_token；这张表保留用于
/// 文档/提示（例如告诉调用方该命令是否属于高危子集）。
pub const NEEDS_CONFIRM: &[u16] = &[
    21,    // NAV_LAND
    22,    // NAV_TAKEOFF
    246,   // PREFLIGHT_REBOOT_SHUTDOWN
    400,   // COMPONENT_ARM_DISARM
    300,   // MISSION_START
    209,   // DO_MOTOR_TEST
    241,   // PREFLIGHT_CALIBRATION
    42424, // DO_START_MAG_CAL
];

pub const TOKEN_TTL: Duration = Duration::from_secs(60);

struct Pending {
    tool: String,
    args_hash: u64,
    issued: Instant,
}

pub struct Policy {
    /// 历史兼容字段：设置面板的自主级别是否为 `full`。默认 false。
    ///
    /// 用 AtomicBool 而不是 bool：设置面板要能在线切换（read-only / full），
    /// 而 Ctx 是 Arc 共享的、构造后不再重建。
    ///
    /// **不再用于绕过危险确认**（见模块头注释）。保留 getter/setter 只为
    /// 设置面板接线与旧测试兼容；`tools.rs` 里不应再出现 `dangerous_allowed()`
    /// 的条件分支。
    allow_dangerous: std::sync::atomic::AtomicBool,
    pending: Mutex<HashMap<String, Pending>>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            allow_dangerous: std::sync::atomic::AtomicBool::new(false),
            pending: Mutex::new(HashMap::new()),
        }
    }
}

fn hash_args(v: &Value) -> u64 {
    // **必须先剔除 confirm_token 本身**：第二次请求会带上它，若参与哈希，
    // 那么「批准后原样带回」永远不可能通过校验（实测踩过）。
    let mut v2 = v.clone();
    if let Some(o) = v2.as_object_mut() {
        o.remove("confirm_token");
    }
    // FNV-1a，够用：这里防的是「参数被换」，不是抗碰撞攻击
    let s = serde_json::to_string(&v2).unwrap_or_default();
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

impl Policy {
    /// 兼容 API：当前自主级别是否为 `full`。**不表示危险工具可以跳过确认**。
    pub fn dangerous_allowed(&self) -> bool {
        self.allow_dangerous
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 设置面板切换自主级别时用。
    /// 只记录级别，不会解除 `guided.goto`/`actuator.test`/`command.send` 的令牌要求。
    pub fn set_dangerous_allowed(&self, v: bool) {
        self.allow_dangerous
            .store(v, std::sync::atomic::Ordering::Relaxed);
    }

    /// 这个命令要不要两步确认。
    pub fn needs_confirm(command: u16) -> bool {
        NEEDS_CONFIRM.contains(&command)
    }

    /// 发一个令牌（人批准之后调用；v1 由前端按钮触发）。
    pub fn issue(&self, tool: &str, args: &Value) -> Result<String, String> {
        // 令牌必须**不可预测**：它就是「人已经看过并批准了这一次调用」的凭证。
        // 早先用 `Instant::now().elapsed().as_nanos()` 当随机源 —— 那是「自进程启动
        // 以来的纳秒数」，开机头几秒里几乎恒等于 0，令牌实际退化成
        // `hash(tool) ^ hash(args)`，任何知道参数的人都能自己算出来，两步确认白做。
        // 这里直接取操作系统 CSPRNG 的 128 bit。
        let mut raw = [0u8; 16];
        getrandom::fill(&mut raw)
            .map_err(|e| i18n::tr!("be.agent.policy.random_source_unavailable", "e" => e))?;
        let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();

        let mut g = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|_, p| p.issued.elapsed() < TOKEN_TTL); // 顺手清理过期
        g.insert(
            token.clone(),
            Pending {
                tool: tool.to_string(),
                args_hash: hash_args(args),
                issued: Instant::now(),
            },
        );
        Ok(token)
    }

    /// 校验并**消费**令牌（一次性）。
    pub fn consume(&self, token: &str, tool: &str, args: &Value) -> Result<(), String> {
        let mut g = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let Some(p) = g.remove(token) else {
            return Err(i18n::tr!("be.agent.policy.token_invalid"));
        };
        if p.issued.elapsed() >= TOKEN_TTL {
            return Err(i18n::tr!(
                "be.agent.policy.token_expired",
                "secs" => TOKEN_TTL.as_secs()
            ));
        }
        // 工具名也要核：令牌是一次批准，不是通用入场券。
        if p.tool != tool {
            return Err(i18n::tr!(
                "be.agent.policy.token_wrong_tool",
                "issued_for" => p.tool,
                "tool" => tool
            ));
        }
        if p.args_hash != hash_args(args) {
            return Err(i18n::tr!("be.agent.policy.token_args_mismatch"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn token_is_bound_to_args() {
        let p = Policy::default();
        let a = json!({"command": 400, "param1": 0});
        let t = p
            .issue("command.send", &a)
            .expect("random source available");
        // 换参数 -> 令牌作废
        let b = json!({"command": 400, "param1": 1});
        assert!(p.consume(&t, "command.send", &b).is_err());
    }

    /// 回归钉：带令牌的第二次请求，其 args 里多了一个 confirm_token 字段，
    /// 若把它算进哈希，正常的「批准后执行」永远失败。
    #[test]
    fn token_survives_the_token_field_itself() {
        let p = Policy::default();
        let a = json!({"command": 400, "param1": 1});
        let t = p
            .issue("command.send", &a)
            .expect("random source available");
        let b = json!({"command": 400, "param1": 1, "confirm_token": t.clone()});
        assert!(
            p.consume(&t, "command.send", &b).is_ok(),
            "returning the token itself must not make the hash mismatch"
        );
    }

    #[test]
    fn token_is_single_use() {
        let p = Policy::default();
        let a = json!({"command": 21});
        let t = p
            .issue("command.send", &a)
            .expect("random source available");
        assert!(p.consume(&t, "command.send", &a).is_ok());
        assert!(
            p.consume(&t, "command.send", &a).is_err(),
            "a token must be single-use"
        );
    }

    /// 令牌不能被「算」出来：同一份参数连发两次必须得到两个不同的令牌，
    /// 且都不是参数哈希的函数。
    #[test]
    fn tokens_are_unguessable_and_unique() {
        let p = Policy::default();
        let a = json!({"command": 400, "param1": 1});
        let t1 = p
            .issue("command.send", &a)
            .expect("random source available");
        let t2 = p
            .issue("command.send", &a)
            .expect("random source available");
        assert_ne!(t1, t2, "two issuances for the same arguments must differ");
        assert_eq!(t1.len(), 32, "128-bit hexadecimal");
        // 旧实现下 t1 == hash(args)^hash(tool)，也就是 16 位十六进制且可复算
        let guess = format!(
            "{:016x}",
            hash_args(&a) ^ hash_args(&Value::String("command.send".into()))
        );
        assert_ne!(
            t1, guess,
            "a token must not degenerate into a deterministic function of the arguments"
        );
    }

    /// 令牌是一次批准，不是通用入场券：换工具必须作废。
    #[test]
    fn token_is_bound_to_the_tool() {
        let p = Policy::default();
        let a = json!({"command": 400, "param1": 1});
        let t = p
            .issue("command.send", &a)
            .expect("random source available");
        assert!(
            p.consume(&t, "actuator.test", &a).is_err(),
            "a token issued for command.send must not be accepted for actuator.test"
        );
    }

    #[test]
    fn dangerous_set_covers_arm_takeoff_land() {
        for c in [21u16, 22, 400] {
            assert!(Policy::needs_confirm(c), "{c} must require confirmation");
        }
        assert!(
            !Policy::needs_confirm(176),
            "switching modes must not require confirmation"
        );
    }
}
