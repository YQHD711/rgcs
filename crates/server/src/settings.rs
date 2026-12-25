//! 站内设置：一份 JSON，GET/POST /settings。
//!
//! 为什么不做成命令行开关：MCP 开关、AI 模型、自主级别都是**运行期**要改的东西
//! （飞行现场不会为了改一个开关重启地面站）。命令行只管启动参数，这里管运行期状态。
//!
//! 落盘位置 data/settings.json —— 与其它数据一致，跟着 cwd 走。

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

/// MAVLink 签名密钥在 GET/POST 响应里的脱敏占位（只读提示，不是密钥）。
/// 兼容旧协议 / 旧前端的 ASCII 占位符字面量（逻辑匹配键，不作为显示文案；
/// 显示用 [`signing_key_placeholder`]）。各地语言的旧占位符由
/// [`is_signing_key_placeholder`] 一并接受，不把中文硬编码在代码里。
pub const SIGNING_KEY_PLACEHOLDER: &str = "Already set; leave blank to keep unchanged";

/// 当前 locale 下给前端展示的脱敏占位说明。
pub fn signing_key_placeholder() -> String {
    i18n::tr!("be.srv_http.settings.signing_key_placeholder")
}

/// 输入是否只是脱敏占位符（当前 locale、英文回退或历史中文/ASCII 字面量）。
fn is_signing_key_placeholder(t: &str) -> bool {
    t == SIGNING_KEY_PLACEHOLDER
        || t == signing_key_placeholder()
        || i18n::raw(
            i18n::Locale::ZhCn,
            "be.srv_http.settings.signing_key_placeholder",
        )
        .is_some_and(|s| s == t)
        || i18n::raw(
            i18n::Locale::En,
            "be.srv_http.settings.signing_key_placeholder",
        )
        .is_some_and(|s| s == t)
}

/// `/settings` 域的结构化错误（D-030）：稳定错误码 + 参数 + 英文回退文案。
/// 前端按 `errors.<code>` 词典渲染（zh-CN / en）；旧调用方仍可读 `error` 字符串（Display）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsError {
    pub code: &'static str,
    pub params: Value,
    /// 英文回退文案（兼容旧前端 / 日志）
    pub message: String,
}

impl SettingsError {
    pub fn new(code: &'static str, params: Value, message: impl Into<String>) -> Self {
        Self {
            code,
            params,
            message: message.into(),
        }
    }

    /// 错误响应体（不含 `ok: false`；由调用方按需补）：`error` 兼容字段 + 新协议两字段。
    pub fn body(&self) -> Value {
        json!({
            "error": self.message,
            "error_code": self.code,
            "error_params": self.params,
        })
    }
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SettingsError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    /// 是否对外提供 /mcp（关闭后 agent 一律 404）
    pub mcp_enabled: bool,
    /// 自主级别：read-only | write | full
    ///
    /// 2026-12-16 起：full **不再跳过危险动作确认**（P0.2）；本字段仅保留兼容旧设置。
    /// 而且前端要常驻红标提醒。
    pub autonomy: String,
    /// 模型名（空 = 用环境变量或默认）
    pub ai_model: String,
    /// OpenAI 兼容端点（空 = 用环境变量或默认）
    pub ai_base_url: String,
    /// 数据帧推送频率（Hz）
    pub push_hz: f32,
    /// 日志自动清理：保留最近多少天。**0 = 关闭**（默认）。
    ///
    /// 只清 `data/logs` 下扩展名白名单内的文件；正在解析的文件不动。
    /// 启动时清一次，之后每 24h 检查一次；日志面板也可以手动立即清理。
    pub log_retention_days: u32,
    ///
    /// 自动连接的候选端点。**空 = 只用内置默认表**（TCP 5760/5763/5762、
    /// 本机串口 115200/57600、UDP 14550 —— 见 `transport::auto_groups`）。
    /// 非空 = 你给的这几条**先试**，试不到仍会自动枚举其余端口（见 `gcsd::link::plan`）。
    ///
    /// 为什么要让用户改：默认表是「什么都试一遍」，在一台插了二十个 COM 口的
    /// 机器上（USB 转串口、蓝牙 SPP、虚拟串口各占一个），自动连接会挨个探测，
    /// 每次重连都要等一轮超时。把它们减到两三条，是现场唯一能让「自动连接」
    /// 从十来秒变成秒连的办法。
    ///
    /// 每项是一个端点字符串，规则与 `transport::Endpoint` 的 FromStr 一致：
    /// `tcp:127.0.0.1:5760`、`udpin:0.0.0.0:14550`、`serial:COM14:115200`、
    /// `btle:设备名`。**不接受 `auto`**（那是过程，不是目的地）。
    pub auto_connect: Vec<String>,
    /// 失败重试间隔（秒）：自动探测/连接失败、或已连接链路掉线后，每隔多久重试一次。
    ///
    /// * `None` = 跟随启动参数 `--reconnect-delay`（默认 3 秒）；
    /// * `Some(0.0)` = 只试一轮：失败即停在 idle，不后台重试；
    /// * `Some(0.5..=120.0)` = 固定间隔重试，直到用户点「停止/断开」或连接成功。
    pub link_retry_s: Option<f64>,
    /// 视频上游 RTSP 地址（proto/video.md）。空 = 不拉流（idle）。
    ///
    /// 可含 `user:pass@` 凭据：只在本机 settings.json 与内存里保存，绝不进入
    /// hello / video.state 广播 / 日志（对外只回显脱敏后的 scheme://host/path）。
    pub video_url: String,
    /// MAVLink v2 消息签名（GAP 5.10）：是否对出站帧签名并校验入站签名。
    /// 默认 false —— 不改变现有链路的任何行为。
    pub mavlink_signing_enabled: bool,
    /// 签名密钥：64 位十六进制（32 字节）。只写 settings.json 与本进程内存，
    /// GET/POST /settings 的响应一律脱敏为空串 + mavlink_signing_key_set 标志。
    pub mavlink_signing_key: String,
    /// 出站帧使用的 link id（0..=255，默认 0）。
    pub mavlink_signing_link_id: u8,
    /// 开启签名后是否放行未签名帧（含 MAVLink v1）。
    /// 默认 false = 严格模式：未签名帧一律拒收，避免攻击者剥离签名降级。
    /// 首连尚未配置同一密钥的飞控时，需要显式勾选此项才能收到它的遥测。
    pub mavlink_signing_allow_unsigned: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            mcp_enabled: true,
            autonomy: "read-only".into(),
            ai_model: String::new(),
            ai_base_url: String::new(),
            push_hz: 20.0,
            log_retention_days: 0,
            auto_connect: Vec::new(),
            link_retry_s: None,
            video_url: String::new(),
            mavlink_signing_enabled: false,
            mavlink_signing_key: String::new(),
            mavlink_signing_link_id: 0,
            mavlink_signing_allow_unsigned: false,
        }
    }
}

impl AppSettings {
    /// 历史语义：full 曾跳过危险动作令牌；2026-12-16 起无关危险工具（始终两步确认）。
    /// 保留方法只为兼容旧调用；write 与 read-only 等价：允许写但危险动作仍要确认。
    pub fn dangerous_allowed(&self) -> bool {
        self.autonomy == "full"
    }

    pub fn normalize(&mut self) {
        if !matches!(self.autonomy.as_str(), "read-only" | "write" | "full") {
            self.autonomy = "read-only".into();
        }
        if !(1.0..=120.0).contains(&self.push_hz) {
            self.push_hz = 20.0;
        }
        // 0 = 关闭；上限 10 年，再大等于没清理，也避免乘法溢出。
        self.log_retention_days = self.log_retention_days.min(3650);
        // 视频地址只做 trim；scheme/格式校验在视频管理器连接时做（失败会以 video.state error 报告，
        // 比在这里悄悄清空更利于现场排错）。
        self.video_url = self.video_url.trim().to_string();
        // 签名密钥：只做 trim + 小写规范化；合法性由 parse_signing_patch 在落盘前严格校验。
        // 从磁盘读到的历史值也走这里（手工编辑过的非法值会被 gcsd 判为不可用并记录告警）。
        self.mavlink_signing_key = self.mavlink_signing_key.trim().to_ascii_lowercase();
        // 端点白名单：只允许 http(s)，防止被写进 file:// 之类
        if !self.ai_base_url.is_empty() && !self.ai_base_url.starts_with("http") {
            self.ai_base_url.clear();
        }
        // 自动连接候选：解析不了的直接丢掉（留着只会在建链时刷一串 warn），
        // 去掉重复、上限 16 条 —— 比默认表还长的列表等于没优化。
        let mut seen = std::collections::HashSet::new();
        self.auto_connect = self
            .auto_connect
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
            .filter(|s| s.parse::<transport::Endpoint>().is_ok())
            .filter(|s| seen.insert(s.clone()))
            .take(16)
            .collect();
        // 重试间隔：0 = 只试一轮；正数夹在 0.5..=120 秒；None = 跟随启动参数。
        self.link_retry_s = match self.link_retry_s {
            None => None,
            Some(v) if !v.is_finite() => None,
            Some(v) if v <= 0.0 => Some(0.0),
            Some(v) => Some(v.clamp(0.5, 120.0)),
        };
    }

    pub fn load(path: &PathBuf) -> Self {
        match Self::try_load(path) {
            Ok(Some(s)) => s,
            Ok(None) => Self::default(),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    path = %path.display(),
                    "failed to parse settings.json; using defaults"
                );
                Self::default()
            }
        }
    }

    /// 严格读取：文件不存在 → `Ok(None)`；存在但读不了 / JSON 损坏 → `Err`。
    ///
    /// `load` 为了兼容旧调用者仍会回退到默认值；但签名配置这类安全开关的调用方
    /// （gcsd 建链前）必须能区分「没有配置文件」与「配置文件坏了」——后者若按
    /// 默认值处理，会静默禁用 MAVLink 签名（fail-open），所以走这个入口 fail-closed。
    pub fn try_load(path: &PathBuf) -> Result<Option<Self>, String> {
        let txt = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(i18n::tr!(
                    "be.srv_http.settings.read_failed",
                    "error" => e
                ));
            }
        };
        let mut s: Self = serde_json::from_str(&txt)
            .map_err(|e| i18n::tr!("be.srv_http.settings.parse_failed", "error" => e))?;
        s.normalize();
        Ok(Some(s))
    }

    pub fn save(&self, path: &PathBuf) -> Result<(), SettingsError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| {
                SettingsError::new(
                    "settings.save_mkdir_failed",
                    json!({ "detail": e.to_string() }),
                    format!("Failed to create directory: {e}"),
                )
            })?;
        }
        let txt = serde_json::to_string_pretty(self).map_err(|e| {
            SettingsError::new(
                "settings.save_encode_failed",
                json!({ "detail": e.to_string() }),
                format!("Failed to serialize settings: {e}"),
            )
        })?;
        // 同目录临时文件 → sync_all → rename 原子替换。
        //
        // 为什么不能直接 std::fs::write：gcsd 的 open_link/pump 会反复从磁盘重读
        // settings.json（auto_connect / 签名配置），并发 POST /settings 或
        // video.configure 还可能同时在写。直接 write 会先截断再写，读方可能看到
        // 半截 JSON；而 AppSettings::load 对坏 JSON 回退默认值，等于把签名等安全
        // 开关静默关掉。rename 在同一目录内是原子的：读方只会看到旧文件或新文件。
        // 临时文件名带 pid + 进程内序号，避免同进程并发 save 互相覆盖临时文件。
        static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("settings.json");
        let tmp = path.with_file_name(format!(".{file_name}.tmp-{}-{seq}", std::process::id()));

        let write_tmp = || -> std::io::Result<()> {
            use std::io::Write as _;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(txt.as_bytes())?;
            f.sync_all()?;
            Ok(())
        };
        if let Err(e) = write_tmp() {
            let _ = std::fs::remove_file(&tmp);
            return Err(SettingsError::new(
                "settings.save_write_failed",
                json!({ "detail": e.to_string() }),
                format!("Failed to write settings: {e}"),
            ));
        }
        if let Err(e) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(SettingsError::new(
                "settings.save_replace_failed",
                json!({ "detail": e.to_string() }),
                format!("Failed to write settings (atomic replace failed): {e}"),
            ));
        }
        Ok(())
    }

    /// 对外可见的设置视图：原始密钥永远不离开后端，只给出 key_set 标志。
    /// GET /settings、POST /settings 的响应都走这里。
    pub fn redacted(&self) -> Value {
        let mut v = serde_json::to_value(self).unwrap_or_else(|_| json!({}));
        if let Some(o) = v.as_object_mut() {
            let set = !self.mavlink_signing_key.trim().is_empty();
            o.insert("mavlink_signing_key".into(), Value::String(String::new()));
            o.insert("mavlink_signing_key_set".into(), Value::Bool(set));
            o.insert(
                "mavlink_signing_key_placeholder".into(),
                Value::String(signing_key_placeholder()),
            );
        }
        v
    }
}

/// 解析 64 位十六进制密钥（容忍首尾空白与大小写）；全零密钥拒绝（明显的占位/弱密钥）。
pub fn parse_signing_key(raw: &str) -> Result<[u8; 32], SettingsError> {
    fn not_hex() -> SettingsError {
        SettingsError::new(
            "settings.signing_key_not_hex",
            json!({}),
            "The MAVLink signing key contains non-hexadecimal characters (only 0-9 a-f A-F are allowed)",
        )
    }
    let s = raw.trim();
    if s.len() != 64 {
        return Err(SettingsError::new(
            "settings.signing_key_length",
            json!({ "length": s.len() }),
            format!(
                "The MAVLink signing key must be 64 hexadecimal characters (32 bytes); current length: {}",
                s.len()
            ),
        ));
    }
    let mut key = [0u8; 32];
    let bytes = s.as_bytes();
    for (i, slot) in key.iter_mut().enumerate() {
        let hi = hex_val(bytes[2 * i]).ok_or_else(not_hex)?;
        let lo = hex_val(bytes[2 * i + 1]).ok_or_else(not_hex)?;
        *slot = (hi << 4) | lo;
    }
    if key.iter().all(|b| *b == 0) {
        return Err(SettingsError::new(
            "settings.signing_key_zero",
            json!({}),
            "The MAVLink signing key must not be all zeros (insecure placeholder key)",
        ));
    }
    Ok(key)
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// 校验过的签名设置补丁。字段为 None = 保持原值。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SigningPatch {
    pub enabled: Option<bool>,
    /// 已规范化（trim + 小写）的新密钥；空串/占位表示不改。
    pub key: Option<String>,
    pub clear_key: bool,
    pub link_id: Option<u8>,
    pub allow_unsigned: Option<bool>,
}

/// 严格校验 POST /settings 里的签名字段：类型不对/越界/非法 hex 一律 Err（调用方回 400，不落盘）。
/// 语义：
/// * `mavlink_signing_key` 为空串、纯空白或占位串（`SIGNING_KEY_PLACEHOLDER`）→ 保持原密钥不变；
///   非空 → 必须是 64 位 hex；
/// * `mavlink_signing_key_clear: true` → 清除密钥；与新密钥同时提交视为冲突；
/// * `mavlink_signing_link_id` 必须是 0..=255 的整数；
/// * `mavlink_signing_enabled` / `mavlink_signing_allow_unsigned` 存在时必须是布尔。
pub fn parse_signing_patch(patch: &Value) -> Result<SigningPatch, SettingsError> {
    fn bad_bool(field: &'static str) -> SettingsError {
        SettingsError::new(
            "settings.signing_bool_invalid",
            json!({ "field": field }),
            format!("{field} must be a boolean value"),
        )
    }
    let mut out = SigningPatch::default();
    let obj = patch.as_object().ok_or_else(|| {
        SettingsError::new(
            "settings.bad_patch",
            json!({}),
            "The settings patch must be a JSON object",
        )
    })?;
    if let Some(v) = obj.get("mavlink_signing_enabled") {
        out.enabled = Some(
            v.as_bool()
                .ok_or_else(|| bad_bool("mavlink_signing_enabled"))?,
        );
    }
    if let Some(v) = obj.get("mavlink_signing_allow_unsigned") {
        out.allow_unsigned = Some(
            v.as_bool()
                .ok_or_else(|| bad_bool("mavlink_signing_allow_unsigned"))?,
        );
    }
    if let Some(v) = obj.get("mavlink_signing_link_id") {
        match v.as_u64() {
            Some(n) if n <= u64::from(u8::MAX) => out.link_id = Some(n as u8),
            Some(n) => {
                return Err(SettingsError::new(
                    "settings.signing_link_id_out_of_range",
                    json!({ "value": n }),
                    format!("mavlink_signing_link_id is out of range: {n} (expected 0..=255)"),
                ));
            }
            None => {
                return Err(SettingsError::new(
                    "settings.signing_link_id_integer",
                    json!({}),
                    "mavlink_signing_link_id must be an integer between 0 and 255",
                ));
            }
        }
    }
    if let Some(v) = obj.get("mavlink_signing_key_clear") {
        out.clear_key = v
            .as_bool()
            .ok_or_else(|| bad_bool("mavlink_signing_key_clear"))?;
    }
    if let Some(v) = obj.get("mavlink_signing_key") {
        let raw = v.as_str().ok_or_else(|| {
            SettingsError::new(
                "settings.signing_key_type",
                json!({}),
                "mavlink_signing_key must be a 64-character hexadecimal string",
            )
        })?;
        let t = raw.trim();
        if !t.is_empty() && !is_signing_key_placeholder(t) {
            parse_signing_key(t)?;
            out.key = Some(t.to_ascii_lowercase());
        }
    }
    if out.clear_key && out.key.is_some() {
        return Err(SettingsError::new(
            "settings.signing_key_conflict",
            json!({}),
            "mavlink_signing_key and mavlink_signing_key_clear cannot both be submitted",
        ));
    }
    Ok(out)
}

/// 审计日志用：把补丁里的密钥字段抹掉（密钥只允许写 settings.json）。
pub fn redact_signing_patch(patch: &Value) -> Value {
    let mut p = patch.clone();
    if let Some(o) = p.as_object_mut()
        && o.contains_key("mavlink_signing_key")
    {
        o.insert("mavlink_signing_key".into(), Value::String(String::new()));
    }
    p
}

/// 校验 POST /settings 局部补丁里的 `log_retention_days`。
///
/// 键不存在 → `Ok(None)`（保持原值）；存在时必须是 `0..=3650` 的整数，
/// 负数 / 小数 / 字符串 / null 一律 `Err`，由调用方按 400 `{"error":...}` 返回，
/// 不能静默忽略后还回 `ok: true`。
pub fn parse_log_retention_patch(patch: &serde_json::Value) -> Result<Option<u32>, SettingsError> {
    let Some(raw) = patch.get("log_retention_days") else {
        return Ok(None);
    };
    match raw.as_u64() {
        Some(v) if v <= 3650 => Ok(Some(v as u32)),
        Some(v) => Err(SettingsError::new(
            "settings.log_retention_out_of_range",
            json!({ "value": v }),
            format!("log_retention_days is out of range: {v} (expected 0..=3650)"),
        )),
        None => Err(SettingsError::new(
            "settings.log_retention_not_integer",
            json!({}),
            "log_retention_days must be an integer between 0 and 3650",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_retention_is_off_by_default() {
        assert_eq!(AppSettings::default().log_retention_days, 0);
    }

    #[test]
    fn old_settings_without_retention_still_load() {
        // 旧版 settings.json 没有这个字段：serde(default) 必须把它补成 0，
        // 而不是让整份设置解析失败（那会把用户的 mcp/push_hz 一起打回默认）。
        let s: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.log_retention_days, 0);
    }

    #[test]
    fn old_settings_without_video_url_default_to_empty() {
        let s: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.video_url, "");
        assert_eq!(AppSettings::default().video_url, "");
    }

    #[test]
    fn video_url_is_trimmed_but_credentials_are_kept_for_reconnect() {
        let mut s = AppSettings {
            video_url: "  rtsp://admin:secret@cam/live  ".into(),
            ..Default::default()
        };
        s.normalize();
        assert_eq!(s.video_url, "rtsp://admin:secret@cam/live");
        // 非法 scheme 不在 normalize 里清空：由视频管理器报 error，避免“保存成功却没反应”
        let mut s = AppSettings {
            video_url: "http://cam/x".into(),
            ..Default::default()
        };
        s.normalize();
        assert_eq!(s.video_url, "http://cam/x");
    }

    #[test]
    fn retention_clamps_to_ten_years() {
        let mut s = AppSettings {
            log_retention_days: 99_999,
            ..Default::default()
        };
        s.normalize();
        assert_eq!(s.log_retention_days, 3650);
    }

    #[test]
    fn retention_patch_accepts_only_integers_in_range() {
        use serde_json::json;
        assert_eq!(
            parse_log_retention_patch(&json!({})).unwrap(),
            None,
            "missing key keeps the previous value"
        );
        assert_eq!(
            parse_log_retention_patch(&json!({"log_retention_days": 0})).unwrap(),
            Some(0)
        );
        assert_eq!(
            parse_log_retention_patch(&json!({"log_retention_days": 3650})).unwrap(),
            Some(3650)
        );
        assert_eq!(
            parse_log_retention_patch(&json!({"log_retention_days": 30})).unwrap(),
            Some(30)
        );
        // 非法值必须报错，不能静默忽略
        for bad in [
            json!({"log_retention_days": 3651}),
            json!({"log_retention_days": 99_999}),
            json!({"log_retention_days": -1}),
            json!({"log_retention_days": 1.5}),
            json!({"log_retention_days": "30"}),
            json!({"log_retention_days": null}),
            json!({"log_retention_days": true}),
            json!({"log_retention_days": [30]}),
        ] {
            assert!(
                parse_log_retention_patch(&bad).is_err(),
                "should reject: {bad}"
            );
        }
    }

    #[test]
    fn signing_defaults_are_off_and_strict() {
        let s = AppSettings::default();
        assert!(!s.mavlink_signing_enabled);
        assert_eq!(s.mavlink_signing_key, "");
        assert_eq!(s.mavlink_signing_link_id, 0);
        assert!(
            !s.mavlink_signing_allow_unsigned,
            "signing enabled defaults to rejecting unsigned frames"
        );
        let from_empty: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(!from_empty.mavlink_signing_enabled);
        assert_eq!(from_empty.mavlink_signing_key, "");
    }

    #[test]
    fn signing_key_is_validated_and_normalized() {
        let upper = format!("  {}  ", "AB".repeat(32));
        let key = parse_signing_key(&upper).unwrap();
        assert!(key.iter().all(|b| *b == 0xAB));
        let mut patch = json!({"mavlink_signing_key": upper, "mavlink_signing_enabled": true});
        let sp = parse_signing_patch(&patch).unwrap();
        assert_eq!(sp.key.as_deref(), Some("ab".repeat(32).as_str()));
        assert_eq!(sp.enabled, Some(true));
        // 空串 / 占位 = 保持原密钥不变
        patch = json!({"mavlink_signing_key": "", "mavlink_signing_key_clear": false});
        assert_eq!(parse_signing_patch(&patch).unwrap().key, None);
        patch = json!({"mavlink_signing_key": SIGNING_KEY_PLACEHOLDER});
        assert_eq!(parse_signing_patch(&patch).unwrap().key, None);
        // 清除
        let sp = parse_signing_patch(&json!({"mavlink_signing_key_clear": true})).unwrap();
        assert!(sp.clear_key);
        // 非法输入一律报错
        for bad in [
            json!({"mavlink_signing_key": "zz".repeat(32)}),
            json!({"mavlink_signing_key": "ab".repeat(31)}),
            json!({"mavlink_signing_key": "ab".repeat(33)}),
            json!({"mavlink_signing_key": "ab cd".repeat(13)}),
            json!({"mavlink_signing_key": 123}),
            json!({"mavlink_signing_key": null}),
            json!({"mavlink_signing_key": "00".repeat(32)}),
            json!({"mavlink_signing_key": "ab".repeat(32), "mavlink_signing_key_clear": true}),
            json!({"mavlink_signing_key_clear": "yes"}),
            json!({"mavlink_signing_enabled": "true"}),
            json!({"mavlink_signing_allow_unsigned": 1}),
        ] {
            assert!(parse_signing_patch(&bad).is_err(), "should reject: {bad}");
        }
    }

    #[test]
    fn signing_link_id_patch_accepts_only_u8() {
        for ok in [0u64, 1, 255] {
            let sp = parse_signing_patch(&json!({"mavlink_signing_link_id": ok})).unwrap();
            assert_eq!(sp.link_id, Some(ok as u8));
        }
        for bad in [
            json!({"mavlink_signing_link_id": 256}),
            json!({"mavlink_signing_link_id": -1}),
            json!({"mavlink_signing_link_id": 1.5}),
            json!({"mavlink_signing_link_id": "7"}),
            json!({"mavlink_signing_link_id": null}),
            json!({"mavlink_signing_link_id": true}),
        ] {
            assert!(parse_signing_patch(&bad).is_err(), "should reject: {bad}");
        }
    }

    #[test]
    fn signing_key_is_persisted_but_redacted_in_public_json() {
        let mut s = AppSettings {
            mavlink_signing_enabled: true,
            mavlink_signing_key: format!("  {}  ", "AB".repeat(32)),
            mavlink_signing_link_id: 9,
            ..Default::default()
        };
        s.normalize();
        assert_eq!(s.mavlink_signing_key, "ab".repeat(32));
        let dir = std::env::temp_dir().join(format!("rgcs-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        s.save(&path).unwrap();
        let disk = std::fs::read_to_string(&path).unwrap();
        assert!(
            disk.contains(&"ab".repeat(32)),
            "the key must be written to settings.json (local persistence)"
        );
        let loaded = AppSettings::load(&path);
        assert_eq!(loaded.mavlink_signing_key, "ab".repeat(32));
        assert!(loaded.mavlink_signing_enabled);
        assert_eq!(loaded.mavlink_signing_link_id, 9);
        let public = s.redacted().to_string();
        assert!(
            !public.contains(&"ab".repeat(32)),
            "public JSON must not contain the raw key"
        );
        assert_eq!(s.redacted()["mavlink_signing_key"], json!(""));
        assert_eq!(s.redacted()["mavlink_signing_key_set"], json!(true));
        let cleared = AppSettings::default();
        assert_eq!(cleared.redacted()["mavlink_signing_key_set"], json!(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_patch_redaction_removes_key_only() {
        let patch = json!({
            "mavlink_signing_enabled": true,
            "mavlink_signing_key": "ab".repeat(32),
            "mavlink_signing_link_id": 3
        });
        let red = redact_signing_patch(&patch);
        assert_eq!(red["mavlink_signing_key"], json!(""));
        assert_eq!(red["mavlink_signing_link_id"], json!(3));
        assert!(!red.to_string().contains(&"ab".repeat(32)));
    }

    fn temp_settings_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rgcs-settings-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 严格读取：不存在 → Ok(None)；损坏 → Err（不能静默回退默认值，否则签名配置
    /// 会 fail-open）；load 仍保持旧语义（损坏时回默认并告警）。
    #[test]
    fn try_load_distinguishes_missing_from_corrupt() {
        let dir = temp_settings_dir("try-load");
        let path = dir.join("settings.json");

        assert!(
            AppSettings::try_load(&path).unwrap().is_none(),
            "a missing file should be Ok(None), not an error"
        );
        assert!(
            !AppSettings::load(&path).mavlink_signing_enabled,
            "load still falls back to defaults for a missing file"
        );

        // 半截 / 损坏的 JSON：严格读取必须报错，绝不能当成默认设置（签名会被关掉）。
        std::fs::write(&path, "{\"mavlink_signing_enabled\": true, \"mavlink_sig").unwrap();
        let err = i18n::with_locale(i18n::Locale::En, || AppSettings::try_load(&path))
            .expect_err("a corrupt settings.json must be Err");
        assert!(
            err.contains("Failed to parse settings.json"),
            "error should make the parse failure clear: {err}"
        );
        assert!(
            !AppSettings::load(&path).mavlink_signing_enabled,
            "legacy load semantics stay unchanged: defaults on corruption"
        );

        let good = AppSettings {
            mavlink_signing_enabled: true,
            mavlink_signing_key: "ab".repeat(32),
            ..Default::default()
        };
        good.save(&path).unwrap();
        let loaded = AppSettings::try_load(&path)
            .unwrap()
            .expect("should be readable after save");
        assert!(loaded.mavlink_signing_enabled);
        assert_eq!(loaded.mavlink_signing_key, "ab".repeat(32));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 原子写回归：一边反复 save，一边并发 try_load；读方绝不能看到半截 JSON，
    /// 也不能在 rename 替换的瞬间看到文件消失。
    #[test]
    fn concurrent_save_and_try_load_never_observe_partial_json() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = temp_settings_dir("atomic-save");
        let path = dir.join("settings.json");
        let base = AppSettings {
            mavlink_signing_enabled: true,
            mavlink_signing_key: "ab".repeat(32),
            ..Default::default()
        };
        base.save(&path).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let writer_path = path.clone();
        let writer = std::thread::spawn(move || {
            for i in 0..80u32 {
                let mut s = base.clone();
                s.ai_model = format!("model-{i}");
                s.push_hz = 20.0 + (i % 5) as f32;
                s.save(&writer_path)
                    .expect("each concurrent writer save should succeed");
            }
        });

        let reader_stop = stop.clone();
        let reader_path = path.clone();
        let reader = std::thread::spawn(move || {
            let mut reads = 0usize;
            while !reader_stop.load(Ordering::Relaxed) {
                match AppSettings::try_load(&reader_path) {
                    Ok(Some(s)) => {
                        // 每次 save 都保留签名开关与密钥：读到的任一版本都必须是完整 JSON。
                        assert!(s.mavlink_signing_enabled);
                        assert_eq!(s.mavlink_signing_key, "ab".repeat(32));
                        reads += 1;
                    }
                    Ok(None) => {
                        panic!("reader must not observe settings.json vanish during atomic rename")
                    }
                    Err(e) => panic!("reader saw a half-written/corrupt settings.json: {e}"),
                }
            }
            reads
        });

        writer.join().unwrap();
        stop.store(true, Ordering::Relaxed);
        let reads = reader.join().unwrap();
        assert!(reads > 0, "reader should complete at least one read");

        // 写完后不应残留临时文件；最终文件必须是可解析的最后一个版本。
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "no temporary files should remain after save"
        );
        let last = AppSettings::try_load(&path).unwrap().unwrap();
        assert!(last.ai_model.starts_with("model-"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_errors_carry_code_params_and_english_fallback() {
        use serde_json::json;
        // 保留天数越界：code + 参数 + 英文回退；body 同时带旧 error 字段。
        let e = parse_log_retention_patch(&json!({"log_retention_days": 9999})).unwrap_err();
        assert_eq!(e.code, "settings.log_retention_out_of_range");
        assert_eq!(e.params["value"], 9999);
        assert!(
            e.message.contains("out of range"),
            "English fallback: {}",
            e.message
        );
        let body = e.body();
        assert_eq!(body["error_code"], "settings.log_retention_out_of_range");
        assert_eq!(body["error_params"]["value"], 9999);
        assert_eq!(body["error"], e.message);
        assert!(
            e.to_string().is_ascii(),
            "Display should be an English fallback message"
        );

        // Link ID 越界：参数是数值。
        let e = parse_signing_patch(&json!({"mavlink_signing_link_id": 300})).unwrap_err();
        assert_eq!(e.code, "settings.signing_link_id_out_of_range");
        assert_eq!(e.params["value"], 300);
        // 布尔/类型错误：code 稳定，字段名放参数。
        let e = parse_signing_patch(&json!({"mavlink_signing_allow_unsigned": 1})).unwrap_err();
        assert_eq!(e.code, "settings.signing_bool_invalid");
        assert_eq!(e.params["field"], "mavlink_signing_allow_unsigned");
        let e = parse_signing_patch(&json!({"mavlink_signing_key": 123})).unwrap_err();
        assert_eq!(e.code, "settings.signing_key_type");
        assert!(e.params.as_object().is_some_and(|o| o.is_empty()));
        // 密钥长度/字符：参数与英文回退。
        let e = parse_signing_key("abc").unwrap_err();
        assert_eq!(e.code, "settings.signing_key_length");
        assert_eq!(e.params["length"], 3);
        assert!(e.message.contains("current length: 3"));
        let e = parse_signing_key(&"zz".repeat(32)).unwrap_err();
        assert_eq!(e.code, "settings.signing_key_not_hex");
        let e = parse_signing_key(&"00".repeat(32)).unwrap_err();
        assert_eq!(e.code, "settings.signing_key_zero");
    }
}
