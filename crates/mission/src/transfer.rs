//! 任务下载/上传状态机（纯逻辑，不依赖 MAVLink，可完全单测）。
//!
//! 协议细节见 `proto/mission.md` §3。这里只做三件事：
//! 产生"下一步该发什么"、消化"收到什么"、超时重传。
//!
//! 把协议逻辑与 IO 分开的好处：飞控不在也能测全部分支（超时、重传、乱序、ACK 失败），
//! 而这正是任务协议最容易写错的地方。

use crate::Waypoint;

/// 从 MAVLink 消息抽出来的最小语义集。
#[derive(Debug, Clone, PartialEq)]
pub enum MissionMsg {
    /// 飞控报告总条数
    Count { count: u16 },
    /// 飞控给来的一条航点
    Item { item: Waypoint },
    /// 飞控**要求**我们给第 seq 条（上传时用；方向与下载相反）
    Request { seq: u16 },
    /// 飞控对上传的最终确认
    Ack { kind: u8 },
}

/// 我们该发什么。
#[derive(Debug, Clone, PartialEq)]
pub enum MissionTx {
    /// 请求任务列表
    RequestList,
    /// 请求第 seq 条（下载）
    RequestItem { seq: u16 },
    /// 告诉飞控我们要传多少条（上传起点）
    Count { count: u16 },
    /// 第 seq 条数据（上传）
    Item { item: Waypoint },
}

/// MAV_MISSION_ACCEPTED
pub const ACK_ACCEPTED: u8 = 0;

/// 超时重传次数上限。飞控对重复请求是幂等的（会再发一次），所以重传安全。
pub const MAX_RETRIES: u8 = 3;

fn fail(reason: &str) -> String {
    reason.to_string()
}

// ---------------------------------------------------------------------------
// 下载
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DlState {
    Idle,
    WaitCount,
    WaitItem,
    Done,
}

/// 下载状态机。
pub struct Downloader {
    state: DlState,
    total: u16,
    next: u16,
    items: Vec<Waypoint>,
    retries: u8,
    /// 最近一次等待的 seq（重传时用）
    waiting: Option<u16>,
}

impl Default for Downloader {
    fn default() -> Self {
        Self::new()
    }
}

impl Downloader {
    pub fn new() -> Self {
        Self {
            state: DlState::Idle,
            total: 0,
            next: 0,
            items: Vec::new(),
            retries: 0,
            waiting: None,
        }
    }

    pub fn start(&mut self) -> MissionTx {
        self.state = DlState::WaitCount;
        self.retries = 0;
        self.waiting = None;
        MissionTx::RequestList
    }

    /// 超时：重发当前等待的那一步。返回 `None` 表示已放弃。
    pub fn on_timeout(&mut self) -> Option<MissionTx> {
        if self.retries >= MAX_RETRIES {
            self.state = DlState::Idle;
            return None;
        }
        self.retries += 1;
        Some(match self.state {
            DlState::WaitCount => MissionTx::RequestList,
            DlState::WaitItem => MissionTx::RequestItem {
                seq: self.waiting.unwrap_or(self.next),
            },
            _ => return None,
        })
    }

    pub fn on_message(&mut self, msg: MissionMsg) -> Result<Option<MissionTx>, String> {
        match (self.state, msg) {
            (DlState::WaitCount, MissionMsg::Count { count }) => {
                self.total = count;
                self.retries = 0;
                if count == 0 {
                    self.state = DlState::Done;
                    return Ok(None);
                }
                self.next = 0;
                self.waiting = Some(0);
                self.state = DlState::WaitItem;
                Ok(Some(MissionTx::RequestItem { seq: 0 }))
            }
            (DlState::WaitItem, MissionMsg::Item { item }) => {
                if item.seq != self.next {
                    // 乱序或重复：不写入，重新请求当前 seq
                    return Ok(Some(MissionTx::RequestItem { seq: self.next }));
                }
                self.items.push(item);
                self.next += 1;
                self.retries = 0;
                if self.next >= self.total {
                    self.state = DlState::Done;
                    Ok(None)
                } else {
                    self.waiting = Some(self.next);
                    Ok(Some(MissionTx::RequestItem { seq: self.next }))
                }
            }
            (state, other) => Err(fail(&i18n::tr!(
                "be.mission_misc.transfer.unexpected_download_message",
                "state" => format!("{state:?}"),
                "other" => format!("{other:?}")
            ))),
        }
    }

    pub fn is_done(&self) -> bool {
        self.state == DlState::Done
    }

    pub fn progress(&self) -> (u16, u16) {
        (self.next, self.total)
    }

    pub fn items(&self) -> &[Waypoint] {
        &self.items
    }

    pub fn into_items(self) -> Vec<Waypoint> {
        self.items
    }
}

// ---------------------------------------------------------------------------
// 上传
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UlState {
    Idle,
    WaitRequest,
    WaitAck,
    Done,
    Failed,
}

/// 上传状态机。
///
/// **方向与下载相反**（proto/mission.md §3）：我们先发 `Count`，
/// 然后**飞控来要**每一条，我们才发。搞反了会双方互相等死。
pub struct Uploader {
    state: UlState,
    items: Vec<Waypoint>,
    sent_count: bool,
    retries: u8,
    last_ack: Option<u8>,
}

impl Uploader {
    pub fn with_items(mut items: Vec<Waypoint>) -> Self {
        // **ArduPilot 的 mission index 0 是 home，不允许写入**：
        // AP_Mission::replace_cmd 在 index==0 时直接 return true 而不写存储
        // （AP_Mission.cpp:529-533，注释原话 "Writing index zero is not allowed, it must be home"）。
        //
        // 后果：不补占位的话，用户上传的**第一个航点会被静默丢弃**，而且飞控照回
        // MAV_MISSION_ACCEPTED —— 界面显示"上传成功"，下载回来却发现第一条坐标变成 0。
        // 这是实测踩到的（见 PITFALLS A7）。
        //
        // 统一补一条 home 占位：seq=0 给飞控忽略，真实航点从 seq=1 开始。
        if !items.is_empty() {
            let mut home = items[0].clone();
            home.command = 16; // NAV_WAYPOINT，内容无所谓（飞控不写）
            home.current = false;
            items.insert(0, home);
        }
        // 序号必须连续，飞控按 seq 要，断了会卡住
        for (i, w) in items.iter_mut().enumerate() {
            w.seq = i as u16;
        }
        Self {
            state: UlState::Idle,
            items,
            sent_count: false,
            retries: 0,
            last_ack: None,
        }
    }

    /// 实际会写入飞控的航点数（不含 seq=0 的 home 占位）。
    pub fn effective_len(&self) -> usize {
        self.items.len().saturating_sub(1)
    }

    pub fn start(&mut self) -> MissionTx {
        self.state = UlState::WaitRequest;
        self.sent_count = true;
        self.retries = 0;
        MissionTx::Count {
            count: self.items.len() as u16,
        }
    }

    pub fn on_timeout(&mut self) -> Option<MissionTx> {
        if self.retries >= MAX_RETRIES {
            self.state = UlState::Failed;
            return None;
        }
        self.retries += 1;
        // 重发 Count 让飞控重新开始要；飞控对已收到的 seq 幂等
        Some(MissionTx::Count {
            count: self.items.len() as u16,
        })
    }

    pub fn on_message(&mut self, msg: MissionMsg) -> Result<Option<MissionTx>, String> {
        match msg {
            MissionMsg::Request { seq } => {
                if !self.sent_count {
                    return Err(fail(&i18n::tr!(
                        "be.mission_misc.transfer.upload_request_before_count"
                    )));
                }
                let Some(item) = self.items.get(usize::from(seq)).cloned() else {
                    return Err(fail(&i18n::tr!(
                        "be.mission_misc.transfer.upload_seq_out_of_range",
                        "seq" => seq
                    )));
                };
                self.retries = 0;
                self.state = UlState::WaitRequest;
                // 最后一条发完就等 ACK
                if usize::from(seq) + 1 == self.items.len() {
                    self.state = UlState::WaitAck;
                }
                Ok(Some(MissionTx::Item { item }))
            }
            MissionMsg::Ack { kind } => {
                self.last_ack = Some(kind);
                if kind == ACK_ACCEPTED {
                    self.state = UlState::Done;
                    Ok(None)
                } else {
                    self.state = UlState::Failed;
                    Err(fail(&i18n::tr!(
                        "be.mission_misc.transfer.upload_rejected",
                        "kind" => kind
                    )))
                }
            }
            other => Err(fail(&i18n::tr!(
                "be.mission_misc.transfer.unexpected_upload_message",
                "other" => format!("{other:?}")
            ))),
        }
    }

    pub fn is_done(&self) -> bool {
        self.state == UlState::Done
    }

    pub fn is_failed(&self) -> bool {
        self.state == UlState::Failed
    }

    pub fn ack(&self) -> Option<u8> {
        self.last_ack
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wp(seq: u16) -> Waypoint {
        Waypoint::from_int(seq, 16, 6, 473_977_419 + i32::from(seq), 85_455_939, 50.0)
    }

    #[test]
    fn download_happy_path() {
        let mut d = Downloader::new();
        assert_eq!(d.start(), MissionTx::RequestList);
        let tx = d.on_message(MissionMsg::Count { count: 2 }).unwrap();
        assert_eq!(tx, Some(MissionTx::RequestItem { seq: 0 }));
        let tx = d.on_message(MissionMsg::Item { item: wp(0) }).unwrap();
        assert_eq!(tx, Some(MissionTx::RequestItem { seq: 1 }));
        let tx = d.on_message(MissionMsg::Item { item: wp(1) }).unwrap();
        assert_eq!(tx, None);
        assert!(d.is_done());
        assert_eq!(d.items().len(), 2);
    }

    #[test]
    fn download_empty_mission_is_immediately_done() {
        let mut d = Downloader::new();
        d.start();
        let tx = d.on_message(MissionMsg::Count { count: 0 }).unwrap();
        assert_eq!(tx, None);
        assert!(d.is_done());
        assert!(d.items().is_empty());
    }

    #[test]
    fn download_out_of_order_item_is_re_requested_not_stored() {
        let mut d = Downloader::new();
        d.start();
        d.on_message(MissionMsg::Count { count: 2 }).unwrap();
        // 飞控回了 seq=1（乱序），应该忽略并重新要 seq=0
        let tx = d.on_message(MissionMsg::Item { item: wp(1) }).unwrap();
        assert_eq!(tx, Some(MissionTx::RequestItem { seq: 0 }));
        assert!(
            d.items().is_empty(),
            "out-of-order items must not be stored"
        );
    }

    #[test]
    fn download_timeout_gives_up_after_max_retries() {
        let mut d = Downloader::new();
        d.start();
        for _ in 0..MAX_RETRIES {
            assert!(d.on_timeout().is_some());
        }
        assert!(
            d.on_timeout().is_none(),
            "must give up after exceeding the retry limit"
        );
    }

    #[test]
    fn upload_inserts_home_placeholder_at_seq_zero() {
        // ArduPilot 会丢弃 index 0 的写入，所以真实航点必须从 1 开始
        let u = Uploader::with_items(vec![wp(0), wp(1)]);
        assert_eq!(u.effective_len(), 2);
    }

    #[test]
    fn upload_waits_for_fc_to_request() {
        let mut u = Uploader::with_items(vec![wp(5), wp(9)]);
        // 2 个真实航点 + 1 条 home 占位 = 3
        assert_eq!(u.start(), MissionTx::Count { count: 3 });
        for seq in 0..3u16 {
            let tx = u.on_message(MissionMsg::Request { seq }).unwrap();
            match tx {
                Some(MissionTx::Item { item }) => assert_eq!(item.seq, seq),
                other => panic!("expected Item, got {other:?}"),
            }
        }
        let tx = u
            .on_message(MissionMsg::Ack { kind: ACK_ACCEPTED })
            .unwrap();
        assert_eq!(tx, None);
        assert!(u.is_done());
        assert_eq!(u.ack(), Some(ACK_ACCEPTED));
    }

    #[test]
    fn upload_rejected_by_fc_is_reported() {
        let mut u = Uploader::with_items(vec![wp(0)]);
        u.start();
        u.on_message(MissionMsg::Request { seq: 0 }).unwrap();
        u.on_message(MissionMsg::Request { seq: 1 }).unwrap();
        let err = u.on_message(MissionMsg::Ack { kind: 4 }).unwrap_err(); // MAV_MISSION_INVALID_SEQUENCE
        assert!(
            err.contains(&i18n::tr!("be.mission_misc.transfer.upload_rejected", "kind" => 4)),
            "{err}"
        );
        assert!(u.is_failed());
    }

    #[test]
    fn upload_request_out_of_range_is_rejected() {
        let mut u = Uploader::with_items(vec![wp(0)]);
        u.start();
        let err = u.on_message(MissionMsg::Request { seq: 99 }).unwrap_err();
        assert!(
            err.contains(
                &i18n::tr!("be.mission_misc.transfer.upload_seq_out_of_range", "seq" => 99)
            ),
            "{err}"
        );
    }
}
