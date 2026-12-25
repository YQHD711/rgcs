//! 控制帧的类型化表示 —— `proto/*.md` 的代码镜像。
//!
//! ## 为什么要有这个文件
//!
//! 全站 51 种 WS 控制帧，此前**全部**用 `serde_json::json!` 宏现场拼（179 处），
//! 编译器一次都没参与。代价是：
//!
//! * 字段名拼错（`endpoint` 写成 `endPoint`）编译通过、测试通过、前端收不到；
//! * 同一种帧在两个地方拼，字段集合慢慢分叉（`link.status` 就曾经这样）；
//! * 唯一的防线是前端手写的 interface + `scripts/check-proto-types.mjs` 的字符串 grep。
//!
//! 这里把帧变成 `#[serde(tag = "type")]` 的强类型枚举：`type` 由变体名决定、
//! 字段由结构决定，改名/改类型会在**编译期**炸。
//!
//! ## 范围（本轮）
//!
//! 先迁移「连接与错误」这一族 + `pong`：`auth_required` / `error` / `pong` /
//! `status` / `link.status` / `link.switching` / `link.error` / `link.disconnected`。
//! 这一族正好是「用户点了按钮却没反应」时最需要准确的几帧，也是前端 `decode.ts`
//! 最早定义的一批 interface。
//!
//! 其余（hello / stats / statustext / params.* / mission.* / log.* / replay.* /
//! rtk.* / raw.*）仍走 `json!`，形状照本文件逐个迁：新增一个变体、把拼装点换掉、
//! 在下面的测试里加一行期望即可。**不追求一次迁完**——一次迁 50 种帧没人 review 得动。

use serde::Serialize;

/// 一条服务端 → 客户端的控制帧（JSON 文本）。
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum Frame {
    /// 需要先鉴权（连接一打开就发，此时还没有 token）。
    #[serde(rename = "auth_required")]
    AuthRequired { proto: u32 },

    /// 连接级错误。目前只会因为「未鉴权先发业务帧」与「回放控制用错数据源」出现。
    ///
    /// `message` 是可选的：`not_replay` 这条历史上就没带 message，
    /// 加字段会让前端已经写好的分支多一个 undefined 判断，先保持原样。
    #[serde(rename = "error")]
    Error {
        code: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },

    #[serde(rename = "pong")]
    Pong { t: f64, server_t: f64 },

    /// 老链路状态帧（proto/frames.md §2.1）。前端判定 live / replay 读的是它，
    /// 新增的 `link.status` 是叠加而不是替换。
    ///
    /// `mavlink_version` / `sysid` / `compid` 从 HEARTBEAT 学到：**没收到心跳时是 0**
    /// （0 是 MAVLink 里不存在的 sysid，`decode.ts` 的 interface 因此不能把它们当"一定有"；
    /// 但也不能不发——前端 interface 声明了它们，不发就是类型撒谎，这条是
    /// `scripts/check-frame-fields.mjs` 检出来的）。
    #[serde(rename = "status")]
    Status {
        link: &'static str,
        endpoint: String,
        mavlink_version: u8,
        sysid: u8,
        compid: u8,
        /// §3 field 43 mode_name 的字符串落点；契约里可选，缺失就不显示
        #[serde(skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
    },

    /// 界面「连接状态」的唯一真值。`vehicle` 是派生量（3 秒内有心跳），
    /// 单独维护一个 bool 迟早会和 `hb_age_s` 不一致，所以由服务端算。
    #[serde(rename = "link.status")]
    LinkStatus {
        phase: &'static str,
        endpoint: String,
        since_s: f64,
        hb_age_s: Option<f64>,
        vehicle: bool,
        /// 英文回退文案（兼容旧前端 / 日志；新前端优先用 error_code + error_params 查词典）。
        error: String,
        /// 稳定错误码（`link.autoprobe_failed` 等；空串 = 无错误）。前端按 `errors.<code>` 词典渲染。
        error_code: String,
        /// 错误码的参数（对象；无参数时为 `{}`）。
        error_params: serde_json::Value,
        /// 当前目标怎么来的："auto"（自动探测）/ "manual"（手动指定）/ ""（无）。
        source: &'static str,
        /// 掉线重连序列：0 = 不在重连；1 = 第 1 次重试（等待中或进行中），再失败递增。
        retry_attempt: u32,
        /// 距下一次重试的秒数；仅 phase=disconnected 且正在等待时非 null。
        retry_in_s: Option<f64>,
        /// 当前生效的重试间隔（秒）；0 = 只试一轮、不自动重试。
        retry_interval_s: f64,
        /// auto 探测进度：已完成的候选组数 / 本轮候选组总数；非探测时均为 null。
        probe_done: Option<u32>,
        probe_total: Option<u32>,
        /// 上次成功建链的端点（持久化；空 = 无）。
        last_ok: String,
        /// 最近使用过的端点（最多 20 条，最近在前；持久化）。
        recent: Vec<String>,
        /// 本轮 auto 目标的实际候选端点（去重后按优先级扁平；非 auto 为空）。
        candidates: Vec<String>,
    },

    /// 已接受切换请求，正在切。成功与否随后体现在 `link.status` 上。
    #[serde(rename = "link.switching")]
    LinkSwitching { endpoint: String },

    /// 链路命令被拒。`code` 取 `bad_request` / `bad_endpoint` / `busy` / `not_switchable`。
    #[serde(rename = "link.error")]
    LinkError { code: &'static str, message: String },

    /// 已主动断开（不会自动重连）。
    #[serde(rename = "link.disconnected")]
    LinkDisconnected,

    // ------------------------------------------------------------------
    // 日志（proto/log.md）。这一族是**新帧**，所以直接上强类型：
    // 契约里说有哪些字段，这里就必须有，前端 decode.ts 也照着声明，
    // scripts/check-frame-fields.mjs 会逐字段对一遍。
    // ------------------------------------------------------------------
    /// 飞行概要（log.analysis 的应答）。
    #[serde(rename = "log.analysis.data")]
    LogAnalysis {
        kind: String,
        autopilot: String,
        firmware: String,
        duration_s: f64,
        records: u64,
        messages: u64,
        params: u64,
        flight: LogFlight,
        events: Vec<LogEvent>,
        checks: Vec<LogCheck>,
        notes: Vec<String>,
    },

    /// 机载日志列表（log.remote.list 的应答）。
    #[serde(rename = "log.remote.entries")]
    LogRemoteEntries {
        entries: Vec<LogEntry>,
        /// 收到的条数是否达到飞控报的 num_logs。false = 超时截断，界面要说"不完整"。
        complete: bool,
    },

    /// 日志航迹（log.track 的应答）：抽稀后的 [lat, lon, alt, t_s]。
    ///
    /// 用 4 元数组而不是对象数组：2000 个点 × 4 个字段，对象写法会把帧撑大一倍多，
    /// 而这条帧是在打开日志时随路径一起过来的。
    #[serde(rename = "log.track")]
    LogTrack {
        points: Vec<[f64; 4]>,
        total: u64,
        downsampled: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },

    /// 下载进度（推流，不是应答）。
    #[serde(rename = "log.download.progress")]
    LogDownloadProgress {
        id: u16,
        received: u64,
        total: u64,
        /// starting / running / done / error / cancelled
        state: &'static str,
        /// done 时是落盘文件名，其余为空
        name: String,
        /// error 时是原因
        message: String,
    },

    /// 机载日志删除结果（log.remote.erase 的应答）。
    ///
    /// 删除走 MAVFTP RemoveFile：飞控 ACK 才算删掉，NAK / 超时都必须明说
    /// 「没删掉」，不能让界面把没回应当成已删除。
    #[serde(rename = "log.remote.erased")]
    LogRemoteErased {
        id: u16,
        /// 飞控上的文件路径（/APM/LOGS/00000003.BIN 或 @MAV_LOG/<日期>/<文件>）
        path: String,
        /// true = 飞控 ACK 确认删除；false = 失败（见 message）
        ok: bool,
        /// 失败原因；成功为空串
        message: String,
    },
}

/// 飞行概览的数值部分。
#[derive(Debug, Clone, Serialize)]
pub struct LogFlight {
    pub airborne_s: f64,
    pub max_alt_m: f64,
    pub max_speed_ms: f64,
    pub distance_m: f64,
    pub modes: Vec<LogMode>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogMode {
    pub t_s: f64,
    pub time_us: u64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogEvent {
    pub t_s: f64,
    pub time_us: u64,
    pub level: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogCheck {
    pub id: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_us: Option<u64>,
    pub level: &'static str,
    pub name: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub id: u16,
    pub size: u32,
    /// Unix 秒；0 = 飞控没对时
    pub time_utc: u32,
    pub last: bool,
}

impl Frame {
    /// logparse 的飞行概要 -> log.analysis.data 帧。
    #[cfg(feature = "domain-logtools")]
    pub fn log_analysis(a: &logparse::Analysis) -> Self {
        Frame::LogAnalysis {
            kind: a.kind.as_str().to_string(),
            autopilot: a.autopilot.to_string(),
            firmware: a.firmware.clone(),
            duration_s: a.duration_s,
            records: a.records as u64,
            messages: a.messages as u64,
            params: a.params as u64,
            flight: LogFlight {
                airborne_s: a.flight.airborne_s,
                max_alt_m: a.flight.max_alt_m,
                max_speed_ms: a.flight.max_speed_ms,
                distance_m: a.flight.distance_m,
                modes: a
                    .flight
                    .modes
                    .iter()
                    .map(|m| LogMode {
                        t_s: m.t_s,
                        time_us: m.time_us,
                        name: m.name.clone(),
                    })
                    .collect(),
            },
            events: a
                .events
                .iter()
                .map(|e| LogEvent {
                    t_s: e.t_s,
                    time_us: e.time_us,
                    level: e.level,
                    text: e.text.clone(),
                })
                .collect(),
            checks: a
                .checks
                .iter()
                .map(|c| LogCheck {
                    id: c.id,
                    time_us: c.time_us,
                    level: c.level,
                    name: c.name.clone(),
                    detail: c.detail.clone(),
                })
                .collect(),
            notes: a.notes.clone(),
        }
    }
}

impl Frame {
    /// 序列化成 WS 文本帧。
    ///
    /// 这里的 `expect` 是**唯一**允许的：变体全由基础类型（&'static str / String /
    /// f64 / bool / Option）组成，序列化不可能失败。真失败说明 serde 的实现坏了。
    pub fn to_text(&self) -> String {
        serde_json::to_string(self)
            .expect("control frames contain only primitive types and always serialize")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `type` 字段的值是**跨进程契约**（proto/frames.md + web/src/lib/decode.ts）。
    /// 改名字必须同时改文档与前端，这个测试就是那道门闩。
    #[test]
    fn type_names_are_the_contract() {
        let cases = [
            (Frame::AuthRequired { proto: 1 }, "auth_required"),
            (
                Frame::Error {
                    code: "auth_failed",
                    message: None,
                },
                "error",
            ),
            (
                Frame::Pong {
                    t: 1.0,
                    server_t: 2.0,
                },
                "pong",
            ),
            (
                Frame::Status {
                    link: "connected",
                    endpoint: "tcp:127.0.0.1:5760".into(),
                    mavlink_version: 2,
                    sysid: 1,
                    compid: 1,
                    mode: None,
                },
                "status",
            ),
            (
                Frame::LinkStatus {
                    phase: "connected",
                    endpoint: "serial:COM14:115200".into(),
                    since_s: 1.5,
                    hb_age_s: Some(0.4),
                    vehicle: true,
                    error: String::new(),
                    error_code: String::new(),
                    error_params: serde_json::json!({}),
                    source: "manual",
                    retry_attempt: 0,
                    retry_in_s: None,
                    retry_interval_s: 3.0,
                    probe_done: None,
                    probe_total: None,
                    last_ok: "serial:COM14:115200".into(),
                    recent: vec!["serial:COM14:115200".into()],
                    candidates: Vec::new(),
                },
                "link.status",
            ),
            (
                Frame::LinkSwitching {
                    endpoint: "auto".into(),
                },
                "link.switching",
            ),
            (
                Frame::LinkError {
                    code: "busy",
                    message: "The previous link switch is still in progress".into(),
                },
                "link.error",
            ),
            (Frame::LinkDisconnected, "link.disconnected"),
            (
                Frame::LogRemoteEntries {
                    entries: vec![LogEntry {
                        id: 3,
                        size: 1024,
                        time_utc: 1_700_000_000,
                        last: true,
                    }],
                    complete: true,
                },
                "log.remote.entries",
            ),
            (
                Frame::LogDownloadProgress {
                    id: 3,
                    received: 512,
                    total: 1024,
                    state: "running",
                    name: String::new(),
                    message: String::new(),
                },
                "log.download.progress",
            ),
        ];
        for (frame, want) in cases {
            let v: serde_json::Value = serde_json::from_str(&frame.to_text()).unwrap();
            assert_eq!(v["type"], want, "{}", frame.to_text());
        }
    }

    /// log.analysis.data 的字段集合是跨进程契约：前端 LogAnalysisFrame 一个不能少。
    #[cfg(feature = "domain-logtools")]
    #[test]
    fn log_analysis_shape_matches_frontend_interface() {
        let a = logparse::analysis::Analysis {
            kind: logparse::FileKind::Ulog,
            autopilot: "PX4",
            firmware: "1.14.0".to_string(),
            duration_s: 12.5,
            records: 100,
            messages: 7,
            params: 900,
            flight: logparse::analysis::Flight {
                airborne_s: 5.0,
                max_alt_m: 88.0,
                max_speed_ms: 12.0,
                distance_m: 500.0,
                modes: vec![logparse::analysis::ModeChange {
                    t_s: 0.0,
                    time_us: 4_000_000,
                    name: "MANUAL".to_string(),
                }],
            },
            events: vec![logparse::analysis::EventOut {
                t_s: 1.0,
                time_us: 5_000_000,
                level: "warn",
                text: "x".to_string(),
            }],
            checks: vec![logparse::analysis::Check {
                id: "gps",
                time_us: Some(123),
                level: "info",
                name: "GPS".to_string(),
                detail: "ok".to_string(),
            }],
            notes: vec!["n".to_string()],
        };
        let v: serde_json::Value =
            serde_json::from_str(&Frame::log_analysis(&a).to_text()).unwrap();
        for k in [
            "type",
            "kind",
            "autopilot",
            "firmware",
            "duration_s",
            "records",
            "messages",
            "params",
            "flight",
            "events",
            "checks",
            "notes",
        ] {
            assert!(v.get(k).is_some(), "missing field {k}");
        }
        assert_eq!(v["kind"], "ulog");
        assert_eq!(v["flight"]["modes"][0]["time_us"], 4_000_000);
        assert_eq!(v["events"][0]["time_us"], 5_000_000);
        assert_eq!(v["checks"][0]["id"], "gps");
        assert_eq!(v["checks"][0]["time_us"], 123);
        for k in [
            "airborne_s",
            "max_alt_m",
            "max_speed_ms",
            "distance_m",
            "modes",
        ] {
            assert!(v["flight"].get(k).is_some(), "flight is missing {k}");
        }
    }

    #[test]
    fn link_status_shape_matches_frontend_interface() {
        let f = Frame::LinkStatus {
            phase: "idle",
            endpoint: String::new(),
            since_s: 0.0,
            hb_age_s: None,
            vehicle: false,
            error: String::new(),
            error_code: String::new(),
            error_params: serde_json::json!({}),
            source: "",
            retry_attempt: 0,
            retry_in_s: None,
            retry_interval_s: 3.0,
            probe_done: None,
            probe_total: None,
            last_ok: String::new(),
            recent: Vec::new(),
            candidates: Vec::new(),
        };
        let v: serde_json::Value = serde_json::from_str(&f.to_text()).unwrap();
        // 前端 decode.ts 的 LinkStatusFrame 字段（原有 6 项 + 统一连接管理 9 项 + P2 错误码 2 项 + type）。
        for k in [
            "type",
            "phase",
            "endpoint",
            "since_s",
            "hb_age_s",
            "vehicle",
            "error",
            "error_code",
            "error_params",
            "source",
            "retry_attempt",
            "retry_in_s",
            "retry_interval_s",
            "probe_done",
            "probe_total",
            "last_ok",
            "recent",
            "candidates",
        ] {
            assert!(v.get(k).is_some(), "missing field {k}");
        }
        assert!(
            v["hb_age_s"].is_null(),
            "must be null without a heartbeat, not 0"
        );
        assert!(
            v["retry_in_s"].is_null(),
            "must be null when not waiting to retry"
        );
        assert!(v["probe_done"].is_null() && v["probe_total"].is_null());
        assert_eq!(v.as_object().unwrap().len(), 18);
        assert_eq!(
            v["error_code"], "",
            "error_code is empty when there is no error"
        );
        assert!(v["error_params"].is_object() && v["error_params"].as_object().unwrap().is_empty());
    }

    #[test]
    fn error_message_is_omitted_when_absent() {
        let v: serde_json::Value = serde_json::from_str(
            &Frame::Error {
                code: "not_replay",
                message: None,
            }
            .to_text(),
        )
        .unwrap();
        assert!(
            v.get("message").is_none(),
            "the message key should be absent when not provided"
        );
    }
}
