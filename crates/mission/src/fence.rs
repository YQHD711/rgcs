//! 多边形围栏（兼容 `FENCE_POINT` 协议）状态机（纯逻辑，可完全单测）。
//!
//! ## 依据
//!
//! 按 ArduPilot 4.5 `libraries/AC_Fence/AC_PolyFence_loader.cpp` 的
//! `handle_msg_fence_point` / `handle_msg_fetch_fence_point` 实现。
//! 与早先按文档推测的版本有三处关键差异：
//!
//!   1. **点数必须含 return point 与闭合点**：`FENCE_TOTAL = 顶点数 + 2`。
//!      idx 0 = return point，idx 1..=V = 顶点，idx V+1 = 闭合点（坐标不写存储，
//!      只用来把顶点数定为 V）。`FENCE_TOTAL != 0 且 < 5` 时飞控直接回
//!      `Invalid FENCE_TOTAL` —— 这正是探针里设成 4 时看到的报错。
//!   2. **先设 `FENCE_TOTAL` 再推点**，且每条 `FENCE_POINT.count` 必须等于
//!      飞控当前的 `FENCE_TOTAL`，否则回 `Invalid fence point, bad count`。
//!   3. **上传没有任何回执**：飞控不原样回显，只写存储或发 STATUSTEXT。
//!      「推完」不等于「存好」，要核对只能重新读参数或 `FETCH` 抽查。
//!
//! 下载同理：`FETCH idx=0` 拿 return point 并读出总数；`idx = total-1` 是
//! 闭合点的合成回执（飞控把第一个顶点再发一遍），不要当成独立顶点。

/// 一个围栏点（WGS84 度）。链路字段是 f32。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FencePoint {
    pub lat: f32,
    pub lng: f32,
}

/// 围栏的几何：一个 return point + 若干多边形顶点。
#[derive(Debug, Clone, PartialEq)]
pub struct PolyFence {
    pub return_point: FencePoint,
    pub vertices: Vec<FencePoint>,
}

impl PolyFence {
    /// 兼容协议至少 3 个顶点（total = V+2 ≥ 5）。
    pub const MIN_VERTICES: usize = 3;
    /// `FENCE_TOTAL` 是 u8，V+2 ≤ 255 → V ≤ 253。
    pub const MAX_VERTICES: usize = 253;

    pub fn total(&self) -> u8 {
        (self.vertices.len() + 2) as u8
    }

    pub fn validate(&self) -> Result<(), String> {
        let v = self.vertices.len();
        if v < Self::MIN_VERTICES {
            return Err(i18n::tr!(
                "be.mission_misc.fence.min_vertices",
                "min" => Self::MIN_VERTICES,
                "current" => v
            ));
        }
        if v > Self::MAX_VERTICES {
            return Err(i18n::tr!(
                "be.mission_misc.fence.max_vertices",
                "max" => Self::MAX_VERTICES,
                "current" => v
            ));
        }
        Ok(())
    }
}

/// 飞控回给我们的语义。
#[derive(Debug, Clone, PartialEq)]
pub enum FenceMsg {
    /// `FETCH` 的回执（`FENCE_POINT`，带 count 与坐标）
    Point {
        idx: u8,
        count: u8,
        point: FencePoint,
    },
    /// STATUSTEXT（错误提前暴露，不必等满超时）
    Text(String),
}

/// 我们该发什么。
#[derive(Debug, Clone, PartialEq)]
pub enum FenceTx {
    /// 写 `FENCE_TOTAL` 参数（上传前必须先写，清空写 0）
    SetTotal(u8),
    /// 推第 idx 个点（0 起，count 必须等于 FENCE_TOTAL）
    Point {
        idx: u8,
        count: u8,
        point: FencePoint,
    },
    /// 读回第 idx 个点
    Fetch { idx: u8 },
}

/// 重传次数上限。
pub const MAX_RETRIES: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    Idle,
    Running,
    Sending,
    Done,
    Failed,
}

// ---------------------------------------------------------------------------
// 上传
// ---------------------------------------------------------------------------

pub struct Uploader {
    fence: PolyFence,
    /// 下一个要推的 idx（0 起，0 = return point，V+1 = 闭合点）
    next: u8,
    state: State,
    last_err: String,
}

impl Uploader {
    pub fn new(fence: PolyFence) -> Self {
        Self {
            fence,
            next: 0,
            state: State::Idle,
            last_err: String::new(),
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn error(&self) -> &str {
        &self.last_err
    }

    pub fn total(&self) -> u8 {
        self.fence.total()
    }

    /// 第一步：把 `FENCE_TOTAL` 写成 N（含 return point 与闭合点）。
    pub fn start(&mut self) -> Result<FenceTx, String> {
        if let Err(e) = self.fence.validate() {
            self.fail(&e);
            return Err(self.last_err.clone());
        }
        self.state = State::Running;
        self.next = 0;
        Ok(FenceTx::SetTotal(self.fence.total()))
    }

    /// 收到 `PARAM_VALUE FENCE_TOTAL` 的回读确认。
    pub fn on_param_total(&mut self, value: u8) -> Result<(), String> {
        if self.state != State::Running {
            return Err(i18n::tr!("be.mission_misc.fence.uploader_not_running"));
        }
        let want = self.fence.total();
        if value != want {
            self.fail(&i18n::tr!(
                "be.mission_misc.fence.total_mismatch",
                "value" => value,
                "want" => want
            ));
            return Err(self.last_err.clone());
        }
        self.state = State::Sending;
        Ok(())
    }

    /// 取下一个要推的点；推完返回 None 并置 Done。
    ///
    /// **最后一个点返回时仍留在 `Sending`**：调用方先把这条消息真正交给发送队列，
    /// 下一次调用（下一个 tick）发现没有剩余点才置 `Done`，避免「最后一点刚入队
    /// 就广播完成」。`Done` 只表示全部点已交给发送队列，不代表飞控已确认。
    pub fn next_point(&mut self) -> Option<FenceTx> {
        if self.state != State::Sending {
            return None;
        }
        let v = self.fence.vertices.len() as u8;
        let idx = self.next;
        let point = if idx == 0 {
            self.fence.return_point
        } else if idx <= v {
            self.fence.vertices[(idx - 1) as usize]
        } else if idx == v + 1 {
            // 闭合点：飞控只用来定顶点数，坐标按惯例发第一个顶点
            self.fence.vertices[0]
        } else {
            self.state = State::Done;
            return None;
        };
        let tx = FenceTx::Point {
            idx,
            count: self.fence.total(),
            point,
        };
        self.next = self.next.saturating_add(1);
        Some(tx)
    }

    fn fail(&mut self, msg: &str) {
        self.state = State::Failed;
        self.last_err = msg.to_string();
    }
}

/// 清空围栏：把 `FENCE_TOTAL` 写成 0。
pub fn clear() -> FenceTx {
    FenceTx::SetTotal(0)
}

// ---------------------------------------------------------------------------
// 下载
// ---------------------------------------------------------------------------

pub struct Downloader {
    total: u8,
    /// 下一个要 FETCH 的 idx（0 = return point，1..=total-2 = 顶点）
    next: u8,
    return_point: Option<FencePoint>,
    vertices: Vec<FencePoint>,
    retries: u8,
    state: State,
    last_err: String,
}

impl Downloader {
    /// `total` 来自 `FENCE_TOTAL` 参数（total==0 表示没有围栏）。
    pub fn new(total: u8) -> Self {
        Self {
            total,
            next: 0,
            return_point: None,
            vertices: Vec::new(),
            retries: 0,
            state: State::Idle,
            last_err: String::new(),
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn error(&self) -> &str {
        &self.last_err
    }

    pub fn return_point(&self) -> Option<FencePoint> {
        self.return_point
    }

    pub fn vertices(&self) -> &[FencePoint] {
        &self.vertices
    }

    /// 开始下载。total==0 或 <5（不合法/未配置）直接结束。
    pub fn start(&mut self) -> Option<FenceTx> {
        self.next = 0;
        self.return_point = None;
        self.vertices.clear();
        self.retries = 0;
        if self.total < 5 {
            self.state = State::Done;
            return None;
        }
        self.state = State::Running;
        Some(FenceTx::Fetch { idx: 0 })
    }

    /// 还需要 FETCH 的最后一个 idx 是 total-2（顶点），total-1 是闭合点不取。
    pub fn on_message(&mut self, m: FenceMsg) -> Result<Option<FenceTx>, String> {
        if self.state != State::Running {
            return Err(i18n::tr!("be.mission_misc.fence.downloader_not_running"));
        }
        match m {
            FenceMsg::Text(t) => Err(i18n::tr!("be.mission_misc.fence.fc_text", "text" => t)),
            FenceMsg::Point { idx, count, point } => {
                if idx != self.next {
                    return Err(i18n::tr!(
                        "be.mission_misc.fence.reply_idx_mismatch",
                        "idx" => idx,
                        "expected" => self.next
                    ));
                }
                if count != self.total {
                    return Err(i18n::tr!(
                        "be.mission_misc.fence.reply_count_mismatch",
                        "count" => count,
                        "total" => self.total
                    ));
                }
                self.retries = 0;
                if idx == 0 {
                    self.return_point = Some(point);
                } else {
                    self.vertices.push(point);
                }
                self.next = self.next.saturating_add(1);
                if self.next > self.total.saturating_sub(2) {
                    self.state = State::Done;
                    return Ok(None);
                }
                Ok(Some(FenceTx::Fetch { idx: self.next }))
            }
        }
    }

    pub fn on_timeout(&mut self) -> Option<FenceTx> {
        if self.state != State::Running {
            return None;
        }
        if self.retries >= MAX_RETRIES {
            self.state = State::Failed;
            self.last_err = i18n::tr!(
                "be.mission_misc.fence.retry_exhausted",
                "index" => self.next,
                "retries" => MAX_RETRIES
            );
            return None;
        }
        self.retries += 1;
        Some(FenceTx::Fetch { idx: self.next })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poly(v: usize) -> PolyFence {
        let vertices = (0..v)
            .map(|i| FencePoint {
                lat: 47.0 + i as f32 * 0.001,
                lng: 8.0 + i as f32 * 0.001,
            })
            .collect();
        PolyFence {
            return_point: FencePoint {
                lat: 47.0,
                lng: 8.0,
            },
            vertices,
        }
    }

    #[test]
    fn total_includes_return_point_and_closing_point() {
        assert_eq!(
            poly(4).total(),
            6,
            "4 vertices = 6 FENCE_POINT items (matches the AP forum)"
        );
        assert_eq!(poly(3).total(), 5);
    }

    #[test]
    fn rejects_too_few_or_too_many_vertices() {
        assert!(
            Uploader::new(poly(2)).start().is_err(),
            "fewer than 3 vertices makes the FC report Invalid FENCE_TOTAL"
        );
        assert!(Uploader::new(poly(254)).start().is_err());
        assert!(Uploader::new(poly(3)).start().is_ok());
    }

    #[test]
    fn upload_sets_total_first_then_sends_points_in_order() {
        let mut u = Uploader::new(poly(3));
        assert_eq!(u.start().unwrap(), FenceTx::SetTotal(5));
        assert_eq!(
            u.next_point(),
            None,
            "no points before the total is read back"
        );
        u.on_param_total(5).unwrap();
        let mut idxs = Vec::new();
        while let Some(FenceTx::Point { idx, count, .. }) = u.next_point() {
            assert_eq!(count, 5);
            idxs.push(idx);
        }
        assert_eq!(
            idxs,
            vec![0, 1, 2, 3, 4],
            "0=return point, 1..=3=vertices, 4=closing point"
        );
        assert_eq!(u.state(), State::Done);
    }

    #[test]
    fn closing_point_repeats_first_vertex() {
        let mut u = Uploader::new(poly(3));
        u.start().unwrap();
        u.on_param_total(5).unwrap();
        let mut last = None;
        while let Some(tx) = u.next_point() {
            last = Some(tx);
        }
        match last.unwrap() {
            FenceTx::Point { idx, point, .. } => {
                assert_eq!(idx, 4);
                assert_eq!(point, poly(3).vertices[0]);
            }
            other => panic!("expected Point, got {other:?}"),
        }
    }

    /// 最后一个点（闭合点）返回时仍要留在 Sending：只交给调用方去发送，
    /// 下一次调用发现已无剩余点才置 Done。
    #[test]
    fn last_point_stays_sending_until_next_call() {
        let mut u = Uploader::new(poly(3));
        u.start().unwrap();
        u.on_param_total(5).unwrap();
        for _ in 0..4 {
            let tx = u
                .next_point()
                .expect("the first 4 points (idx 0..=3) should be returned");
            assert!(matches!(tx, FenceTx::Point { .. }));
            assert_eq!(u.state(), State::Sending);
        }
        assert!(matches!(
            u.next_point(),
            Some(FenceTx::Point { idx: 4, .. })
        ));
        assert_eq!(
            u.state(),
            State::Sending,
            "handing out the last point must not mark Done in the same call"
        );
        assert_eq!(u.next_point(), None);
        assert_eq!(u.state(), State::Done);
    }

    #[test]
    fn upload_total_mismatch_fails() {
        let mut u = Uploader::new(poly(3));
        u.start().unwrap();
        assert!(u.on_param_total(4).is_err());
        assert_eq!(u.state(), State::Failed);
        assert_eq!(u.next_point(), None);
    }

    #[test]
    fn download_skips_closing_point_and_reads_return_point() {
        let mut d = Downloader::new(5);
        assert_eq!(d.start(), Some(FenceTx::Fetch { idx: 0 }));
        d.on_message(FenceMsg::Point {
            idx: 0,
            count: 5,
            point: FencePoint { lat: 1.0, lng: 2.0 },
        })
        .unwrap();
        for i in 1..=3u8 {
            let tx = d
                .on_message(FenceMsg::Point {
                    idx: i,
                    count: 5,
                    point: FencePoint {
                        lat: 3.0 + i as f32,
                        lng: 4.0,
                    },
                })
                .unwrap();
            if i == 3 {
                assert_eq!(tx, None, "idx=4 is the closing point, stop fetching");
            }
        }
        assert_eq!(d.state(), State::Done);
        assert_eq!(d.return_point(), Some(FencePoint { lat: 1.0, lng: 2.0 }));
        assert_eq!(
            d.vertices().len(),
            3,
            "keep only real vertices, not the synthetic closing point"
        );
    }

    #[test]
    fn download_zero_or_invalid_total_ends_immediately() {
        for t in [0u8, 1, 4] {
            let mut d = Downloader::new(t);
            assert_eq!(d.start(), None);
            assert_eq!(d.state(), State::Done);
        }
    }

    #[test]
    fn download_retries_then_fails() {
        let mut d = Downloader::new(5);
        d.start();
        for _ in 0..MAX_RETRIES {
            assert_eq!(d.on_timeout(), Some(FenceTx::Fetch { idx: 0 }));
        }
        assert_eq!(d.on_timeout(), None);
        assert_eq!(d.state(), State::Failed);
    }

    #[test]
    fn download_count_mismatch_is_rejected() {
        let mut d = Downloader::new(5);
        d.start();
        assert!(
            d.on_message(FenceMsg::Point {
                idx: 0,
                count: 6,
                point: FencePoint { lat: 0.0, lng: 0.0 },
            })
            .is_err()
        );
    }

    #[test]
    fn clear_sets_total_zero() {
        assert_eq!(clear(), FenceTx::SetTotal(0));
    }
}
