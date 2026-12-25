//! 跨任务的参数共享视图（阶段 2 接线用）。
//!
//! 分工：
//! * **gcsd 的链路任务**拥有 [`crate::ParamService`]（有状态机、要发请求），
//!   每收到一条 `PARAM_VALUE` 就 [`ParamsHandle::publish`] 一次；
//! * **server 的 WS 连接**只持有 [`ParamsHandle`]（`Clone` + `Send + Sync`，`Arc` 内部），
//!   读取元数据/快照/搜索结果，并可用 [`ParamsHandle::request_all`] 请求 gcsd 重新拉全量。
//!
//! 为什么不是直接把 `ParamService` 塞进 `Arc<Mutex<..>>`：
//! [`crate::ParamService`] 的 `poll`/`on_param_value` 都是 `&mut self`，锁在链路任务与
//! WS 任务之间来回抖动没有收益；这里只共享**只读快照 + 三个原子量 + 一个请求位**，
//! 读写都不需要 `await`，WS 侧永远不会被链路侧阻塞。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::meta::{ParamIndex, ParamMeta};
use crate::service::{IncomingParam, ParamStage, ParamType};

/// [`PdefCoverage`] 里每个采样列表最多给几个参数名。
///
/// 5 个足够让界面说清「是哪些参数」（例如全是 `WPNAV_*` 或全是 `PSC_NE_*`），
/// 又不至于把这条 1 Hz 的帧撑大。要全量清单可以走 `params.search`。
const COVERAGE_SAMPLES: usize = 5;

/// 一条参数的当前值（= `PARAM_VALUE` 的内容）。
#[derive(Debug, Clone, PartialEq)]
pub struct ParamValue {
    /// 参数名（飞控写法，无机型前缀）
    pub name: String,
    /// 值（MAVLink 原始 f32）
    pub value: f64,
    /// MAV_PARAM_TYPE_*
    pub param_type: ParamType,
    /// 飞控侧序号（单条读取时为 0xFFFF = -1）
    pub index: u16,
    /// 飞控侧参数总数
    pub count: u16,
}

/// 拉取进度快照。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParamsProgress {
    /// 已收到条数
    pub received: usize,
    /// 期望条数（飞控上报的 count；未知时退回 pdef 条数）
    pub total: usize,
    /// 阶段
    pub stage: ParamStage,
}

impl ParamsProgress {
    /// 协议里的 stage 字符串（`proto/params.md` §2：idle | fetching | retrying | done）。
    ///
    /// **Idle 必须单独映射成 "idle"**，不能并进 fetching：
    /// 契约第 44 行专门写了「别把 idle 映射成 fetching」——
    /// 否则从未拉取时前端会显示「正在拉取 0/0」，看起来在动其实什么都没发生。
    pub fn stage_str(&self) -> &'static str {
        match self.stage {
            ParamStage::Idle => "idle",
            ParamStage::Listing => "fetching",
            ParamStage::Retrying => "retrying",
            ParamStage::Done => "done",
        }
    }
}

/// pdef 元数据与**飞控实际参数表**的匹配度。
///
/// # 为什么需要这个统计
///
/// 仓库里的 `data/apm.pdef.xml` 来自某个具体固件版本的参数文档（实测是 ArduCopter 4.5
/// 一代，4691 条）。而飞控可能是更新的固件：SITL 实测 ArduCopter 4.7.2 只有 1351 条参数，
/// `PSC_POSXY_P` / `PSC_VELXY_*` 这套旧名被 `PSC_NE_*` / `PSC_D_*` 取代，`WPNAV_*` 整组移除
/// 换成 `LOIT_*`。结果是参数面板上：
///
/// * 旧固件有、新固件没有的参数 -> 面板显示但写不进去（飞控不认识这个名字）；
/// * 新固件新增的参数 -> 面板只能显示裸名字（没有人类名/单位/范围/枚举）。
///
/// **我们无法凭空造出新固件的 pdef**（那是要重新生成的官方文档，猜不出来），
/// 所以这里不去「修」它，而是把**匹配程度**如实算出来交给界面：
/// 界面据此告诉用户「元数据是旧版」，而不是假装一切都好。
///
/// 字段里飞控（fw）与 pdef 两个视角的分母不同，容易混，所以两个都给出：
///
/// * `fw_count` = 飞控实际参数条数（收到多少个不同名字的 `PARAM_VALUE`）；
/// * `matched` = 其中在 pdef 里查得到元数据的条数；
/// * `missing_meta` = 飞控有、pdef 没有（新固件新增参数）；
/// * `pdef_total` = pdef 里有多少条；
/// * `pdef_stale` = pdef 有、飞控没有（旧版残留，等于 `pdef_total - matched`）。
#[derive(Debug, Clone, PartialEq)]
pub struct PdefCoverage {
    /// 飞控实际参数条数（一个都没拉到时是 0，此时 `ratio` 无意义）
    pub fw_count: usize,
    /// 其中在 pdef 里有元数据的条数
    pub matched: usize,
    /// 飞控有、pdef 没有的条数（缺人类名/单位/范围/枚举）
    pub missing_meta: usize,
    /// pdef 元数据总条数
    pub pdef_total: usize,
    /// pdef 有、飞控没有的条数（旧版残留）
    pub pdef_stale: usize,
    /// `matched / fw_count`，范围 0..=1；`fw_count == 0` 时为 0.0
    pub ratio: f32,
    /// 缺元数据的参数名（按字典序取前 `COVERAGE_SAMPLES` 个，界面举例用）
    pub missing_samples: Vec<String>,
    /// 旧版残留的参数名（按字典序取前 `COVERAGE_SAMPLES` 个）
    pub stale_samples: Vec<String>,
}

impl PdefCoverage {
    /// 覆盖率是否低到该提示用户（阈值由调用方给，界面用 0.8）。
    ///
    /// **`fw_count == 0` 一律返回 false**：一个参数都没拉到时谈不上覆盖率，
    /// 这时候报「覆盖率 0%」是假的——真实情况是「还不知道」。
    pub fn is_below(&self, threshold: f32) -> bool {
        self.fw_count > 0 && self.ratio < threshold
    }
}

/// 参数元数据的来源。
///
/// 两个固件的参数表**是两份完全不同的文件**：
///   ArduPilot  `data/apm.pdef.xml`（pdef 格式）
///   PX4        `data/px4-parameters.xml`（v3 格式，与 QGC 用的是同一份）
///
/// 名字有重叠（实测 48 个），但语义不同，所以**按固件选，不合并**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaSource {
    /// ArduPilot pdef
    ArduPilot,
    /// PX4 parameters.xml
    Px4,
}

/// 一份元数据源的描述（给 `params.meta-source` 帧用）。
#[derive(Debug, Clone)]
pub struct MetaSourceInfo {
    /// 来源名（`ArduPilot pdef` / `PX4 parameters.xml`）
    pub label: String,
    /// 版本（PX4 有；pdef 文件里没写版本，给空串）
    pub version: String,
    /// 参数条数
    pub count: usize,
    /// 文件路径（展示用，便于用户确认自己在用哪一份）
    pub path: String,
}

struct Inner {
    meta: Arc<ParamIndex>,
    /// PX4 的元数据（没加载就是 None）。
    ///
    /// **存两份而不是按固件加载一次**：固件识别发生在链路建立之后，
    /// 而元数据在启动时就加载好了；等到知道固件再回头加载要多一次文件 IO。
    px4: Option<Arc<ParamIndex>>,
    /// 当前该用哪份（由 `set_meta_source` 设置，默认 ArduPilot）
    source: AtomicU8,
    /// 两份来源的描述（ArduPilot 在前）
    pdef_path: String,
    px4_path: String,
    px4_version: String,
    values: Mutex<HashMap<String, ParamValue>>,
    received: AtomicU64,
    total: AtomicU64,
    /// 0 = Idle, 1 = Listing, 2 = Retrying, 3 = Done
    stage: AtomicU8,
    /// WS 侧请求"重新拉全量"，由链路任务消费（一次性）
    fetch_req: AtomicBool,
    /// 累计请求次数（仅用于日志/统计）
    fetch_seq: AtomicU32,
    /// 最近一次收到 `PARAM_VALUE` 的 wall-clock 时刻（epoch ms；0 = 从未收到过）。
    ///
    /// 为什么单独存：`received/total/stage` 只能说明「进度」，说不清「值是什么时候的」。
    /// 链路重连后旧值仍保留在表里（reset_for_new_link 不清表），要判断这些值是不是
    /// 上一次链路留下的 stale 值，只能靠这个时间戳。`clear_values()` 清表时归零。
    last_value_at_ms: AtomicU64,
    /// 链路已关闭（pump 退出/断链），当前 values/stage 不再代表在线飞控。
    ///
    /// 断链时**不清值**（同一台飞控重连时界面不闪空白）；只标记不可信，
    /// 由消费方（如 agent_bridge 的 `param_state`）把它归为 stale。
    /// 新链路建立时 `reset_for_new_link()` / 换机时 `clear_values()` 清除。
    link_down: AtomicBool,
}

fn stage_to_u8(s: ParamStage) -> u8 {
    match s {
        ParamStage::Idle => 0,
        ParamStage::Listing => 1,
        ParamStage::Retrying => 2,
        ParamStage::Done => 3,
    }
}

fn stage_from_u8(v: u8) -> ParamStage {
    match v {
        1 => ParamStage::Listing,
        2 => ParamStage::Retrying,
        3 => ParamStage::Done,
        _ => ParamStage::Idle,
    }
}

/// 参数共享句柄（`Clone` 廉价，内部 `Arc`）。
#[derive(Clone)]
pub struct ParamsHandle {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for ParamsHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let p = self.progress();
        f.debug_struct("ParamsHandle")
            .field("meta", &self.inner.meta.len())
            .field("received", &p.received)
            .field("total", &p.total)
            .field("stage", &p.stage)
            .finish()
    }
}

impl ParamsHandle {
    /// 用 pdef 索引建句柄（gcsd 启动时建一次，然后 clone 给链路任务与 server）。
    pub fn new(meta: Arc<ParamIndex>) -> Self {
        Self::with_px4(meta, None, String::new(), String::new())
    }

    ///
    /// 同时带上一份 PX4 元数据。
    ///
    /// `pdef_path` / `px4_path` 只用于展示（`params.meta-source` 帧），
    /// 让用户能确认自己手上用的是哪两份文件。
    pub fn with_px4(
        meta: Arc<ParamIndex>,
        px4: Option<Arc<ParamIndex>>,
        pdef_path: String,
        px4_version: String,
    ) -> Self {
        let px4_path = if px4.is_some() {
            "data/px4-parameters.xml".to_string()
        } else {
            String::new()
        };
        Self {
            inner: Arc::new(Inner {
                meta,
                px4,
                source: AtomicU8::new(0),
                pdef_path,
                px4_path,
                px4_version,
                values: Mutex::new(HashMap::new()),
                received: AtomicU64::new(0),
                total: AtomicU64::new(0),
                stage: AtomicU8::new(0),
                fetch_req: AtomicBool::new(false),
                fetch_seq: AtomicU32::new(0),
                last_value_at_ms: AtomicU64::new(0),
                link_down: AtomicBool::new(false),
            }),
        }
    }

    /// 切换元数据来源（固件识别出来后调用）。0 = ArduPilot，12 = PX4。
    ///
    /// 没有 PX4 元数据时**不切换**——宁可用错的元数据（至少名字能对上）
    /// 也不要什么都不给。
    pub fn set_autopilot(&self, autopilot: u8) {
        let want = if autopilot == 12 && self.inner.px4.is_some() {
            1u8
        } else {
            0u8
        };
        self.inner.source.store(want, Ordering::Relaxed);
    }

    /// 当前生效的元数据索引。
    fn active_meta(&self) -> &Arc<ParamIndex> {
        if self.inner.source.load(Ordering::Relaxed) == 1
            && let Some(px4) = &self.inner.px4
        {
            return px4;
        }
        &self.inner.meta
    }

    /// 当前元数据来源的描述（`params.meta-source` 帧）。
    pub fn meta_source(&self) -> MetaSourceInfo {
        let px4 = self.inner.source.load(Ordering::Relaxed) == 1;
        if px4 && self.inner.px4.is_some() {
            MetaSourceInfo {
                label: "PX4 parameters.xml".into(),
                version: self.inner.px4_version.clone(),
                count: self.inner.px4.as_ref().map(|p| p.len()).unwrap_or(0),
                path: self.inner.px4_path.clone(),
            }
        } else {
            MetaSourceInfo {
                label: "ArduPilot pdef".into(),
                // pdef 文件里没有版本号，只有参数定义
                version: String::new(),
                count: self.inner.meta.len(),
                path: self.inner.pdef_path.clone(),
            }
        }
    }

    /// 元数据索引（`Arc` 克隆，零拷贝）。**返回当前生效的那份**（按固件）。
    pub fn snapshot_meta(&self) -> Arc<ParamIndex> {
        self.active_meta().clone()
    }

    /// 服务端搜索（`proto/params.md` §3.5：搜索在服务端做）。
    ///
    /// 返回克隆的元数据条目：单次最多 `limit` 条（调用方限制 ≤200），克隆成本可接受。
    ///
    /// ## 两份数据源合并
    ///
    /// 第一版只搜 `self.inner.meta`（`data/apm.pdef.xml`，**ArduPilot 的参数定义**）。
    /// 接 PX4 后搜什么都搜不到——PX4 的参数一个都不在 pdef 里，
    /// 面板上搜 `BAT1` 会返回一堆 ArduPilot 的无关结果。
    ///
    /// 现在**以飞控实际报上来的快照为准**，pdef 只用来补元数据：
    /// - 快照里有、pdef 里也有 -> 用 pdef 的那份（有单位/范围/枚举）
    /// - 快照里有、pdef 里没有 -> 造一条只有名字的（PX4 的全部属于这类）
    /// - 快照里没有、pdef 里有 -> ArduPilot 下仍然列出来（有些参数飞控没发全）
    ///
    /// 排序：名字前缀优先，其次名字子串，同档按字典序。
    pub fn search(&self, q: &str, limit: usize) -> Vec<ParamMeta> {
        if limit == 0 {
            return Vec::new();
        }
        let ql = q.trim().to_lowercase();

        // 当前固件那份元数据的命中（可能带完整元数据）
        let mut out: Vec<ParamMeta> = self
            .active_meta()
            .search(q, limit)
            .into_iter()
            .cloned()
            .collect();
        let mut seen: std::collections::HashSet<String> =
            out.iter().map(|m| m.name.clone()).collect();

        // 快照里独有的（PX4 的参数全在这一支）
        let guard = match self.inner.values.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut extra: Vec<String> = guard
            .keys()
            .filter(|n| !seen.contains(*n))
            .filter(|n| ql.is_empty() || n.to_lowercase().contains(ql.as_str()))
            .cloned()
            .collect();
        drop(guard);
        extra.sort();
        for n in extra {
            if out.len() >= limit {
                break;
            }
            seen.insert(n.clone());
            out.push(bare_meta(&n));
        }

        out.truncate(limit);
        out
    }

    /// 当前值快照（按名字排序，保证可复现）。
    pub fn snapshot_values(&self) -> Vec<ParamValue> {
        let guard = match self.inner.values.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut out: Vec<ParamValue> = guard.values().cloned().collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// 进度快照。
    pub fn progress(&self) -> ParamsProgress {
        ParamsProgress {
            received: self.inner.received.load(Ordering::Relaxed) as usize,
            total: self.inner.total.load(Ordering::Relaxed) as usize,
            stage: stage_from_u8(self.inner.stage.load(Ordering::Relaxed)),
        }
    }

    /// 是否还需要（重新）拉全量 —— WS 收到 `params.list` 时用它决定要不要触发拉取。
    pub fn requires_all(&self) -> bool {
        let p = self.progress();
        !(p.received > 0 && p.total > 0 && p.received >= p.total && p.stage == ParamStage::Done)
    }

    /// 当前是否正在拉取（列表阶段 / 重传阶段）。
    ///
    /// 调用方（server）在 `params.list` 里据此**避免重复触发**：
    /// 已经在拉了就别让飞控把列表从头再推一遍。
    pub fn fetching(&self) -> bool {
        matches!(
            self.progress().stage,
            ParamStage::Listing | ParamStage::Retrying
        )
    }

    /// 请求链路任务重新拉全量（幂等：多次调用只算一次）。
    pub fn request_all(&self) {
        self.inner.fetch_seq.fetch_add(1, Ordering::Relaxed);
        self.inner.fetch_req.store(true, Ordering::Release);
    }

    /// 链路任务侧：取出并清除"重新拉全量"请求位。
    pub fn take_fetch_request(&self) -> bool {
        self.inner.fetch_req.swap(false, Ordering::AcqRel)
    }

    /// 累计被请求次数（日志用）。
    pub fn fetch_requests(&self) -> u32 {
        self.inner.fetch_seq.load(Ordering::Relaxed)
    }

    /// 最近一次收到 `PARAM_VALUE` 的 epoch 毫秒；0 = 从未收到过值。
    ///
    /// 注意：`reset_for_new_link()` **不会**清零它 —— 新链路还没收到新值时，
    /// 旧值仍在表里，这个旧时间戳正是判定 `stale` 的依据。
    pub fn last_values_at_ms(&self) -> u64 {
        self.inner.last_value_at_ms.load(Ordering::Relaxed)
    }

    /// 链路任务侧：收到一条 `PARAM_VALUE` 后调用。
    pub fn publish(&self, p: IncomingParam) {
        let decoded = f64::from(p.decoded_value());
        self.publish_decoded(p, decoded);
    }

    pub fn publish_decoded(&self, p: IncomingParam, decoded: f64) {
        let mut guard = match self.inner.values.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        //
        // **必须用 `decoded_value()` 而不是 `p.value`**：
        // 整数参数（PX4 上大量存在）的 f32 载荷其实是整数位模式，
        // 直接存 f32 会让界面显示 `5.6e-43`（实测 IMU_INTEG_RATE=500 变成这样）。
        guard.insert(
            p.name.clone(),
            ParamValue {
                name: p.name,
                value: decoded,
                param_type: p.param_type,
                index: p.index,
                count: p.count,
            },
        );
        self.inner
            .received
            .store(guard.len() as u64, Ordering::Relaxed);
        if let Some(max_count) = guard.values().map(|v| v.count).max() {
            self.inner
                .total
                .fetch_max(u64::from(max_count), Ordering::Relaxed);
        }
        // 最近一次「真的收到值」的墙钟时刻（0 保留给「从未收到」）。
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
            .max(1);
        self.inner.last_value_at_ms.store(now_ms, Ordering::Relaxed);
    }

    /// 新链路建立时调用：把进度状态复位成 `Idle`。
    ///
    /// **为什么必须有**：链路断开时，参数服务会因为长时间收不到 PARAM_VALUE
    /// 从 `Listing` 转成 `Retrying`，这个状态被 handle 记住了。重连后新链路的
    /// 状态机是全新的 `Idle`，但 `fetching()` 读的是 handle 的**旧缓存**，
    /// 于是自动拉取会误判成「已经在拉了」而跳过 —— 表现为**重连后不重新拉参数**，
    /// 界面上显示的还是上一次的旧值。实测过：SITL 重启后 gcsd 日志出现
    /// `参数拉取已由客户端触发，跳过自动拉取`，然后一直没有新的 `参数拉取结束`。
    pub fn reset_for_new_link(&self) {
        self.inner.received.store(0, Ordering::Relaxed);
        self.inner.total.store(0, Ordering::Relaxed);
        self.inner
            .stage
            .store(stage_to_u8(ParamStage::Idle), Ordering::Relaxed);
        // 新链路已建立：清掉上一条链路留下的“已断开”标记。
        self.inner.link_down.store(false, Ordering::Release);
        // 遗留的「重新拉取」请求位也要清掉。否则新链路的第一个 tick 会先消费
        // 这个陈旧请求（把状态机推到 Listing），紧接着 autofetch 看到 Listing
        // 就跳过 —— 结果偏偏是没有重新拉。
        // 诊断日志实测：第二次建链时 ticks=0 stage=Listing cached=Listing。
        self.inner.fetch_req.store(false, Ordering::Release);
        // 刻意**不清** last_value_at_ms：旧值仍在表里，链路重建后到新值到达前
        // 它们就是 stale；清掉时间戳会让调用方误以为「从未有过值」。
    }

    /// 链路切到**另一台飞控**时清空参数值表。
    ///
    /// 为什么不能只靠 [`ParamsHandle::reset_for_new_link`]：那个方法只复位进度
    /// （`received`/`total`/`stage`），参数值本身是刻意保留的 —— 注释里写的
    /// 「值由 handle 保留到新链路覆盖」，在**同一台飞控掉线重连**时是对的：
    /// 界面不会闪空白，重连后新值逐条覆盖。
    ///
    /// 但换飞控时这条假设不成立：新飞控不会发旧飞控的参数，覆盖不掉的旧值就
    /// 永远留在表里。实测（2026-12-14）：ArduCopter SITL(`tcp:`) 切到 PX4 真机
    /// (`serial:`) 后，参数表里同时存在 `FRAME_CLASS`/`FRAME_TYPE`/`SERVO1_FUNCTION`
    /// （ArduPilot）与 `SYS_AUTOSTART`/`CA_ROTOR_COUNT`/`COM_FLTMODE1`（PX4），
    /// 2503 条里 1304 条是上一台的残留 —— 覆盖率 48%、满屏「暂无参数说明」，
    /// 而且「重新拉取」按钮也清不掉（它只置 `fetch_req` 标志位），只有重启进程才行。
    ///
    /// 调用方负责判断「是否换了飞控」：gcsd 用**端点是否变化**作为判据
    /// （`tcp:...:5760` → `serial:COM14`），这样同一端点上的抖动重连仍走保留路径。
    pub fn clear_values(&self) {
        let mut guard = match self.inner.values.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.clear();
        self.inner.received.store(0, Ordering::Relaxed);
        self.inner.total.store(0, Ordering::Relaxed);
        self.inner.last_value_at_ms.store(0, Ordering::Relaxed);
        self.inner.link_down.store(false, Ordering::Release);
    }

    /// 链路任务退出时调用：标记当前参数值/进度不再代表在线飞控。
    ///
    /// 不清值、不重置进度（同端点重连时保留旧值不闪空白），只是让读侧能把
    /// `stage=done` 的旧进度识别成 stale。下一条链路建立时 `reset_for_new_link()`
    /// 会清掉这个标记。
    pub fn mark_link_down(&self) {
        self.inner.link_down.store(true, Ordering::Release);
    }

    /// 链路是否已关闭（pump 已退出 / 断链）。
    pub fn link_down(&self) -> bool {
        self.inner.link_down.load(Ordering::Acquire)
    }

    /// 链路任务侧：同步状态机的进度与阶段。
    pub fn set_progress(&self, progress: ParamsProgress) {
        self.inner
            .received
            .store(progress.received as u64, Ordering::Relaxed);
        if progress.total > 0 {
            self.inner
                .total
                .store(progress.total as u64, Ordering::Relaxed);
        }
        self.inner
            .stage
            .store(stage_to_u8(progress.stage), Ordering::Relaxed);
    }

    /// 当前生效元数据的条数（`params.list` 分页时用）。
    pub fn meta_len(&self) -> usize {
        self.active_meta().len()
    }

    /// pdef 与飞控实际参数表的匹配度（见 [`PdefCoverage`] 的说明）。
    ///
    /// **计算成本**：一次 ≈ `fw_count` 次哈希查找 + `pdef_total` 次哈希查找
    /// （实测规模 1351 + 4691 ≈ 6k 次查找，微秒级），所以不做缓存，
    /// 调用方（server 的 1 Hz 参数进度 + 每次 params.list）直接调即可。
    /// 缓存反而会引入「参数还在陆续到达时覆盖率卡在旧值」的假象。
    ///
    /// **锁的粒度**：只在这一瞬间拿 `values` 的读锁，算完立刻释放；
    /// 采样列表按名字排序后取，同一份数据每次输出完全一致（可复现）。
    pub fn coverage(&self) -> PdefCoverage {
        // 按当前固件那份元数据算。PX4 下 pdef 的 4691 条与飞控的 1200 条几乎不重合，
        // 用错的那份会报出 4% 这种吓人但没有意义的覆盖率。
        let meta = self.active_meta();
        let guard = match self.inner.values.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };

        let fw_count = guard.len();
        let mut matched = 0usize;
        let mut missing_meta = 0usize;
        let mut missing_samples: Vec<String> = Vec::new();
        // HashMap 的遍历顺序每次都可能不同：先排序再采样，保证界面看到的示例稳定。
        let mut names: Vec<&str> = guard.keys().map(String::as_str).collect();
        names.sort_unstable();
        for name in names {
            if meta.get(name).is_some() {
                matched += 1;
            } else {
                missing_meta += 1;
                if missing_samples.len() < COVERAGE_SAMPLES {
                    missing_samples.push(name.to_string());
                }
            }
        }

        let pdef_total = meta.len();
        // matched 的每个名字都在 pdef 里且互不相同，所以这个减法不会下溢；
        // 仍然用 saturating_sub 兜底，免得将来加别的统计口径时悄悄崩掉。
        let pdef_stale = pdef_total.saturating_sub(matched);
        let mut stale_samples: Vec<String> = Vec::new();
        if pdef_stale > 0 {
            // meta.iter() 已按名字字典序，直接取前几个即稳定。
            for m in meta.iter() {
                if !guard.contains_key(m.name.as_str()) {
                    stale_samples.push(m.name.clone());
                    if stale_samples.len() >= COVERAGE_SAMPLES {
                        break;
                    }
                }
            }
        }

        let ratio = if fw_count == 0 {
            0.0
        } else {
            matched as f32 / fw_count as f32
        };
        PdefCoverage {
            fw_count,
            matched,
            missing_meta,
            pdef_total,
            pdef_stale,
            ratio,
            missing_samples,
            stale_samples,
        }
    }
}

///
/// 造一条只有名字的元数据。
///
/// 用于「飞控有这个参数、但我们的 pdef 里没有」的情况——
/// **PX4 的所有参数都属于这一类**（`apm.pdef.xml` 是 ArduPilot 的）。
/// 人类名给空串而不是编一个：编一个会让用户以为那是官方描述。
fn bare_meta(name: &str) -> ParamMeta {
    ParamMeta {
        name: name.to_string(),
        vehicle: None,
        group: String::new(),
        human_name: String::new(),
        documentation: String::new(),
        // 裸参数没有 level 信息；Standard 是 pdef 缺省时的约定（见 UserLevel::from_pdef）
        user_level: crate::meta::UserLevel::Standard,
        units: None,
        range: None,
        increment: None,
        bitmask: Vec::new(),
        values: Vec::new(),
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::pdef::parse_pdef_str;

    /// 一份**故意与飞控不匹配**的 pdef：三个旧名，飞控只报其中两个，另报一个新的。
    ///
    /// 这就是旧 pdef + 新固件的真实形状（旧有名的元数据、新名没有、旧名里还有一些
    /// 已经被删掉），只是把 `WPNAV_*` / `PSC_*` 换成了小样本。
    const PDEF: &str = r#"<?xml version="1.0"?>
<paramfile>
  <vehicles>
    <parameters name="ArduCopter">
      <param humanName="Old XY P" name="ArduCopter:PSC_POSXY_P" documentation="d" user="Standard"><field name="Range">0 5</field></param>
      <param humanName="Old Z P" name="ArduCopter:PSC_POSZ_P" documentation="d" user="Standard"><field name="Range">0 5</field></param>
      <param humanName="Old WPNAV speed" name="ArduCopter:WPNAV_SPEED" documentation="d" user="Standard"><field name="Units">cm/s</field></param>
    </parameters>
  </vehicles>
</paramfile>"#;

    fn handle_with_pdef() -> ParamsHandle {
        let idx = parse_pdef_str(PDEF).expect("failed to parse synthetic pdef");
        ParamsHandle::new(Arc::new(idx))
    }

    fn push(h: &ParamsHandle, name: &str, i: u16) {
        h.publish(IncomingParam {
            name: name.to_string(),
            value: i as f32,
            param_type: ParamType::Real32,
            index: i,
            count: 3,
        });
    }

    #[test]
    fn no_params_yet_means_no_coverage_claim() {
        let h = handle_with_pdef();
        let c = h.coverage();
        assert_eq!(c.fw_count, 0);
        assert_eq!(c.matched, 0);
        assert_eq!(c.pdef_total, 3);
        // 一条参数都没有时 pdef_stale 不应等于全部：那是「还没拉到」，不是「全是残留」
        // —— 但数字上确实算成 3，界面靠 fw_count == 0 区分这两种情况。
        assert!(
            !c.is_below(0.8),
            "should not report low coverage before any parameters arrive"
        );
    }

    #[test]
    fn counts_matched_missing_and_stale() {
        let h = handle_with_pdef();
        push(&h, "PSC_POSXY_P", 0); // 旧名字，pdef 里有
        push(&h, "PSC_POSZ_P", 1); // 旧名字，pdef 里有
        push(&h, "PSC_NE_POS_P", 2); // 新固件新增，pdef 里没有
        let c = h.coverage();
        assert_eq!(c.fw_count, 3);
        assert_eq!(c.matched, 2);
        assert_eq!(c.missing_meta, 1);
        assert_eq!(c.pdef_total, 3);
        assert_eq!(c.pdef_stale, 1); // WPNAV_SPEED：pdef 有、飞控没有
        assert!((c.ratio - 2.0 / 3.0).abs() < 1e-6);
        assert!(c.is_below(0.8));
        assert!(!c.is_below(0.5));
        assert_eq!(c.missing_samples, vec!["PSC_NE_POS_P".to_string()]);
        assert_eq!(c.stale_samples, vec!["WPNAV_SPEED".to_string()]);
    }

    #[test]
    fn perfect_match_has_no_warning() {
        let h = handle_with_pdef();
        push(&h, "PSC_POSXY_P", 0);
        push(&h, "PSC_POSZ_P", 1);
        push(&h, "WPNAV_SPEED", 2);
        let c = h.coverage();
        assert_eq!(c.matched, 3);
        assert_eq!(c.missing_meta, 0);
        assert_eq!(c.pdef_stale, 0);
        assert!((c.ratio - 1.0).abs() < 1e-6);
        assert!(!c.is_below(0.8));
    }

    /// 换飞控时必须清空 —— 否则旧参数永远等不到覆盖。
    ///
    /// 这就是 2026-12-14 现场那个 bug 的最小复现：SITL(ArduPilot) 切到 PX4 真机，
    /// 参数表里同时有 FRAME_CLASS 与 SYS_AUTOSTART，2503 条里 1304 条是残留。
    #[test]
    fn clear_values_drops_previous_vehicle_params() {
        let h = handle_with_pdef();
        push(&h, "PSC_POSXY_P", 0); // 上一台飞控的参数
        push(&h, "PSC_POSZ_P", 1);
        push(&h, "WPNAV_SPEED", 2);
        assert_eq!(h.coverage().fw_count, 3);

        h.clear_values();

        assert_eq!(
            h.coverage().fw_count,
            0,
            "after clearing, no parameters from the previous flight controller should remain"
        );
        let p = h.progress();
        assert_eq!(
            (p.received, p.total),
            (0, 0),
            "progress must reset together, otherwise the UI shows the previous vehicle's 1199/1199"
        );

        // 新飞控只报自己的一条：表里不能混进旧名
        push(&h, "PSC_NE_POS_P", 10);
        let c = h.coverage();
        assert_eq!(c.fw_count, 1);
        assert_eq!(
            c.matched, 0,
            "new firmware names are not in the old pdef anyway"
        );
        assert_eq!(c.missing_samples, vec!["PSC_NE_POS_P".to_string()]);
    }

    #[test]
    fn samples_are_capped_and_sorted() {
        let h = handle_with_pdef();
        // 造 12 个 pdef 里都没有的名字，采样应当只取字典序前 5 个
        for i in 0..12u16 {
            push(&h, &format!("NEW_PARAM_{i:02}"), i);
        }
        let c = h.coverage();
        assert_eq!(c.fw_count, 12);
        assert_eq!(c.missing_meta, 12);
        assert_eq!(c.matched, 0);
        assert_eq!(c.ratio, 0.0);
        assert_eq!(c.missing_samples.len(), COVERAGE_SAMPLES);
        assert_eq!(
            c.missing_samples,
            (0..5)
                .map(|i| format!("NEW_PARAM_{i:02}"))
                .collect::<Vec<_>>()
        );
    }
}

#[cfg(test)]
mod value_time_tests {
    use super::*;
    use crate::pdef::parse_pdef_str;

    const PDEF: &str = r#"<?xml version="1.0"?>
<paramfile>
  <vehicles>
    <parameters name="ArduCopter">
      <param humanName="Old XY P" name="ArduCopter:PSC_POSXY_P" documentation="d" user="Standard"><field name="Range">0 5</field></param>
    </parameters>
  </vehicles>
</paramfile>"#;

    fn handle() -> ParamsHandle {
        let idx = parse_pdef_str(PDEF).expect("failed to parse synthetic pdef");
        ParamsHandle::new(Arc::new(idx))
    }

    fn push(h: &ParamsHandle, name: &str, v: f32) {
        h.publish(IncomingParam {
            name: name.to_string(),
            value: v,
            param_type: ParamType::Real32,
            index: 0,
            count: 1,
        });
    }

    #[test]
    fn publish_sets_last_value_time() {
        let h = handle();
        assert_eq!(
            h.last_values_at_ms(),
            0,
            "must be 0 when no values have ever been received"
        );
        push(&h, "PSC_POSXY_P", 1.0);
        let t = h.last_values_at_ms();
        assert!(
            t > 0,
            "publish must record a wall-clock millisecond timestamp"
        );
        // 合理范围：2020 年之后、不晚于现在太多（只防单位写错成秒/微秒）
        assert!(
            t > 1_577_836_800_000,
            "timestamp should be epoch milliseconds, got {t}"
        );
    }

    #[test]
    fn clear_values_resets_last_value_time() {
        let h = handle();
        push(&h, "PSC_POSXY_P", 1.0);
        assert!(h.last_values_at_ms() > 0);
        h.clear_values();
        assert_eq!(
            h.last_values_at_ms(),
            0,
            "clearing the value table must reset the timestamp too"
        );
    }

    #[test]
    fn reset_for_new_link_keeps_last_value_time() {
        let h = handle();
        push(&h, "PSC_POSXY_P", 1.0);
        let before = h.last_values_at_ms();
        h.reset_for_new_link();
        assert_eq!(
            h.last_values_at_ms(),
            before,
            "reconnect only resets progress; old values stay in the table -- the timestamp must be kept to detect staleness"
        );
        assert_eq!(
            h.snapshot_values().len(),
            1,
            "reset_for_new_link does not clear values"
        );
    }

    /// 断链标记：mark_link_down 后值/进度仍保留（同端点重连不闪空白），
    /// 但 link_down() 必须为 true 让读侧判 stale；新链路 reset_for_new_link
    /// 与换机 clear_values 都要清掉它。
    #[test]
    fn mark_link_down_survives_until_reset_or_clear() {
        let h = handle();
        push(&h, "PSC_POSXY_P", 1.0);
        h.set_progress(ParamsProgress {
            received: 1,
            total: 1,
            stage: ParamStage::Done,
        });
        assert!(!h.link_down(), "a new handle is online by default");

        let last = h.last_values_at_ms();
        h.mark_link_down();
        assert!(h.link_down());
        // 只打标记：值、进度、时间戳都保留（由读侧判 stale，不能假装从没收到过）
        assert_eq!(h.snapshot_values().len(), 1);
        assert_eq!(h.progress().stage, ParamStage::Done);
        assert_eq!(h.last_values_at_ms(), last);

        // 新链路建立：清掉断开标记，值仍保留到被新值覆盖
        h.reset_for_new_link();
        assert!(!h.link_down(), "reset_for_new_link must clear link_down");
        assert_eq!(h.snapshot_values().len(), 1);
        assert_eq!(
            h.last_values_at_ms(),
            last,
            "reset still keeps the old value timestamp"
        );

        // 换飞控清值：也要清掉断开标记
        h.mark_link_down();
        h.clear_values();
        assert!(!h.link_down(), "clear_values must clear link_down");
        assert_eq!(h.snapshot_values().len(), 0);
    }
}
