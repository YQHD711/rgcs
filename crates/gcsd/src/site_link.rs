//! 集结点与多边形围栏的链路协调器（纯逻辑：输入命令/帧/时间，输出要发的东西）。
//!
//! 两者流程同型，都靠参数握手而不是逐条回执：
//!   * 下载：`PARAM_REQUEST_READ TOTAL` → 等 `PARAM_VALUE` → `FETCH` 0..N
//!   * 上传：`PARAM_SET TOTAL=N` → 等 `PARAM_VALUE` 回读 == N → 逐条推点（无 ACK）
//!   * 清空：`PARAM_SET TOTAL=0` → 等回读 == 0
//!
//! 参数回读要求**来自本飞控（sysid 匹配）且连续两次取值一致**才确认：单条在途的
//! 陈旧 `PARAM_VALUE` 只会被记为候选（`seen`），不会抢答推进状态机；超时重发握手
//! 请求让飞控再次回读，飞控主动重复广播相同值同样会确认。
//!
//! 之所以做成独立结构而不是塞进 pump：握手有超时/重试/状态迁移，全部可以
//! 用假时钟单测，而 pump 只负责把 `Action` 翻译成 send / broadcast。

use std::time::{Duration, Instant};

use mav_core::MavMessage;
use mission::fence as mf;
use mission::rally as mr;
use serde_json::{Value, json};

use crate::fence_link;
use crate::rally_link;

const WAIT_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_RETRIES: u32 = 3;
const RALLY_TOTAL: &str = "RALLY_TOTAL";

// 不装箱：Send 装的是整条 MavMessage（~300 B），但每个动作数组只有 1–3 条、
// 当帧就被 apply_site_actions 取走发出去；改成 Box 反而是每帧一次堆分配。
#[allow(clippy::large_enum_variant)]
pub enum Action {
    Send(MavMessage),
    Broadcast(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
/// 等的是围栏/集结点共用的 `*_TOTAL` 参数的哪一步：读回、写、清零。
enum WaitKind {
    Read,
    Set,
    Clear,
}

struct Wait {
    kind: WaitKind,
    expect: u8,
    since: Instant,
    retries: u32,
    /// 上一次从本飞控收到的候选回读值；下一次相同的值才确认。
    seen: Option<u8>,
}

/// 两次一致确认：返回 `Some(wait)` 表示本次回读可以确认（并取走等待状态），
/// 否则把本次值记为候选、重置超时起点并返回 `None`。
fn confirm_wait(wait: &mut Option<Wait>, value: u8, now: Instant) -> Option<Wait> {
    let w = wait.as_mut()?;
    if w.seen == Some(value) {
        return wait.take();
    }
    w.seen = Some(value);
    w.since = now;
    None
}

struct RallyDl {
    dl: mr::Downloader,
    since: Instant,
}

struct FenceDl {
    dl: mf::Downloader,
    since: Instant,
}

pub struct SiteLink {
    sysid: u8,
    rally_wait: Option<Wait>,
    rally_dl: Option<RallyDl>,
    rally_ul: Option<mr::Uploader>,
    rally_points: Vec<mr::RallyPoint>,
    rally_sent: usize,

    fence_wait: Option<Wait>,
    fence_dl: Option<FenceDl>,
    fence_ul: Option<mf::Uploader>,
    fence_poly: Option<mf::PolyFence>,
    fence_sent: usize,
}

fn tx_act(tx: &mr::RallyTx, sysid: u8) -> Option<Action> {
    rally_link::tx_to_mavlink(tx, sysid, 1).map(Action::Send)
}

fn fence_act(tx: &mf::FenceTx, sysid: u8) -> Option<Action> {
    fence_link::tx_to_mavlink(tx, sysid, 0).map(Action::Send)
}

fn bcast(v: Value) -> Action {
    Action::Broadcast(v.to_string())
}

fn err(prefix: &str, code: &str, msg: &str) -> Action {
    bcast(json!({"type": format!("{prefix}.error"), "code": code, "message": msg}))
}

impl SiteLink {
    pub fn new() -> Self {
        Self {
            sysid: 1,
            rally_wait: None,
            rally_dl: None,
            rally_ul: None,
            rally_points: Vec::new(),
            rally_sent: 0,
            fence_wait: None,
            fence_dl: None,
            fence_ul: None,
            fence_poly: None,
            fence_sent: 0,
        }
    }

    pub fn set_sysid(&mut self, sysid: u8) {
        self.sysid = sysid;
    }

    fn rally_busy(&self) -> bool {
        self.rally_wait.is_some() || self.rally_dl.is_some() || self.rally_ul.is_some()
    }

    fn fence_busy(&self) -> bool {
        self.fence_wait.is_some() || self.fence_dl.is_some() || self.fence_ul.is_some()
    }

    // ---- 命令入口 ----

    pub fn submit_rally(&mut self, cmd: server::rally_cmd::RallyCmd, now: Instant) -> Vec<Action> {
        if self.rally_busy() {
            return vec![err(
                "rally",
                "busy",
                &i18n::tr!("be.gcsd.site_link.rally_busy"),
            )];
        }
        match cmd {
            server::rally_cmd::RallyCmd::Download => {
                self.rally_wait = Some(Wait {
                    kind: WaitKind::Read,
                    expect: 0,
                    since: now,
                    retries: 0,
                    seen: None,
                });
                vec![
                    Action::Send(rally_link::param_read_msg(RALLY_TOTAL, self.sysid)),
                    bcast(
                        json!({"type":"rally.progress","dir":"download","stage":"running","received":0,"total":0}),
                    ),
                ]
            }
            server::rally_cmd::RallyCmd::Upload(points) => {
                let mut u = mr::Uploader::new(points.clone());
                let n = u.total();
                match u.start() {
                    Err(e) => vec![err("rally", "bad_request", &e)],
                    Ok(_) => {
                        self.rally_ul = Some(u);
                        self.rally_points = points;
                        self.rally_sent = 0;
                        self.rally_wait = Some(Wait {
                            kind: WaitKind::Set,
                            expect: n,
                            since: now,
                            retries: 0,
                            seen: None,
                        });
                        vec![
                            Action::Send(rally_link::param_set_msg(
                                RALLY_TOTAL,
                                f32::from(n),
                                self.sysid,
                            )),
                            bcast(
                                json!({"type":"rally.progress","dir":"upload","stage":"running","received":0,"total":n}),
                            ),
                        ]
                    }
                }
            }
            server::rally_cmd::RallyCmd::Clear => {
                self.rally_wait = Some(Wait {
                    kind: WaitKind::Clear,
                    expect: 0,
                    since: now,
                    retries: 0,
                    seen: None,
                });
                vec![
                    Action::Send(rally_link::param_set_msg(RALLY_TOTAL, 0.0, self.sysid)),
                    bcast(
                        json!({"type":"rally.progress","dir":"upload","stage":"running","received":0,"total":0}),
                    ),
                ]
            }
        }
    }

    pub fn submit_fence(&mut self, cmd: server::fence_cmd::FenceCmd, now: Instant) -> Vec<Action> {
        if self.fence_busy() {
            return vec![err(
                "fence",
                "busy",
                &i18n::tr!("be.gcsd.site_link.fence_busy"),
            )];
        }
        match cmd {
            server::fence_cmd::FenceCmd::Download => {
                self.fence_wait = Some(Wait {
                    kind: WaitKind::Read,
                    expect: 0,
                    since: now,
                    retries: 0,
                    seen: None,
                });
                vec![
                    Action::Send(rally_link::param_read_msg(
                        fence_link::FENCE_TOTAL_PARAM,
                        self.sysid,
                    )),
                    bcast(
                        json!({"type":"fence.progress","dir":"download","stage":"running","received":0,"total":0}),
                    ),
                ]
            }
            server::fence_cmd::FenceCmd::Set(fence) => {
                let mut u = mf::Uploader::new(fence.clone());
                let n = u.total();
                match u.start() {
                    Err(e) => vec![err("fence", "bad_request", &e)],
                    Ok(_) => {
                        self.fence_ul = Some(u);
                        self.fence_poly = Some(fence);
                        self.fence_sent = 0;
                        self.fence_wait = Some(Wait {
                            kind: WaitKind::Set,
                            expect: n,
                            since: now,
                            retries: 0,
                            seen: None,
                        });
                        vec![
                            Action::Send(rally_link::param_set_msg(
                                fence_link::FENCE_TOTAL_PARAM,
                                f32::from(n),
                                self.sysid,
                            )),
                            bcast(
                                json!({"type":"fence.progress","dir":"upload","stage":"running","received":0,"total":n}),
                            ),
                        ]
                    }
                }
            }
            server::fence_cmd::FenceCmd::Clear => {
                self.fence_wait = Some(Wait {
                    kind: WaitKind::Clear,
                    expect: 0,
                    since: now,
                    retries: 0,
                    seen: None,
                });
                vec![
                    Action::Send(rally_link::param_set_msg(
                        fence_link::FENCE_TOTAL_PARAM,
                        0.0,
                        self.sysid,
                    )),
                    bcast(
                        json!({"type":"fence.progress","dir":"upload","stage":"running","received":0,"total":0}),
                    ),
                ]
            }
        }
    }

    // ---- 链路异常收尾 ----

    /// 发送端关闭（`send` 返回 Err）或链路断开：中止并复位所有在途的集结点/围栏
    /// 操作（等待参数、下载、上传），返回需要广播的 `rally.error` / `fence.error`。
    /// 没有在途操作时返回空，不发多余的错误帧。
    pub fn on_send_failed(&mut self, now: Instant) -> Vec<Action> {
        self.on_link_down(now)
    }

    /// 链路结束时调用（心跳超时 / 接收通道关闭 / 主动切换）：清空所有在途状态，
    /// 让重连后的新链路从干净状态开始；有在途操作时各广播一条 `disconnected` 错误。
    pub fn on_link_down(&mut self, _now: Instant) -> Vec<Action> {
        let mut out = Vec::new();
        if self.rally_busy() {
            out.push(err(
                "rally",
                "disconnected",
                &i18n::tr!("be.gcsd.site_link.link_down_aborted"),
            ));
        }
        self.rally_wait = None;
        self.rally_dl = None;
        self.rally_ul = None;
        self.rally_points.clear();
        self.rally_sent = 0;

        if self.fence_busy() {
            out.push(err(
                "fence",
                "disconnected",
                &i18n::tr!("be.gcsd.site_link.link_down_aborted"),
            ));
        }
        self.fence_wait = None;
        self.fence_dl = None;
        self.fence_ul = None;
        self.fence_poly = None;
        self.fence_sent = 0;
        out
    }

    // ---- 参数回读 ----

    /// 处理入站的 `PARAM_VALUE`。`source_sysid` 是帧头里的系统 ID：只认本飞控的回读。
    ///
    /// 同一取值要连续看到两次才确认（详见 [`confirm_wait`]）。
    pub fn on_param(
        &mut self,
        name: &str,
        value: u32,
        source_sysid: u8,
        now: Instant,
    ) -> Vec<Action> {
        if source_sysid != self.sysid {
            return Vec::new();
        }
        if name == RALLY_TOTAL {
            return self.on_rally_total(value.min(255) as u8, now);
        }
        if name == fence_link::FENCE_TOTAL_PARAM {
            return self.on_fence_total(value.min(255) as u8, now);
        }
        Vec::new()
    }

    fn on_rally_total(&mut self, value: u8, now: Instant) -> Vec<Action> {
        let Some(w) = confirm_wait(&mut self.rally_wait, value, now) else {
            return Vec::new();
        };
        match w.kind {
            WaitKind::Read => {
                let mut dl = mr::Downloader::new(value);
                match dl.start() {
                    None => vec![
                        bcast(json!({"type":"rally.points","points":[]})),
                        bcast(
                            json!({"type":"rally.progress","dir":"download","stage":"done","received":0,"total":0}),
                        ),
                    ],
                    Some(tx) => {
                        self.rally_dl = Some(RallyDl { dl, since: now });
                        let mut out: Vec<Action> = tx_act(&tx, self.sysid).into_iter().collect();
                        out.push(bcast(json!({"type":"rally.progress","dir":"download","stage":"running","received":0,"total":value})));
                        out
                    }
                }
            }
            WaitKind::Set => {
                if value != w.expect {
                    self.rally_ul = None;
                    self.rally_points.clear();
                    return vec![err(
                        "rally",
                        "rejected",
                        &i18n::tr!(
                            "be.gcsd.site_link.rally_total_mismatch",
                            "value" => value,
                            "expected" => w.expect
                        ),
                    )];
                }
                if let Some(u) = self.rally_ul.as_mut()
                    && let Err(e) = u.on_param_total(value)
                {
                    self.rally_ul = None;
                    self.rally_points.clear();
                    return vec![err("rally", "rejected", &e)];
                }
                Vec::new()
            }
            WaitKind::Clear => {
                if value != 0 {
                    return vec![err(
                        "rally",
                        "rejected",
                        &i18n::tr!(
                            "be.gcsd.site_link.rally_total_after_clear",
                            "value" => value
                        ),
                    )];
                }
                vec![
                    bcast(json!({"type":"rally.points","points":[]})),
                    bcast(
                        json!({"type":"rally.progress","dir":"upload","stage":"done","received":0,"total":0}),
                    ),
                ]
            }
        }
    }

    fn on_fence_total(&mut self, value: u8, now: Instant) -> Vec<Action> {
        let Some(w) = confirm_wait(&mut self.fence_wait, value, now) else {
            return Vec::new();
        };
        match w.kind {
            WaitKind::Read => {
                let mut dl = mf::Downloader::new(value);
                match dl.start() {
                    None => vec![
                        bcast(json!({"type":"fence.polygon","return_point":null,"vertices":[]})),
                        bcast(
                            json!({"type":"fence.progress","dir":"download","stage":"done","received":0,"total":0}),
                        ),
                    ],
                    Some(tx) => {
                        self.fence_dl = Some(FenceDl { dl, since: now });
                        let mut out: Vec<Action> = fence_act(&tx, self.sysid).into_iter().collect();
                        out.push(bcast(json!({"type":"fence.progress","dir":"download","stage":"running","received":0,"total":value})));
                        out
                    }
                }
            }
            WaitKind::Set => {
                if value != w.expect {
                    self.fence_ul = None;
                    self.fence_poly = None;
                    return vec![err(
                        "fence",
                        "rejected",
                        &i18n::tr!(
                            "be.gcsd.site_link.fence_total_mismatch",
                            "value" => value,
                            "expected" => w.expect
                        ),
                    )];
                }
                if let Some(u) = self.fence_ul.as_mut()
                    && let Err(e) = u.on_param_total(value)
                {
                    self.fence_ul = None;
                    self.fence_poly = None;
                    return vec![err("fence", "rejected", &e)];
                }
                Vec::new()
            }
            WaitKind::Clear => {
                if value != 0 {
                    return vec![err(
                        "fence",
                        "rejected",
                        &i18n::tr!(
                            "be.gcsd.site_link.fence_total_after_clear",
                            "value" => value
                        ),
                    )];
                }
                vec![
                    bcast(json!({"type":"fence.polygon","return_point":null,"vertices":[]})),
                    bcast(
                        json!({"type":"fence.progress","dir":"upload","stage":"done","received":0,"total":0}),
                    ),
                ]
            }
        }
    }

    // ---- 入站 MAVLink ----

    pub fn on_mav(&mut self, msg: &MavMessage, now: Instant) -> Vec<Action> {
        if let MavMessage::STATUSTEXT(d) = msg {
            let text = d
                .text
                .to_str()
                .unwrap_or("")
                .trim_end_matches('\0')
                .to_string();
            let low = text.to_ascii_lowercase();
            // 只认 ArduPilot 对上传/取点请求的**协议级拒绝**文本（取自固件源码）：
            //   Rally  GCS_Rally.cpp：「Bad rally point ID / count」「Error setting rally point」「Failed to get rally point」
            //   Fence  AC_PolyFence_loader.cpp：「Invalid FENCE_TOTAL」「Invalid fence point, bad count / index past total / bad lat or lng」
            // 不能按关键词宽匹配：SITL 实测围栏逐点上传途中，固件会周期性/过渡性地发出
            // 「AC_Fence: invalid polygon vertex count 1」「PreArm: Polygon fence(s) invalid」——
            // 那是按已完成点数的中间检查，不代表本次请求被拒；旧逻辑据此中止上传，
            // 结果只写进去回航点与第一个顶点，围栏实际不完整。
            let rally_in_flight =
                self.rally_dl.is_some() || self.rally_ul.is_some() || self.rally_wait.is_some();
            if rally_in_flight
                && (low.contains("bad rally point")
                    || low.contains("error setting rally point")
                    || low.contains("failed to get rally point"))
            {
                self.rally_dl = None;
                self.rally_ul = None;
                self.rally_wait = None;
                self.rally_points.clear();
                return vec![err("rally", "rejected", &text)];
            }
            let fence_in_flight =
                self.fence_dl.is_some() || self.fence_ul.is_some() || self.fence_wait.is_some();
            if fence_in_flight
                && (low.contains("invalid fence point") || low.contains("invalid fence_total"))
            {
                self.fence_dl = None;
                self.fence_ul = None;
                self.fence_wait = None;
                self.fence_poly = None;
                return vec![err("fence", "rejected", &text)];
            }
            return Vec::new();
        }

        // 飞控返回的集结点带了当前不支持的旗标（ALT_FRAME 等）：不能近似成
        // ALT_FRAME_VALID 继续下载，明确报错并中止本次下载。
        if self.rally_dl.is_some()
            && let MavMessage::RALLY_POINT(d) = msg
            && rally_link::flags_from_dialect(d.flags).is_none()
        {
            self.rally_dl = None;
            return vec![err(
                "rally",
                "unsupported",
                &i18n::tr!("be.gcsd.site_link.rally_flags_unsupported"),
            )];
        }

        if self.rally_dl.is_some()
            && let Some(m) = rally_link::from_mavlink(msg)
        {
            let res = {
                let d = self.rally_dl.as_mut().expect("checked");
                let r = d.dl.on_message(m);
                if r.is_ok() {
                    d.since = now;
                }
                r
            };
            return match res {
                Ok(Some(tx)) => tx_act(&tx, self.sysid).into_iter().collect(),
                Ok(None) => {
                    let pts = self.rally_dl.take().expect("checked").dl.into_points();
                    let n = pts.len();
                    vec![
                        bcast(
                            json!({"type":"rally.points","points":server::rally_cmd::points_json(&pts)}),
                        ),
                        bcast(
                            json!({"type":"rally.progress","dir":"download","stage":"done","received":n,"total":n}),
                        ),
                    ]
                }
                Err(e) => {
                    self.rally_dl = None;
                    vec![err("rally", "rejected", &e)]
                }
            };
        }

        if self.fence_dl.is_some()
            && let Some(m) = fence_link::from_mavlink(msg)
        {
            let res = {
                let d = self.fence_dl.as_mut().expect("checked");
                let r = d.dl.on_message(m);
                if r.is_ok() {
                    d.since = now;
                }
                r
            };
            return match res {
                Ok(Some(tx)) => fence_act(&tx, self.sysid).into_iter().collect(),
                Ok(None) => {
                    let d = self.fence_dl.take().expect("checked").dl;
                    let rp = d.return_point();
                    let vs = d.vertices().to_vec();
                    let n = vs.len();
                    let to_j = |p: &mf::FencePoint| json!({"lat": p.lat, "lon": p.lng});
                    vec![
                        bcast(json!({
                            "type":"fence.polygon",
                            "return_point": rp.as_ref().map(to_j),
                            "vertices": vs.iter().map(to_j).collect::<Vec<_>>(),
                        })),
                        bcast(
                            json!({"type":"fence.progress","dir":"download","stage":"done","received":n,"total":n}),
                        ),
                    ]
                }
                Err(e) => {
                    self.fence_dl = None;
                    vec![err("fence", "rejected", &e)]
                }
            };
        }
        Vec::new()
    }

    // ---- 定时驱动（每 100 ms 调一次） ----

    pub fn tick(&mut self, now: Instant) -> Vec<Action> {
        let mut out = Vec::new();

        // Rally 上传：参数回读确认后（state=Sending）每 tick 推一个点
        if let Some(u) = self.rally_ul.as_mut()
            && u.state() == mr::State::Sending
        {
            if let Some(tx) = u.next_point() {
                out.extend(tx_act(&tx, self.sysid));
                self.rally_sent += 1;
                let total = self.rally_points.len();
                out.push(bcast(json!({
                    "type":"rally.progress","dir":"upload","stage":"running",
                    "received": self.rally_sent, "total": total
                })));
            }
            if u.state() == mr::State::Done {
                let pts = std::mem::take(&mut self.rally_points);
                let n = pts.len();
                self.rally_ul = None;
                self.rally_sent = 0;
                out.push(bcast(
                    json!({"type":"rally.points","points":server::rally_cmd::points_json(&pts)}),
                ));
                out.push(bcast(json!({"type":"rally.progress","dir":"upload","stage":"done","received":n,"total":n})));
            }
        }

        // Fence 上传：同上
        if let Some(u) = self.fence_ul.as_mut()
            && u.state() == mf::State::Sending
        {
            if let Some(tx) = u.next_point() {
                out.extend(fence_act(&tx, self.sysid));
                self.fence_sent += 1;
            }
            if u.state() == mf::State::Done {
                let fence = self.fence_poly.take();
                self.fence_ul = None;
                self.fence_sent = 0;
                if let Some(fence) = fence {
                    let total = fence.vertices.len() + 2;
                    out.push(bcast(json!({
                        "type":"fence.polygon",
                        "return_point":{"lat":fence.return_point.lat,"lon":fence.return_point.lng},
                        "vertices": fence.vertices.iter().map(|p| json!({"lat":p.lat,"lon":p.lng})).collect::<Vec<_>>(),
                    })));
                    out.push(bcast(json!({"type":"fence.progress","dir":"upload","stage":"done","received":total,"total":total})));
                }
            } else if let Some(f) = self.fence_poly.as_ref() {
                out.push(bcast(json!({
                    "type":"fence.progress","dir":"upload","stage":"running",
                    "received": self.fence_sent, "total": f.vertices.len() + 2
                })));
            }
        }

        // 参数握手超时重试（rally / fence 各自独立）
        out.extend(self.check_wait(now, true));
        out.extend(self.check_wait(now, false));

        // 下载回执超时
        let mut rally_timeout_tx = None;
        let mut rally_fail = None;
        if let Some(d) = self.rally_dl.as_mut() {
            if now.duration_since(d.since) >= WAIT_TIMEOUT {
                match d.dl.on_timeout() {
                    Some(tx) => {
                        d.since = now;
                        rally_timeout_tx = Some(tx);
                    }
                    None => rally_fail = Some(d.dl.error().to_string()),
                }
            }
        }
        if let Some(tx) = rally_timeout_tx {
            out.extend(tx_act(&tx, self.sysid));
        }
        if let Some(msg) = rally_fail {
            self.rally_dl = None;
            out.push(err("rally", "timeout", &msg));
        }

        let mut fence_timeout_tx = None;
        let mut fence_fail = None;
        if let Some(d) = self.fence_dl.as_mut() {
            if now.duration_since(d.since) >= WAIT_TIMEOUT {
                match d.dl.on_timeout() {
                    Some(tx) => {
                        d.since = now;
                        fence_timeout_tx = Some(tx);
                    }
                    None => fence_fail = Some(d.dl.error().to_string()),
                }
            }
        }
        if let Some(tx) = fence_timeout_tx {
            out.extend(fence_act(&tx, self.sysid));
        }
        if let Some(msg) = fence_fail {
            self.fence_dl = None;
            out.push(err("fence", "timeout", &msg));
        }

        out
    }

    fn check_wait(&mut self, now: Instant, rally: bool) -> Vec<Action> {
        let (wait, prefix) = if rally {
            (&mut self.rally_wait, "rally")
        } else {
            (&mut self.fence_wait, "fence")
        };
        let Some(w) = wait.as_mut() else {
            return Vec::new();
        };
        if now.duration_since(w.since) < WAIT_TIMEOUT {
            return Vec::new();
        }
        w.retries += 1;
        if w.retries > MAX_RETRIES {
            let kind = w.kind;
            *wait = None;
            if rally {
                self.rally_ul = None;
                self.rally_points.clear();
            } else {
                self.fence_ul = None;
                self.fence_poly = None;
            }
            let _ = kind;
            let msg = if rally {
                i18n::tr!("be.gcsd.site_link.rally_total_timeout")
            } else {
                i18n::tr!("be.gcsd.site_link.fence_total_timeout")
            };
            return vec![err(prefix, "timeout", &msg)];
        }
        w.since = now;
        let param = if rally {
            RALLY_TOTAL
        } else {
            fence_link::FENCE_TOTAL_PARAM
        };
        let action = match w.kind {
            WaitKind::Read => rally_link::param_read_msg(param, self.sysid),
            WaitKind::Set => rally_link::param_set_msg(param, f32::from(w.expect), self.sysid),
            WaitKind::Clear => rally_link::param_set_msg(param, 0.0, self.sysid),
        };
        vec![Action::Send(action)]
    }
}

impl Default for SiteLink {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mission::rally::RallyPoint;

    fn t0() -> Instant {
        Instant::now()
    }

    fn rp(lat: f64) -> RallyPoint {
        RallyPoint::new(lat, 8.0, 80, 40, 9000, 1).unwrap()
    }

    fn has_send(actions: &[Action], pred: impl Fn(&MavMessage) -> bool) -> bool {
        actions
            .iter()
            .any(|a| matches!(a, Action::Send(m) if pred(m)))
    }

    fn has_cast(actions: &[Action], needle: &str) -> bool {
        actions
            .iter()
            .any(|a| matches!(a, Action::Broadcast(s) if s.contains(needle)))
    }

    #[test]
    fn rally_download_reads_total_before_fetching() {
        let now = t0();
        let mut s = SiteLink::new();
        let a = s.submit_rally(server::rally_cmd::RallyCmd::Download, now);
        assert!(has_send(&a, |m| matches!(
            m,
            MavMessage::PARAM_REQUEST_READ(_)
        )));
        assert!(!has_send(&a, |m| matches!(
            m,
            MavMessage::RALLY_FETCH_POINT(_)
        )));
        // 飞控回 RALLY_TOTAL=0：单条不算，连续两次一致才直接完成且不发 FETCH
        assert!(
            s.on_param("RALLY_TOTAL", 0, 1, now).is_empty(),
            "a single readback is only a candidate and must not answer early"
        );
        let a = s.on_param("RALLY_TOTAL", 0, 1, now);
        assert!(has_cast(&a, "\"rally.points\""));
        assert!(!has_send(&a, |m| matches!(
            m,
            MavMessage::RALLY_FETCH_POINT(_)
        )));
    }

    #[test]
    fn rally_download_fetches_each_point_and_finishes() {
        let now = t0();
        let mut s = SiteLink::new();
        s.submit_rally(server::rally_cmd::RallyCmd::Download, now);
        assert!(s.on_param("RALLY_TOTAL", 1, 1, now).is_empty());
        let a = s.on_param("RALLY_TOTAL", 1, 1, now);
        assert!(has_send(
            &a,
            |m| matches!(m, MavMessage::RALLY_FETCH_POINT(d) if d.idx == 0)
        ));
        let a = s.on_mav(
            &MavMessage::RALLY_POINT(mav_core::mavlink::dialects::all::RALLY_POINT_DATA {
                lat: 470_000_000,
                lng: 80_000_000,
                alt: 80,
                break_alt: 40,
                land_dir: 9000,
                target_system: 1,
                target_component: 1,
                idx: 0,
                count: 1,
                flags: mav_core::mavlink::dialects::all::RallyFlags::FAVORABLE_WIND,
            }),
            now,
        );
        assert!(has_cast(&a, "\"rally.points\""));
        assert!(has_cast(&a, "\"done\""));
    }

    #[test]
    fn rally_download_rejects_alt_frame_point_with_explicit_error() {
        let now = t0();
        let mut s = SiteLink::new();
        s.submit_rally(server::rally_cmd::RallyCmd::Download, now);
        assert!(s.on_param("RALLY_TOTAL", 1, 1, now).is_empty());
        let a = s.on_param("RALLY_TOTAL", 1, 1, now);
        assert!(has_send(&a, |m| matches!(
            m,
            MavMessage::RALLY_FETCH_POINT(_)
        )));
        let msg = MavMessage::RALLY_POINT(mav_core::mavlink::dialects::all::RALLY_POINT_DATA {
            lat: 470_000_000,
            lng: 80_000_000,
            alt: 80,
            break_alt: 40,
            land_dir: 9000,
            target_system: 1,
            target_component: 1,
            idx: 0,
            count: 1,
            flags: mav_core::mavlink::dialects::all::RallyFlags::ALT_FRAME,
        });
        let a = s.on_mav(&msg, now);
        assert!(has_cast(&a, "rally.error"));
        assert!(has_cast(&a, "\"unsupported\""));
        assert!(
            !has_cast(&a, "rally.points"),
            "a point with approximate flags must not be delivered as valid"
        );
        assert!(!s.rally_busy());
    }

    #[test]
    fn rally_upload_waits_for_total_ack_then_pushes_points_one_per_tick() {
        let now = t0();
        let mut s = SiteLink::new();
        let a = s.submit_rally(
            server::rally_cmd::RallyCmd::Upload(vec![rp(47.0), rp(47.1)]),
            now,
        );
        assert!(has_send(&a, |m| matches!(m, MavMessage::PARAM_SET(_))));
        // 参数回读前 tick 不推点
        let a = s.tick(now);
        assert!(!has_send(&a, |m| matches!(m, MavMessage::RALLY_POINT(_))));
        // 回读确认：两次一致才进入 Sending
        let a = s.on_param("RALLY_TOTAL", 2, 1, now);
        assert!(a.is_empty(), "the first readback is only a candidate");
        let a = s.on_param("RALLY_TOTAL", 2, 1, now);
        assert!(a.is_empty());
        let a = s.tick(now);
        assert!(has_send(
            &a,
            |m| matches!(m, MavMessage::RALLY_POINT(d) if d.idx == 0 && d.count == 2)
        ));
        assert!(!has_cast(&a, "\"done\""));
        let a = s.tick(now);
        assert!(has_send(
            &a,
            |m| matches!(m, MavMessage::RALLY_POINT(d) if d.idx == 1 && d.count == 2)
        ));
        assert!(
            !has_cast(&a, "\"done\""),
            "after the last point is sent (same tick), done must not be broadcast yet"
        );
        assert!(
            s.rally_busy(),
            "must wait for the next tick to confirm no points remain"
        );
        let a = s.tick(now);
        assert!(!has_send(&a, |m| matches!(m, MavMessage::RALLY_POINT(_))));
        assert!(has_cast(&a, "\"done\""));
        assert!(!s.rally_busy());
    }

    #[test]
    fn rally_upload_fails_if_total_readback_mismatches() {
        let now = t0();
        let mut s = SiteLink::new();
        s.submit_rally(server::rally_cmd::RallyCmd::Upload(vec![rp(47.0)]), now);
        // 单次不匹配只是候选：还不能判失败（可能是上一条在途的旧值）
        let a = s.on_param("RALLY_TOTAL", 0, 1, now);
        assert!(!has_cast(&a, "rally.error"));
        assert!(s.rally_busy());
        // 连续两次都是不匹配值才拒绝
        let a = s.on_param("RALLY_TOTAL", 0, 1, now);
        assert!(has_cast(&a, "rally.error"));
        assert!(
            !s.rally_busy(),
            "must be able to retry immediately after failure"
        );
        // 立刻重试同一批点：可以马上提交
        let a = s.submit_rally(server::rally_cmd::RallyCmd::Upload(vec![rp(47.0)]), now);
        assert!(has_send(&a, |m| matches!(m, MavMessage::PARAM_SET(_))));
    }

    #[test]
    fn rally_clear_sets_total_zero() {
        let now = t0();
        let mut s = SiteLink::new();
        let a = s.submit_rally(server::rally_cmd::RallyCmd::Clear, now);
        assert!(has_send(
            &a,
            |m| matches!(m, MavMessage::PARAM_SET(d) if d.param_value == 0.0)
        ));
        // Clear 期望 0：也必须两次一致，单条 0 不能确认
        let a = s.on_param("RALLY_TOTAL", 0, 1, now);
        assert!(a.is_empty());
        assert!(
            s.rally_busy(),
            "a single readback does not finish a clear in progress"
        );
        let a = s.on_param("RALLY_TOTAL", 0, 1, now);
        assert!(has_cast(&a, "\"rally.points\""));
    }

    #[test]
    fn handshake_timeout_retries_then_errors() {
        let now = t0();
        let mut s = SiteLink::new();
        s.submit_rally(server::rally_cmd::RallyCmd::Download, now);
        let later = now + WAIT_TIMEOUT + Duration::from_millis(1);
        let mut at = later;
        for _ in 0..MAX_RETRIES {
            let a = s.tick(at);
            assert!(has_send(&a, |m| matches!(
                m,
                MavMessage::PARAM_REQUEST_READ(_)
            )));
            at += WAIT_TIMEOUT + Duration::from_millis(1);
        }
        let a = s.tick(at);
        assert!(has_cast(&a, "rally.error"));
        assert!(!s.rally_busy());
    }

    #[test]
    fn busy_rejects_second_command() {
        let now = t0();
        let mut s = SiteLink::new();
        s.submit_rally(server::rally_cmd::RallyCmd::Download, now);
        let a = s.submit_rally(server::rally_cmd::RallyCmd::Clear, now);
        assert!(has_cast(&a, "\"busy\""));
    }

    #[test]
    fn fence_upload_sets_total_to_vertices_plus_two() {
        let now = t0();
        let mut s = SiteLink::new();
        let poly = mf::PolyFence {
            return_point: mf::FencePoint {
                lat: 47.0,
                lng: 8.0,
            },
            vertices: vec![
                mf::FencePoint {
                    lat: 47.0,
                    lng: 8.0
                };
                3
            ],
        };
        let a = s.submit_fence(server::fence_cmd::FenceCmd::Set(poly), now);
        assert!(has_send(
            &a,
            |m| matches!(m, MavMessage::PARAM_SET(d) if d.param_value == 5.0)
        ));
        assert!(s.on_param("FENCE_TOTAL", 5, 1, now).is_empty());
        let a = s.on_param("FENCE_TOTAL", 5, 1, now);
        assert!(a.is_empty());
        // 第一个 tick 推 idx=0
        let a = s.tick(now);
        assert!(has_send(
            &a,
            |m| matches!(m, MavMessage::FENCE_POINT(d) if d.idx == 0 && d.count == 5)
        ));
    }

    #[test]
    fn statustext_error_aborts_active_flow() {
        let now = t0();
        let mut s = SiteLink::new();
        s.submit_rally(server::rally_cmd::RallyCmd::Upload(vec![rp(47.0)]), now);
        let msg = MavMessage::STATUSTEXT(mav_core::mavlink::dialects::all::STATUSTEXT_DATA {
            severity: mav_core::mavlink::dialects::all::MavSeverity::MAV_SEVERITY_WARNING,
            text: "Bad rally point count".into(),
        });
        let a = s.on_mav(&msg, now);
        assert!(has_cast(&a, "rally.error"));
        assert!(!s.rally_busy());
    }

    #[test]
    fn param_from_other_sysid_is_ignored() {
        let now = t0();
        let mut s = SiteLink::new();
        assert_eq!(s.sysid, 1);
        s.submit_rally(server::rally_cmd::RallyCmd::Download, now);
        // 其他系统（sysid=2）广播同名参数，即使重复多次也不能作为回执
        for _ in 0..3 {
            assert!(s.on_param("RALLY_TOTAL", 3, 2, now).is_empty());
        }
        assert!(
            s.rally_busy(),
            "a readback from another flight controller must not advance or finish the state machine"
        );
        // 切到本飞控 sysid 后，两次一致才确认
        s.set_sysid(2);
        assert!(s.on_param("RALLY_TOTAL", 3, 2, now).is_empty());
        let a = s.on_param("RALLY_TOTAL", 3, 2, now);
        assert!(has_send(
            &a,
            |m| matches!(m, MavMessage::RALLY_FETCH_POINT(d) if d.idx == 0)
        ));
    }

    #[test]
    fn stale_then_real_value_needs_two_real_samples() {
        let now = t0();
        let mut s = SiteLink::new();
        s.submit_rally(
            server::rally_cmd::RallyCmd::Upload(vec![rp(47.0), rp(47.1)]),
            now,
        );
        // A = 上一条在途操作的旧值 0：单次不能确认，也不能立刻判失败
        let a = s.on_param("RALLY_TOTAL", 0, 1, now);
        assert!(a.is_empty());
        assert!(s.rally_busy());
        // 真实值 B=2 第一次：与 A 不同，只替换候选，仍不确认、不启动流程
        let a = s.on_param("RALLY_TOTAL", 2, 1, now);
        assert!(a.is_empty());
        let a = s.tick(now);
        assert!(!has_send(&a, |m| matches!(m, MavMessage::RALLY_POINT(_))));
        // 真实值 B=2 第二次：两次一致确认，tick 才开始推点
        let a = s.on_param("RALLY_TOTAL", 2, 1, now);
        assert!(a.is_empty());
        let a = s.tick(now);
        assert!(has_send(
            &a,
            |m| matches!(m, MavMessage::RALLY_POINT(d) if d.idx == 0 && d.count == 2)
        ));
    }

    #[test]
    fn single_stale_value_does_not_confirm_clear() {
        let now = t0();
        let mut s = SiteLink::new();
        s.submit_rally(server::rally_cmd::RallyCmd::Clear, now);
        // A = 旧的上传数 2（单次不判失败）
        assert!(s.on_param("RALLY_TOTAL", 2, 1, now).is_empty());
        assert!(s.rally_busy());
        // B = 0 第一次：候选更新为 0，仍不确认（Clear 期望 0 必须两次一致）
        assert!(s.on_param("RALLY_TOTAL", 0, 1, now).is_empty());
        assert!(s.rally_busy());
        // B = 0 第二次：确认清空
        let a = s.on_param("RALLY_TOTAL", 0, 1, now);
        assert!(has_cast(&a, "\"rally.points\""));
        assert!(has_cast(&a, "\"done\""));
        assert!(!s.rally_busy());
    }

    #[test]
    fn handshake_retry_reasks_and_matching_readback_confirms() {
        let now = t0();
        let mut s = SiteLink::new();
        s.submit_rally(server::rally_cmd::RallyCmd::Download, now);
        // 飞控主动广播（或残留）一条旧值 → 只记为候选，不启动 FETCH
        let a = s.on_param("RALLY_TOTAL", 4, 1, now);
        assert!(a.is_empty());
        assert!(s.rally_busy());
        // 超时重发握手请求，让飞控再次回读；不是直接判错
        let later = now + WAIT_TIMEOUT + Duration::from_millis(1);
        let a = s.tick(later);
        assert!(has_send(&a, |m| matches!(
            m,
            MavMessage::PARAM_REQUEST_READ(_)
        )));
        assert!(!has_cast(&a, "rally.error"));
        // 飞控对重发请求回读相同值 → 与候选一致，确认并开始 FETCH
        let a = s.on_param("RALLY_TOTAL", 4, 1, later);
        assert!(has_send(
            &a,
            |m| matches!(m, MavMessage::RALLY_FETCH_POINT(d) if d.idx == 0)
        ));
    }

    #[test]
    fn fence_upload_done_only_on_tick_after_last_point() {
        let now = t0();
        let mut s = SiteLink::new();
        let poly = mf::PolyFence {
            return_point: mf::FencePoint {
                lat: 47.0,
                lng: 8.0,
            },
            vertices: vec![
                mf::FencePoint {
                    lat: 47.0,
                    lng: 8.0
                };
                3
            ],
        };
        s.submit_fence(server::fence_cmd::FenceCmd::Set(poly), now);
        assert!(s.on_param("FENCE_TOTAL", 5, 1, now).is_empty());
        assert!(s.on_param("FENCE_TOTAL", 5, 1, now).is_empty());
        // FENCE_TOTAL = 5 → 5 个点 idx 0..=4，每 tick 推一个
        for idx in 0..=4u8 {
            let a = s.tick(now);
            assert!(has_send(
                &a,
                |m| matches!(m, MavMessage::FENCE_POINT(d) if d.idx == idx && d.count == 5)
            ));
            assert!(
                !has_cast(&a, "\"done\""),
                "tick for idx={idx} must not report done early"
            );
        }
        assert!(s.fence_busy());
        let a = s.tick(now);
        assert!(!has_send(&a, |m| matches!(m, MavMessage::FENCE_POINT(_))));
        assert!(has_cast(&a, "\"done\""));
        assert!(!s.fence_busy());
    }

    fn statustext(text: &str) -> MavMessage {
        MavMessage::STATUSTEXT(mav_core::mavlink::dialects::all::STATUSTEXT_DATA {
            severity: mav_core::mavlink::dialects::all::MavSeverity::MAV_SEVERITY_WARNING,
            text: text.into(),
        })
    }

    #[test]
    fn transient_fence_warnings_do_not_abort_upload() {
        // SITL (ArduCopter 4.7.2) 实测：逐点上传围栏期间，固件会对“目前已完成点数”
        // 发出中间检查文本。它们不是本次 FENCE_POINT 被拒，不能中止上传。
        let now = t0();
        let mut s = SiteLink::new();
        let poly = mf::PolyFence {
            return_point: mf::FencePoint {
                lat: 47.3977,
                lng: 8.5457,
            },
            vertices: vec![
                mf::FencePoint {
                    lat: 47.3960,
                    lng: 8.5440,
                };
                4
            ],
        };
        s.submit_fence(server::fence_cmd::FenceCmd::Set(poly), now);
        assert!(s.on_param("FENCE_TOTAL", 6, 1, now).is_empty());
        assert!(s.on_param("FENCE_TOTAL", 6, 1, now).is_empty());
        let a = s.tick(now);
        assert!(has_send(&a, |m| matches!(m, MavMessage::FENCE_POINT(_))));
        for text in [
            "AC_Fence: invalid polygon vertex count 1",
            "PreArm: Polygon fence(s) invalid",
        ] {
            let a = s.on_mav(&statustext(text), now);
            assert!(
                a.is_empty(),
                "{text} is a transitional notice and must not abort the upload"
            );
        }
        assert!(s.fence_busy(), "fence upload must still be in progress");
        // 真正的协议级拒绝文本仍必须中止。
        let a = s.on_mav(&statustext("Invalid fence point, bad count (6 vs 5)"), now);
        assert!(has_cast(&a, "fence.error"));
        assert!(!s.fence_busy());
    }

    #[test]
    fn protocol_errors_outside_active_flow_are_ignored() {
        // 没有在途操作时，广播里出现同类文本不应弹错误。
        let now = t0();
        let mut s = SiteLink::new();
        assert!(
            s.on_mav(&statustext("Bad rally point count"), now)
                .is_empty()
        );
        assert!(
            s.on_mav(&statustext("Invalid fence point, bad count"), now)
                .is_empty()
        );
    }

    #[test]
    fn link_down_aborts_in_flight_and_resets() {
        let now = t0();
        let mut s = SiteLink::new();
        // rally：参数回读已确认，正在下载（FETCH 已发）
        s.submit_rally(server::rally_cmd::RallyCmd::Download, now);
        assert!(s.on_param("RALLY_TOTAL", 1, 1, now).is_empty());
        let a = s.on_param("RALLY_TOTAL", 1, 1, now);
        assert!(has_send(&a, |m| matches!(
            m,
            MavMessage::RALLY_FETCH_POINT(_)
        )));
        // fence：上传在等参数回读
        let poly = mf::PolyFence {
            return_point: mf::FencePoint {
                lat: 47.0,
                lng: 8.0,
            },
            vertices: vec![
                mf::FencePoint {
                    lat: 47.0,
                    lng: 8.0
                };
                3
            ],
        };
        s.submit_fence(server::fence_cmd::FenceCmd::Set(poly), now);
        assert!(s.rally_busy() && s.fence_busy());

        let a = s.on_link_down(now);
        assert_eq!(a.len(), 2, "one error broadcast each for rally and fence");
        assert!(has_cast(&a, "rally.error"));
        assert!(has_cast(&a, "fence.error"));
        assert!(has_cast(&a, "\"code\":\"disconnected\""));
        assert!(has_cast(
            &a,
            &i18n::tr!("be.gcsd.site_link.link_down_aborted")
        ));
        assert!(
            !s.rally_busy() && !s.fence_busy(),
            "all in-flight state must be cleared"
        );

        // 复位彻底：超时点之后 tick 不会继续重试、推点或重复报错
        let a = s.tick(now + WAIT_TIMEOUT + Duration::from_millis(1));
        assert!(a.is_empty(), "tick must be silent after link-down reset");
        // 重连后可立刻重新提交，状态机从干净开始
        let a = s.submit_fence(server::fence_cmd::FenceCmd::Download, now);
        assert!(has_send(&a, |m| matches!(
            m,
            MavMessage::PARAM_REQUEST_READ(_)
        )));
        let a = s.on_param("FENCE_TOTAL", 0, 1, now);
        assert!(
            a.is_empty(),
            "the first frame on a new link is only a candidate"
        );
        let a = s.on_param("FENCE_TOTAL", 0, 1, now);
        assert!(has_cast(&a, "fence.progress"));
        assert!(!s.fence_busy());
    }

    #[test]
    fn link_down_when_idle_is_silent() {
        let mut s = SiteLink::new();
        assert!(s.on_link_down(t0()).is_empty());
        assert!(s.on_send_failed(t0()).is_empty());
    }
}
