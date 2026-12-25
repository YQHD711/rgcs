//! Rally（集结点）协议状态机（纯逻辑，不依赖 MAVLink，可完全单测）。
//!
//! ## 依据
//!
//! 本模块按 ArduPilot 4.5 的 `libraries/GCS_MAVLink/GCS_Rally.cpp` 实现，
//! 而不是按 MAVLink 文档推测。实测与文档的差异有三处，全都影响握手流程：
//!
//!   1. **上传不回显、没有 ACK**。`handle_rally_point` 只是校验后写存储：
//!      `idx >= RALLY_TOTAL` 回 `Bad rally point ID`，`count != RALLY_TOTAL`
//!      回 `Bad rally point count`。所以上传前必须先把 `RALLY_TOTAL` 参数
//!      设成 N 并等 `PARAM_VALUE` 回读确认；之后逐条推点，没有逐条确认。
//!   2. **清空不是 `count = 0` 的消息**。`count = 0` 会在 `packet.count !=
//!      RALLY_TOTAL` 处被拒。清空是把 `RALLY_TOTAL` 设成 0。
//!   3. **没有集结点时 `FETCH idx=0` 不回 `RALLY_POINT`**。`get_rally_point_with_index`
//!      返回 false，飞控只发一条 `STATUSTEXT "Failed to get rally point"`。
//!      所以总数必须从 `RALLY_TOTAL` 参数读，而不是从 0 号回执的 `count` 读。
//!
//! 另外 `idx` **从 0 开始**（围栏是从 1 开始，0 留给 return point）。
//!
//! ## flags 的坑
//!
//! 方言里 `RallyFlags` 是普通枚举（1 / 2 / 4 / 24），不是位掩码：rust-mavlink
//! 解码 `flags = 0` 或组合值（如 5）时会直接返回 `InvalidEnum` 丢帧。
//! 所以这里只允许单个合法枚举值，默认 1（顺风降落）。

/// 一个集结点。
///
/// 字段语义照抄 MAVLink `RALLY_POINT`（#175）：
///   * `lat`/`lng` 度（链路上是 degE7 的 i32，进出都要转换）
///   * `alt` 中转/盘旋高度，`break_alt` 断点高度，都是**相对 home 的米**（i16）
///   * `land_dir` 降落朝向，**厘度**（0–35999，见 `cdeg` 辅助函数）
///   * `flags` 配置标志，见下
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RallyPoint {
    pub lat: f64,
    pub lng: f64,
    pub alt: i16,
    pub break_alt: i16,
    pub land_dir: u16,
    pub flags: u8,
}

/// 顺风降落（飞控据此选择进近方向）
pub const FLAG_FAVORABLE_WIND: u8 = 1;
/// 到达后立即下降至断点高度并降落，不等待地面站指令
pub const FLAG_LAND_IMMEDIATELY: u8 = 2;
/// 高度框有效（`ALT_FRAME` 两位为 0 = 绝对高度）
pub const FLAG_ALT_FRAME_VALID: u8 = 4;

/// 允许的 flags 取值（方言是普通枚举，组合值会让解码失败）。
pub const VALID_FLAGS: [u8; 3] = [
    FLAG_FAVORABLE_WIND,
    FLAG_LAND_IMMEDIATELY,
    FLAG_ALT_FRAME_VALID,
];

/// 度 → 厘度，四舍五入并归一化到 0..36000。负数（-10°）要变成 35000 而不是 35990。
pub fn cdeg(deg: f64) -> u16 {
    if !deg.is_finite() {
        return 0;
    }
    let v = (deg * 100.0).round() % 36000.0;
    if v < 0.0 {
        (v + 36000.0) as u16
    } else {
        v as u16
    }
}

/// 厘度 → 度
pub fn cdeg_to_deg(v: u16) -> f64 {
    f64::from(v) / 100.0
}

impl RallyPoint {
    /// 构造时把明显越界的输入挡掉。越界的经纬度在链路上是 degE7 的 i32，
    /// 不校验会变成"飞到南太平洋"，而飞控不会替你拒绝。
    pub fn new(
        lat: f64,
        lng: f64,
        alt: i16,
        break_alt: i16,
        land_dir: u16,
        flags: u8,
    ) -> Option<Self> {
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lng) {
            return None;
        }
        if !VALID_FLAGS.contains(&flags) {
            return None;
        }
        Some(Self {
            lat,
            lng,
            alt,
            break_alt,
            land_dir,
            flags,
        })
    }
}

/// 从链路上抽出来的最小语义集。
#[derive(Debug, Clone, PartialEq)]
pub enum RallyMsg {
    /// 飞控发来的一个点（下载回执）。`count` 是飞控那边的总数。
    Point {
        idx: u8,
        count: u8,
        point: RallyPoint,
    },
    /// 飞控回的一条 STATUSTEXT（失败时用来提前结束，不等超时）。
    Text(String),
}

/// 我们该发什么。
#[derive(Debug, Clone, PartialEq)]
pub enum RallyTx {
    /// 读/写 `RALLY_TOTAL` 参数（最关键的握手：上传前必须先设成 N）
    SetTotal(u8),
    /// 请求第 idx 个点（下载，0 起）
    Fetch { idx: u8 },
    /// 推第 idx 个点（上传，0 起，无回执）
    Point {
        idx: u8,
        count: u8,
        point: RallyPoint,
    },
}

/// 重传次数上限。
pub const MAX_RETRIES: u8 = 3;

/// 集结点数量上限（`count` 是 u8）。
pub const MAX_POINTS: usize = 255;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    Idle,
    Running,
    /// 参数回读已确认，正在逐条推点
    Sending,
    Done,
    Failed,
}

// ---------------------------------------------------------------------------
// 下载：total 来自 RALLY_TOTAL 参数，已知后逐条 FETCH
// ---------------------------------------------------------------------------

pub struct Downloader {
    total: u8,
    next: u8,
    points: Vec<RallyPoint>,
    retries: u8,
    state: State,
    last_err: String,
}

impl Downloader {
    /// `total` 必须来自 `RALLY_TOTAL` 参数（飞控不会在空列表时回点）。
    pub fn new(total: u8) -> Self {
        Self {
            total,
            next: 0,
            points: Vec::new(),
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

    pub fn points(&self) -> &[RallyPoint] {
        &self.points
    }

    pub fn into_points(self) -> Vec<RallyPoint> {
        self.points
    }

    pub fn progress(&self) -> (usize, u8) {
        (self.points.len(), self.total)
    }

    /// 开始下载。`total == 0` 直接结束（不发任何 FETCH）。
    pub fn start(&mut self) -> Option<RallyTx> {
        self.next = 0;
        self.points.clear();
        self.retries = 0;
        if self.total == 0 {
            self.state = State::Done;
            return None;
        }
        self.state = State::Running;
        Some(RallyTx::Fetch { idx: 0 })
    }

    pub fn on_message(&mut self, m: RallyMsg) -> Result<Option<RallyTx>, String> {
        if self.state != State::Running {
            return Err(i18n::tr!("be.mission_misc.rally.downloader_not_running"));
        }
        match m {
            RallyMsg::Text(t) => {
                // 飞控明确说取点失败：不推进，交给超时重试
                Err(i18n::tr!("be.mission_misc.rally.fc_text", "text" => t))
            }
            RallyMsg::Point { idx, count, point } => {
                if idx != self.next {
                    return Err(i18n::tr!(
                        "be.mission_misc.rally.reply_idx_mismatch",
                        "idx" => idx,
                        "expected" => self.next
                    ));
                }
                if count != self.total {
                    return Err(i18n::tr!(
                        "be.mission_misc.rally.reply_count_mismatch",
                        "count" => count,
                        "total" => self.total
                    ));
                }
                self.retries = 0;
                self.points.push(point);
                self.next = self.next.saturating_add(1);
                if self.next >= self.total {
                    self.state = State::Done;
                    return Ok(None);
                }
                Ok(Some(RallyTx::Fetch { idx: self.next }))
            }
        }
    }

    /// 超时：重问当前 idx；超过上限判失败。
    pub fn on_timeout(&mut self) -> Option<RallyTx> {
        if self.state != State::Running {
            return None;
        }
        if self.retries >= MAX_RETRIES {
            self.state = State::Failed;
            self.last_err = i18n::tr!(
                "be.mission_misc.rally.retry_exhausted",
                "index" => self.next,
                "retries" => MAX_RETRIES
            );
            return None;
        }
        self.retries += 1;
        Some(RallyTx::Fetch { idx: self.next })
    }
}

// ---------------------------------------------------------------------------
// 上传：先 SetTotal(N) 等参数回读，再逐条推点（无 ACK）
// ---------------------------------------------------------------------------

pub struct Uploader {
    points: Vec<RallyPoint>,
    next: u8,
    state: State,
    last_err: String,
}

impl Uploader {
    pub fn new(points: Vec<RallyPoint>) -> Self {
        Self {
            points,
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
        self.points.len() as u8
    }

    /// 第一步：把 `RALLY_TOTAL` 设成 N。
    pub fn start(&mut self) -> Result<RallyTx, String> {
        let n = self.points.len();
        if n == 0 {
            self.fail(&i18n::tr!("be.mission_misc.rally.no_points"));
            return Err(self.last_err.clone());
        }
        if n > MAX_POINTS {
            self.fail(&i18n::tr!(
                "be.mission_misc.rally.too_many_points",
                "max" => MAX_POINTS
            ));
            return Err(self.last_err.clone());
        }
        self.state = State::Running;
        self.next = 0;
        Ok(RallyTx::SetTotal(n as u8))
    }

    /// 收到 `PARAM_VALUE RALLY_TOTAL` 的回读值。
    ///
    /// 等于本地上传数才允许推点；不等说明飞控没接受（或参数被夹到上限），
    /// 继续推会被 `Bad rally point count` 全部拒掉，所以直接判失败。
    pub fn on_param_total(&mut self, value: u8) -> Result<(), String> {
        if self.state != State::Running {
            return Err(i18n::tr!("be.mission_misc.rally.uploader_not_running"));
        }
        let want = self.points.len() as u8;
        if value != want {
            self.fail(&i18n::tr!(
                "be.mission_misc.rally.total_mismatch",
                "value" => value,
                "want" => want
            ));
            return Err(self.last_err.clone());
        }
        self.state = State::Sending;
        Ok(())
    }

    /// 取下一条要推的点；全部推完后返回 None 并置 Done。
    ///
    /// **最后一个点返回时仍留在 `Sending`**：调用方先把这条消息真正交给发送队列，
    /// 下一次调用（下一个 tick）发现没有剩余点才置 `Done`，避免「最后一点刚入队
    /// 就广播完成」。`Done` 只表示全部点已交给发送队列，不代表飞控已确认。
    pub fn next_point(&mut self) -> Option<RallyTx> {
        if self.state != State::Sending {
            return None;
        }
        if self.next as usize >= self.points.len() {
            self.state = State::Done;
            return None;
        }
        let tx = RallyTx::Point {
            idx: self.next,
            count: self.points.len() as u8,
            point: self.points[self.next as usize],
        };
        self.next = self.next.saturating_add(1);
        Some(tx)
    }

    fn fail(&mut self, msg: &str) {
        self.state = State::Failed;
        self.last_err = msg.to_string();
    }
}

/// 清空集结点：把 `RALLY_TOTAL` 设成 0（不是发 count=0 的 RALLY_POINT）。
pub fn clear() -> RallyTx {
    RallyTx::SetTotal(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(lat: f64, lng: f64) -> RallyPoint {
        RallyPoint::new(lat, lng, 80, 40, 9000, FLAG_FAVORABLE_WIND).unwrap()
    }

    fn pts(n: usize) -> Vec<RallyPoint> {
        (0..n).map(|i| pt(47.0 + i as f64 * 0.001, 8.0)).collect()
    }

    #[test]
    fn cdeg_wraps_negative_angles() {
        assert_eq!(cdeg(0.0), 0);
        assert_eq!(cdeg(90.0), 9000);
        assert_eq!(
            cdeg(-10.0),
            35000,
            "negative angles must normalize to 350 deg, not 35990"
        );
        assert_eq!(
            cdeg(359.999),
            0,
            "35999.9 centidegrees rounds to 36000 and wraps to 0"
        );
        assert_eq!(cdeg(f64::NAN), 0);
        assert!((cdeg_to_deg(9000) - 90.0).abs() < 1e-9);
    }

    #[test]
    fn rejects_out_of_range_coordinates() {
        assert!(RallyPoint::new(91.0, 8.0, 80, 40, 0, 1).is_none());
        assert!(RallyPoint::new(47.0, 181.0, 80, 40, 0, 1).is_none());
        assert!(RallyPoint::new(47.0, 8.0, 80, 40, 0, 1).is_some());
    }

    #[test]
    fn rejects_flags_that_break_rust_mavlink_decoding() {
        assert!(
            RallyPoint::new(47.0, 8.0, 80, 40, 0, 0).is_none(),
            "0 is not in the enum"
        );
        assert!(
            RallyPoint::new(47.0, 8.0, 80, 40, 0, 1 | 2).is_none(),
            "a combined value fails decoding with InvalidEnum"
        );
        assert!(RallyPoint::new(47.0, 8.0, 80, 40, 0, FLAG_LAND_IMMEDIATELY).is_some());
    }

    #[test]
    fn download_zero_total_ends_without_fetch() {
        let mut d = Downloader::new(0);
        assert_eq!(d.start(), None);
        assert_eq!(d.state(), State::Done);
        assert!(d.points().is_empty());
    }

    #[test]
    fn download_fetches_all_points_when_total_known() {
        let mut d = Downloader::new(2);
        assert_eq!(d.start(), Some(RallyTx::Fetch { idx: 0 }));
        let tx = d
            .on_message(RallyMsg::Point {
                idx: 0,
                count: 2,
                point: pt(47.0, 8.0),
            })
            .unwrap();
        assert_eq!(tx, Some(RallyTx::Fetch { idx: 1 }));
        assert_eq!(d.progress(), (1, 2));
        let tx = d
            .on_message(RallyMsg::Point {
                idx: 1,
                count: 2,
                point: pt(47.001, 8.0),
            })
            .unwrap();
        assert_eq!(tx, None);
        assert_eq!(d.state(), State::Done);
        assert_eq!(d.points().len(), 2);
    }

    #[test]
    fn download_out_of_order_reply_is_error_not_silent() {
        let mut d = Downloader::new(3);
        d.start();
        d.on_message(RallyMsg::Point {
            idx: 0,
            count: 3,
            point: pt(47.0, 8.0),
        })
        .unwrap();
        assert!(
            d.on_message(RallyMsg::Point {
                idx: 2,
                count: 3,
                point: pt(47.002, 8.0),
            })
            .is_err()
        );
        assert_eq!(
            d.progress(),
            (1, 3),
            "state must not be polluted: still waiting for index 1"
        );
    }

    #[test]
    fn download_count_mismatch_is_rejected() {
        let mut d = Downloader::new(2);
        d.start();
        let r = d.on_message(RallyMsg::Point {
            idx: 0,
            count: 1,
            point: pt(47.0, 8.0),
        });
        assert!(r.is_err());
    }

    #[test]
    fn download_statustext_is_error_and_timeout_retries() {
        let mut d = Downloader::new(2);
        d.start();
        assert!(
            d.on_message(RallyMsg::Text("Failed to get rally point".into()))
                .is_err()
        );
        for _ in 0..MAX_RETRIES {
            assert_eq!(d.on_timeout(), Some(RallyTx::Fetch { idx: 0 }));
        }
        assert_eq!(d.on_timeout(), None);
        assert_eq!(d.state(), State::Failed);
        assert_eq!(
            d.error(),
            i18n::tr!(
                "be.mission_misc.rally.retry_exhausted",
                "index" => 0,
                "retries" => MAX_RETRIES
            )
        );
    }

    #[test]
    fn upload_sets_total_before_pushing_any_point() {
        let mut u = Uploader::new(pts(3));
        assert_eq!(
            u.start().unwrap(),
            RallyTx::SetTotal(3),
            "RALLY_TOTAL must be set first"
        );
        assert_eq!(u.state(), State::Running);
        assert_eq!(
            u.next_point(),
            None,
            "must not push points before the parameter is read back and confirmed"
        );
    }

    #[test]
    fn upload_pushes_points_0_based_after_param_ack() {
        let mut u = Uploader::new(pts(2));
        u.start().unwrap();
        u.on_param_total(2).unwrap();
        match u.next_point().unwrap() {
            RallyTx::Point { idx, count, .. } => {
                assert_eq!(idx, 0, "rally idx starts at 0");
                assert_eq!(count, 2);
            }
            other => panic!("expected Point, got {other:?}"),
        }
        match u.next_point().unwrap() {
            RallyTx::Point { idx, .. } => assert_eq!(idx, 1),
            other => panic!("expected Point, got {other:?}"),
        }
        assert_eq!(
            u.state(),
            State::Sending,
            "while the last point is just handed out the state is still Sending: wait for the next next_point to confirm no points remain"
        );
        assert_eq!(u.next_point(), None);
        assert_eq!(u.state(), State::Done);
    }

    #[test]
    fn upload_total_mismatch_fails_loudly() {
        let mut u = Uploader::new(pts(3));
        u.start().unwrap();
        assert!(u.on_param_total(2).is_err());
        assert_eq!(u.state(), State::Failed);
        assert!(u.error().contains("RALLY_TOTAL"));
        assert_eq!(u.next_point(), None);
    }

    #[test]
    fn upload_rejects_empty_and_oversized() {
        assert!(Uploader::new(vec![]).start().is_err());
        assert!(Uploader::new(pts(256)).start().is_err());
        assert!(Uploader::new(pts(255)).start().is_ok());
    }

    #[test]
    fn clear_sets_total_to_zero() {
        assert_eq!(clear(), RallyTx::SetTotal(0));
    }
}
