//! 参数写入通道（阶段 2）：请求的**类型定义与转发**，不在 server 里实现协议。
//!
//! 为什么分开：写入要发 `PARAM_SET` 并等 `PARAM_VALUE` 回执，那必须由持有 MAVLink 会话的
//! `gcsd` 做。server 只负责"把请求排进队列 + 把结果广播回去"。

use tokio::sync::mpsc;

/// 一次写入请求。
#[derive(Debug, Clone)]
pub struct WriteCmd {
    /// 请求号，由 server 分配，用于把结果对回发起者（多客户端时必需）
    pub id: u64,
    pub name: String,
    pub value: Option<f64>,
}

/// 写入队列的发送端。容量很小：参数写入必须**串行**（PITFALLS A3），
/// 队列只是用来吸收并发点击，不是用来并发的。
pub type WriteTx = mpsc::Sender<WriteCmd>;

/// `params.ack` 的各阶段状态。
pub mod status {
    /// 已入队，还没发出去
    pub const QUEUED: &str = "queued";
    /// 已发 PARAM_SET，等飞控回执
    pub const PENDING: &str = "pending";
    /// 飞控确认写入
    pub const DONE: &str = "done";
    /// 失败（校验不过 / 超时 / 飞控拒绝）
    pub const FAILED: &str = "failed";
}
