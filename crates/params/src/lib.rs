//! params crate —— ArduPilot 参数元数据（pdef.xml）索引 + 参数拉取服务（T1-001 / T1-002）。
//!
//! 两个配套但独立的部分：
//!
//! 1. [`ParamIndex`]（T1-001）：把 `data/apm.pdef.xml`（ArduPilot 由 param_parse.py 生成的
//!    官方参数文档，2.8 MB / 6092 条）解析成内存索引，提供 [`ParamIndex::search`] 模糊搜索。
//!    纯 CPU 路径，首次加载 < 200 ms（实测数字见 `crates/params/tests/live_pdef.rs`）。
//! 2. [`ParamService`]（T1-002）：`PARAM_REQUEST_LIST`(id 21) / `PARAM_VALUE`(id 22) /
//!    `PARAM_REQUEST_READ`(id 23) 的上层状态机：超时重传 + 并发窗口。
//!    **与 MAVLink 编解码完全解耦**：只吃 [`IncomingParam`]、吐 [`ParamRequest`]，
//!    因此可以脱网单测，gcsd 侧只需要做一层"消息 <-> 结构体"的搬运。
//!
//! 3. [`ParamsHandle`]（阶段 2 接线）：给 server 的 WS 连接用的只读共享视图
//!    （元数据快照 / 值快照 / 服务端搜索 / 进度 / "重新拉全量"请求位），
//!    与 gcsd 里那个 `&mut` 的 [`ParamService`] 通过 [`ParamsHandle::publish`] 单向同步。
//!
//! 单位与来源：所有字段直接来自 pdef.xml，不做任何单位换算（`units` 字段就是飞控固件里的原始单位，
//! 例如 `Hz` / `m/s` / `centidegree`）。
//!
//! PITFALLS A3 备注：本 crate 不发明批量协议 —— `PARAM_REQUEST_LIST` 本身就是 ArduPilot 官方
//! 的全量拉取方式（飞控收到后连续推送 `PARAM_VALUE`），逐条 `PARAM_REQUEST_READ` 只用作
//! **缺失参数的重传兜底**，且并发窗口限制在 8–16 条。

mod handle;
mod meta;
pub mod meta_update;
mod pdef;
mod px4;
mod service;
mod value;

pub use handle::{
    MetaSource, MetaSourceInfo, ParamValue, ParamsHandle, ParamsProgress, PdefCoverage,
};
pub use meta::{IndexStats, ParamIndex, ParamMeta, ParamRange, UserLevel};
pub use pdef::{load_pdef_file, parse_pdef_str};
pub use px4::{Px4Meta, load_px4_meta_file, parse_px4_meta_str};
pub use service::{
    Clock, FetchConfig, IncomingParam, ManualClock, ParamRequest, ParamService, ParamStage,
    ParamType, SystemClock,
};
pub use value::{decimals_for_increment, format_f32, format_with_increment};

/// 本 crate 的统一错误类型。
#[derive(Debug, thiserror::Error)]
pub enum ParamError {
    /// 读文件失败（路径原样带回，便于报错定位）。
    #[error(
        "{}",
        i18n::tr!("be.fw_log.params.error_io", "path" => path, "source" => source)
    )]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    /// XML 词法/结构错误（来自 quick-xml）。
    #[error("{}", i18n::tr!("be.fw_log.params.error_xml", "detail" => .0))]
    Xml(#[from] quick_xml::Error),
    /// XML 语法合法但不符合 pdef 结构约定。
    #[error("{}", i18n::tr!("be.fw_log.params.error_structure", "detail" => .0))]
    Structure(String),
}
