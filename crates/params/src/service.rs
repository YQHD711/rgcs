//! 参数拉取服务（T1-002）。
//!
//! # 协议（ArduPilot 标准做法，PITFALLS A3 已澄清）
//!
//! 全量拉取**不是**逐条 `PARAM_REQUEST_READ`，而是：
//!
//! 1. GCS 发 **`PARAM_REQUEST_LIST`（MAVLink msg id 21）**；
//! 2. 飞控连续回 **`PARAM_VALUE`（id 22）**，每条带 `param_id` / `param_value` /
//!    `param_type` / `param_index` / `param_count`；
//! 3. 列表阶段结束后（超时仍未收齐），对**缺失的参数**补发 **`PARAM_REQUEST_READ`（id 23）**，
//!    并发窗口 ≤ [`FetchConfig::max_inflight`]（默认 12，规格允许 8–16）。
//!
//! PITFALLS A3 里"逐条请求-应答、不能改批量"针对的是**不要发明私有批量协议**；
//! `PARAM_REQUEST_LIST` 本身就是官方批量机制，可以用。
//!
//! # 为什么本模块不依赖 mav-core
//!
//! 入站数据结构 [`IncomingParam`] 和出站指令 [`ParamRequest`] 都是纯 Rust 值，
//! 与 `mavlink` crate 的消息类型无耦合；gcsd 侧只做一层搬运：
//! `mavlink::common::PARAM_VALUE -> IncomingParam`、`ParamRequest -> 待发送消息`。
//! 由此本模块的全部状态机逻辑可以脱网单测（见文件末尾 tests）。
//!
//! # 时间来源
//!
//! 所有超时都通过 [`Clock`] 取时间：生产用 [`SystemClock`]，测试用 [`ManualClock`]
//! （手动推进毫秒数），因此超时重传逻辑不需要 `sleep`，测试也不会变慢。

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::meta::ParamIndex;
use crate::value::format_with_increment;

/// MAV_PARAM_TYPE_* 的镜像（ArduPilot / MAVLink common.xml）。
///
/// 保留原始类型的原因：`param_value` 统一是 f32，但**整数参数**的语义要靠这里判断
/// （例如位掩码参数只能是整数、枚举参数的 f32 可能是 1.0000001）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamType {
    /// MAV_PARAM_TYPE_UINT8 = 1
    U8,
    /// MAV_PARAM_TYPE_INT8 = 2
    I8,
    /// MAV_PARAM_TYPE_UINT16 = 3
    U16,
    /// MAV_PARAM_TYPE_INT16 = 4
    I16,
    /// MAV_PARAM_TYPE_UINT32 = 5
    U32,
    /// MAV_PARAM_TYPE_INT32 = 6
    I32,
    /// MAV_PARAM_TYPE_UINT64 = 7
    U64,
    /// MAV_PARAM_TYPE_INT64 = 8
    I64,
    /// MAV_PARAM_TYPE_REAL32 = 9
    Real32,
    /// MAV_PARAM_TYPE_REAL64 = 10
    Real64,
    /// 未识别的取值（新固件新增类型时保留原值，不丢信息）
    Other(u8),
}

impl ParamType {
    /// 从 MAVLink 原始 u8 转换。
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => ParamType::U8,
            2 => ParamType::I8,
            3 => ParamType::U16,
            4 => ParamType::I16,
            5 => ParamType::U32,
            6 => ParamType::I32,
            7 => ParamType::U64,
            8 => ParamType::I64,
            9 => ParamType::Real32,
            10 => ParamType::Real64,
            other => ParamType::Other(other),
        }
    }

    /// 转回 MAVLink 原始 u8。
    pub fn as_u8(self) -> u8 {
        match self {
            ParamType::U8 => 1,
            ParamType::I8 => 2,
            ParamType::U16 => 3,
            ParamType::I16 => 4,
            ParamType::U32 => 5,
            ParamType::I32 => 6,
            ParamType::U64 => 7,
            ParamType::I64 => 8,
            ParamType::Real32 => 9,
            ParamType::Real64 => 10,
            ParamType::Other(v) => v,
        }
    }

    /// 是否整型（展示时不应带小数位）。
    pub fn is_integer(self) -> bool {
        !matches!(
            self,
            ParamType::Real32 | ParamType::Real64 | ParamType::Other(_)
        )
    }
}

/// 与 MAVLink 解耦的入站参数值（对应 `PARAM_VALUE`, id 22）。
#[derive(Debug, Clone, PartialEq)]
pub struct IncomingParam {
    /// 参数名（飞控返回的写法，**不带** `ArduCopter:` 前缀，可直接匹配 [`ParamIndex`]）
    pub name: String,
    /// 参数值（MAVLink 原始 f32，展示层按 increment 收敛，见 [`crate::format_with_increment`]）
    pub value: f32,
    /// MAV_PARAM_TYPE_*
    pub param_type: ParamType,
    /// 飞控侧序号（0 .. count-1），重传定位用
    pub index: u16,
    /// 飞控侧参数总数（同一次列表推送里恒定）
    pub count: u16,
}

impl IncomingParam {
    ///
    /// **把 MAVLink 的 f32 载荷按声明类型解码成真实数值。**
    ///
    /// ## 为什么非做不可
    ///
    /// `PARAM_VALUE.param_value` 永远是 float32，但**整数参数是把整数的位模式
    /// 塞进这个 float 里**（MAVLink 的电线格式限制）。直接当 float 读会得到
    /// denormal 垃圾值。
    ///
    /// 真机上抓到的（PX4 1.18）：
    /// ```text
    /// IMU_INTEG_RATE    5.605193857299268e-43   <- 位模式 0x000001F4 = 500
    /// IMU_GYRO_RATEMAX  1.1210387714598537e-42  <- 位模式 0x000003E8 = 1000
    /// ```
    /// 两个都是 int32。界面上一片 `5.6e-43` 这种数字，用户完全无法判断
    /// 「这是 1000 还是 0」，更别说改。
    ///
    /// ArduPilot 用 REAL32 居多所以一直没暴露；**PX4 大量用 INT32**
    /// （IMU_*、SYS_*、COM_* 的枚举位都是），所以接 PX4 时才显形。
    ///
    /// ## 返回 f32 而不是 i64
    /// 调用方（快照、JSON 帧）统一用 f32。整数值在 ±2^24 内 f32 能精确表示，
    /// 而参数值基本都在这个范围内（位掩码最大 32 位会有精度损失，但那种参数
    /// 本来就该按位显示——见 `is_integer_like` 的用途）。
    ///
    /// ## 两家的发法**不一样**（2026-12-13 实测踩到）
    ///
    /// | 飞控 | `param_type` = INT32 时，`param_value` 里放的是什么 |
    /// |---|---|
    /// | PX4 | **整数的位模式**（500 → `f32::from_bits(500)` = 5.6e-43）|
    /// | ArduPilot | **真值**（`BATT_CAPACITY` 就是 3300.0，`STAT_RUNTIME` 就是 496098.0）|
    ///
    /// 只按位模式解（MAVLink 规范的字面意思），ArduPilot 的整数参数会全部变成天文数字：
    /// 界面上 `BATT_CAPACITY = 1162756100 mAh`，而 Mission Planner 显示 3300。
    /// 只按真值解，PX4 又回到 `5.6e-43` 那一片。
    ///
    /// 所以按「载荷本身是不是一个规整的整数」分流：
    ///   * `3300.0` → 是 → 当**真值**用（ArduPilot 的形态）
    ///   * `5.6e-43` → 不是 → 当**位模式**解（PX4 的形态）
    ///
    /// 这条规则不是猜的：位模式解出来的 f32 是 denormal 量级（1e-43），
    /// 而任何真的整数参数都不会长成那样；反过来，一个「整数类型」的参数
    /// 其载荷若已经是规整整数，再按位模式解只会得到 1e9 量级的垃圾。
    /// 两边都不吃亏，且不需要参数通道去猜飞控型号。
    pub fn decoded_value(&self) -> f32 {
        // 载荷本身就是规整整数 → ArduPilot 形态，直接用
        let looks_like_plain_int =
            self.value.is_finite() && self.value.fract() == 0.0 && self.value.abs() < 1.0e9;
        let bits = self.value.to_bits();
        match self.param_type {
            ParamType::U8 if looks_like_plain_int => self.value,
            ParamType::I8 if looks_like_plain_int => self.value,
            ParamType::U16 if looks_like_plain_int => self.value,
            ParamType::I16 if looks_like_plain_int => self.value,
            ParamType::U32 if looks_like_plain_int => self.value,
            ParamType::I32 if looks_like_plain_int => self.value,
            ParamType::U8 => (bits & 0xff) as f32,
            ParamType::I8 => ((bits & 0xff) as u8 as i8) as f32,
            ParamType::U16 => (bits & 0xffff) as f32,
            ParamType::I16 => ((bits & 0xffff) as u16 as i16) as f32,
            ParamType::U32 => bits as f32,
            ParamType::I32 => (bits as i32) as f32,
            // 64 位类型在 f32 载荷里放不下，MAVLink 也没法表达；原样返回
            ParamType::U64 | ParamType::I64 => self.value,
            ParamType::Real32 | ParamType::Real64 | ParamType::Other(_) => self.value,
        }
    }

    /// 这个参数是不是整数语义（位掩码、枚举、计数）。UI 据此决定用不用小数。
    pub fn is_integer_like(&self) -> bool {
        matches!(
            self.param_type,
            ParamType::U8
                | ParamType::I8
                | ParamType::U16
                | ParamType::I16
                | ParamType::U32
                | ParamType::I32
                | ParamType::U64
                | ParamType::I64
        )
    }

    /// 测试/适配层便捷构造：默认 REAL32，index/count 置零。
    pub fn new(name: impl Into<String>, value: f32) -> Self {
        Self {
            name: name.into(),
            value,
            param_type: ParamType::Real32,
            index: 0,
            count: 0,
        }
    }
}

/// 出站请求（gcsd 负责翻译成 MAVLink 消息）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamRequest {
    /// 全量拉取：`PARAM_REQUEST_LIST`（msg id 21）。
    /// `start_index/end_index` 传 `0 / u16::MAX` 表示"全表"（ArduPilot 忽略两端，但按 MAVLink
    /// 约定填满范围最安全）。
    RequestList { start_index: u16, end_index: u16 },
    /// 单条补拉：`PARAM_REQUEST_READ`（msg id 23）。
    ///
    /// - `index >= 0`：ArduPilot 按序号查找，忽略 `name`（此时 `name` 可为空串）；
    /// - `index == -1`：按 `name` 查找（飞控没上报 `param_count` 时的兜底路径）。
    RequestRead { name: String, index: i16 },
}

/// 拉取阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamStage {
    /// 还没开始
    Idle,
    /// 已发 PARAM_REQUEST_LIST，正在等飞控连续推送
    Listing,
    /// 列表阶段超时，正在按缺失项补发 PARAM_REQUEST_READ
    Retrying,
    /// 收齐（或重传次数用尽/长时间无进展，主动收工）
    Done,
}

/// 时间源抽象（毫秒，单调语义即可；只用于超时判断）。
pub trait Clock: Send + Sync {
    /// 当前毫秒时间戳
    fn now_ms(&self) -> u64;
}

/// 生产环境时间源：UNIX 纪元毫秒。
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}

/// 测试用时间源：手动推进，不需要 sleep。
#[derive(Debug, Clone, Default)]
pub struct ManualClock {
    ms: Arc<AtomicU64>,
}

impl ManualClock {
    /// 从 0 ms 开始
    pub fn new() -> Self {
        Self::default()
    }
    /// 直接设置当前时间
    pub fn set(&self, ms: u64) {
        self.ms.store(ms, Ordering::SeqCst);
    }
    /// 前进 `delta` 毫秒
    pub fn advance(&self, delta: u64) {
        self.ms.fetch_add(delta, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.ms.load(Ordering::SeqCst)
    }
}

/// 拉取参数（默认值按 PITFALLS A3 与 PLAN 验收指标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchConfig {
    /// 列表阶段整表超时；重传阶段单条在途超时（毫秒）
    pub timeout_ms: u64,
    /// 同时挂起的 PARAM_REQUEST_READ 上限（规格 8–16，默认 12）
    pub max_inflight: usize,
    /// 同一参数最多重传几次（超过即放弃，防止对不存在的参数死循环）
    pub max_retry_rounds: u8,
}

impl Default for FetchConfig {
    fn default() -> Self {
        Self {
            timeout_ms: 3000,
            max_inflight: 12,
            max_retry_rounds: 5,
        }
    }
}

impl FetchConfig {
    /// 生效的并发窗口（夹到 1..=64，非法配置不会让窗口变 0 而卡死）。
    fn effective_inflight(&self) -> usize {
        self.max_inflight.clamp(1, 64)
    }
}

/// 参数拉取服务：负责"发列表 -> 收值 -> 补拉缺失 -> 报告进度"。
///
/// `meta` 是 `Arc<ParamIndex>`（只读共享，6092 条元数据），
/// `values` 是本次拉取到的值（供 WS 推送 / 对比验收）。
pub struct ParamService {
    /// pdef.xml 元数据索引（只读共享）
    pub meta: Arc<ParamIndex>,
    /// 已收到的参数值：名字 -> f32（协议原始精度，展示请用 [`ParamService::display_value`]）
    pub values: HashMap<String, f32>,
    /// 参数类型：名字 -> MAV_PARAM_TYPE_*
    pub param_types: HashMap<String, ParamType>,
    /// 已收到的飞控序号集合（判定缺失用，比按名字判定更准）
    received: BTreeSet<u16>,
    /// 序号 -> 名字（PARAM_VALUE 回填，补拉时可以带上名字便于日志）
    index_name: HashMap<u16, String>,
    /// 飞控上报的参数总数（0 = 未知）
    declared_count: u16,
    stage: ParamStage,
    /// 列表阶段截止时刻
    list_deadline_ms: u64,
    /// 序号 -> 在途超时时刻
    inflight: HashMap<u16, u64>,
    /// 名字 -> 在途超时时刻（飞控未上报 count 时的兜底路径）
    name_inflight: HashMap<String, u64>,
    /// 序号 -> 已重传次数
    attempts: HashMap<u16, u8>,
    /// 名字 -> 已重传次数
    name_attempts: HashMap<String, u8>,
    /// 最近一次收到新参数的时刻（判断"长时间无进展"）
    last_progress_ms: u64,
    clock: Box<dyn Clock>,
    cfg: FetchConfig,
}

impl ParamService {
    /// 用系统时钟构造。
    pub fn new(meta: Arc<ParamIndex>) -> Self {
        Self::with_clock(meta, Box::new(SystemClock))
    }

    /// 注入时钟（测试用 [`ManualClock`]）。
    pub fn with_clock(meta: Arc<ParamIndex>, clock: Box<dyn Clock>) -> Self {
        Self {
            meta,
            values: HashMap::new(),
            param_types: HashMap::new(),
            received: BTreeSet::new(),
            index_name: HashMap::new(),
            declared_count: 0,
            stage: ParamStage::Idle,
            list_deadline_ms: 0,
            inflight: HashMap::new(),
            name_inflight: HashMap::new(),
            attempts: HashMap::new(),
            name_attempts: HashMap::new(),
            last_progress_ms: 0,
            clock,
            cfg: FetchConfig::default(),
        }
    }

    /// 修改拉取参数（超时、并发窗口、重传次数）。
    pub fn set_config(&mut self, cfg: FetchConfig) {
        self.cfg = cfg;
    }

    /// 当前配置。
    pub fn config(&self) -> FetchConfig {
        self.cfg
    }

    /// 当前阶段。
    pub fn stage(&self) -> ParamStage {
        self.stage
    }

    /// 清空状态并发起全量拉取，返回要发出的请求（通常就是一条 PARAM_REQUEST_LIST）。
    ///
    /// 会清掉上一轮的值：保证 `export_all()` / `progress()` 反映的是**本次**拉取结果。
    pub fn request_all(&mut self) -> Vec<ParamRequest> {
        self.values.clear();
        self.param_types.clear();
        self.received.clear();
        self.index_name.clear();
        self.declared_count = 0;
        self.inflight.clear();
        self.name_inflight.clear();
        self.attempts.clear();
        self.name_attempts.clear();
        let now = self.clock.now_ms();
        self.stage = ParamStage::Listing;
        self.list_deadline_ms = now.saturating_add(self.cfg.timeout_ms);
        self.last_progress_ms = now;
        vec![ParamRequest::RequestList {
            start_index: 0,
            end_index: u16::MAX,
        }]
    }

    /// 慢链路（BLE）专用的全量拉取入口。
    ///
    /// 与 [`ParamService::request_all`] 的区别只有第一条请求：不发
    /// `PARAM_REQUEST_LIST`，而是发一条 `PARAM_REQUEST_READ(index=0)`。
    /// PX4 收到列表请求会一口气把整张表吐出来（真机 T10 上实测 ~150 msg/s、
    /// ~5.7 KB/s），BLE 窄带会被打满，ATTITUDE 掉到个位数 Hz、心跳成片丢。
    /// 单读 index 0 的应答里带 `param_count`，拿到总数后到 `bootstrap_wait_ms`
    /// 就转入本来已有的逐条补发状态机，由 `FetchConfig::max_inflight` 限流。
    ///
    /// 只适用于能正确在一个 `PARAM_VALUE` 里填 `param_count` 的飞控（PX4/ArduPilot 都是）。
    pub fn request_all_paced(&mut self, bootstrap_wait_ms: u64) -> Vec<ParamRequest> {
        let mut out = self.request_all();
        self.list_deadline_ms = self
            .clock
            .now_ms()
            .saturating_add(bootstrap_wait_ms.min(self.cfg.timeout_ms));
        out[0] = ParamRequest::RequestRead {
            name: String::new(),
            index: 0,
        };
        out
    }

    /// 收到一条 PARAM_VALUE（gcsd 收到消息后调用）。
    pub fn on_param_value(&mut self, msg: IncomingParam) {
        let IncomingParam {
            name,
            value,
            param_type,
            index,
            count,
        } = msg;
        self.values.insert(name.clone(), value);
        self.param_types.insert(name.clone(), param_type);
        // 注意：ArduPilot 对"单条读取"（PARAM_REQUEST_READ）的应答里 param_index 填的是
        // 0xFFFF（即 -1，表示"本次不是列表推送"）。这种帧不能进序号集合，否则会污染
        // "已收序号"从而让缺失判定失效 —— 只按名字记账。
        if index != u16::MAX {
            self.received.insert(index);
            self.index_name.insert(index, name.clone());
        }
        if count > self.declared_count {
            self.declared_count = count;
        }
        // 该条已回应：从在途表移除（无论它是列表推送还是我们主动补拉的）
        if index != u16::MAX {
            self.inflight.remove(&index);
        }
        self.name_inflight.remove(&name);

        let now = self.clock.now_ms();
        self.last_progress_ms = now;
        if self.stage == ParamStage::Idle {
            // 没调 request_all 就收到推送（对端主动推）：按列表阶段跟踪
            self.stage = ParamStage::Listing;
            self.list_deadline_ms = now.saturating_add(self.cfg.timeout_ms);
        }
        if self.is_complete() {
            self.stage = ParamStage::Done;
            self.inflight.clear();
            self.name_inflight.clear();
        }
    }

    /// 进度：`(已收条数, 期望条数)`。
    ///
    /// 期望条数优先用飞控上报的 `param_count`（真实存在于飞控上的参数数量）；
    /// 飞控没上报时退回 pdef 元数据条数（偏大，只用于显示）。
    pub fn progress(&self) -> (usize, usize) {
        (self.received.len(), self.target_count())
    }

    /// 是否已收齐。
    pub fn is_complete(&self) -> bool {
        if self.declared_count > 0 {
            self.received.len() >= usize::from(self.declared_count)
        } else if self.meta.is_empty() {
            false
        } else {
            // 兜底：飞控没给 count 时只能按 pdef 名字判定（ArduPilot 一定会给 count，
            // 这条路径只服务老固件/简化实现）
            self.meta.iter().all(|m| self.values.contains_key(&m.name))
        }
    }

    /// 飞控上报的参数总数（0 = 还没收到任何 `PARAM_VALUE`，未知）。
    ///
    /// 与 [`ParamService::target_count`] 的区别：后者在未知时会退回 pdef 条数
    /// （6092/5855 这类数量级），适合做"进度分母"展示，但**不适合直接发给前端**——
    /// 那会让 UI 先显示一个错的 5855，再跳回真实的 1370。
    pub fn declared_count(&self) -> u16 {
        self.declared_count
    }

    /// 期望条数。
    pub fn target_count(&self) -> usize {
        if self.declared_count > 0 {
            usize::from(self.declared_count)
        } else {
            self.meta.len()
        }
    }

    /// 尚未收到的飞控序号（升序）。
    pub fn missing_indices(&self) -> Vec<u16> {
        if self.declared_count == 0 {
            return Vec::new();
        }
        (0..self.declared_count)
            .filter(|i| !self.received.contains(i))
            .collect()
    }

    /// 尚未收到的参数名（按 pdef 名字比对，供日志/报表；不影响重传策略）。
    pub fn missing_names(&self) -> Vec<&str> {
        self.meta
            .iter()
            .filter(|m| !self.values.contains_key(&m.name))
            .map(|m| m.name.as_str())
            .collect()
    }

    /// 用当前时钟推进状态机，返回本次应发出的请求（可能为空）。
    ///
    /// 调用方节奏建议：每收到一个 MAVLink 帧 / 每 100 ms 调一次，把返回的
    /// [`ParamRequest`] 翻译成消息发出去。
    pub fn poll(&mut self) -> Vec<ParamRequest> {
        let now = self.clock.now_ms();
        self.poll_at(now)
    }

    /// [`ParamService::poll`] 的显式时间版本（测试直接给时间戳）。
    pub fn poll_at(&mut self, now_ms: u64) -> Vec<ParamRequest> {
        let mut out = Vec::new();
        if matches!(self.stage, ParamStage::Idle | ParamStage::Done) {
            return out;
        }

        if self.stage == ParamStage::Listing {
            if now_ms < self.list_deadline_ms {
                return out;
            }
            // 列表阶段超时：转入补拉
            self.stage = ParamStage::Retrying;
            self.last_progress_ms = now_ms;
        }

        // 回收已超时的在途请求（未回应的允许下一轮重发）
        let expired: Vec<u16> = self
            .inflight
            .iter()
            .filter(|(_, deadline)| **deadline <= now_ms)
            .map(|(idx, _)| *idx)
            .collect();
        for idx in expired {
            self.inflight.remove(&idx);
        }
        let expired_names: Vec<String> = self
            .name_inflight
            .iter()
            .filter(|(_, deadline)| **deadline <= now_ms)
            .map(|(name, _)| name.clone())
            .collect();
        for name in expired_names {
            self.name_inflight.remove(&name);
        }

        if self.is_complete() {
            self.stage = ParamStage::Done;
            self.inflight.clear();
            self.name_inflight.clear();
            return out;
        }

        // 长时间无任何进展：放弃（(max_retry_rounds+1) 个超时周期）
        let stall_ms = self
            .cfg
            .timeout_ms
            .saturating_mul(u64::from(self.cfg.max_retry_rounds) + 1);
        if now_ms.saturating_sub(self.last_progress_ms) > stall_ms {
            self.stage = ParamStage::Done;
            self.inflight.clear();
            self.name_inflight.clear();
            return out;
        }

        let window = self.cfg.effective_inflight();
        if self.declared_count > 0 {
            for idx in 0..self.declared_count {
                if self.received.contains(&idx) || self.inflight.contains_key(&idx) {
                    continue;
                }
                let used = self.attempts.get(&idx).copied().unwrap_or(0);
                if used >= self.cfg.max_retry_rounds {
                    continue;
                }
                if self.inflight.len() >= window {
                    break;
                }
                self.attempts.insert(idx, used + 1);
                let name = self.index_name.get(&idx).cloned().unwrap_or_default();
                out.push(ParamRequest::RequestRead {
                    name,
                    index: idx as i16,
                });
                self.inflight
                    .insert(idx, now_ms.saturating_add(self.cfg.timeout_ms));
            }
        } else {
            // 未知 count：按 pdef 名字补拉（每个请求 index = -1，按名字查）
            for meta in self.meta.iter() {
                if self.values.contains_key(&meta.name)
                    || self.name_inflight.contains_key(&meta.name)
                {
                    continue;
                }
                let used = self.name_attempts.get(&meta.name).copied().unwrap_or(0);
                if used >= self.cfg.max_retry_rounds {
                    continue;
                }
                if self.name_inflight.len() >= window {
                    break;
                }
                self.name_attempts.insert(meta.name.clone(), used + 1);
                out.push(ParamRequest::RequestRead {
                    name: meta.name.clone(),
                    index: -1,
                });
                self.name_inflight.insert(
                    meta.name.clone(),
                    now_ms.saturating_add(self.cfg.timeout_ms),
                );
            }
        }

        // 没有可发的、也没有在途的：收工（缺失项都已超过重传上限）
        if out.is_empty() && self.inflight.is_empty() && self.name_inflight.is_empty() {
            self.stage = ParamStage::Done;
        }
        out
    }

    /// 导出全部已收到的参数（按名字排序），供对比验收。
    pub fn export_all(&self) -> Vec<(String, f32)> {
        let mut out: Vec<(String, f32)> =
            self.values.iter().map(|(k, v)| (k.clone(), *v)).collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// 展示层格式化：按 pdef 的 increment 决定有效位（见 [`crate::format_with_increment`]）。
    pub fn display_value(&self, name: &str) -> Option<String> {
        let v = *self.values.get(name)?;
        let inc = self.meta.get(name).and_then(|m| m.increment);
        Some(format_with_increment(v, inc))
    }

    /// 枚举参数的值含义（值对不上任何 `<value code>` 时返回 None）。
    pub fn enum_label(&self, name: &str) -> Option<&str> {
        let v = f64::from(*self.values.get(name)?);
        let meta = self.meta.get(name)?;
        meta.values
            .iter()
            .find(|(code, _)| (code - v).abs() < 1e-6)
            .map(|(_, text)| text.as_str())
    }
}

impl std::fmt::Debug for ParamService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParamService")
            .field("values", &self.values.len())
            .field("received", &self.received.len())
            .field("declared_count", &self.declared_count)
            .field("stage", &self.stage)
            .field("inflight", &self.inflight.len())
            .field("attempts_mean", &self.attempts.len())
            .finish()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// **ArduPilot 的形态**：param_type 报 INT32，但载荷是**真值**。
    ///
    /// 实测（ArduCopter 4.7.2）：`BATT_CAPACITY` 显示成 1162756100 mAh
    /// （那是 3300.0f32 的位模式），而 Mission Planner 显示 3300。
    /// `STAT_RUNTIME` 的原始载荷是 496098.0（秒），位模式解释会变成 1.2e9。
    #[test]
    fn decodes_ardupilot_int32_param_sent_as_plain_value() {
        let p = IncomingParam {
            name: "BATT_CAPACITY".into(),
            value: 3300.0,
            param_type: ParamType::I32,
            index: 0,
            count: 1,
        };
        assert_eq!(
            p.decoded_value(),
            3300.0,
            "ArduPilot integer parameters are plain values, not bit patterns"
        );
    }

    /// 零值两条路都对（位模式 0 == 真值 0），别把它判成畸形数据。
    #[test]
    fn decodes_zero_of_integer_type() {
        let p = IncomingParam {
            name: "SERIAL1_BAUD".into(),
            value: 0.0,
            param_type: ParamType::I32,
            index: 0,
            count: 1,
        };
        assert_eq!(p.decoded_value(), 0.0);
    }

    /// 真机实测：PX4 的 int32 参数把 500 的位模式塞进 f32 载荷，
    /// 直接读会得到 5.6e-43。解码后必须回到 500。
    #[test]
    fn decodes_px4_int32_param() {
        let p = IncomingParam {
            name: "IMU_INTEG_RATE".into(),
            value: f32::from_bits(500),
            param_type: ParamType::I32,
            index: 0,
            count: 1,
        };
        assert_eq!(p.decoded_value(), 500.0);
        assert!(p.is_integer_like());
    }

    #[test]
    fn decodes_gyro_ratemax() {
        let p = IncomingParam {
            name: "IMU_GYRO_RATEMAX".into(),
            value: f32::from_bits(1000),
            param_type: ParamType::I32,
            index: 0,
            count: 1,
        };
        assert_eq!(p.decoded_value(), 1000.0);
    }

    #[test]
    fn real32_passes_through() {
        let p = IncomingParam {
            name: "MC_ROLLRATE_P".into(),
            value: 0.15,
            param_type: ParamType::Real32,
            index: 0,
            count: 1,
        };
        assert!((p.decoded_value() - 0.15).abs() < 1e-6);
        assert!(!p.is_integer_like());
    }

    #[test]
    fn negative_int16_decodes_with_sign() {
        let p = IncomingParam {
            name: "TRIMM".into(),
            value: f32::from_bits((-100i32 as u32) & 0xffff),
            param_type: ParamType::I16,
            index: 0,
            count: 1,
        };
        assert_eq!(p.decoded_value(), -100.0);
    }

    #[test]
    fn uint8_masks_high_bits() {
        let p = IncomingParam {
            name: "X".into(),
            value: f32::from_bits(0x1234_5678),
            param_type: ParamType::U8,
            index: 0,
            count: 1,
        };
        assert_eq!(p.decoded_value(), 0x78 as f32);
    }
}
