//! 串口传输。
//!
//! PITFALLS E2：Windows 上 COM10 及以上必须写成 `\\.\COM10` 的**设备命名空间**形式。
//! 注意是**两个**反斜杠：写成四个会被当成 UNC 路径，`CreateFileW` 直接报「指定的路径无效」。
//! 这个 bug 只影响 COM10 及以上（COM1..9 用裸名字也能打开），所以手边只有 COM1 时测不出来。
//!
//! PITFALLS E3：Linux 上普通用户需要 `dialout` 组权限，部署文档要写。

use tracing::debug;

use crate::{Duplex, TransportError};

/// 把用户书写的端口名规范化成平台可用的形式。
pub fn normalize_port(port: &str) -> String {
    #[cfg(windows)]
    {
        let upper = port.to_ascii_uppercase();
        if upper.starts_with("COM") && !port.starts_with(r"\\") {
            // 设备命名空间：`\\.\COM10`（两个反斜杠 + 点 + 反斜杠）
            return format!(r"\\.\{}", port);
        }
    }
    port.to_string()
}

/// 打开串口的超时。
///
/// 不是可有可无的保险：Windows 上打开一个**没人应答的**虚拟串口（蓝牙 SPP 未连接、
/// 某些 USB 转串口驱动掉线）会让 `serialport` 卡在设备查询里好几秒甚至更久。
/// 没有超时的话，自动连接的一整批探测会被它拖住。
const OPEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

pub async fn open(port: &str, baud: u32) -> Result<Box<dyn Duplex>, TransportError> {
    let normalized = normalize_port(port);
    debug!(%normalized, baud, "serial port");

    // **必须丢到 blocking 线程池里开**。
    //
    // `tokio_serial::SerialStream::open` 底层是 `serialport` 的同步 open：Windows 上要
    // 走 SetupAPI 枚举设备、查注册表，实测单个口 3~5 秒（虚拟串口更慢）。
    // 直接在 async 上下文里调用，会**阻塞当前 tokio worker 线程**，于是：
    //   * 自动连接里十几个口本应并发打开，实际变成串行排队 ——
    //     实测 12 个口时 `serial:COM14` 从点下「连接」到真正开始读数据要 23 秒；
    //   * 同一进程的 WS 推送、遥测聚合都可能被这个 worker 一起卡住。
    // 用 spawn_blocking 之后，每个口各占一个 blocking 线程，真正并发。
    let open_task = {
        let normalized = normalized.clone();
        tokio::task::spawn_blocking(move || {
            // **必须显式设置读超时**（真机踩出来的，2026-12-09）。
            //
            // 不设 timeout 时 serialport 在 Windows 上把 COMMTIMEOUTS 配成「非阻塞」：
            // ReadFile 立刻返回 0 字节，而 tokio-serial 把「读到 0」映射成 EOF ——
            // 于是链路一建立就 `read error: UnexpectedEof`，**一帧都收不到**。
            //
            // 症状极具误导性：设备明明在发 MAVLink（PowerShell 用 .NET SerialPort
            // 同一时刻能读到 fd 09 00 00 … 心跳），Mission Planner 也连得上，
            // 只有 gcsd 连不上；而 TCP/UDP 与 SITL 全部正常，所以一直没暴露。
            //
            // 100 ms 是折中：短到不会拖慢「没有数据」的判定，长到足够把一帧收全。
            let builder =
                tokio_serial::new(&normalized, baud).timeout(std::time::Duration::from_millis(100));
            let mut s = tokio_serial::SerialStream::open(&builder)?;
            // **DTR / RTS 必须显式置位**（2026-12-13，PX4 真机踩出来的）。
            //
            // ArduPilot 的 USB CDC 上电就按固定频率吐 MAVLink，DTR 状态无所谓；
            // **PX4 不一样**：它的 USB 串口要看到 DTR 才认为"有地面站"，否则一句
            // 都不发 —— 打开成功、能写、读永远是 0 字节，看起来像"设备死了"。
            // QGC 的 QSerialPort 默认就会置 DTR，所以 QGC 连得上而这里连不上。
            // 置位对 ArduPilot 无副作用（只是不会复位板子，因为我们紧接着就置高）。
            use tokio_serial::SerialPort as _;
            let _ = s.write_data_terminal_ready(true);
            let _ = s.write_request_to_send(true);
            Ok::<_, tokio_serial::Error>(s)
        })
    };

    let stream = match tokio::time::timeout(OPEN_TIMEOUT, open_task).await {
        Ok(Ok(Ok(s))) => s,
        Ok(Ok(Err(e))) => return Err(e.into()),
        // blocking 任务 panic（驱动层崩了）：当成打开失败，不要让整个探测炸掉
        Ok(Err(join_err)) => {
            return Err(TransportError::Io(std::io::Error::other(i18n::tr!(
                "be.fw_log.serial.open_task_failed",
                "port" => port,
                "err" => join_err
            ))));
        }
        Err(_) => {
            return Err(TransportError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                i18n::tr!(
                    "be.fw_log.serial.open_timeout",
                    "port" => port,
                    "secs" => OPEN_TIMEOUT.as_secs()
                ),
            )));
        }
    };
    // **包一层：串口读到 0 字节不是 EOF。**
    //
    // 真机（Pixhawk 6C / Windows，2026-12-09）实测：USB CDC 口在"这一刻没有数据"时
    // 也会被报告为可读，底层 read 返回 0 字节；tokio-serial 如实返回 Ok(0)，
    // 而 MAVLink 读循环把 Ok(0) 当 EOF → 链路一建立就断开，**一帧都收不到**。
    //
    // 同一时刻用 PowerShell 的 .NET SerialPort 能读到心跳，Mission Planner 也能连，
    // 只有 gcsd 连不上 —— 这个 bug 一直在，因为 TCP/UDP/SITL 都不走这条路。
    Ok(Box::new(NoEof::new(stream)))
}

/// 把"读到 0 字节"翻译成"暂时没数据，等一会儿再来"，而不是 EOF。
///
/// 1 ms 退避：串口没有数据时会被反复唤醒，纯 ready+重试会烧掉一个核；
/// 1 ms 的等待让 CPU 占用回到噪声级，而 115200 波特率下一帧最短也有几十微秒，
/// 不会因为多等 1 ms 丢帧（真丢也是 USB 缓冲溢出，不是这里）。
struct NoEof<S> {
    inner: S,
    wait: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
    /// 连续「读到 0 字节」的次数。用来区分「暂时没数据」与「设备真的没了」。
    ///
    /// 没有它，拔掉 USB 之后链路会永远挂着 connected（读永远 Pending）——
    /// 那比误判 EOF 更糟：用户看到的是一条绿色链路配一架不存在的飞机。
    empty_reads: u32,
}

/// 连续空读到这个次数（1 ms 一次 ≈ 30 s）就当作真断线，向上返回 EOF。
const EMPTY_READS_BEFORE_EOF: u32 = 30_000;

impl<S> NoEof<S> {
    fn new(inner: S) -> Self {
        Self {
            inner,
            wait: None,
            empty_reads: 0,
        }
    }
}

impl<S: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for NoEof<S> {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        use std::task::Poll;
        let me = self.get_mut();
        if let Some(s) = me.wait.as_mut() {
            if s.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            me.wait = None;
        }
        let before = buf.filled().len();
        match std::pin::Pin::new(&mut me.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) if buf.filled().len() == before => {
                me.empty_reads = me.empty_reads.saturating_add(1);
                if me.empty_reads >= EMPTY_READS_BEFORE_EOF {
                    // 真的没数据：把「0 字节」原样交上去，上层按 EOF 处理（走重连）
                    return Poll::Ready(Ok(()));
                }
                let mut s = Box::pin(tokio::time::sleep(std::time::Duration::from_millis(1)));
                let _ = s.as_mut().poll(cx);
                me.wait = Some(s);
                Poll::Pending
            }
            Poll::Ready(Ok(())) => {
                me.empty_reads = 0;
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

impl<S: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for NoEof<S> {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_com_port_untouched() {
        assert_eq!(normalize_port("/dev/ttyACM0"), "/dev/ttyACM0");
    }

    #[cfg(windows)]
    #[test]
    fn com_port_gets_device_namespace_prefix() {
        // 必须是两个反斜杠。写成四个时这个断言会失败 —— 那正是线上 COM10+ 打不开的原因。
        assert_eq!(normalize_port("COM11"), r"\\.\COM11");
        assert_eq!(
            normalize_port("com11"),
            r"\\.\com11",
            "keep the user's casing"
        );
        // 已经带前缀的不重复加
        assert_eq!(normalize_port(r"\\.\COM11"), r"\\.\COM11");
    }

    #[cfg(windows)]
    #[test]
    fn prefix_is_exactly_two_backslashes() {
        // 防回归：直接数反斜杠个数
        let n = normalize_port("COM12");
        let leading = n.chars().take_while(|c| *c == '\\').count();
        assert_eq!(
            leading, 2,
            "the prefix must be 2 backslashes, got {leading}: {n:?}"
        );
    }
}
