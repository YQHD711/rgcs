//! `/ws` 控制面：`crates/server/src/lib.rs` 中 `client_loop` 的拆分实现。
//!
//! 职责与边界（详见各子模块头注释）：
//!
//! * `session`：每连接状态 `ClientSession`、select 主循环、握手/hello、发送辅助与断开清理；
//! * `dispatch`：`params.*` 前置分支、全局鉴权闸门与 96 个 `type` 的唯一分发表；
//! * `params` / `raw` / `replay` / `system` / `control` / `peripherals` / `mission` /
//!   `plan` / `files` / `logtools` / `tick`：按协议域拆出的控制帧处理与 1 Hz 推送。
//!
//! 行为约束：入站帧在 `dispatch` 的鉴权闸门之后才进入各域 handler；除 `auth` / `ping` /
//! `params.*` 外，handler 都只会在已鉴权的连接上被调用。发送失败统一用 `Closed` 表示原
//! `break`，handler 返回 `Ok(())` 等价于原 `continue` / 自然走完。

mod control;
mod dispatch;
mod files;
mod logtools;
mod mission;
mod params;
mod peripherals;
mod plan;
mod raw;
mod replay;
mod session;
mod system;
mod tick;

use axum::extract::ws::WebSocket;

use crate::AppState;

/// `/ws` 连接的入口（原 `lib.rs::client_loop`）。
pub(crate) async fn client_loop(socket: WebSocket, st: AppState) {
    session::run(socket, st).await;
}
