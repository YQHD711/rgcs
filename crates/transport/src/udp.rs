//! UDP 传输。
//!
//! 两种语义（PLAN 里没写清，这里是约定）：
//!
//! * `udpin:` —— 本地 bind，等第一个对端发来数据后记住它，后续双向都用它。
//!   这是 SITL / MAVProxy 最常见的用法。
//! * `udpout:` —— 先 `connect`，对端固定。
//!
//! 实现方式：真正的 `UdpSocket` 逻辑放在桥接任务里，对外暴露一个
//! `tokio::io::DuplexStream`。这样 MAVLink 会话层不需要知道 UDP 的
//! "无连接但有对端"语义，也不用自己实现 `AsyncRead`。

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UdpSocket;
use tokio::sync::Mutex;
use tracing::{debug, warn};

use crate::{Duplex, TransportError};

/// 入站空闲多久后允许换一个对端（例如 QGC 重连换了源端口）。
const PEER_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

/// 关闭信号：client 被 drop 时通知桥接任务退出。
///
/// **为什么必须有**：读任务阻塞在 `recv_from()` 上，duplex 关了它也不知道。
/// 没有这个信号时，切换数据源会把旧 socket 泄漏——下次 bind 同一个端口就报
/// `os error 10048`（实测：切到 udpin:0.0.0.0:14550 后无限重试，永远连不上）。
/// 关闭信号：client 被 drop 时通知桥接任务退出。
///
/// **为什么必须有**：读任务阻塞在 `recv_from()` 上，duplex 关了它也不知道，
/// 于是 `Arc<UdpSocket>` 一直被持有、端口不释放。实测症状：切换数据源到
/// `udpin:0.0.0.0:14550` 后无限重试 `os error 10048`（端口已被自己占着），永远连不上。
struct CloseOnDrop {
    notify: std::sync::Arc<tokio::sync::Notify>,
}

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.notify.notify_waiters();
    }
}

pub async fn open_listen(bind: SocketAddr) -> Result<Box<dyn Duplex>, TransportError> {
    let sock = Arc::new(UdpSocket::bind(bind).await?);
    let (client, bridge) = tokio::io::duplex(256 * 1024);
    // split 返回 (读端, 写端)：桥接的两端不要搞反。
    let (mut bridge_rd, mut bridge_wr) = tokio::io::split(bridge);
    let peer: Arc<Mutex<Option<(SocketAddr, std::time::Instant)>>> = Arc::new(Mutex::new(None));
    let closer = std::sync::Arc::new(tokio::sync::Notify::new());

    // socket -> duplex
    {
        let sock = sock.clone();
        let peer = peer.clone();
        let closer = closer.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            loop {
                let recv = tokio::select! {
                    r = sock.recv_from(&mut buf) => r,
                    // client 已经 drop：立刻退出，把 socket 引用交还，端口才能释放
                    _ = closer.notified() => return,
                };
                match recv {
                    Ok((n, from)) => {
                        let mut p = peer.lock().await;
                        let replace = match *p {
                            None => true,
                            Some((cur, t)) => cur != from && t.elapsed() > PEER_IDLE_TIMEOUT,
                        };
                        if replace {
                            if p.is_some() {
                                warn!(from = %from, "UDP peer switched");
                            } else {
                                debug!(from = %from, "UDP peer remembered");
                            }
                            *p = Some((from, std::time::Instant::now()));
                        }
                        drop(p);
                        if bridge_wr.write_all(&buf[..n]).await.is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        warn!(error = %e, "UDP receive failed; bridge task exiting");
                        return;
                    }
                }
            }
        });
    }

    // duplex -> socket
    {
        let sock = sock.clone();
        let peer = peer.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            loop {
                let n = match bridge_rd.read(&mut buf).await {
                    Ok(0) => return,
                    Ok(n) => n,
                    Err(_) => return,
                };
                let target = peer.lock().await.map(|(a, _)| a);
                if let Some(addr) = target {
                    let _ = sock.send_to(&buf[..n], addr).await;
                } else {
                    debug!("no peer yet; dropping {} bytes", n);
                }
            }
        });
    }

    Ok(Box::new(UdpClientWithCloser {
        io: client,
        _closer: CloseOnDrop { notify: closer },
    }))
}

/// 把 duplex 与关闭信号绑在一起：drop 时同时关闭桥接任务。
struct UdpClientWithCloser {
    io: tokio::io::DuplexStream,
    _closer: CloseOnDrop,
}

impl tokio::io::AsyncRead for UdpClientWithCloser {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for UdpClientWithCloser {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.io).poll_write(cx, buf)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

pub async fn open_connect(remote: SocketAddr) -> Result<Box<dyn Duplex>, TransportError> {
    let local: SocketAddr = if remote.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    }
    .parse()
    .expect("static address is always valid");
    let sock = Arc::new(UdpSocket::bind(local).await?);
    sock.connect(remote).await?;
    let (client, bridge) = tokio::io::duplex(256 * 1024);
    let (mut bridge_rd, mut bridge_wr) = tokio::io::split(bridge);

    {
        let sock = sock.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            loop {
                match sock.recv(&mut buf).await {
                    Ok(n) => {
                        if bridge_wr.write_all(&buf[..n]).await.is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        warn!(error = %e, "UDP receive failed");
                        return;
                    }
                }
            }
        });
    }

    {
        let sock = sock.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            loop {
                let n = match bridge_rd.read(&mut buf).await {
                    Ok(0) => return,
                    Ok(n) => n,
                    Err(_) => return,
                };
                let _ = sock.send(&buf[..n]).await;
            }
        });
    }

    Ok(Box::new(client))
}
