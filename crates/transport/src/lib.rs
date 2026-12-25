//! transport —— 统一的链路抽象。
//!
//! 目标：不管底下是串口、TCP、UDP 还是日志回放，上层拿到的都是
//! `Box<dyn Duplex>`（`AsyncRead + AsyncWrite`），MAVLink 会话层只认这个。
//!
//! 端点写法：
//!
//! | 字符串 | 含义 |
//! |---|---|
//! | `tcp:127.0.0.1:5760` | 连到 SITL / MAVProxy（SITL 默认是 TCP 5760） |
//! | `udpin:0.0.0.0:14550` | 监听 UDP，等第一个对端（QGC 约定端口） |
//! | `udpout:127.0.0.1:14550` | 主动发 UDP 到指定对端 |
//! | `serial:COM5:57600` | 串口（Windows 会自动补 `\\.\` 前缀，见 PITFALLS E2） |
//! | `serial:/dev/ttyACM0:115200` | Linux / Jetson |
//! | `btle:SpeedyBee` | BLE 透传（NUS / HM-10），名字或地址 |
//! | `auto` | 自动连接：按 Mission Planner 的顺序试一遍 |
//! | `file:data/logs/x.tlog` | 按时间戳回放 tlog |
//!
//! **注意**：`14550` 不是 SITL 的入口，是 MAVProxy/QGC 的输出口。SITL 的默认
//! 入口是 `tcp:5760`（见 docs/REVIEW.md 1.5）。

pub mod ble;
pub mod serial;
pub mod udp;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tracing::{debug, info, warn};

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error(
        "{}",
        i18n::tr!(
            "be.fw_log.transport.bad_endpoint",
            "endpoint" => format!("{:?}", .0)
        )
    )]
    BadEndpoint(String),
    #[error("{}", i18n::tr!("be.fw_log.transport.ble_error", "detail" => .0))]
    Ble(String),
    #[error("{}", i18n::tr!("be.fw_log.transport.io_error", "detail" => .0))]
    Io(#[from] std::io::Error),
    #[error("{}", i18n::tr!("be.fw_log.transport.serial_error", "detail" => .0))]
    Serial(#[from] tokio_serial::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    Tcp(SocketAddr),
    UdpIn(SocketAddr),
    UdpOut(SocketAddr),
    Serial {
        port: String,
        baud: u32,
    },
    /// BLE 透传：值是设备名或 BD 地址（见 `ble` 模块）
    Ble(String),
    /// 自动连接：按 Mission Planner 的顺序依次探测，找到第一个有 MAVLink 字节的就用
    Auto,
    File(PathBuf),
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Endpoint::Tcp(a) => write!(f, "tcp:{a}"),
            Endpoint::UdpIn(a) => write!(f, "udpin:{a}"),
            Endpoint::UdpOut(a) => write!(f, "udpout:{a}"),
            Endpoint::Serial { port, baud } => write!(f, "serial:{port}:{baud}"),
            Endpoint::Ble(name) => write!(f, "btle:{name}"),
            Endpoint::Auto => write!(f, "auto"),
            Endpoint::File(p) => write!(f, "file:{}", p.display()),
        }
    }
}

impl FromStr for Endpoint {
    type Err = TransportError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        // `auto` 没有冒号，先单独接住
        if s.eq_ignore_ascii_case("auto") {
            return Ok(Endpoint::Auto);
        }
        let (scheme, rest) = s
            .split_once(':')
            .ok_or_else(|| TransportError::BadEndpoint(s.into()))?;
        match scheme.to_ascii_lowercase().as_str() {
            "tcp" => rest
                .parse()
                .map(Endpoint::Tcp)
                .map_err(|_| TransportError::BadEndpoint(s.into())),
            "udpin" | "udp" | "udp-listen" => rest
                .parse()
                .map(Endpoint::UdpIn)
                .map_err(|_| TransportError::BadEndpoint(s.into())),
            "udpout" => rest
                .parse()
                .map(Endpoint::UdpOut)
                .map_err(|_| TransportError::BadEndpoint(s.into())),
            "serial" => {
                // serial:PORT:BAUD —— PORT 本身可能含冒号（不太可能），从右侧切
                let (port, baud) = rest
                    .rsplit_once(':')
                    .ok_or_else(|| TransportError::BadEndpoint(s.into()))?;
                let baud = baud
                    .parse()
                    .map_err(|_| TransportError::BadEndpoint(s.into()))?;
                Ok(Endpoint::Serial {
                    port: port.to_string(),
                    baud,
                })
            }
            "btle" | "ble" | "bt" | "bluetooth" => {
                if rest.trim().is_empty() {
                    Err(TransportError::BadEndpoint(s.into()))
                } else {
                    Ok(Endpoint::Ble(rest.trim().to_string()))
                }
            }
            "file" => Ok(Endpoint::File(PathBuf::from(rest))),
            _ => Err(TransportError::BadEndpoint(s.into())),
        }
    }
}

///
/// 枚举本机串口。
///
/// **为什么由后端做而不是前端**：浏览器的 Web Serial API 只能在用户手势里
/// 弹选择框，拿不到「系统上有哪些串口」的列表；而 `/dev/tty*` 或 `COM*`
/// 这种信息本来就在操作系统里。Tauri 与浏览器两种宿主都能从这条 WS 帧拿到。
///
/// 返回 `(端口名, 描述)`。描述在很多平台上为空，界面要能容错。
/// 一个本机串口。`kind` 用固定几个值而不是自由文本：
/// 界面要按类型排序（USB 在前、蓝牙单独一块），自动连接也要据此排优先级。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialPortInfo {
    pub name: String,
    /// 人可读描述（USB 的 VID:PID、蓝牙等）；可能为空
    pub desc: String,
    /// `usb` | `bluetooth` | `pci` | `unknown`
    pub kind: &'static str,
}

pub fn list_serial_ports() -> Vec<SerialPortInfo> {
    match tokio_serial::available_ports() {
        Ok(list) => list
            .into_iter()
            .map(|p| match p.port_type {
                tokio_serial::SerialPortType::UsbPort(info) => SerialPortInfo {
                    name: p.port_name,
                    desc: format!("USB {:04x}:{:04x}", info.vid, info.pid),
                    kind: "usb",
                },
                // 经典蓝牙 SPP：配对之后系统会造一个 COM 口出来。
                // BLE 设备不会走这条路（见 ble 模块的头注释）。
                tokio_serial::SerialPortType::BluetoothPort => SerialPortInfo {
                    name: p.port_name,
                    desc: i18n::tr!("be.fw_log.transport.bluetooth_spp"),
                    kind: "bluetooth",
                },
                tokio_serial::SerialPortType::PciPort => SerialPortInfo {
                    name: p.port_name,
                    desc: "PCI".to_string(),
                    kind: "pci",
                },
                tokio_serial::SerialPortType::Unknown => SerialPortInfo {
                    name: p.port_name,
                    desc: String::new(),
                    kind: "unknown",
                },
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// 双向字节流。含 `Unpin` 是为了能被 `AsyncMavlinkReader` 直接吃下。
pub trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}

/// 打开一个端点；TCP 会在调用方重试（见 gcsd 的 supervisor）。
pub async fn open(ep: &Endpoint) -> Result<Box<dyn Duplex>, TransportError> {
    match ep {
        Endpoint::Tcp(addr) => {
            info!(%addr, "Connecting TCP");
            let s = TcpStream::connect(addr).await?;
            s.set_nodelay(true).ok();
            Ok(Box::new(s))
        }
        Endpoint::UdpIn(addr) => {
            info!(%addr, "Listening on UDP");
            udp::open_listen(*addr).await
        }
        Endpoint::UdpOut(addr) => {
            info!(%addr, "UDP active mode");
            udp::open_connect(*addr).await
        }
        Endpoint::Serial { port, baud } => {
            info!(%port, baud, "Opening serial port");
            serial::open(port, *baud).await
        }
        Endpoint::Ble(name) => {
            info!(%name, "Connecting BLE device");
            ble::open(name).await
        }
        // auto 必须在 gcsd 的链路循环里展开（要能报出"最后连上的是谁"），
        // 单独 open 一个 auto 端点没有意义。
        Endpoint::Auto => Err(TransportError::BadEndpoint(i18n::tr!(
            "be.fw_log.transport.auto_not_openable"
        ))),
        Endpoint::File(path) => {
            info!(path = %path.display(), "Replaying log");
            replay_tlog(path).await
        }
    }
}

/// 回放 `.tlog`。
///
/// tlog 格式：每条记录 = 8 字节大端 `time_usec`（Unix 微秒）+ 一个完整 MAVLink 帧。
/// 这是 QGC/MAVProxy 的 `--out=file.tlog` 产物格式，**不是** DataFlash `.bin`。
///
/// 回放策略：按 **记录内的时间戳差** 睡眠（而不是原始绝对时间），这样回放
/// 一段 3 分钟前的日志也是 3 分钟，且不受本机时钟影响。结束处 EOF，
/// 上层会看到 read 返回 0 → 视为断链，可配置 loop 由 CLI 决定（此函数不循环）。
pub async fn replay_tlog(path: &std::path::Path) -> Result<Box<dyn Duplex>, TransportError> {
    let mut f = tokio::fs::File::open(path).await?;
    let (client, mut bridge) = tokio::io::duplex(256 * 1024);

    tokio::spawn(async move {
        let mut prev_us: Option<u64> = None;
        let mut buf = Vec::with_capacity(300);
        loop {
            let mut ts = [0u8; 8];
            if f.read_exact(&mut ts).await.is_err() {
                warn!("tlog replay finished");
                break;
            }
            let now_us = u64::from_be_bytes(ts);
            if let Some(p) = prev_us {
                if now_us > p {
                    let dt = Duration::from_micros(now_us - p);
                    // 防止时间戳跳变导致一次睡几小时
                    tokio::time::sleep(dt.min(Duration::from_secs(2))).await;
                }
            }
            prev_us = Some(now_us);

            // tlog 记录里没有长度前缀，只能靠 MAVLink 帧头自带长度
            let mut hdr = [0u8; 1];
            if f.read_exact(&mut hdr).await.is_err() {
                break;
            }
            let frame_len = frame_length_from_marker(hdr[0], &mut f).await;
            let Some(total) = frame_len else {
                warn!(
                    marker = hdr[0],
                    "tlog record has no MAVLink frame header; skipping"
                );
                continue;
            };
            buf.clear();
            buf.push(hdr[0]);
            buf.resize(total, 0);
            if f.read_exact(&mut buf[1..]).await.is_err() {
                break;
            }
            if bridge.write_all(&buf).await.is_err() {
                return;
            }
        }
    });

    Ok(Box::new(client))
}

// ============================================================================
// 自动连接（对标 Mission Planner 的 AutoConnect）
// ============================================================================

/// 自动连接命中的结果。
pub struct AutoLink {
    pub endpoint: Endpoint,
    pub io: Box<dyn Duplex>,
}

/// 自动连接的候选表：**每个元素是一组「必须串行试」的候选**，组与组之间并行。
///
/// 为什么按组而不是平铺一张表：同一个物理串口的 115200 与 57600 **不能并行打开** ——
/// Windows 串口是独占的，第二个 open 直接失败。并发的正确粒度是「端口」，
/// 端口内部再串行换波特率。
///
/// 组的顺序即优先级（与 Mission Planner 一致）：
/// 1. TCP 127.0.0.1:5760 / 5763 / 5762 —— SITL / MAVProxy / 本机转发；
/// 2. USB 串口；3. UDP 14550（数传电台广播，QGC / MP 约定）；4. 其它串口。
///
/// UDP 排在「其它串口」之前是有意的：一台装过虚拟串口驱动的机器动不动就有
/// 七八个从没用过的 COM 口，让它们排在电台前面只是白等。
pub fn auto_groups() -> Vec<Vec<Endpoint>> {
    auto_groups_impl(true)
}

/// 与 [`auto_groups`] 相同，但不枚举本机串口（只保留 TCP / UDP 默认候选）。
///
/// 用途：`gcsd --no-serial` 与 SITL 探针。开发机上插着真飞控时，全并发探测里
/// 真串口 20 ms 就能命中，会抢在 SITL（首帧约 1 s）之前把链路占掉 —— 探针要的是
/// 确定性的 SITL 链路，所以让探针跳过串口枚举，而不是去动真机。
pub fn auto_groups_without_serial() -> Vec<Vec<Endpoint>> {
    auto_groups_impl(false)
}

fn auto_groups_impl(include_serial: bool) -> Vec<Vec<Endpoint>> {
    let mut groups: Vec<Vec<Endpoint>> = Vec::new();
    for s in ["127.0.0.1:5760", "127.0.0.1:5763", "127.0.0.1:5762"] {
        if let Ok(a) = s.parse::<SocketAddr>() {
            groups.push(vec![Endpoint::Tcp(a)]);
        }
    }

    let ports = if include_serial {
        list_serial_ports()
    } else {
        Vec::new()
    };
    let usb_n = ports.iter().filter(|p| p.kind == "usb").count();
    let mut ordered: Vec<&SerialPortInfo> = ports.iter().filter(|p| p.kind == "usb").collect();
    ordered.extend(ports.iter().filter(|p| p.kind != "usb"));

    // 同一端口的两个波特率放进同一组：组内串行，组间并行
    let serial_group = |p: &SerialPortInfo| -> Vec<Endpoint> {
        [115200u32, 57600]
            .iter()
            .map(|b| Endpoint::Serial {
                port: p.name.clone(),
                baud: *b,
            })
            .collect()
    };

    for (i, p) in ordered.iter().enumerate() {
        // USB 口之前先插一个 UDP：这样它在并发窗口里一定排得上，不排在串口堆后面
        if i == usb_n
            && let Ok(a) = "0.0.0.0:14550".parse::<SocketAddr>()
        {
            groups.push(vec![Endpoint::UdpIn(a)]);
        }
        groups.push(serial_group(p));
    }
    // 本机一个串口都没有：UDP 仍然要有机会
    if ordered.is_empty()
        && let Ok(a) = "0.0.0.0:14550".parse::<SocketAddr>()
    {
        groups.push(vec![Endpoint::UdpIn(a)]);
    }
    groups
}

/// 并发探测的上限。
///
/// **必须大于等于候选组数**，这不是「越大越好的调参」，而是正确性要求：
/// 并发槽一旦被占满，排在后面的组只能等。实测过一次反例 —— 上限 8、本机 12 组，
/// 前排几个 TCP 空口 + 一头半死的虚拟串口把 8 个槽全占住，真正要连的
/// `serial:COM14:115200` 排在第 10 组，结果并发版比串行版还慢（13 秒 vs 6 秒）。
///
/// 副作用是已知且可接受的：同一瞬间会打开多个串口，接在上面的板子会被 DTR 复位一次。
/// 这正是「自动连接」这个动作本身的含义。
const AUTO_PARALLEL: usize = 32;

/// 并发探测所有候选组，第一个「说话像 MAVLink」的胜出。
///
/// 两个关键点：
///
/// * **命中即取消其余**：剩下的 future 被 drop 时，正在 `open` 的串口句柄与已
///   bind 的 UDP 端口当场释放。不取消的话，自动连上之后 14550 会一直被自己占着，
///   用户再手动连 UDP 就是 `os error 10048`。
/// * **可被打断**：探测期间用户点了「断开 / 连别的」，`cancel` 一变立刻返回，
///   否则最长要等满整个探测窗口才理人。
pub async fn autoconnect(
    groups: &[Vec<Endpoint>],
    probe: Duration,
    cancel: Option<tokio::sync::watch::Receiver<bool>>,
) -> Option<AutoLink> {
    autoconnect_tracked(groups, probe, cancel, None).await
}

/// 自动连接探测进度。
///
/// `done` 是已经结束探测的组数（命中、打开失败、超时/读错），`total` 是本次
/// 探测的组总数，`hit` 表示是否已有组命中。被取消的在途组在 future 被 drop
/// 时由完成守卫记账，同样计入 `done`；还没排到并发槽、从未启动过的组不计入。
#[derive(Debug)]
pub struct ProbeProgress {
    done: AtomicU32,
    total: u32,
    hit: AtomicBool,
}

impl ProbeProgress {
    pub fn new(total: usize) -> Self {
        Self {
            done: AtomicU32::new(0),
            total: u32::try_from(total).unwrap_or(u32::MAX),
            hit: AtomicBool::new(false),
        }
    }

    /// 返回 `(已完成组数, 总组数)`。总组数在构造后不会变化。
    pub fn snapshot(&self) -> (u32, u32) {
        (self.done.load(Ordering::Acquire), self.total)
    }

    /// 是否已有候选组命中（至少一帧 CRC 正确的完整 MAVLink 帧）。
    pub fn hit(&self) -> bool {
        self.hit.load(Ordering::Acquire)
    }

    fn mark_hit(&self) {
        self.hit.store(true, Ordering::Release);
    }

    fn complete_one(&self) {
        let mut current = self.done.load(Ordering::Acquire);
        loop {
            let next = current.saturating_add(1).min(self.total);
            if next == current {
                return;
            }
            match self.done.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(actual) => current = actual,
            }
        }
    }
}

/// 单个探测组的完成守卫：正常返回、失败或 future 被 drop 都恰好记一次 done。
struct GroupDone(Option<Arc<ProbeProgress>>);

impl Drop for GroupDone {
    fn drop(&mut self) {
        if let Some(progress) = &self.0 {
            progress.complete_one();
        }
    }
}

/// 与 [`autoconnect`] 相同，但可选地把每组探测进度写入 `progress`。
///
/// 其余语义不变：`buffer_unordered(AUTO_PARALLEL)` 并发、组内串行、命中即
/// 取消其余候选、`cancel` watch 变 true 立刻返回 `None`，命中后把已读字节
/// 通过 Prefixed 原样交回上层。
pub async fn autoconnect_tracked(
    groups: &[Vec<Endpoint>],
    probe: Duration,
    mut cancel: Option<tokio::sync::watch::Receiver<bool>>,
    progress: Option<Arc<ProbeProgress>>,
) -> Option<AutoLink> {
    use futures::StreamExt as _;

    // buffer_unordered：最多 AUTO_PARALLEL 个组同时跑，谁先返回先收谁。
    // 这样「USB 直连」通常几十毫秒就命中，而慢的那几组（UDP 等 3 秒）
    // 根本来不及拖慢结果。
    // 每组的探测器各拿一份 cancel 的只读副本；主循环那份留着做 select，
    // 所以先 clone 出来，避免和下面的 as_mut() 抢同一个变量。
    let group_cancel = cancel.clone();
    let mut inflight = futures::stream::iter(groups.iter().cloned())
        .map(|group| {
            let c = group_cancel.clone();
            let p = progress.clone();
            async move {
                let _done = GroupDone(p);
                probe_group(group, probe, c).await
            }
        })
        .buffer_unordered(AUTO_PARALLEL);

    loop {
        let next = match cancel.as_mut() {
            Some(c) => {
                tokio::select! {
                    biased;
                    // 用 wait_for(值语义) 而不是 changed(版本语义)：
                    // 每次开探测前都会 send_replace(false) 复位，而 changed() 只看
                    // 版本号有没有变 —— 复位那一瞬间就会触发，表现为「刚开探测就被
                    // 自己打断」，一次都试不成。wait_for 只在值真的变 true 时返回。
                    _ = c.wait_for(|v| *v) => {
                        info!("auto-connect: interrupted by a new link command");
                        return None;
                    }
                    n = inflight.next() => n,
                }
            }
            None => inflight.next().await,
        };
        match next {
            Some(Some(link)) => {
                if let Some(progress) = &progress {
                    progress.mark_hit();
                }
                info!(endpoint = %link.endpoint, "concurrent probe hit");
                // 函数返回时 inflight 被 drop → 其余探测一并取消，句柄与端口立刻释放
                return Some(link);
            }
            Some(None) => continue,
            None => return None,
        }
    }
}

/// 试一个组：组内串行换波特率，组间由 `buffer_unordered` 并行。
async fn probe_group(
    group: Vec<Endpoint>,
    probe: Duration,
    mut cancel: Option<tokio::sync::watch::Receiver<bool>>,
) -> Option<AutoLink> {
    // ---- 串口组：3s 总窗口内按波特率循环重试（D-027）----
    //
    // 为什么不是「每个波特率只试一次 1.2s」：真机（PX4 USB CDC）打开串口后飞控可能复位 / USB 重枚举，
    // 首轮 1.2s 内可能读不到有效帧（甚至瞬时读错）；旧行为整轮失败、等 3s 重试才连上（冷启动实测 9.4s）。
    // 现在整组共享 3s 总窗口（与 UDP 监听窗口一致，不增加失败轮最坏耗时）：没命中就换波特率 / 重开串口
    // 再试，通常 1–2s 内就能命中；命中即返回，其它组由并发调度器取消。
    let all_serial =
        !group.is_empty() && group.iter().all(|e| matches!(e, Endpoint::Serial { .. }));
    if all_serial {
        const SERIAL_GROUP_BUDGET: Duration = Duration::from_secs(3);
        const SERIAL_SLICE: Duration = Duration::from_millis(1200);
        const SERIAL_RETRY_GAP: Duration = Duration::from_millis(120);
        let deadline = tokio::time::Instant::now() + probe.max(SERIAL_GROUP_BUDGET);
        let mut round = 0u32;
        loop {
            for ep in &group {
                if cancel.as_ref().is_some_and(|c| *c.borrow()) {
                    return None;
                }
                if tokio::time::Instant::now() >= deadline {
                    return None;
                }
                let io = match open(ep).await {
                    Ok(io) => io,
                    Err(e) => {
                        debug!(endpoint = %ep, round, error = %e, "auto-connect: cannot open serial port; retrying later");
                        continue;
                    }
                };
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    return None;
                }
                let slice = SERIAL_SLICE.min(deadline - now);
                let attempt_started = tokio::time::Instant::now();
                if let Some(io) = probe_mavlink(io, slice).await {
                    return Some(AutoLink {
                        endpoint: ep.clone(),
                        io,
                    });
                }
                // `probe_mavlink` 可能因读错误/EOF 在几毫秒内就返回（例如波特率不对时 USB CDC
                // 立刻报错）。**不能因此马上重开串口**：每次 open 都会 DTR 复位板子，实测每
                // ~130 ms 重开一次会把真飞控的 USB CDC 打到 PnP phantom（COM 口从系统里消失）。
                // 所以这一轮必须把 slice 等满（可被 cancel 打断）再换波特率/下一轮。
                let remain = slice.saturating_sub(attempt_started.elapsed());
                if !remain.is_zero() {
                    tokio::select! {
                        _ = tokio::time::sleep(remain) => {}
                        _ = async {
                            if let Some(c) = cancel.as_mut() {
                                let _ = c.wait_for(|v| *v).await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => return None,
                    }
                }
                debug!(
                    endpoint = %ep,
                    round,
                    "auto-connect: no valid MAVLink frame in this window; retrying with another baud rate/reopen"
                );
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return None;
            }
            let gap = SERIAL_RETRY_GAP.min(deadline - now);
            tokio::select! {
                _ = tokio::time::sleep(gap) => {}
                _ = async {
                    if let Some(c) = cancel.as_mut() {
                        let _ = c.wait_for(|v| *v).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => return None,
            }
            round = round.saturating_add(1);
        }
    }

    for ep in group {
        // 窗口按端点类型给，不是一拍脑袋的统一值：
        // * TCP：连不上是立刻失败的；能连上不代表对端马上说话 —— ArduCopter SITL 冷启动会先吐几段
        //   ASCII 启动信息，首帧 MAVLink 实测约 1.0 s 后才到。原来 800 ms 的 TCP 窗口会漏掉它，
        //   而且探测超时断开还会让刚启动的 SITL 直接退出。所以 TCP 也用整窗（1200 ms）。
        // * UDP 监听：必须等飞控先发包，心跳 1 Hz，至少给一个心跳周期（3 s）；
        // * 非串口其它端点：整窗。
        let budget = match ep {
            Endpoint::UdpIn(_) => probe.max(Duration::from_secs(3)),
            _ => probe,
        };
        if cancel.as_ref().is_some_and(|c| *c.borrow()) {
            return None;
        }
        let io = match open(&ep).await {
            Ok(io) => io,
            Err(e) => {
                debug!(endpoint = %ep, error = %e, "auto-connect: cannot open; skipping");
                continue;
            }
        };
        if let Some(io) = probe_mavlink(io, budget).await {
            return Some(AutoLink { endpoint: ep, io });
        }
        debug!(
            endpoint = %ep,
            ms = budget.as_millis(),
            "auto-connect: no MAVLink bytes in this window"
        );
    }
    None
}

/// 在 budget 内读字节，直到缓冲里出现**至少一帧结构完整且 CRC 正确的
/// MAVLink 帧**（v1 或 v2，签名帧要等 13 字节签名也到齐）。
///
/// * 前导噪声/其它串口设备数据：逐字节找下一处 0xFD/0xFE 候选，候选校验
///   失败就右移一位继续，不把噪声当命中。
/// * 跨多次 read 的分片：所有已读字节累积在 `pre` 里，每次读后从上次
///   尚未判定的位置继续扫描；不完整候选留待后续字节补齐。
/// * 未知 msgid（在当前 mavlink 方言表里查不到 CRC_EXTRA）视为无效。
/// * 超时 / EOF / 读错误 / 始终未成帧 → None。
///
/// 命中后已从底层流读走的所有字节（包括噪声、命中帧，以及同一 read 里
/// 多余的后续字节）全部通过 [`Prefixed`] 原样还给上层，不丢一个字节。
async fn probe_mavlink(mut io: Box<dyn Duplex>, budget: Duration) -> Option<Box<dyn Duplex>> {
    let deadline = tokio::time::Instant::now() + budget;
    let mut pre: Vec<u8> = Vec::new();
    let mut scan_from = 0usize;
    // 一帧最大 283 字节（v2 + SYSID32 + 255 负载 + 签名），512 通常一次读全；
    // 读不全也没关系，pre 会跨 read 累积。
    let mut buf = [0u8; 512];
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return None;
        }
        match tokio::time::timeout(left, io.read(&mut buf)).await {
            Ok(Ok(0)) => return None,
            Ok(Ok(n)) => {
                pre.extend_from_slice(&buf[..n]);
                let (found, next_from) = scan_for_complete_frame(&pre, scan_from);
                if found {
                    return Some(Box::new(Prefixed {
                        inner: io,
                        pre,
                        pos: 0,
                    }));
                }
                scan_from = next_from;
                // 还没成帧（或都是噪声）：继续等，直到读到完整帧或超时/EOF
            }
            Ok(Err(_)) => return None,
            Err(_) => return None,
        }
    }
}

/// 候选帧的校验结果。
enum Candidate {
    /// 结构完整且 CRC 正确。
    Valid,
    /// 已读字节足以判定它不是合法帧，或 msgid 未知/标志位不支持。
    Invalid,
    /// 头或负载或签名还没读全，等更多字节。
    Incomplete,
}

/// 在 `buf[from..]` 里扫描完整且 CRC 正确的 MAVLink 帧候选。
///
/// 返回 `(found, next_from)`：找到时 found=true；没找到时 next_from 是后续
/// 追加字节后应重新扫的起点（最早一个尚不完整的候选，否则为当前缓冲末尾）。
fn scan_for_complete_frame(buf: &[u8], from: usize) -> (bool, usize) {
    let mut i = from;
    let mut earliest_incomplete: Option<usize> = None;
    while i < buf.len() {
        let marker = buf[i];
        if marker != mavlink::MAV_STX && marker != mavlink::MAV_STX_V2 {
            i += 1;
            continue;
        }
        match check_frame_candidate(&buf[i..]) {
            Candidate::Valid => return (true, i),
            Candidate::Invalid => i += 1,
            Candidate::Incomplete => {
                if earliest_incomplete.is_none() {
                    earliest_incomplete = Some(i);
                }
                // 不在这里停：噪声里的 0xFD 后面跟个大长度字段时，不能让它
                // 挡住后面紧跟着的真正合法帧；继续找后面的 magic。
                i += 1;
            }
        }
    }
    (false, earliest_incomplete.unwrap_or(buf.len()))
}

/// 校验以 magic 开头的一个候选。`c` 可以比一帧长。
fn check_frame_candidate(c: &[u8]) -> Candidate {
    if c.is_empty() {
        return Candidate::Incomplete;
    }
    if c[0] == mavlink::MAV_STX {
        // v1: stx len seq sysid compid msgid(1) | payload | crc(2)
        const HEADER_LEN: usize = 1 + mavlink::consts::v1::HEADER_SIZE; // 6
        if c.len() < HEADER_LEN {
            return Candidate::Incomplete;
        }
        let payload_len = usize::from(c[1]);
        let payload_end = HEADER_LEN + payload_len;
        let frame_end = payload_end + mavlink::consts::CHECKSUM_SIZE;
        if c.len() < frame_end {
            return Candidate::Incomplete;
        }
        let msgid = u32::from(c[5]);
        let Some(extra_crc) = mavlink_extra_crc(msgid) else {
            return Candidate::Invalid;
        };
        let expected = u16::from_le_bytes([c[payload_end], c[payload_end + 1]]);
        let actual = mavlink::calculate_crc(&c[1..payload_end], extra_crc);
        if actual == expected {
            Candidate::Valid
        } else {
            Candidate::Invalid
        }
    } else if c[0] == mavlink::MAV_STX_V2 {
        use mavlink::consts::v2;
        // v2: stx len incompat compat seq sysid compid msgid(3) | payload | crc(2) | sig?(13)
        let min_header_len = 1 + v2::MIN_HEADER_SIZE; // 10（含 magic）
        if c.len() < 3 {
            return Candidate::Incomplete;
        }
        let incompat = c[v2::INCOMPAT_FLAGS_OFFSET];
        // 未知的不兼容标志位：按 MAVLink 规范发帧方要求接收方拒绝，不能猜帧长。
        if incompat & !v2::SUPPORTED_IFLAGS != 0 {
            return Candidate::Invalid;
        }
        let signed = incompat & v2::IFLAG_SIGNED != 0;
        let sysid32 = incompat & v2::IFLAG_SYSID32 != 0;
        let header_len = min_header_len
            + if sysid32 {
                v2::SYSID32_EXTRA_HEADER_SIZE
            } else {
                0
            };
        if c.len() < header_len {
            return Candidate::Incomplete;
        }
        let payload_len = usize::from(c[1]);
        let payload_end = header_len + payload_len;
        let checksum_end = payload_end + mavlink::consts::CHECKSUM_SIZE;
        // 签名 13 字节在 CRC 之后，CRC 只覆盖 header+payload；但签名帧必须等
        // 签名也到齐才算结构完整（签名内容本身无密钥无法验证，只校验结构）。
        let frame_end = checksum_end + if signed { v2::SIGNATURE_SIZE } else { 0 };
        if c.len() < frame_end {
            return Candidate::Incomplete;
        }
        let msgid = if sysid32 {
            u32::from_le_bytes([c[10], c[11], c[12], 0])
        } else {
            u32::from_le_bytes([c[7], c[8], c[9], 0])
        };
        let Some(extra_crc) = mavlink_extra_crc(msgid) else {
            return Candidate::Invalid;
        };
        let expected = u16::from_le_bytes([c[payload_end], c[payload_end + 1]]);
        let actual = mavlink::calculate_crc(&c[1..payload_end], extra_crc);
        if actual == expected {
            Candidate::Valid
        } else {
            Candidate::Invalid
        }
    } else {
        Candidate::Invalid
    }
}

/// 从 mavlink 生成的方言表里取某 msgid 的 CRC_EXTRA。
///
/// 生成的 `MavMessage::extra_crc` 对未知 msgid 会回落成 0，无法区分「未知」
/// 与「CRC_EXTRA 恰好是 0」；所以先用 `default_message_from_id` 判存在。
/// 方言特性与 mav-core 一致（all + ardupilotmega + common）。
fn mavlink_extra_crc(msgid: u32) -> Option<u8> {
    use mavlink::Message as _;
    let known = mavlink::dialects::all::MavMessage::default_message_from_id(msgid).is_some();
    if known {
        Some(mavlink::dialects::all::MavMessage::extra_crc(msgid))
    } else {
        None
    }
}

/// 已经读出来的字节 + 底层流。探测时读走的数据必须还给上层，
/// 否则第一条心跳的第一个字节就被吃掉了。
struct Prefixed {
    inner: Box<dyn Duplex>,
    pre: Vec<u8>,
    pos: usize,
}

impl AsyncRead for Prefixed {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.pos < self.pre.len() {
            let n = buf.remaining().min(self.pre.len() - self.pos);
            let start = self.pos;
            buf.put_slice(&self.pre[start..start + n]);
            self.pos += n;
            return std::task::Poll::Ready(Ok(()));
        }
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for Prefixed {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// 读完 v1/v2 帧头的剩余部分，返回整帧长度（含起始符）。
async fn frame_length_from_marker(marker: u8, f: &mut tokio::fs::File) -> Option<usize> {
    match marker {
        0xFE => {
            // v1: stx len seq sysid compid msgid -> 6 字节头
            let mut rest = [0u8; 5];
            f.read_exact(&mut rest).await.ok()?;
            let payload = usize::from(rest[0]);
            Some(1 + 5 + payload + 2)
        }
        0xFD => {
            // v2: stx len incompat compat seq sysid compid msgid(3) -> 10 字节头
            let mut rest = [0u8; 9];
            f.read_exact(&mut rest).await.ok()?;
            let payload = usize::from(rest[0]);
            let signed = rest[1] & 0x01 != 0;
            Some(1 + 9 + payload + 2 + if signed { 13 } else { 0 })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_tcp() {
        assert_eq!(
            Endpoint::from_str("tcp:127.0.0.1:5760").unwrap(),
            Endpoint::Tcp("127.0.0.1:5760".parse().unwrap())
        );
    }

    #[test]
    fn parse_serial_with_windows_port() {
        let ep = Endpoint::from_str("serial:COM12:115200").unwrap();
        assert_eq!(
            ep,
            Endpoint::Serial {
                port: "COM12".into(),
                baud: 115200
            }
        );
    }

    #[test]
    fn parse_udp_variants() {
        assert!(matches!(
            Endpoint::from_str("udpin:0.0.0.0:14550").unwrap(),
            Endpoint::UdpIn(_)
        ));
        assert!(matches!(
            Endpoint::from_str("udpout:127.0.0.1:14550").unwrap(),
            Endpoint::UdpOut(_)
        ));
    }

    #[test]
    fn parse_ble_and_auto() {
        assert_eq!(
            Endpoint::from_str("btle:SpeedyBee").unwrap(),
            Endpoint::Ble("SpeedyBee".into())
        );
        // 别名：ble / bt / bluetooth 都指向同一个东西
        assert_eq!(
            Endpoint::from_str("ble:AA:BB:CC:DD:EE:FF").unwrap(),
            Endpoint::Ble("AA:BB:CC:DD:EE:FF".into())
        );
        assert_eq!(Endpoint::from_str("auto").unwrap(), Endpoint::Auto);
        assert_eq!(Endpoint::from_str("  AUTO ").unwrap(), Endpoint::Auto);
        // 冒号丢了不能当成空名字
        assert!(Endpoint::from_str("btle:").is_err());
    }

    #[test]
    fn auto_groups_without_serial_keeps_tcp_and_udp_only() {
        let g = auto_groups_without_serial();
        assert!(
            g.iter()
                .flatten()
                .all(|e| !matches!(e, Endpoint::Serial { .. })),
            "--no-serial must not enumerate any serial port: otherwise a real flight controller could win the race against SITL when running all probes concurrently"
        );
        // 前三个仍是 TCP 本机端口，且 UDP 14550 保留（SITL 探针靠它们）。
        for ep in &g[0..3] {
            assert!(matches!(ep[0], Endpoint::Tcp(_)));
        }
        assert!(g.iter().flatten().any(|e| matches!(e, Endpoint::UdpIn(_))));
        assert_eq!(g.len(), 4);
    }

    #[test]
    fn auto_groups_are_parallel_safe() {
        let g = auto_groups();
        // 前三个必须是 TCP 本机端口（SITL / MAVProxy）
        for ep in &g[0..3] {
            assert!(matches!(ep[0], Endpoint::Tcp(_)));
        }
        // 同一串口的两个波特率必须在**同一组**里 —— 跨组并行打开同一个 COM 口
        // 会被 Windows 独占拒绝，看起来就是「自动连接随机失败」。
        let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for group in &g {
            // 同一组里同一个口出现两次（两个波特率）是**对的**，
            // 这里要查的是「同一个口有没有出现在两个不同的组里」。
            let mut ports: Vec<&str> = group
                .iter()
                .filter_map(|e| match e {
                    Endpoint::Serial { port, .. } => Some(port.as_str()),
                    _ => None,
                })
                .collect();
            ports.sort_unstable();
            ports.dedup();
            for port in ports {
                *seen.entry(port).or_insert(0) += 1;
            }
        }
        for (port, n) in seen {
            assert_eq!(
                n, 1,
                "serial port {port} appears in multiple groups, which would open the same port concurrently"
            );
        }
        // UDP 14550 必须有，且不能和任何串口同组
        assert!(
            g.iter()
                .any(|grp| grp.len() == 1 && matches!(grp[0], Endpoint::UdpIn(_))),
            "the candidate groups must include a dedicated UDP 14550 listen group"
        );
        println!("{:?}", g);
    }

    #[test]
    fn reject_garbage() {
        assert!(Endpoint::from_str("http://example.com").is_err());
        assert!(Endpoint::from_str("nonsense").is_err());
    }

    // ========================================================================
    // 自动探测：严格 MAVLink 帧校验 + 进度
    // ========================================================================

    const HEARTBEAT_ID: u32 = 0;
    const HEARTBEAT_EXTRA_CRC: u8 = 50;
    const ATTITUDE_ID: u32 = 30;
    const ATTITUDE_EXTRA_CRC: u8 = 39;

    /// 测试用的独立 CRC-16/MCRF4XX 实现（不复用被测实现）。
    fn test_crc16(data: &[u8]) -> u16 {
        let mut crc: u16 = 0xFFFF;
        for byte in data {
            crc ^= u16::from(*byte);
            for _ in 0..8 {
                if crc & 1 != 0 {
                    crc = (crc >> 1) ^ 0x8408;
                } else {
                    crc >>= 1;
                }
            }
        }
        crc
    }

    fn test_crc_with_extra(data: &[u8], extra_crc: u8) -> u16 {
        let mut all = Vec::with_capacity(data.len() + 1);
        all.extend_from_slice(data);
        all.push(extra_crc);
        test_crc16(&all)
    }

    /// 构造 v1 帧：stx len seq sysid compid msgid(1) | payload | crc(2)。
    fn build_v1_frame(msgid: u8, extra_crc: u8, payload: &[u8]) -> Vec<u8> {
        assert!(payload.len() <= usize::from(u8::MAX));
        let mut frame = vec![0xFE, payload.len() as u8, 3, 1, 1, msgid];
        frame.extend_from_slice(payload);
        let crc = test_crc_with_extra(&frame[1..], extra_crc);
        frame.extend_from_slice(&crc.to_le_bytes());
        frame
    }

    /// 构造 v2 帧：stx len incompat compat seq sysid compid msgid(3) | payload | crc(2) | sig?(13)。
    /// CRC 只覆盖 header+payload，签名字节追加在 CRC 之后。
    fn build_v2_frame_with(
        msgid: u32,
        extra_crc: u8,
        payload: &[u8],
        incompat: u8,
        signature: Option<&[u8; 13]>,
    ) -> Vec<u8> {
        assert!(payload.len() <= usize::from(u8::MAX));
        let id = msgid.to_le_bytes();
        let mut frame = vec![
            0xFD,
            payload.len() as u8,
            incompat,
            0,
            7,
            1,
            1,
            id[0],
            id[1],
            id[2],
        ];
        frame.extend_from_slice(payload);
        let crc = test_crc_with_extra(&frame[1..], extra_crc);
        frame.extend_from_slice(&crc.to_le_bytes());
        if let Some(sig) = signature {
            assert_eq!(
                incompat & mavlink::consts::v2::IFLAG_SIGNED,
                mavlink::consts::v2::IFLAG_SIGNED,
                "a signed frame must set the incompat signed flag"
            );
            frame.extend_from_slice(sig);
        }
        frame
    }

    fn build_v2_frame(msgid: u32, extra_crc: u8, payload: &[u8]) -> Vec<u8> {
        build_v2_frame_with(msgid, extra_crc, payload, 0, None)
    }

    /// 写入 data 后保持写端存活（不 EOF），再运行 probe。
    async fn probe_written(data: &[u8], budget: Duration) -> Option<Box<dyn Duplex>> {
        let (client, mut server) = tokio::io::duplex(4096);
        server.write_all(data).await.unwrap();
        let result = probe_mavlink(Box::new(client), budget).await;
        drop(server);
        result
    }

    /// 写入 data 后立刻关闭写端，再运行 probe（模拟 EOF）。
    async fn probe_eof_after(data: &[u8], budget: Duration) -> Option<Box<dyn Duplex>> {
        let (client, mut server) = tokio::io::duplex(4096);
        if !data.is_empty() {
            server.write_all(data).await.unwrap();
        }
        drop(server);
        probe_mavlink(Box::new(client), budget).await
    }

    async fn read_n(mut io: Box<dyn Duplex>, n: usize) -> Vec<u8> {
        let mut out = vec![0u8; n];
        io.read_exact(&mut out).await.unwrap();
        out
    }

    #[test]
    fn test_frame_helpers_agree_with_mavlink_crc_and_extra_table() {
        // CRC-16/MCRF4XX 的标准 check 值（裸数据）
        assert_eq!(test_crc16(b"123456789"), 0x6F91);
        // mavlink::calculate_crc 会把 extra_crc 字节追加到数据后再算
        assert_eq!(
            test_crc_with_extra(b"123456789", 0),
            mavlink::calculate_crc(b"123456789", 0)
        );
        assert_eq!(
            test_crc_with_extra(b"123456789", HEARTBEAT_EXTRA_CRC),
            mavlink::calculate_crc(b"123456789", HEARTBEAT_EXTRA_CRC)
        );
        assert_eq!(
            HEARTBEAT_EXTRA_CRC,
            <mavlink::dialects::all::MavMessage as mavlink::Message>::extra_crc(HEARTBEAT_ID)
        );
        assert_eq!(
            ATTITUDE_EXTRA_CRC,
            <mavlink::dialects::all::MavMessage as mavlink::Message>::extra_crc(ATTITUDE_ID)
        );
    }

    #[tokio::test]
    async fn probe_hits_valid_v2_heartbeat() {
        let frame = build_v2_frame(HEARTBEAT_ID, HEARTBEAT_EXTRA_CRC, &[0u8; 9]);
        let io = probe_written(&frame, Duration::from_millis(500))
            .await
            .expect("a complete v2 heartbeat with a valid CRC should match");
        assert_eq!(read_n(io, frame.len()).await, frame);
    }

    #[tokio::test]
    async fn probe_skips_leading_noise_and_preserves_all_read_bytes() {
        let frame = build_v2_frame(ATTITUDE_ID, ATTITUDE_EXTRA_CRC, &[0x42; 28]);
        // 噪声里故意塞：CRC 错的假 v1 候选、不完整的假 v2 候选、以及紧挨帧前的假 magic。
        let mut all = vec![0x00, 0x11, 0xFE, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        all.extend_from_slice(&[
            0xFD, 0x05, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0xAA, 0xBB, 0xCC, 0xDD,
            0xEE,
        ]);
        all.extend_from_slice(&[0x37, 0xFE, 0xAA]);
        all.extend_from_slice(&frame);
        all.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let io = probe_written(&all, Duration::from_millis(500))
            .await
            .expect("a valid frame after leading noise should match");
        assert_eq!(
            read_n(io, all.len()).await,
            all,
            "Prefixed must preserve the already-read noise, the matched frame, and the following bytes from the same batch"
        );
    }

    #[tokio::test]
    async fn probe_rejects_random_magic_bytes() {
        let mut state: u32 = 0x1234_5678;
        let mut noise = Vec::with_capacity(512);
        for i in 0..512 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let mut b = (state >> 24) as u8;
            if i % 5 == 0 {
                b = mavlink::MAV_STX_V2;
            } else if i % 7 == 0 {
                b = mavlink::MAV_STX;
            }
            noise.push(b);
        }
        assert!(noise.contains(&mavlink::MAV_STX_V2));
        assert!(noise.contains(&mavlink::MAV_STX));
        let result = probe_eof_after(&noise, Duration::from_millis(500)).await;
        assert!(
            result.is_none(),
            "random 0xFD/0xFE noise must not be treated as a match"
        );
    }

    #[tokio::test]
    async fn probe_rejects_truncated_frames() {
        let frame = build_v2_frame(ATTITUDE_ID, ATTITUDE_EXTRA_CRC, &[0u8; 28]);
        assert!(
            probe_eof_after(&frame[..frame.len() - 1], Duration::from_millis(500))
                .await
                .is_none()
        );

        let sig = [0x5A; 13];
        let signed = build_v2_frame_with(
            HEARTBEAT_ID,
            HEARTBEAT_EXTRA_CRC,
            &[0u8; 9],
            0x01,
            Some(&sig),
        );
        // 签名位已置，但 13 字节签名还差最后一段：结构不完整，不能命中。
        assert!(
            probe_eof_after(&signed[..signed.len() - 5], Duration::from_millis(500))
                .await
                .is_none()
        );

        let v1 = build_v1_frame(ATTITUDE_ID as u8, ATTITUDE_EXTRA_CRC, &[0u8; 28]);
        assert!(
            probe_eof_after(&v1[..v1.len() / 2], Duration::from_millis(500))
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn probe_rejects_bad_crc_and_unknown_msgid() {
        let mut bad = build_v2_frame(ATTITUDE_ID, ATTITUDE_EXTRA_CRC, &[0u8; 28]);
        let last = bad.len() - 1;
        bad[last] ^= 0x01;
        assert!(
            probe_eof_after(&bad, Duration::from_millis(500))
                .await
                .is_none()
        );

        // 结构完整但 CRC_EXTRA 用错（用了心跳的 50 而不是 ATTITUDE 的 39）
        let wrong_extra = build_v2_frame(ATTITUDE_ID, HEARTBEAT_EXTRA_CRC, &[0u8; 28]);
        assert!(
            probe_eof_after(&wrong_extra, Duration::from_millis(500))
                .await
                .is_none()
        );

        // 未知 msgid：即使 CRC 用 extra=0 算得自洽也必须拒绝
        let unknown = build_v2_frame(0x00FF_FFFF, 0, &[0u8; 9]);
        assert!(
            probe_eof_after(&unknown, Duration::from_millis(500))
                .await
                .is_none()
        );
        let unknown_v1 = build_v1_frame(0xFA, 0, &[0u8; 9]);
        assert!(
            probe_eof_after(&unknown_v1, Duration::from_millis(500))
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn probe_hits_valid_v1_frame() {
        let frame = build_v1_frame(ATTITUDE_ID as u8, ATTITUDE_EXTRA_CRC, &[0x11; 28]);
        let io = probe_written(&frame, Duration::from_millis(500))
            .await
            .expect("a complete v1 frame with a valid CRC should match");
        assert_eq!(read_n(io, frame.len()).await, frame);
    }

    #[tokio::test]
    async fn probe_hits_v2_signed_frame() {
        let sig = [0xA5; 13];
        let frame = build_v2_frame_with(
            HEARTBEAT_ID,
            HEARTBEAT_EXTRA_CRC,
            &[0x22; 9],
            mavlink::consts::v2::IFLAG_SIGNED,
            Some(&sig),
        );
        let io = probe_written(&frame, Duration::from_millis(500))
            .await
            .expect("a v2 signed frame (CRC covers only header+payload) should match");
        assert_eq!(
            read_n(io, frame.len()).await,
            frame,
            "the 13 signature bytes must be preserved as-is in Prefixed"
        );
    }

    #[tokio::test]
    async fn probe_hits_when_frame_arrives_in_small_fragments() {
        let mut stream = vec![0x00, 0x02, 0xFE, 0x01, 0x03];
        stream.extend_from_slice(&build_v2_frame_with(
            ATTITUDE_ID,
            ATTITUDE_EXTRA_CRC,
            &[0x33; 28],
            mavlink::consts::v2::IFLAG_SIGNED,
            Some(&[0x77; 13]),
        ));
        let expected = stream.clone();
        let (client, mut server) = tokio::io::duplex(64);
        let writer = tokio::spawn(async move {
            let sizes = [1usize, 2, 1, 3, 5];
            let mut offset = 0;
            let mut i = 0;
            while offset < stream.len() {
                let n = sizes[i % sizes.len()].min(stream.len() - offset);
                server.write_all(&stream[offset..offset + n]).await.unwrap();
                offset += n;
                i += 1;
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
        let io = probe_mavlink(Box::new(client), Duration::from_millis(1000))
            .await
            .expect("a valid frame arriving in fragments should match");
        assert_eq!(read_n(io, expected.len()).await, expected);
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn probe_returns_none_on_timeout_without_frame() {
        let (client, _server) = tokio::io::duplex(64);
        let start = std::time::Instant::now();
        let result = probe_mavlink(Box::new(client), Duration::from_millis(80)).await;
        let elapsed = start.elapsed();
        assert!(
            result.is_none(),
            "with no frame at all, it must time out and return None"
        );
        assert!(
            elapsed >= Duration::from_millis(50),
            "must not give up on the probe window early: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn autoconnect_tracked_counts_all_groups_when_nothing_hits() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                match listener.accept().await {
                    Ok((stream, _)) => drop(stream),
                    Err(_) => break,
                }
            }
        });
        let groups = vec![
            vec![Endpoint::Tcp(addr)],
            vec![Endpoint::Tcp(addr)],
            vec![Endpoint::Tcp(addr)],
        ];
        let progress = Arc::new(ProbeProgress::new(groups.len()));
        let link = autoconnect_tracked(
            &groups,
            Duration::from_millis(500),
            None,
            Some(progress.clone()),
        )
        .await;
        assert!(link.is_none());
        assert_eq!(progress.snapshot(), (3, 3));
        assert!(!progress.hit());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn autoconnect_tracked_reports_hit_and_returns_link() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let frame = build_v2_frame(HEARTBEAT_ID, HEARTBEAT_EXTRA_CRC, &[0u8; 9]);
        let expected = frame.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.write_all(&frame).await.unwrap();
            // 保持连接，避免探测端立刻读到 EOF
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let groups = vec![vec![Endpoint::Tcp(addr)]];
        let progress = Arc::new(ProbeProgress::new(1));
        let link = autoconnect_tracked(
            &groups,
            Duration::from_millis(500),
            None,
            Some(progress.clone()),
        )
        .await
        .expect("a valid v2 heartbeat should match and return AutoLink");
        assert!(progress.hit());
        assert_eq!(progress.snapshot(), (1, 1));
        assert_eq!(link.endpoint, Endpoint::Tcp(addr));
        assert_eq!(read_n(link.io, expected.len()).await, expected);
        server.abort();
    }

    #[tokio::test]
    async fn autoconnect_tracked_cancel_returns_none_quickly() {
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let groups = vec![vec![Endpoint::UdpIn("127.0.0.1:0".parse().unwrap())]];
        let progress = Arc::new(ProbeProgress::new(1));
        let task_progress = progress.clone();
        let task = tokio::spawn(async move {
            autoconnect_tracked(
                &groups,
                Duration::from_secs(5),
                Some(cancel_rx),
                Some(task_progress),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let sent_at = std::time::Instant::now();
        cancel_tx.send(true).unwrap();
        let result = tokio::time::timeout(Duration::from_millis(800), task)
            .await
            .expect("must return promptly after cancellation, without waiting the full 5-second probe window")
            .unwrap();
        assert!(result.is_none());
        assert!(
            sent_at.elapsed() < Duration::from_millis(500),
            "cancellation took {:?}",
            sent_at.elapsed()
        );
        // 在途组被 drop 时由完成守卫记账。
        assert_eq!(progress.snapshot(), (1, 1));
        assert!(!progress.hit());
    }
}
