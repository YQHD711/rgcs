//! 统一连接管理（D-026）：候选规划、自动探测、重试/停止、持久化与 `link.status` 诊断的唯一所有者。
//!
//! ## 规则（与用户确认的口径）
//!
//! * **只有一套状态**：`idle`（未连接/用户停止/失败后停止）、`connecting`（正在建链或 auto 探测）、
//!   `connected`、`disconnected`（掉线或失败后等待下一次重试，`retry_in_s` 倒计时）。
//!   `link.status` 是前端唯一真值；`last_ok` / `recent` / `candidates` 也由这里写入 Hub。
//! * **未连接时自动连接 / 手动连接失败** → 按 `link_retry_s` 重试（默认 3 秒；`0` = 只试一轮，
//!   失败即停在 `idle` 并保留 `error`）。**只有已经连上过的链路掉线**才进入重连序列；重试
//!   期间 `retry_attempt` 从 1 递增，成功或任何新的 `link.connect` / `link.disconnect` 都复位。
//! * **任何 `connecting` / `disconnected` 阶段都可以 `link.disconnect`**：取消当前探测（watch
//!   取消开关）或停掉等待中的重试，回到 `idle`，不再自动重试。
//! * **auto 候选**：用户候选（settings.auto_connect）→ 上次成功端点 → `transport::auto_groups()`；
//!   全部候选**并发**探测（preferred 排前：展示顺序 + 同速优先），首个有效帧命中即取消其余（D-027），见 `plan.rs`。
//! * **重试间隔**读 `settings.link_retry_s`（`None` 时用启动参数 `--reconnect-delay`），每轮重新读，
//!   改设置下一轮生效。
//!
//! 该模块只做编排：真正的协议/传输在 `transport`（自动探测 + 严格 MAVLink 帧校验），
//! 消息泵在 `crate::pump`，前端状态经 `server::hub::Hub::set_link_*` 写入。

mod plan;
mod store;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use server::hub::{Hub, LinkCmd, LinkMeta};
use server::settings::AppSettings;
use tokio::sync::{mpsc, watch};
use tokio::time::MissedTickBehavior;
use tracing::{info, warn};
use transport::Endpoint;

use crate::PumpExit;
use plan::AutoPlan;
use store::LinkStore;

/// 自动连接的探测窗口：每个候选端点最多等这么久听到一帧合法 MAVLink。
const AUTO_PROBE: Duration = Duration::from_millis(1200);
/// 探测进度的刷新间隔（写 Hub，供 1 Hz link.status 与阶段帧带出）。
const PROBE_TICK: Duration = Duration::from_millis(100);

/// 运行 `supervise` 所需的全部依赖（由 `gcsd::run` 在 spawn 时组装）。
pub(crate) struct LinkContext {
    pub hub: Arc<Hub>,
    pub params: Option<params::ParamsHandle>,
    pub tlog: Option<Arc<crate::tlog_rec::TlogRecorder>>,
    pub log_dir: PathBuf,
    pub data_dir: PathBuf,
    pub link_rx: mpsc::Receiver<LinkCmd>,
    /// 自动探测的取消开关（Hub 在收到新命令时置 true）。
    pub cancel_rx: watch::Receiver<bool>,
    pub cancel_tx: watch::Sender<bool>,
    pub shutdown_rx: watch::Receiver<bool>,
    /// `--reconnect-delay`：settings 未设 `link_retry_s` 时的回退值。
    pub reconnect_default_s: f64,
    /// `--source` 解析后的初始目标（可能是 `auto`）。
    pub initial: Endpoint,
    /// `--no-serial`：自动探测不枚举本机串口（SITL 探针隔离用）。
    pub no_serial: bool,
}

/// 重试策略（纯状态，便于单测）。固定间隔、无指数退避（用户可配置）；`interval_s <= 0` = 只试一轮。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct RetryPolicy {
    /// 已进入重连序列的次数：0 = 不在重连；1 = 第 1 次重试（等待中或进行中），失败再加 1。
    pub attempt: u32,
    /// 最近一次生效的重试间隔（秒），仅用于展示；0 = 不自动重试。
    pub interval_s: f64,
}

impl RetryPolicy {
    /// 一次建链失败 / 已连接链路掉线后调用。返回 `true` = 应安排一次重试（attempt 已递增）；
    /// `false` = 停在 idle（interval 为 0 或非法）。
    pub fn on_failure(&mut self, interval_s: f64) -> bool {
        self.interval_s = if interval_s.is_finite() && interval_s > 0.0 {
            interval_s.clamp(0.5, 120.0)
        } else {
            0.0
        };
        if self.interval_s <= 0.0 {
            self.attempt = 0;
            return false;
        }
        self.attempt = self.attempt.saturating_add(1);
        true
    }

    /// 成功建链 / 用户明确 connect / disconnect：清空序列（保留 interval 供界面显示）。
    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    pub fn delay(&self) -> Duration {
        Duration::from_secs_f64(self.interval_s.max(0.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// 未连接且不重试：等用户命令。
    Idle,
    /// 正在尝试建链（初始 / 手动 / auto / 掉线后的重试）。
    Attempt,
    /// 失败或掉线后等待下一次重试（`retry_at` 有值）。
    WaitingRetry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CmdEffect {
    Connect,
    Disconnect,
    /// 端点解析失败：已报 `bad_endpoint`，当前状态不变。
    Ignore,
}

/// 连接管理器的可变状态（`target`/`source`/重试/候选/持久化）。
struct Conn {
    target: Endpoint,
    source: &'static str,
    retry: RetryPolicy,
    candidates: Vec<String>,
    store: LinkStore,
    data_dir: PathBuf,
}

impl Conn {
    fn publish(&self, hub: &Hub, retry_at: Option<Instant>) {
        hub.set_link_meta(LinkMeta {
            source: self.source,
            retry_attempt: self.retry.attempt,
            retry_interval_s: self.retry.interval_s,
            retry_at,
            probe_done: None,
            probe_total: None,
            last_ok: self.store.last_ok.clone(),
            recent: self.store.recent.clone(),
            candidates: self.candidates.clone(),
        });
    }

    fn apply_cmd(&mut self, cmd: LinkCmd, hub: &Hub) -> CmdEffect {
        match cmd {
            LinkCmd::Connect(src) => match src.trim().parse::<Endpoint>() {
                Ok(next) => {
                    info!(from = %self.target, to = %next, "switching data source");
                    self.target = next;
                    self.source = if matches!(self.target, Endpoint::Auto) {
                        "auto"
                    } else {
                        "manual"
                    };
                    self.retry.reset();
                    self.candidates.clear();
                    if self.source == "manual" {
                        let s = self.target.to_string();
                        self.store.record_use(&s);
                        if let Err(e) = self.store.save(&self.data_dir) {
                            warn!(error = %e, "failed to save recently used endpoint (this connection is unaffected)");
                        }
                    }
                    CmdEffect::Connect
                }
                Err(e) => {
                    let failure = LinkFailure::new(
                        "link.bad_endpoint",
                        json!({ "detail": e.to_string() }),
                        format!("Cannot parse endpoint: {e}"),
                    );
                    warn!(error = %failure.message, source = %src, "switch failed: cannot parse endpoint");
                    failure.report(hub);
                    // 语法错误只有链路循环知道（server 不依赖 transport），所以 link.error
                    // 必须在这里补发：只写 link.status.error 的话，用户点了「连接」之后
                    // 界面当场没有任何反馈，要等下一帧 1 Hz 状态推送才看到一行灰字。
                    hub.broadcast_control(
                        server::frames::Frame::LinkError {
                            code: "bad_endpoint",
                            message: failure.message.clone(),
                        }
                        .to_text(),
                    );
                    CmdEffect::Ignore
                }
            },
            LinkCmd::Disconnect => {
                info!("disconnect requested: stopping reconnects");
                self.source = "";
                self.retry.reset();
                self.candidates.clear();
                CmdEffect::Disconnect
            }
        }
    }
}

/// 连接族结构化错误（D-029）：稳定错误码 + 参数 + 英文回退文案。
/// 前端优先用 `errors.<code>` 词典渲染（zh-CN / en）；旧前端与日志仍可用 message。
#[derive(Debug, Clone)]
struct LinkFailure {
    code: &'static str,
    params: serde_json::Value,
    message: String,
}

impl LinkFailure {
    fn new(code: &'static str, params: serde_json::Value, message: impl Into<String>) -> Self {
        Self {
            code,
            params,
            message: message.into(),
        }
    }

    fn report(&self, hub: &Hub) {
        hub.set_link_error(self.code, self.params.clone(), &self.message);
    }
}

/// 一次建链尝试的结果。
enum AttemptOutcome {
    Linked {
        endpoint: Endpoint,
        io: Box<dyn transport::Duplex>,
    },
    /// 被新的链路命令（或关停时的取消）打断：不报错、不重试，回到循环顶部处理命令。
    Cancelled,
    Failed {
        error: LinkFailure,
    },
}

/// 统一连接管理器主循环（替代原先内联在 `run` 的 supervisor + `open_link` + `apply_link_cmd`）。
pub(crate) async fn supervise(ctx: LinkContext) {
    let LinkContext {
        hub,
        params,
        tlog,
        log_dir,
        data_dir,
        mut link_rx,
        cancel_rx,
        cancel_tx,
        mut shutdown_rx,
        reconnect_default_s,
        initial,
        no_serial,
    } = ctx;
    let initial_auto = matches!(initial, Endpoint::Auto);
    let mut conn = Conn {
        target: initial,
        source: if initial_auto { "auto" } else { "manual" },
        retry: RetryPolicy::default(),
        candidates: Vec::new(),
        store: LinkStore::load(&data_dir),
        data_dir: data_dir.clone(),
    };
    conn.retry.interval_s = effective_retry_interval(&data_dir, reconnect_default_s);
    let mut last_ep: Option<String> = None;
    let mut mode = Mode::Attempt;
    let mut retry_at: Option<Instant> = None;
    conn.publish(&hub, None);

    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        match mode {
            Mode::Idle => {
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => { if *shutdown_rx.borrow() { break; } }
                    cmd = link_rx.recv() => match cmd {
                        None => break,
                        Some(cmd) => match conn.apply_cmd(cmd, &hub) {
                            CmdEffect::Connect => { retry_at = None; mode = Mode::Attempt; }
                            CmdEffect::Disconnect => {
                                conn.publish(&hub, None);
                                hub.set_link_phase("idle", "");
                            }
                            CmdEffect::Ignore => conn.publish(&hub, None),
                        },
                    },
                }
            }
            Mode::WaitingRetry => {
                let at = retry_at.unwrap_or_else(Instant::now);
                let sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(at));
                tokio::pin!(sleep);
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => { if *shutdown_rx.borrow() { break; } }
                    cmd = link_rx.recv() => match cmd {
                        None => break,
                        Some(cmd) => match conn.apply_cmd(cmd, &hub) {
                            CmdEffect::Connect => { retry_at = None; mode = Mode::Attempt; }
                            CmdEffect::Disconnect => {
                                retry_at = None;
                                conn.publish(&hub, None);
                                hub.set_link_phase("idle", "");
                                mode = Mode::Idle;
                            }
                            CmdEffect::Ignore => conn.publish(&hub, retry_at),
                        },
                    },
                    _ = &mut sleep => { retry_at = None; mode = Mode::Attempt; }
                }
            }
            Mode::Attempt => {
                // 先消费排队命令：探测/连接期间到达的 Connect/Disconnect 以最后一条为准。
                let mut effect: Option<CmdEffect> = None;
                while let Ok(cmd) = link_rx.try_recv() {
                    effect = Some(conn.apply_cmd(cmd, &hub));
                }
                match effect {
                    Some(CmdEffect::Disconnect) => {
                        retry_at = None;
                        conn.publish(&hub, None);
                        hub.set_link_phase("idle", "");
                        mode = Mode::Idle;
                        continue;
                    }
                    Some(CmdEffect::Connect) => retry_at = None,
                    _ => {}
                }

                // 每轮重新读设置：候选表 / 重试间隔改完下一轮生效。
                let interval_s = effective_retry_interval(&data_dir, reconnect_default_s);
                conn.retry.interval_s = interval_s;
                let auto = matches!(conn.target, Endpoint::Auto);
                let mut plan_opt: Option<AutoPlan> = None;
                if auto {
                    let custom = load_auto_candidates(&data_dir);
                    let last_ok = conn.store.last_ok.parse::<Endpoint>().ok();
                    let defaults = if no_serial {
                        transport::auto_groups_without_serial()
                    } else {
                        transport::auto_groups()
                    };
                    let plan = plan::build_plan(&custom, last_ok.as_ref(), defaults);
                    if !plan.invalid_custom.is_empty() {
                        warn!(invalid = ?plan.invalid_custom, "auto-connect: ignoring user candidates that failed to parse");
                    }
                    conn.candidates = plan.candidates();
                    info!(
                        groups = plan.total_groups(),
                        preferred = plan.preferred.len(),
                        fallback = plan.fallback.len(),
                        candidates = ?plan.candidates(),
                        "auto-connect: candidate plan"
                    );
                    plan_opt = Some(plan);
                } else {
                    conn.candidates.clear();
                }
                // 先写 meta 再切阶段：阶段变化会立刻广播一帧，带上最新的 source/候选/重试信息。
                conn.publish(&hub, None);
                hub.set_link_phase("connecting", &conn.target.to_string());
                // 每次探测/建链前复位取消开关，否则上一轮命令留下的 true 会让本轮立刻放弃。
                let _ = cancel_tx.send_replace(false);
                let outcome = match plan_opt {
                    Some(plan) => attempt_auto(&plan, &hub, &cancel_rx).await,
                    None => attempt_manual(&conn.target).await,
                };
                hub.set_link_probe(None);
                match outcome {
                    AttemptOutcome::Linked { endpoint, io } => {
                        let ep_str = endpoint.to_string();
                        info!(endpoint = %ep_str, "link established");
                        conn.target = endpoint;
                        conn.retry.reset();
                        // 保留 candidates（最近一轮 auto 候选）：已连接时连接面板仍可展示"上次探测用的候选"。
                        conn.store.record_success(&ep_str);
                        if let Err(e) = conn.store.save(&data_dir) {
                            warn!(error = %e, "failed to save last-link/link-state (this connection is unaffected)");
                        }
                        conn.publish(&hub, None);
                        hub.set_link_phase("connected", &ep_str);

                        // 换飞控时先清参数值表（同一端点掉线重连保留，界面不闪空白）。
                        let ep_now = ep_str.clone();
                        if last_ep.as_deref() != Some(ep_now.as_str()) {
                            if let (Some(prev), Some(h)) = (last_ep.as_deref(), params.as_ref()) {
                                h.clear_values();
                                tracing::info!(endpoint = %ep_now, previous = %prev, "endpoint changed; cleared parameter values from the previous flight controller");
                            }
                            last_ep = Some(ep_now);
                        }

                        // guard_pump：pump 内部 panic 不能带走 supervisor（PITFALLS F26）。
                        let pump_result = crate::guard_pump(
                            crate::pump(
                                io,
                                hub.clone(),
                                params.clone(),
                                tlog.clone(),
                                log_dir.clone(),
                                &mut link_rx,
                                data_dir.clone(),
                                shutdown_rx.clone(),
                            ),
                            &hub,
                        )
                        .await;
                        // pump 已结束：它注入的通道全部失效，所有出口统一清理并标参数链路断开。
                        hub.clear_link_channels();
                        if let Some(h) = params.as_ref() {
                            h.mark_link_down();
                        }
                        if *shutdown_rx.borrow() {
                            break;
                        }
                        let fail = match pump_result {
                            Ok(PumpExit::Switch(src)) => {
                                match conn.apply_cmd(LinkCmd::Connect(src), &hub) {
                                    CmdEffect::Connect => {
                                        retry_at = None;
                                        mode = Mode::Attempt;
                                    }
                                    _ => {
                                        conn.publish(&hub, None);
                                        hub.set_link_phase("idle", "");
                                        mode = Mode::Idle;
                                    }
                                }
                                continue;
                            }
                            Ok(PumpExit::Disconnect) => {
                                conn.source = "";
                                conn.retry.reset();
                                conn.candidates.clear();
                                conn.publish(&hub, None);
                                hub.set_link_phase("idle", "");
                                mode = Mode::Idle;
                                continue;
                            }
                            Ok(PumpExit::Closed) => LinkFailure::new(
                                "link.interrupted",
                                json!({}),
                                "Link interrupted (heartbeat timeout or peer closed)",
                            ),
                            Err(e) => LinkFailure::new(
                                "link.interrupted_detail",
                                json!({ "detail": e.to_string() }),
                                format!("Link interrupted: {e}"),
                            ),
                        };
                        fail.report(&hub);
                        retry_at =
                            schedule_or_stop(&mut conn, &hub, &data_dir, reconnect_default_s);
                        mode = if retry_at.is_some() {
                            Mode::WaitingRetry
                        } else {
                            Mode::Idle
                        };
                    }
                    AttemptOutcome::Cancelled => {
                        // 新命令已在队列里：不报错、不重试；回到循环顶部在 Attempt 开头消费。
                        continue;
                    }
                    AttemptOutcome::Failed { error } => {
                        error.report(&hub);
                        retry_at =
                            schedule_or_stop(&mut conn, &hub, &data_dir, reconnect_default_s);
                        mode = if retry_at.is_some() {
                            Mode::WaitingRetry
                        } else {
                            Mode::Idle
                        };
                    }
                }
            }
        }
    }
    hub.set_link_phase("idle", "");
}

/// 失败/掉线后：按当前生效间隔安排下一次重试，或停在 idle。返回下次重试时间（用于 WaitingRetry）。
fn schedule_or_stop(
    conn: &mut Conn,
    hub: &Hub,
    data_dir: &Path,
    reconnect_default_s: f64,
) -> Option<Instant> {
    let interval_s = effective_retry_interval(data_dir, reconnect_default_s);
    conn.retry.interval_s = interval_s;
    if conn.retry.on_failure(interval_s) {
        let at = Instant::now() + conn.retry.delay();
        conn.publish(hub, Some(at));
        hub.set_link_phase("disconnected", &conn.target.to_string());
        info!(endpoint = %conn.target, attempt = conn.retry.attempt, interval_s, "retrying in {interval_s} seconds");
        Some(at)
    } else {
        conn.retry.reset();
        conn.publish(hub, None);
        hub.set_link_phase("idle", &conn.target.to_string());
        info!(endpoint = %conn.target, "retry disabled (link_retry_s=0); staying idle waiting for the user");
        None
    }
}

/// 当前生效的重试间隔（秒）：`settings.link_retry_s`，未设时回退 `--reconnect-delay`；0 = 只试一轮。
fn effective_retry_interval(data_dir: &Path, cli_default_s: f64) -> f64 {
    let from_settings = match AppSettings::try_load(&data_dir.join("settings.json")) {
        Ok(Some(s)) => s.link_retry_s,
        Ok(None) => None,
        Err(e) => {
            warn!(error = %e, "settings.json unreadable; falling back to the startup retry interval");
            None
        }
    };
    let raw = from_settings.unwrap_or(cli_default_s);
    if !raw.is_finite() || raw <= 0.0 {
        0.0
    } else {
        raw.clamp(0.5, 120.0)
    }
}

fn load_auto_candidates(data_dir: &Path) -> Vec<String> {
    match AppSettings::try_load(&data_dir.join("settings.json")) {
        Ok(Some(s)) => s.auto_connect,
        Ok(None) => Vec::new(),
        Err(e) => {
            warn!(error = %e, "settings.json unreadable; auto-connect candidates fall back to empty (using the default enumeration)");
            Vec::new()
        }
    }
}

async fn attempt_auto(
    plan: &AutoPlan,
    hub: &Hub,
    cancel: &watch::Receiver<bool>,
) -> AttemptOutcome {
    let total = plan.total_groups();
    let groups = total;
    let tracker = Arc::new(transport::ProbeProgress::new(total));
    hub.set_link_probe(Some((0, total as u32)));
    let tracker_tick = tracker.clone();
    let tracker_done = tracker.clone();
    // D-027 高并发：preferred + fallback 全部候选**同时**开跑（transport 内部 buffer_unordered 并发），
    // 第一个收到有效 MAVLink 帧的候选胜出，其余 future 被 drop 即取消（句柄/端口立即释放）。
    // preferred 只决定展示顺序与同速时的先后（排前的组先入队），不再单独占一轮等待——
    // 过期 last_ok（如旧 udpout）不会再白等 1.2s，真机冷启动第一轮也能同时试到所有串口。
    let all_groups: Vec<Vec<Endpoint>> = plan
        .preferred
        .iter()
        .chain(plan.fallback.iter())
        .cloned()
        .collect();
    info!(
        groups = all_groups.len(),
        "auto-connect: probing all candidates concurrently (the first valid frame wins)"
    );
    let cancel_probe = cancel.clone();
    let mut fut = Box::pin(async move {
        transport::autoconnect_tracked(
            &all_groups,
            AUTO_PROBE,
            Some(cancel_probe),
            Some(tracker.clone()),
        )
        .await
    });
    let mut tick = tokio::time::interval(PROBE_TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let result = loop {
        tokio::select! {
            biased;
            r = &mut fut => break r,
            _ = tick.tick() => {
                let (done, tot) = tracker_tick.snapshot();
                hub.set_link_probe(Some((done, tot)));
            }
        }
    };
    hub.set_link_probe(None);
    let snap = tracker_done.snapshot();
    info!(
        hit = result.is_some(),
        done = snap.0,
        total = snap.1,
        "auto-connect: probe round finished"
    );
    match result {
        Some(link) => AttemptOutcome::Linked {
            endpoint: link.endpoint,
            io: link.io,
        },
        None if *cancel.borrow() => AttemptOutcome::Cancelled,
        None => AttemptOutcome::Failed {
            error: auto_fail_failure(groups),
        },
    }
}

async fn attempt_manual(target: &Endpoint) -> AttemptOutcome {
    match transport::open(target).await {
        Ok(io) => AttemptOutcome::Linked {
            endpoint: target.clone(),
            io,
        },
        Err(e) => {
            let raw = e.to_string();
            warn!(error = %raw, endpoint = %target, "connection failed");
            AttemptOutcome::Failed {
                error: friendly_link_error(&raw, &target.to_string()),
            }
        }
    }
}

fn auto_fail_message(groups: usize) -> String {
    format!(
        "Auto-connect found no vehicle: tried {groups} candidate groups (configured candidates, last successful endpoint, every local serial port at 115200/57600, TCP 5760/5763/5762 and UDP 14550). \
         Check that the vehicle is powered; Bluetooth modules must be paired in system settings first (SPP creates a COM port; for BLE use the device name in the dropdown). \
         To stop retrying, click Stop in the connection panel, or set the retry interval to 0 (try once)."
    )
}

fn auto_fail_failure(groups: usize) -> LinkFailure {
    LinkFailure::new(
        "link.autoprobe_failed",
        json!({ "groups": groups }),
        auto_fail_message(groups),
    )
}

/// 把传输层错误归到稳定的 `link.*` 错误码（D-029）；`message` 是英文回退，具体展示由前端词典渲染。
fn friendly_link_error(raw: &str, endpoint: &str) -> LinkFailure {
    let low = raw.to_ascii_lowercase();
    if endpoint.starts_with("serial:") {
        if [
            "\u{62d2}\u{7edd}\u{8bbf}\u{95ee}",
            "access is denied",
            "permission denied",
            "busy",
            "\u{5360}\u{7528}",
        ]
        .iter()
        .any(|reason| low.contains(reason))
        {
            return LinkFailure::new(
                "link.serial_access_denied",
                json!({ "endpoint": endpoint }),
                format!(
                    "Cannot open {endpoint}: the serial port may be in use by another program, or Windows denied access."
                ),
            );
        }
        if [
            "not found",
            "cannot find",
            "could not find",
            "not find",
            "\u{627e}\u{4e0d}\u{5230}",
            "\u{4e0d}\u{5b58}\u{5728}",
        ]
        .iter()
        .any(|reason| low.contains(reason))
        {
            return LinkFailure::new(
                "link.serial_not_found",
                json!({ "endpoint": endpoint }),
                format!(
                    "Cannot find {endpoint}: check that the device is still connected, or choose the serial port again."
                ),
            );
        }
        return LinkFailure::new(
            "link.serial_open_failed",
            json!({ "endpoint": endpoint, "detail": raw }),
            format!("{endpoint}: {raw}"),
        );
    }
    // 10061 / connection refused：端口开着但没人接，或对端只接受一个连接
    if low.contains("10061") || low.contains("\u{62d2}\u{7edd}") || low.contains("refused") {
        return LinkFailure::new(
            "link.tcp_refused",
            json!({ "endpoint": endpoint }),
            format!(
                "No service is listening on {endpoint} (connection refused). For SITL: check that the simulator is running (5760 accepts only one client; another program holding it blocks new connections). For a real vehicle: check that the telemetry radio or USB is powered and the port number is correct. If unsure, click Auto-connect to try the common endpoints."
            ),
        );
    }
    // 超时：线没插 / 地址不可达
    if low.contains("timed out") || low.contains("\u{8d85}\u{65f6}") {
        return LinkFailure::new(
            "link.tcp_timeout",
            json!({ "endpoint": endpoint }),
            format!(
                "Timed out connecting to {endpoint}: address unreachable. Check the network cable/USB, make sure both ends are on the same subnet, or try another endpoint."
            ),
        );
    }
    // 串口被占用：现场最常见（MP / QGC / 另一个地面站先开了口）
    if low.contains("busy") || low.contains("\u{5360}\u{7528}") || low.contains("access is denied")
    {
        return LinkFailure::new(
            "link.port_busy",
            json!({ "endpoint": endpoint }),
            format!(
                "{endpoint} is busy: close Mission Planner / QGC or any other program holding this port first."
            ),
        );
    }
    LinkFailure::new(
        "link.open_failed",
        json!({ "endpoint": endpoint, "detail": raw }),
        format!("{endpoint}: {raw}"),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!(
            "rgcs-link-mod-{}-{}-{}",
            tag,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn retry_zero_interval_means_one_round() {
        let mut r = RetryPolicy::default();
        assert!(!r.on_failure(0.0));
        assert_eq!(r.attempt, 0);
        assert_eq!(r.interval_s, 0.0);
    }

    #[test]
    fn retry_fixed_interval_increments_and_resets() {
        let mut r = RetryPolicy::default();
        assert!(r.on_failure(3.0));
        assert_eq!((r.attempt, r.interval_s), (1, 3.0));
        assert_eq!(r.delay(), Duration::from_secs(3));
        assert!(r.on_failure(3.0));
        assert_eq!(r.attempt, 2);
        r.reset();
        assert_eq!(r.attempt, 0);
        assert_eq!(
            r.interval_s, 3.0,
            "reset keeps the interval for display in the UI"
        );
        // 再失败从第 1 次重新计数
        assert!(r.on_failure(3.0));
        assert_eq!(r.attempt, 1);
    }

    #[test]
    fn retry_interval_is_clamped_and_non_finite_is_disabled() {
        let mut r = RetryPolicy::default();
        assert!(r.on_failure(0.1));
        assert_eq!(r.interval_s, 0.5);
        let mut r = RetryPolicy::default();
        assert!(r.on_failure(999.0));
        assert_eq!(r.interval_s, 120.0);
        let mut r = RetryPolicy::default();
        assert!(!r.on_failure(f64::NAN));
        assert_eq!(r.attempt, 0);
    }

    #[test]
    fn effective_interval_reads_settings_with_cli_fallback() {
        let d = temp_dir("interval");
        // 没有 settings.json → CLI 默认
        assert_eq!(effective_retry_interval(&d, 3.0), 3.0);
        // 用户设 0 = 只试一轮
        std::fs::write(d.join("settings.json"), r#"{"link_retry_s": 0}"#).unwrap();
        assert_eq!(effective_retry_interval(&d, 3.0), 0.0);
        // null = 跟随启动参数
        std::fs::write(d.join("settings.json"), r#"{"link_retry_s": null}"#).unwrap();
        assert_eq!(effective_retry_interval(&d, 5.0), 5.0);
        // 数值生效并夹取
        std::fs::write(d.join("settings.json"), r#"{"link_retry_s": 2.5}"#).unwrap();
        assert_eq!(effective_retry_interval(&d, 3.0), 2.5);
        std::fs::write(d.join("settings.json"), r#"{"link_retry_s": 999}"#).unwrap();
        assert_eq!(effective_retry_interval(&d, 3.0), 120.0);
        // 损坏文件 → 回退 CLI 默认
        std::fs::write(d.join("settings.json"), "{broken").unwrap();
        assert_eq!(effective_retry_interval(&d, 3.0), 3.0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn auto_failure_has_code_params_and_english_fallback() {
        let f = auto_fail_failure(7);
        assert_eq!(f.code, "link.autoprobe_failed");
        assert_eq!(f.params["groups"], 7);
        assert!(f.message.contains("Auto-connect found no vehicle"));
        assert!(f.message.contains("7 candidate groups"));
        assert!(f.message.contains("Stop"));
    }

    #[test]
    fn serial_access_denied_is_distinguished_from_tcp_connection_refused() {
        let serial = friendly_link_error(
            "\u{4e32}\u{53e3}\u{9519}\u{8bef}: \u{62d2}\u{7edd}\u{8bbf}\u{95ee}\u{3002}",
            "serial:COM14:57600",
        );
        assert_eq!(serial.code, "link.serial_access_denied");
        assert_eq!(serial.params["endpoint"], "serial:COM14:57600");
        assert!(serial.message.contains("Cannot open serial:COM14:57600"));
        let tcp = friendly_link_error("OS error 10061", "tcp:127.0.0.1:5760");
        assert_eq!(tcp.code, "link.tcp_refused");
        assert_eq!(tcp.params["endpoint"], "tcp:127.0.0.1:5760");
        assert!(tcp.message.contains("No service is listening"));
        let missing = friendly_link_error("Could not find file 'COM99'.", "serial:COM99:115200");
        assert_eq!(missing.code, "link.serial_not_found");
        let other = friendly_link_error("some other io error", "tcp:10.0.0.2:5760");
        assert_eq!(other.code, "link.open_failed");
        assert_eq!(other.params["detail"], "some other io error");
    }
}
