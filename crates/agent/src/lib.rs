//! MCP 工具层 + 站内 AI 的**数据与策略**外壳。
//!
//! ## 三条设计约束
//!
//! 1. **模型不算数**。所有数字来自 logparse / tuning / 遥测快照，
//!    模型只负责把它们讲成人话。工具返回里的每个结论都带推导 id。
//! 2. **不绑死传输**。本 crate 只认 [Backend] 这个 trait，不知道 axum、
//!    也不知道 WebSocket。stdio 与 HTTP 是 [mcp] 里两个薄适配器。
//! 3. **白名单在服务端**。这里不复制一份命令白名单，直接问 Backend，
//!    避免出现 command_cmd::ALLOWED 与 command_link 那种两份名单漂移。
//!
//! ## 为什么自己写 MCP 协议层
//!
//! MCP 的 stdio 传输就是「一行一个 JSON-RPC 2.0 消息」，核心只有
//! initialize / tools/list / tools/call 三个方法。为它引一个会拉进
//! hyper + TLS + tokio 全套的依赖，对一个 4.56 MB 的 sidecar 不划算。
//! 协议层在 [mcp] 里约 250 行，可读、可测、可替换成官方 SDK 的适配器。

// serde_json::json! 是递归宏；tool_defs 中大量 i18n::tr! 展开会超过默认递归上限。
#![recursion_limit = "512"]

pub mod analysis;
pub mod audit;
pub mod compat;
pub mod llm;
pub mod mcp;
pub mod policy;
pub mod tools;

use serde_json::Value;
use std::sync::Arc;

/// 地面站数据源。实现放在 gcsd（它有 Hub），测试用 Mock。
///
/// 之所以不用泛型参数而是 trait object：工具分发是运行期按名字查的，
/// 编译期多态在这里只会让签名爆炸。
pub trait Backend: Send + Sync {
    /// 当前状态快照（遥测字段 + 链路 + 计数器）
    fn snapshot(&self) -> Value;

    /// 全部参数（名字 -> 值）。用于 tuning 与参数查询。
    fn params(&self) -> Vec<(String, f64)>;

    /// 飞控家族，决定读哪组参数名。
    fn firmware(&self) -> tuning::Firmware;

    /// 链路状态。
    fn link_status(&self) -> Value;

    /// 提交一条 MAV_CMD。**白名单校验发生在实现里**，这里只转发。
    fn submit_command(&self, command: u16, params: [f32; 7]) -> Result<u64, String>;

    /// 是否已解锁（危险动作的判据之一）。
    fn armed(&self) -> bool;

    /// 日志目录（供 log.list 使用）。
    fn log_dir(&self) -> std::path::PathBuf;

    // ---- 以下有默认实现：后端不支持时返回结构化错误，而不是装作成功 ----

    /// 写一个参数。**串行队列在 Hub 里**，这里只转发。
    fn set_param(&self, _name: &str, _value: f32) -> Result<u64, String> {
        Err(i18n::tr!("be.agent.lib.backend.set_param_unsupported"))
    }

    /// 单个参数的元数据（单位/范围/说明）。
    fn param_meta(&self, _name: &str) -> Option<Value> {
        None
    }

    /// 按关键字搜参数元数据。
    fn param_search_meta(&self, _q: &str, _limit: usize) -> Vec<Value> {
        Vec::new()
    }

    /// 切换链路（tcp:/udp:/serial:/ble:）。
    fn connect_link(&self, _source: &str) -> Result<(), String> {
        Err(i18n::tr!("be.agent.lib.backend.connect_link_unsupported"))
    }

    fn disconnect_link(&self) -> Result<(), String> {
        Err(i18n::tr!(
            "be.agent.lib.backend.disconnect_link_unsupported"
        ))
    }

    /// 引导飞行到某点（需要 GUIDED 模式）。
    fn guided_goto(&self, _lat: f64, _lon: f64, _alt_m: f32) -> Result<u64, String> {
        Err(i18n::tr!("be.agent.lib.backend.guided_goto_unsupported"))
    }

    /// 执行器测试（会真的让电机转）。
    fn actuator(&self, _function: f32, _value: f32, _timeout_s: f32) -> Result<(), String> {
        Err(i18n::tr!("be.agent.lib.backend.actuator_unsupported"))
    }

    /// 参数状态快照（P0.1）：来源可信度 + 拉取进度 + 最近一次收到值的时刻。
    ///
    /// 默认实现只基于 `params()` / `param_meta()` / `link_status()` 拼一个诚实的最小状态：
    /// 有值即视为离线快照的 `live`，无值即 `meta-only`；没有实时拉取一说，
    /// 所以 `fetching=false`、`last_updated=null`。有实时链路的实现（HubBackend）
    /// 必须覆盖它，给出真实的 stage/received/total/last_updated/link。
    fn param_state(&self) -> Value {
        let values = self.params();
        let values_count = values.len();
        let meta_count = values
            .iter()
            .filter(|(n, _)| self.param_meta(n).is_some())
            .count();
        let complete = values_count > 0;
        let source = if complete { "live" } else { "meta-only" };
        serde_json::json!({
            "available": values_count > 0 || meta_count > 0,
            "source": source,
            "stage": if complete { "done" } else { "idle" },
            "received": values_count,
            "total": values_count,
            "values_count": values_count,
            "meta_count": meta_count,
            "last_updated": Value::Null,
            "last_updated_age_s": Value::Null,
            "complete": complete,
            "fetching": false,
            "requires_all": !complete,
            "fetch_seq": 0,
            "link": self.link_status(),
        })
    }

    /// 主动触发一次全量参数拉取（只发 `PARAM_REQUEST_LIST` 读取请求，不写飞控）。
    /// 默认后端不支持（离线文件没有可重拉的链路）。
    fn request_params(&self) -> Result<(), String> {
        Err(i18n::tr!("be.agent.lib.backend.request_params_unsupported"))
    }

    /// 紧急停止通过 RGCS 记录到的活动执行器测试：对每个功能号发停止帧（NaN + 超时 0）。
    /// *不*要求确认令牌、不要求未解锁 —— 这是安全动作。默认后端不支持。
    fn actuator_stop_all(&self) -> Result<Value, String> {
        Err(i18n::tr!(
            "be.agent.lib.backend.actuator_stop_all_unsupported"
        ))
    }

    /// 取消等待 ACK 的通用命令 / 排队命令 / guided 目标续发；已发到飞控的命令无法撤回。
    /// 默认后端不支持。
    fn cancel_command(&self) -> Result<Value, String> {
        Err(i18n::tr!("be.agent.lib.backend.cancel_command_unsupported"))
    }
}

/// 工具权限级。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// 无副作用
    Read,
    /// 可恢复、有 ACK
    Write,
    /// 会动执行器 / 擦写固件 / 起飞降落
    Dangerous,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Read => "read",
            Level::Write => "write",
            Level::Dangerous => "dangerous",
        }
    }
}

/// 一次工具调用的结果。
#[derive(Debug, Clone)]
pub struct ToolResult {
    pub text: String,
    pub is_error: bool,
}

impl ToolResult {
    pub fn ok(v: &Value) -> Self {
        Self {
            text: serde_json::to_string(v).unwrap_or_else(|_| "{}".into()),
            is_error: false,
        }
    }

    pub fn text(s: impl Into<String>) -> Self {
        Self {
            text: s.into(),
            is_error: false,
        }
    }

    pub fn err(s: impl Into<String>) -> Self {
        Self {
            text: s.into(),
            is_error: true,
        }
    }
}

/// 运行上下文：数据源 + 策略 + 审计。
#[derive(Clone)]
pub struct Ctx {
    pub backend: Arc<dyn Backend>,
    pub policy: Arc<policy::Policy>,
    pub audit: Arc<audit::Audit>,
}

// Arc<dyn Backend> 没有 Debug，所以手写一个只标类型的实现：
// server::ServerConfig 有 #[derive(Debug)]，缺了它整条配置就编不过。
impl std::fmt::Debug for Ctx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ctx").finish_non_exhaustive()
    }
}

/// 工具表。名字与 inputSchema 从这里出，模型看到的就是这个。
pub fn tool_defs() -> Value {
    serde_json::json!([
        {
            "name": "state.snapshot",
            "description": i18n::tr!("be.agent.lib.tool.state_snapshot.desc"),
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "link.status",
            "description": i18n::tr!("be.agent.lib.tool.link_status.desc"),
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "log.list",
            "description": i18n::tr!("be.agent.lib.tool.log_list.desc"),
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "log.brief",
            "description": i18n::tr!("be.agent.lib.tool.log_brief.desc"),
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string", "description": i18n::tr!("be.agent.lib.tool.log_brief.param_path") } },
                "required": ["path"],
                "additionalProperties": false
            }
        },
        {
            "name": "tuning.analyze",
            "description": i18n::tr!("be.agent.lib.tool.tuning_analyze.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "log": { "type": "string", "description": i18n::tr!("be.agent.lib.tool.tuning_analyze.param_log") },
                    "firmware": { "type": "string", "enum": ["ardupilot", "px4"], "description": i18n::tr!("be.agent.lib.tool.tuning_analyze.param_firmware") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "vehicle.info",
            "description": i18n::tr!("be.agent.lib.tool.vehicle_info.desc"),
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "param.search",
            "description": i18n::tr!("be.agent.lib.tool.param_search.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": i18n::tr!("be.agent.lib.tool.param_search.param_query") },
                    "limit": { "type": "integer", "description": i18n::tr!("be.agent.lib.tool.param_search.param_limit") }
                },
                "required": ["query"],
                "additionalProperties": false
            }
        },
        {
            "name": "param.get",
            "description": i18n::tr!("be.agent.lib.tool.param_get.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "names": { "type": "array", "items": { "type": "string" }, "description": i18n::tr!("be.agent.lib.tool.param_get.param_names") }
                },
                "required": ["names"],
                "additionalProperties": false
            }
        },
        {
            "name": "param.progress",
            "description": i18n::tr!("be.agent.lib.tool.param_progress.desc"),
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "param.sync",
            "description": i18n::tr!("be.agent.lib.tool.param_sync.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "timeout_s": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.param_sync.param_timeout_s") },
                    "wait": { "type": "boolean", "description": i18n::tr!("be.agent.lib.tool.param_sync.param_wait") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "param.set",
            "description": i18n::tr!("be.agent.lib.tool.param_set.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "value": { "type": "number" }
                },
                "required": ["name", "value"],
                "additionalProperties": false
            }
        },
        {
            "name": "link.connect",
            "description": i18n::tr!("be.agent.lib.tool.link_connect.desc"),
            "inputSchema": {
                "type": "object",
                "properties": { "source": { "type": "string" } },
                "required": ["source"],
                "additionalProperties": false
            }
        },
        {
            "name": "link.disconnect",
            "description": i18n::tr!("be.agent.lib.tool.link_disconnect.desc"),
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "guided.goto",
            "description": i18n::tr!("be.agent.lib.tool.guided_goto.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "lat": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.guided_goto.param_lat") },
                    "lon": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.guided_goto.param_lon") },
                    "alt_m": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.guided_goto.param_alt_m") },
                    "confirm_token": { "type": "string" }
                },
                "required": ["lat", "lon", "alt_m"],
                "additionalProperties": false
            }
        },
        {
            "name": "actuator.test",
            "description": i18n::tr!("be.agent.lib.tool.actuator_test.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "function": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.actuator_test.param_function") },
                    "value": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.actuator_test.param_value") },
                    "timeout_s": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.actuator_test.param_timeout_s") },
                    "confirm_token": { "type": "string" }
                },
                "required": ["function", "value", "timeout_s"],
                "additionalProperties": false
            }
        },
        {
            "name": "actuator.stop_all",
            "description": i18n::tr!("be.agent.lib.tool.actuator_stop_all.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "functions": { "type": "array", "items": { "type": "number" }, "description": i18n::tr!("be.agent.lib.tool.actuator_stop_all.param_functions") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "log.series",
            "description": i18n::tr!("be.agent.lib.tool.log_series.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.tool.log_series.param_path") },
                    "msg": { "type": "string", "description": i18n::tr!("be.agent.lib.tool.log_series.param_msg") },
                    "field": { "type": "string", "description": i18n::tr!("be.agent.lib.tool.log_series.param_field") },
                    "t0": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.log_series.param_t0") },
                    "t1": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.log_series.param_t1") }
                },
                "required": ["path", "msg", "field"],
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.magfit",
            "description": i18n::tr!("be.agent.lib.tool.magfit.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.ardupilot_bin_path") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.magfit.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.filter_review",
            "description": i18n::tr!("be.agent.lib.tool.filter_review.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.ardupilot_bin_path") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.filter_review.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.pid_review",
            "description": i18n::tr!("be.agent.lib.tool.pid_review.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.ardupilot_bin_path") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.pid_review.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.rate_tracking",
            "description": i18n::tr!("be.agent.lib.tool.rate_tracking.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.bin_or_ulg_path") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.rate_tracking.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.filter_tool",
            "description": i18n::tr!("be.agent.lib.tool.filter_tool.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.optional_bin_use_log_params") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.filter_tool.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.hardware_report",
            "description": i18n::tr!("be.agent.lib.tool.hardware_report.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.optional_bin_or_param_text") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.hardware_report.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.log_finder",
            "description": i18n::tr!("be.agent.lib.tool.log_finder.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.log_finder.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.stream_stats",
            "description": i18n::tr!("be.agent.lib.tool.stream_stats.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.ardupilot_bin_path") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.stream_stats.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.rotation_check",
            "description": i18n::tr!("be.agent.lib.tool.rotation_check.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.optional_bin_for_ahrs") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.rotation_check.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.scurve_tool",
            "description": i18n::tr!("be.agent.lib.tool.scurve_tool.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.scurve_tool.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.kinematic_tool",
            "description": i18n::tr!("be.agent.lib.tool.kinematic_tool.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.optional_bin_use_log_params") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.kinematic_tool.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.airspeed_fit",
            "description": i18n::tr!("be.agent.lib.tool.airspeed_fit.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.ardupilot_bin_with_arsp_gps") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.airspeed_fit.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.geofence_generator",
            "description": i18n::tr!("be.agent.lib.tool.geofence_generator.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.optional_bin_for_gps_hull") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.geofence_generator.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.thrust_expo",
            "description": i18n::tr!("be.agent.lib.tool.thrust_expo.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.optional_bin_use_log_params") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.thrust_expo.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.analytic_tune",
            "description": i18n::tr!("be.agent.lib.tool.analytic_tune.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.ardupilot_bin_sidd_sidp") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.analytic_tune.param_params") }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "analysis.px4_review",
            "description": i18n::tr!("be.agent.lib.tool.px4_review.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.param.px4_ulg_path") },
                    "params": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.px4_review.param_params") }
                },
                "required": ["path"],
                "additionalProperties": false
            }
        },
        {
            "name": "command.send",
            "description": i18n::tr!("be.agent.lib.tool.command_send.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "integer", "description": i18n::tr!("be.agent.lib.tool.command_send.param_command") },
                    "param1": { "type": "number" },
                    "param2": { "type": "number" },
                    "param3": { "type": "number" },
                    "param4": { "type": "number" },
                    "param5": { "type": "number" },
                    "param6": { "type": "number" },
                    "param7": { "type": "number" },
                    "confirm_token": { "type": "string", "description": i18n::tr!("be.agent.lib.tool.command_send.param_confirm_token") }
                },
                "required": ["command"],
                "additionalProperties": false
            }
        }
        ,{
            "name": "cancel_command",
            "description": i18n::tr!("be.agent.lib.tool.cancel_command.desc"),
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }
        ,{
            "name": "compat.check",
            "description": i18n::tr!("be.agent.lib.tool.compat_check.desc"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "max_vel": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.compat_check.param_max_vel") },
                    "max_acc": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.compat_check.param_max_acc") },
                    "max_vel_z": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.compat_check.param_max_vel_z") },
                    "max_vel_up": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.compat_check.param_max_vel_up") },
                    "max_vel_dn": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.compat_check.param_max_vel_dn") },
                    "max_acc_z": { "type": "number", "description": i18n::tr!("be.agent.lib.tool.compat_check.param_max_acc_z") },
                    "ego": { "type": "object", "description": i18n::tr!("be.agent.lib.tool.compat_check.param_ego") },
                    "yaml": { "type": "string", "description": i18n::tr!("be.agent.lib.tool.compat_check.param_yaml") },
                    "path": { "type": "string", "description": i18n::tr!("be.agent.lib.tool.compat_check.param_path") }
                },
                "additionalProperties": false
            }
        }
    ])
}

/// 按名字分发。**唯一的执行入口**。
pub fn call(ctx: &Ctx, name: &str, args: &Value) -> ToolResult {
    let started = std::time::Instant::now();
    // 审计要记录「执行前」的解锁状态：必须在 dispatch 之前取快照。
    // 放到工具内部取就晚了 —— 发送成功后 armed 可能已经变化。
    let armed_before = ctx.backend.armed();
    let out = tools::dispatch(ctx, name, args);
    ctx.audit
        .record_call(name, args, &out, started.elapsed(), armed_before);
    out
}
