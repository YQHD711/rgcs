//! rgcs 后端**可嵌入**入口。
//!
//! **为什么要有 lib 目标**：桌面端的原生壳可以 spawn 一个 `gcsd` 进程（sidecar），
//! 但 Android 不允许 exec 随包二进制 —— 移动端必须把后端编成库、在 UI 进程里跑。
//! 所以真正的入口是这里的 [`run`]，`main.rs` 只是 CLI 的薄壳。
//!
//! 启动仍然会 `tokio::spawn` 出链路/推送等任务，但 [`run`] 自己不返回：
//! 它 await 到 `axum::serve` 结束（也就是进程被要求退出）。

//! gcsd —— rgcs 后端守护进程。
//!
//! 职责（只有这些）：
//! 1. 用 `transport` 打开链路（TCP / UDP / 串口 / 回放 / 合成）
//! 2. 用 `mav-core` 跑 MAVLink 会话（心跳 1 Hz、v1+v2 双栈）
//! 3. 把消息喂给 `telemetry` 聚合，再交给 `server` 推给浏览器
//! 4. 断线重连

#[cfg(feature = "domain-ai")]
pub mod agent_bridge;
pub mod blheli_link;
pub mod command_link;
pub mod console_link;
pub mod fence_link;
pub mod log_link;
pub mod mavftp;
pub mod mission_link;
pub mod param_write;
pub mod params_link;
pub mod px4_esc;
pub mod rally_link;
pub mod rawgate;
#[cfg(feature = "domain-recorder")]
pub mod replay;
#[cfg(feature = "domain-ros")]
pub mod ros2;
#[cfg(feature = "domain-ros")]
pub mod ros_bridge;
pub mod site_link;
pub mod tlog_rec;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use mav_core::MavMessage;
use num_traits::FromPrimitive;
use server::ServerConfig;
use server::hub::Hub;
#[cfg(feature = "domain-recorder")]
use tracing::error;
use tracing::{debug, info, warn};
use tracing_subscriber::EnvFilter;

/// 当前二进制的发行版标识（编译期裁剪结果）。
///
/// 与 server::EDITION 同逻辑；正常构建下两者一致，并随 /ws hello 的 edition 字段上报。
pub const EDITION: &str = if cfg!(feature = "edition-extended") {
    "extended"
} else if cfg!(feature = "edition-standard") {
    "standard"
} else {
    "core"
};

/// 标准版起启用的调校算法域（FFT / 频响）。gcsd 内部目前只有 AI 桥接层用到
/// `tuning::Firmware`；这里把该 crate 作为库 API 对外暴露，使 standard 档启用
/// domain-tuning 时既真实链接 tuning，也不产生 unused dependency 警告。
#[cfg(feature = "domain-tuning")]
pub use tuning;

/// 启动参数（与 CLI 一一对应）。
///
/// 做成独立结构体而不是直接复用 clap 的 `Args`：
/// 库的调用方（桌面壳 / Android）不该依赖一个终端解析器的类型。
#[derive(Debug, Clone)]
pub struct RunConfig {
    pub source: String,
    pub listen: SocketAddr,
    pub web: PathBuf,
    pub token: Option<String>,
    pub push_hz: f32,
    pub reconnect_delay: f64,
    pub log_dir: Option<PathBuf>,
    pub record_tlog: Option<PathBuf>,
    /// 仅拓展版（domain-recorder）：MCAP 录制输出路径。
    #[cfg(feature = "domain-recorder")]
    pub record: Option<PathBuf>,
    /// 仅拓展版（domain-recorder）：Foxglove 实时数据源监听地址。
    #[cfg(feature = "domain-recorder")]
    pub foxglove_listen: Option<SocketAddr>,
    pub no_params: bool,
    ///
    /// 数据目录根：`providers.yaml` / `tiles/` / `logs/` / 参数表都在下面。
    ///
    /// **不要用相对 cwd 的 `data/`**：命令行、Tauri sidecar、计划任务的 cwd 各不相同，
    /// 桌面壳的 sidecar cwd 是 `desktop/`，于是瓦片代理会因为找不到 providers.yaml
    /// 而整体不启用（地图空白），日志也写到别处去。
    pub data_dir: PathBuf,
    /// 显式 pdef 路径；`None` = `<data_dir>/apm.pdef.xml`
    pub pdef: Option<PathBuf>,
    ///
    /// PX4 的参数表（`data/px4-parameters.xml`，v3 格式）。
    ///
    /// 与 `pdef` 是**两套独立的文件**：pdef 是 ArduPilot 的，这份是 PX4 的。
    /// 两份都在启动时加载，固件识别出来后按固件选一份用。
    /// 显式 PX4 参数表路径；`None` = `<data_dir>/px4-parameters.xml`
    pub px4_meta: Option<PathBuf>,
}

/// 初始化日志（只在第一次调用时生效；嵌入方可以先自己初始化）。
pub fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| {
            EnvFilter::new("gcsd=info,server=info,mav_core=info,transport=info")
        }))
        .with_target(false)
        .try_init();
}

/// 数据目录预检：把「`--data-dir` 指错了」这件事在启动时一次说清楚。
///
/// ## 为什么需要它
///
/// `--data-dir` 指错（指向空目录，或 sidecar 的 cwd 落空）时，后果是**分散且滞后**的：
/// 瓦片代理读不到 `providers.yaml` → 地图空白；参数通道读不到 `apm.pdef.xml` →
/// 参数面板全是英文裸名、没有范围与枚举。每一条各自会打一条 warn，但用户看到的现象
/// 与真正的原因隔着好几层，基本连不起来。
///
/// 这里在启动时把缺的东西一次列全，并给出修法。
fn preflight_data_dir(
    data_dir: &std::path::Path,
    pdef: &std::path::Path,
    px4: &std::path::Path,
    no_params: bool,
) {
    if !data_dir.is_dir() {
        warn!(
            dir = %data_dir.display(),
            "数据目录不存在：瓦片缓存、日志、参数表都会落空。请检查 --data-dir"
        );
        return;
    }
    let mut missing: Vec<String> = Vec::new();
    if !data_dir.join("providers.yaml").is_file() {
        missing.push("providers.yaml（瓦片数据源；缺了地图是空白的）".to_string());
    }
    if !no_params {
        if !pdef.is_file() {
            missing.push(format!(
                "{}（ArduPilot 参数元数据；缺了参数面板没有中文名/范围/枚举）",
                pdef.display()
            ));
        }
        if !px4.is_file() {
            missing.push(format!(
                "{}（PX4 参数元数据；缺了只影响 PX4 固件的显示）",
                px4.display()
            ));
        }
    }
    if missing.is_empty() {
        info!(dir = %data_dir.display(), "数据目录预检通过");
        return;
    }
    warn!(
        dir = %data_dir.display(),
        count = missing.len(),
        "数据目录缺 {} 个文件：{}",
        missing.len(),
        missing.join("；")
    );
    warn!(
        "如果这是意料之外的，多半是 --data-dir 指错了：默认值是相对进程 cwd 的 data/，\
         而桌面壳的 sidecar cwd 是 desktop/。给一个显式的绝对路径即可"
    );
}

/// 启动后端。**不返回**，除非 serve 结束或出错。
pub async fn run(args: RunConfig) -> anyhow::Result<()> {
    // **最先 bind**：端口被占用时不要让后面的 pdef 加载 / 录制 / 链路任务白跑，
    // 更不能先打一堆 INFO 再失败——那会让用户以为已经启动成功了（实测过）。
    // ---- 数据目录解析 ----
    //
    // 这里把「相对 cwd 的三个默认路径」一次性换成「基于 data_dir 的绝对路径」，
    // 之后整个 run() 里不再出现任何相对路径。原来那套默认值的问题是：cwd 一变
    // （Tauri sidecar 的 cwd 是 desktop/）就全落空，而且**失败是静默的**——
    // 瓦片代理读不到 providers.yaml 只是打一条 warn，地图就白了。
    let data_dir = if args.data_dir.is_absolute() {
        args.data_dir.clone()
    } else {
        std::path::absolute(&args.data_dir).unwrap_or_else(|_| args.data_dir.clone())
    };
    let pdef_path = args
        .pdef
        .clone()
        .unwrap_or_else(|| data_dir.join("apm.pdef.xml"));
    let px4_path = args
        .px4_meta
        .clone()
        .unwrap_or_else(|| data_dir.join("px4-parameters.xml"));
    if let Err(e) = std::fs::create_dir_all(&data_dir) {
        tracing::warn!(dir = %data_dir.display(), error = %e, "数据目录建不了，缓存/日志可能写不进去");
    }
    tracing::info!(dir = %data_dir.display(), "数据目录");
    preflight_data_dir(&data_dir, &pdef_path, &px4_path, args.no_params);

    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .map_err(|e| {
            tracing::error!(
                addr = %args.listen,
                error = %e,
                "无法监听 {0}：端口可能已被占用。换一个 --listen，或先关掉占用它的进程",
                args.listen
            );
            anyhow::anyhow!("监听 {0} 失败：{e}", args.listen)
        })?;

    let hub = Hub::new(4096);
    // 关停广播：/shutdown、Ctrl-C 或 server 自己返回时置 true。
    // 本文件里所有 tokio::spawn 出来的循环任务都持一个 Receiver，收到后自行退出；
    // 句柄统一收进 `tasks`，run 收尾时逐个 await（超时 abort）。
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let mut tasks: Vec<(&'static str, tokio::task::JoinHandle<()>)> = Vec::new();

    // ---- 内置 ROS 2 数据源（拓展版 domain-ros）：Foxglove Bridge 只读客户端 ----
    #[cfg(feature = "domain-ros")]
    {
        let (ros_tx, ros_rx) = tokio::sync::mpsc::channel::<server::ros_cmd::RosCmd>(64);
        hub.set_ros(ros_tx);
        tasks.push((
            "ros-manager",
            tokio::spawn(ros_bridge::run_manager(
                ros_rx,
                hub.clone(),
                shutdown_rx.clone(),
            )),
        ));
        info!("内置 ROS 2 数据源已就绪（Foxglove Bridge 只读客户端，默认未连接）");
    }

    // ---- 参数通道（阶段 1）----
    // 元数据索引只建一次（release 约 25 ms / 5855 条），然后 clone 给链路任务与 server。
    let params = if args.no_params {
        info!("参数通道已关闭（--no-params）");
        None
    } else {
        //
        // **两份表分别加载、各自容错。**
        //
        // 它们是两套完全不同的文件：
        //   ArduPilot  data/apm.pdef.xml（pdef 格式）
        //   PX4        data/px4-parameters.xml（v3 格式，与 QGC 用的是同一份）
        // 名字有 48 个重叠但语义不同，所以按固件选而不是合并。
        // 固件号在链路建立后才知道，所以两份都在启动时加载好。
        //
        // 以前的写法是「pdef 打不开就整个参数通道关掉」，那对只飞 PX4 的人是
        // 一堵墙：他根本不需要 apm.pdef.xml，却因为缺了它连自己的参数表都用不了
        // （实测：数据目录里没有 apm.pdef.xml 时，`params.list` 一条都不回）。
        // 现在缺哪份只少哪份的显示，两份都缺才关通道。
        let pdef_idx = match params::load_pdef_file(&pdef_path) {
            Ok(idx) => {
                info!(pdef = %pdef_path.display(), meta = idx.len(), "ArduPilot 参数元数据已加载");
                Some(Arc::new(idx))
            }
            Err(e) => {
                // 路径已在 run() 开头基于 --data-dir 解析过，所以这里不再提 cwd，
                // 直接给出「文件在哪 + 用什么参数改」。
                warn!(
                    error = %e,
                    pdef = %pdef_path.display(),
                    "未加载 ArduPilot 参数元数据：只影响 ArduPilot 固件的中文名/范围/枚举（PX4 用另一份文件，不受影响）。请确认 --data-dir 指向的目录里有 apm.pdef.xml，或用 --pdef 指定路径"
                );
                None
            }
        };
        let (px4_idx, px4_version) = match params::load_px4_meta_file(&px4_path) {
            Ok(m) => {
                let label = m.version_label();
                info!(
                    px4_meta = %px4_path.display(),
                    params = m.index.len(),
                    version = %label,
                    "PX4 参数元数据已加载"
                );
                // tracing 在 Android 上不一定进 logcat（stdout 被重定向的是 std 那一路），
                // 这里补一行 eprintln：现场判断「连 PX4 却显示 ArduPilot 表」时，
                // 第一个要看的就是这行到底有没有加载成功。
                eprintln!("[gcsd] PX4 元数据已加载：{} 条（{}）", m.index.len(), label);
                //
                // **枚举定义的自检。**
                //
                // 2026-12-13 换 1.18 元数据时，新文件里 `<values>` 一个都没有
                // （老文件 10690 个），结果所有 PX4 枚举参数在界面上都变成
                // 「该参数没有枚举定义」——文件能解析、参数条数还变多了，
                // 所以没有任何一处报错。这条日志就是给那种情况留的。
                let st = m.index.stats();
                if st.with_values == 0 {
                    warn!(
                        params = st.total,
                        "PX4 参数表里一条枚举定义都没有：枚举类参数只能按编号填。\
                         这份文件可能不完整（换文件后要核对 <values> 条数），见 data/README.md"
                    );
                } else {
                    info!(
                        params = st.total,
                        with_values = st.with_values,
                        with_bitmask = st.with_bitmask,
                        "PX4 元数据覆盖：{}/{} 条参数带枚举定义",
                        st.with_values,
                        st.total
                    );
                }
                (Some(Arc::new(m.index)), label)
            }
            Err(e) => {
                info!(
                    error = %e,
                    path = %px4_path.display(),
                    "未加载 PX4 参数元数据（只影响 PX4 固件的显示，ArduPilot 不受影响）"
                );
                eprintln!("[gcsd] PX4 元数据加载失败：{e}");
                (None, String::new())
            }
        };
        if pdef_idx.is_none() && px4_idx.is_none() {
            warn!("两份参数元数据都没加载成功：参数通道关闭（遥测不受影响）");
            None
        } else {
            let handle = params::ParamsHandle::with_px4(
                pdef_idx.unwrap_or_else(|| Arc::new(params::ParamIndex::empty())),
                px4_idx,
                pdef_path.display().to_string(),
                px4_version,
            );
            info!(
                pdef = %pdef_path.display(),
                meta = handle.meta_len(),
                "参数通道已就绪（WS 帧：params.list / params.search，写参数阶段 1 一律 forbidden）"
            );
            Some(handle)
        }
    };

    // ---- 录制 / Foxglove 实时数据源（可选）----
    // 必须在链路任务之前建好：链路一起来就会广播 status 控制帧，
    // 录制方要能收到第一条 "connecting"。
    #[cfg(feature = "domain-recorder")]
    let (recorder, recorder_tasks) =
        start_recorder(&args, hub.clone(), shutdown_rx.clone()).await?;
    // 关掉 domain-recorder 时没有录制任务；保持后续关停循环的无条件写法。
    #[cfg(not(feature = "domain-recorder"))]
    let recorder_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();

    // ---- tlog 录制（地面站视角的原始帧，给 logparse::tlog 一个真实样本来源）----
    let tlog: Option<Arc<tlog_rec::TlogRecorder>> = match &args.record_tlog {
        Some(p) => match tlog_rec::TlogRecorder::create(p).await {
            Ok(r) => {
                info!(path = %p.display(), "tlog 录制已开启");
                Some(Arc::new(r))
            }
            Err(e) => {
                warn!(error = %e, "tlog 录制打不开，跳过");
                None
            }
        },
        None => None,
    };
    // 关停时即使 supervisor 超时被 abort，也要把已写入的 tlog 落到稳定存储。
    let tlog_stop = tlog.clone();

    // ---- 链路任务 ----
    // MCAP 回放属于 domain-recorder；关闭该域时对 mcap: 端点显式报错，其余端点照常。
    #[cfg(feature = "domain-recorder")]
    let replay_path = args.source.strip_prefix("mcap:");
    #[cfg(not(feature = "domain-recorder"))]
    let replay_path: Option<&str> = if args.source.starts_with("mcap:") {
        anyhow::bail!("当前 gcsd 发行版未包含 recorder 域，不支持 mcap: 回放；请使用拓展版");
    } else {
        None
    };
    if let Some(path) = replay_path {
        // 回放：数据源换了，但推给前端的帧格式与 live 完全一样（docs/STUDIO.md §3）。
        // 前端不知道自己在看回放 —— 这就是"录 → 回放"闭环成立的原因。
        #[cfg(feature = "domain-recorder")]
        {
            let clip = replay::load(std::path::Path::new(path))?;
            let duration_s = clip.duration.as_secs_f64();
            let frames = clip.frames.len();
            let ctl = server::replay_ctl::ReplayCtl::new(
                clip.duration.as_nanos() as u64,
                clip.frames.len(),
            );
            hub.set_replay(ctl.clone());
            hub.broadcast_control(
                serde_json::json!({
                    "type": "replay.info",
                    "source": path,
                    "duration_s": duration_s,
                    "frames": frames,
                })
                .to_string(),
            );
            hub.broadcast_control(
            serde_json::json!({"type":"status","link":"connected","endpoint":format!("mcap:{path}")})
                .to_string(),
        );
            let hub = hub.clone();
            let ctl2 = ctl.clone();
            let replay_shutdown = shutdown_rx.clone();
            tasks.push((
                "replay",
                tokio::spawn(async move { replay::run(clip, hub, ctl2, replay_shutdown).await }),
            ));
        }
        // 关闭 domain-recorder 时 replay_path 恒为 None（mcap: 已在上方报错），这里只为类型检查。
        #[cfg(not(feature = "domain-recorder"))]
        let _ = path;
    } else {
        let mut ep = transport::Endpoint::from_str(&args.source)?;
        info!(endpoint = %ep, "链路端点");
        // 上一轮建链用的端点。用来区分「同一台飞控掉线重连」与「换了一台飞控」：
        // 前者要保留参数值（界面不闪空白），后者必须清空（旧参数永远等不到覆盖）。
        let mut last_ep: Option<String> = None;
        let hub = hub.clone();
        let params = params.clone();
        let delay = Duration::from_secs_f64(args.reconnect_delay.max(0.2));
        // 运行期链路控制：WS 的 link.connect / link.disconnect -> Hub -> 这里。
        let (link_tx, mut link_rx) = tokio::sync::mpsc::channel::<server::hub::LinkCmd>(8);
        hub.set_link_sender(link_tx);
        // 自动探测的取消开关：新命令一来 hub 就把它置 true，正在跑的并发探测立刻收工。
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        hub.set_link_canceller(cancel_tx.clone());

        // 1 Hz 广播链路状态。
        //
        // 为什么不只在「阶段变化」时发：hb_age_s 是随时间变化的量。
        // 只在变化时发，界面上「飞控已经 4 秒没心跳了」永远显示不出来，
        // 用户看到的就是一个绿色的 connected 配一架死掉的飞机。
        {
            let hub = hub.clone();
            let mut status_shutdown = shutdown_rx.clone();
            tasks.push((
                "link-status",
                tokio::spawn(async move {
                    let mut tick = tokio::time::interval(Duration::from_secs(1));
                    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    loop {
                        if *status_shutdown.borrow() {
                            break;
                        }
                        tokio::select! {
                            biased;
                            _ = status_shutdown.changed() => break,
                            _ = tick.tick() => {}
                        }
                        hub.broadcast_control(hub.link_status_json().to_string());
                    }
                }),
            ));
        }

        // spawn 里各拿一份：supervisor 要用它记「上次成功的端点」
        let data_dir_sup = data_dir.clone();
        // 机载日志落盘目录：必须与 server 的日志分析目录**同一个**，
        // 否则下载完在「本机文件」里看不到（这是最容易让人以为下载失败的一步）。
        let log_dir_sup = args
            .log_dir
            .clone()
            .unwrap_or_else(|| data_dir.join("logs"));
        let mut supervisor_shutdown = shutdown_rx.clone();
        tasks.push((
            "link-supervisor",
            tokio::spawn(async move {
            // paused = 用户主动断开。true 时**不重连**，阻塞等命令 ——
            // 这就是「断开」与「掉线自动重连」的区别，也是这一块全部复杂度的来源。
            let mut paused = false;
            loop {
                // 关停优先于一切：不再建链、不再退避，直接走收尾。
                if *supervisor_shutdown.borrow() {
                    break;
                }
                // ---- 1) 先消化排队的命令（可能在探测 / 退避期间到达）----
                while let Ok(cmd) = link_rx.try_recv() {
                    apply_link_cmd(cmd, &mut ep, &mut paused, &hub);
                }

                // ---- 2) 断开状态：什么都不做，等用户 ----
                if paused {
                    hub.set_link_phase("idle", "");
                    tokio::select! {
                        biased;
                        _ = supervisor_shutdown.changed() => break,
                        cmd = link_rx.recv() => match cmd {
                            None => break,
                            Some(cmd) => apply_link_cmd(cmd, &mut ep, &mut paused, &hub),
                        },
                    }
                    continue;
                }

                hub.set_link_phase("connecting", &ep.to_string());

                // ---- 3) 建链（auto 端点在这里展开）----
                // 每次探测前先复位，否则上一轮留下的 true 会让这轮立刻放弃
                let _ = cancel_tx.send_replace(false);
                let io = match open_link(&mut ep, &hub, cancel_rx.clone(), &data_dir_sup).await {
                    OpenOutcome::Link(io) => io,
                    // 被新命令打断：命令已在队列里，回到循环顶部立刻处理，
                    // 既不报错也不退避 —— 报「没找到飞控」在这里是纯噪音。
                    OpenOutcome::Cancelled => continue,
                    OpenOutcome::NotFound => {
                        hub.set_link_phase("disconnected", &ep.to_string());
                        // 退避，但命令能打断：用户点「连接」不该等满退避时间
                        tokio::select! {
                            biased;
                            _ = supervisor_shutdown.changed() => break,
                            _ = tokio::time::sleep(delay) => {}
                            cmd = link_rx.recv() => match cmd {
                                None => break,
                                Some(c) => apply_link_cmd(c, &mut ep, &mut paused, &hub),
                            },
                        }
                        continue;
                    }
                };

                info!(endpoint = %ep, "链路已建立");
                remember_link(&data_dir_sup, &ep);
                hub.set_link_phase("connected", &ep.to_string());

                // 换飞控时先清参数值表。
                //
                // `pump` 里的 `reset_for_new_link()` 只复位进度、刻意保留参数值，
                // 那是为「同一台飞控掉线重连、界面不闪空白」服务的。换飞控时旧值
                // 永远等不到覆盖 —— 实测 SITL(ArduPilot) 切到 PX4 真机后，表里
                // 同时有 FRAME_CLASS 与 SYS_AUTOSTART，2503 条里 1304 条是残留。
                //
                // 判据用端点：它是「换了一台设备」最可靠的信号，而同一端点的
                // 抖动重连不会被误清。
                //
                // 冷启动（`last_ep` 还是 None）不算「换」：那时表里本来就没东西，
                // 清了是空操作，而日志会写出「上一台飞控」—— 用户第一次连真机就
                // 看到这句，只会去追查一台根本不存在的设备。
                let ep_now = ep.to_string();
                if last_ep.as_deref() != Some(ep_now.as_str()) {
                    if let (Some(prev), Some(h)) = (last_ep.as_deref(), params.as_ref()) {
                        h.clear_values();
                        tracing::info!(endpoint = %ep_now, previous = %prev, "端点变化，已清空上一台飞控的参数值");
                    }
                    last_ep = Some(ep_now);
                }

                // 必须是 `guard_pump` 而不是直接 `.await` —— 见 PITFALLS F26：
                // pump 内部一次 panic 会把整个 supervisor 任务带走，串口句柄随之释放，
                // 而 1 Hz 的链路状态广播是**另一个任务**，会继续按最后一次的
                // `connected` 刷新。用户看到的就是「已连接 · 无心跳」永远不动，
                // 点重连、刷新页面都没有用（`hb_age_s` 还在涨，说明不是没数据，是没人读了）。
                // 卡死同理：pump 自己的心跳看门狗就在那个循环里，循环一旦停在某个
                // await 上，它自己也跑不到。
                let pump_result = guard_pump(
                    pump(
                        io,
                        hub.clone(),
                        params.clone(),
                        tlog.clone(),
                        log_dir_sup.clone(),
                        &mut link_rx,
                        data_dir_sup.clone(),
                        supervisor_shutdown.clone(),
                    ),
                    &hub,
                )
                .await;
                // pump 已经结束（正常 Closed / 用户 Switch / 用户 Disconnect /
                // 链路错误 / panic 或卡死被 guard 收敛）：它注入的那些通道全部
                // 失效，必须**在所有出口**一起清掉，而不只是坏链路出口。
                // 不清的话下一个客户端点「写入参数」会拿到一个 receiver 已 drop
                // 的 Sender（表现是 not_writable，而不是诚实的"没有链路"）；
                // Switch/Disconnect 正是最容易漏掉的两条路径（它们在 match 里
                // 直接 continue，走不到原来放在 match 之后的清理）。
                hub.clear_link_channels();
                // 参数句柄同步标记链路已断开：pump 正常退出会在 teardown 里标，
                // 但 panic/卡死被 guard 收敛时不会走到那里；这里覆盖全部出口
                // （幂等）。不清值：同端点重连时界面不闪空白，只让读侧判 stale。
                if let Some(h) = params.as_ref() {
                    h.mark_link_down();
                }
                match pump_result {
                    Ok(PumpExit::Switch(src)) => {
                        // 用户要求切换：解析新端点后立刻重连，不走退避
                        apply_link_cmd(
                            server::hub::LinkCmd::Connect(src),
                            &mut ep,
                            &mut paused,
                            &hub,
                        );
                        continue;
                    }
                    Ok(PumpExit::Disconnect) => {
                        paused = true;
                        continue;
                    }
                    Ok(PumpExit::Closed) => {}
                    Err(e) => warn!(error = %e, "链路中断"),
                }
                // pump 是因为关停而退出（或因关停期间的其他原因退出）：不再进入退避/重连。
                if *supervisor_shutdown.borrow() {
                    break;
                }
                hub.set_link_phase("disconnected", &ep.to_string());
                // 掉线：退避后自动重连（paused 已在上面处理，走不到这里）
                tokio::select! {
                    biased;
                    _ = supervisor_shutdown.changed() => break,
                    _ = tokio::time::sleep(delay) => {}
                    cmd = link_rx.recv() => match cmd {
                        None => break,
                        Some(c) => apply_link_cmd(c, &mut ep, &mut paused, &hub),
                    },
                }
            }
            hub.set_link_phase("idle", "");
            }),
        ));
    }

    // ---- 固件刷写（proto/firmware.md）----
    //
    // 缓存目录与配置都跟着 data_dir 走：桌面壳 / Android 的 cwd 各不相同，
    // 用相对 cwd 的 "firmware/" 会让原生 App 每次都重新下载一遍固件。
    //
    // 索引（manifest）失败不影响刷本地文件，所以这里不因为「没有索引」而禁用功能。
    #[cfg(feature = "domain-firmware")]
    let firmware_state = {
        let cache = data_dir.join("firmware");
        let cfg_path = data_dir.join("firmware.json");
        let mirrors_url = {
            // manifest_url 允许被 firmware.json 覆盖（镜像站可以在同一份配置里给索引地址）
            std::fs::read_to_string(&cfg_path)
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .and_then(|v| {
                    v.get("manifest_url")
                        .and_then(|x| x.as_str())
                        .map(|s| s.to_string())
                })
        };
        let dl = firmware::Downloader::from_config_file(cache.clone(), &cfg_path);
        let svc = firmware::FirmwareService::new(dl);
        let st = firmware::FirmwareState::new(svc, cache.join("manifest.cache.json"), mirrors_url);
        info!(
            dir = %cache.display(),
            mirrors = st.service.downloader().cfg().mirrors.len(),
            "固件子系统已就绪"
        );
        Some(st)
    };

    // ---- HTTP/WS ----
    let shutdown_notify = Arc::new(tokio::sync::Notify::new());
    // MCP + 站内 AI：把 Hub 接成 agent::Backend（缓存 100 ms 刷新）。
    // 缓存任务持有 hub/cache 的强引用，由 run 保存句柄并在关停时 await。
    #[cfg(feature = "domain-ai")]
    let (agent_ctx, agent_cache_task) = crate::agent_bridge::make(
        hub.clone(),
        params.clone(),
        args.log_dir
            .clone()
            .unwrap_or_else(|| data_dir.join("logs")),
        &data_dir,
        shutdown_rx.clone(),
    );
    #[cfg(feature = "domain-ai")]
    tasks.push(("agent-cache", agent_cache_task));
    let cfg = ServerConfig {
        listen: args.listen,
        token: args.token.clone(),
        web_dir: Some(args.web.clone()),
        // 瓦片代理：数据源是仓库里的 data/providers.yaml（与前端读同一份），
        // 缓存落在 data/tiles/（磁盘，关掉进程也在）。路径都相对进程 cwd。
        tiles: Some(server::tiles::TileOptions {
            providers_yaml: data_dir.join("providers.yaml"),
            root: data_dir.join("tiles"),
        }),
        push_hz: args.push_hz,
        // 日志分析目录：默认 data/logs（相对 cwd）。可用 --log-dir 覆盖。
        // 没显式给就用 <data-dir>/logs：日志目录同样不能依赖 cwd
        data_dir: Some(data_dir.clone()),
        log_dir: {
            let d = args.log_dir.clone().or_else(|| Some(data_dir.join("logs")));
            // **必须先把目录建出来**：机载日志下载完成时是直接 std::fs::write 的，
            // 目录不存在就报 No such file or directory —— 在手机上看起来像
            // 「没有权限保存日志」（其实只是目录没建）。桌面端因为 data/logs 早就有了，
            // 这个坑一直没露头。
            if let Some(d) = &d
                && let Err(e) = std::fs::create_dir_all(d)
            {
                warn!(error = %e, path = %d.display(), "创建日志目录失败");
            }
            d
        },
        params: params.clone(),
        // 运行期设置（MCP 开关 / 自主级别 / AI 模型）。跟着 data/ 走，不依赖 cwd。
        settings_path: Some(data_dir.join("settings.json")),
        // MCP + 站内 AI（缓存任务句柄见上，已收进 tasks）。
        // 挂了 /mcp 与 /ai/* 才需要它；没挂时工具调用会返回 404。
        #[cfg(feature = "domain-ai")]
        agent: Some(agent_ctx),
        // POST /shutdown 的通知：原生壳退出前用它请我们收尾，
        // 而不是直接 kill（那会丢掉正在写的 mcap/tlog 最后一段）
        shutdown: Some(shutdown_notify.clone()),
        #[cfg(feature = "domain-firmware")]
        firmware: firmware_state,
    };
    if let Some(t) = &args.token {
        info!("已启用 token 鉴权（长度 {}）", t.len());
    }
    // 关停后要读/还原 Hub 状态，先留一份克隆（hub 本体在 select 里被 move 进 serve_on）。
    let hub_for_shutdown = hub.clone();
    // 即使没有开启录制，桌面壳也需要通过 /shutdown 释放监听端口。
    let serve_result: Option<Result<(), server::ServerError>> = tokio::select! {
        result = server::serve_on(cfg, hub, listener) => Some(result),
        _ = wait_shutdown_signal() => {
            info!("收到中断信号，开始收尾");
            None
        }
        _ = shutdown_notify.notified() => {
            info!("收到 POST /shutdown，开始收尾");
            None
        }
    };

    // ---- 关停：先广播取消，再把本文件 spawn 的任务逐个收掉 ----
    //
    // 顺序：
    // 1) recorder 的采样/控制转发任务先退（之后 rec.finish() 关闭 ring，不再有人 push）；
    // 2) supervisor 收到取消后，pump 的 select 走正常 teardown（清链路通道、tlog flush、
    //    签名水位落盘），supervisor 退出前把 hub.link_phase 置回 idle；
    // 3) 其余任务（ROS / replay / agent cache / 1 Hz 状态）同样应已退出；
    // 4) 最后显式 flush tlog —— 即使 supervisor 超时被 abort，也把已写入的数据落下去。
    let _ = shutdown_tx.send(true);
    for handle in recorder_tasks {
        stop_task("recorder-sampler", handle, Duration::from_secs(1)).await;
    }
    #[cfg(feature = "domain-recorder")]
    if let Some(rec) = recorder {
        match rec.finish() {
            Ok(s) => info!(
                written = s.written,
                dropped = s.dropped,
                bytes = s.file_bytes,
                clamped = s.clamped_timestamps,
                "录制已收尾"
            ),
            Err(e) => error!(error = %e, "录制收尾失败"),
        }
    }
    for (name, handle) in tasks {
        stop_task(name, handle, Duration::from_secs(2)).await;
    }
    // supervisor 若未在宽限期内退出而被 abort，这里兜底恢复 Hub 的可观察状态：
    // 不能留下一个“已连接”的假象和旧链路通道。
    if hub_for_shutdown.link_phase() != "idle" {
        hub_for_shutdown.clear_link_channels();
        if let Some(h) = params.as_ref() {
            h.mark_link_down();
        }
        hub_for_shutdown.set_link_phase("idle", "");
    }
    if let Some(t) = tlog_stop.as_ref() {
        t.flush().await;
    }
    // 收尾完成的可见锚点：正常路径由 supervisor 置 idle，超时被 abort 则由上面的兜底置回。
    info!(phase = %hub_for_shutdown.link_phase(), "关停收尾完成");
    if let Some(result) = serve_result {
        result?;
    }
    Ok(())
}

/// 关停单个后台任务：宽限期内等它自然退出（并记录 panic）；超时则 abort 再 await。
async fn stop_task(name: &'static str, mut handle: tokio::task::JoinHandle<()>, grace: Duration) {
    match tokio::time::timeout(grace, &mut handle).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => warn!(task = name, error = %e, "后台任务异常结束"),
        Err(_) => {
            warn!(task = name, "后台任务未在宽限期内退出，abort");
            handle.abort();
            let _ = handle.await;
        }
    }
}

/// 等到"要退出了"信号。
///
/// Windows 上 `tokio::signal::ctrl_c()` 只监听 CTRL_C_EVENT，
/// 而终端里 Ctrl+Break（以及不少自动化脚本）发的是 CTRL_BREAK_EVENT。
async fn wait_shutdown_signal() {
    #[cfg(windows)]
    {
        match tokio::signal::windows::ctrl_break() {
            Ok(mut brk) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = brk.recv() => {}
                }
            }
            Err(e) => {
                warn!(error = %e, "注册 Ctrl+Break 处理器失败，只监听 Ctrl+C");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// 建 recorder，挂上 10 Hz 采样任务与链路状态转发任务。
///
/// 采样率 10 Hz 是**调用方的决定**，recorder 本身不内建频率：
/// * MCAP 是拿来回放/画曲线的，10 Hz 足以还原所有飞行曲线形态；
/// * 比 server 的 20 Hz 推送低一档，消息数与体积直接减半；
/// * 想更细就调这里，recorder 的接口（给一条写一条）不用变。
#[cfg(feature = "domain-recorder")]
async fn start_recorder(
    args: &RunConfig,
    hub: Arc<Hub>,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> anyhow::Result<(Option<recorder::Recorder>, Vec<tokio::task::JoinHandle<()>>)> {
    let want_ws = args.foxglove_listen.is_some();
    if args.record.is_none() && !want_ws {
        return Ok((None, Vec::new()));
    }

    let cfg = match &args.record {
        Some(path) => recorder::RecorderConfig::new(path.clone()),
        // 只做实时可视化，不落盘
        None => recorder::RecorderConfig::live_only(),
    }
    .with_source(args.source.clone());

    let rec = recorder::Recorder::create(cfg)?;
    if let Some(path) = rec.path() {
        info!(path = %path.display(), "MCAP 录制已开启（10 Hz 全量快照）");
    }

    // Foxglove Studio 实时数据源
    if let Some(addr) = args.foxglove_listen {
        let port = rec
            .start_websocket(&addr.ip().to_string(), addr.port())
            .await?;
        info!(
            "Foxglove 实时数据源: ws://{}:{}/（Studio 里加 Foxglove WebSocket 连接）",
            addr.ip(),
            port
        );
    }

    // 遥测：10 Hz 全量快照
    let mut sampler_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    {
        let handle = rec.handle();
        let hub = hub.clone();
        let mut sampler_shutdown = shutdown_rx.clone();
        sampler_tasks.push(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(100));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                if *sampler_shutdown.borrow() {
                    break;
                }
                tokio::select! {
                    biased;
                    _ = sampler_shutdown.changed() => break,
                    _ = ticker.tick() => {}
                }
                let now = recorder::now_unix_ns();
                // 编码发生在 hub 锁内，所以采样率必须低（10 Hz × 60 字段 ≈ 微秒级）。
                // 想提高采样率就改成先在锁内拷出 (id, value)，再在锁外编码。
                hub.set_fields(|st| {
                    handle.record_aggregator(now, st);
                })
                .await;
            }
        }));
    }

    // 链路状态：直接吃 server 的控制帧广播，不改动既有状态机逻辑
    {
        let handle = rec.handle();
        let mut ctl = hub.subscribe_control();
        let mut ctl_shutdown = shutdown_rx;
        sampler_tasks.push(tokio::spawn(async move {
            loop {
                if *ctl_shutdown.borrow() {
                    break;
                }
                let msg = tokio::select! {
                    biased;
                    _ = ctl_shutdown.changed() => break,
                    msg = ctl.recv() => msg,
                };
                match msg {
                    Ok(json) => {
                        handle.record_control(recorder::now_unix_ns(), &json);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }));
    }

    Ok((Some(rec), sampler_tasks))
}

/// OSD 状态机动作执行器：发 MAVLink / 广播 JSON / 更新 hub 的 osd.state 快照。
async fn apply_osd_actions(
    session: &mav_core::MavSession,
    hub: &Arc<server::hub::Hub>,
    actions: Vec<server::osd::OsdAction>,
) {
    for action in actions {
        match action {
            server::osd::OsdAction::Send(msg) => {
                let _ = session.sender().send(msg).await;
            }
            server::osd::OsdAction::Broadcast(s) => hub.broadcast_control(s),
            server::osd::OsdAction::Snapshot(v) => hub.set_osd_state(Some(v)),
        }
    }
}

/// 把任务状态机要发的消息转成 MAVLink 并发出去。
///
/// target 用 1 / 0：飞控 sysid 从心跳学到之前，1 是 ArduPilot 的默认值；
/// component 0 = 所有组件（MISSION_* 都是广播友好的）。
fn send_mission_tx(
    session: &mav_core::MavSession,
    hub: &Arc<Hub>,
    tx: &mission::transfer::MissionTx,
    // 下载进度条的分母（MISSION_COUNT 报的条数）。上传时传 0 即可。
    total: u16,
) {
    let msg = match mission_link::to_mavlink(tx, 1, 0) {
        Ok(m) => m,
        Err(e) => {
            // 编码不出来就**不发**。发一条「别的消息」比不发危险得多：
            // 未知命令以前会被兜底成 NAV_WAYPOINT，飞控照着「飞到这一个点」执行。
            tracing::error!("{e}");
            hub.broadcast_control(
                serde_json::json!({"type":"mission.error","code":"unsupported","message":e})
                    .to_string(),
            );
            return;
        }
    };
    // 诊断用：把要发的东西打出来，否则"上传成功但坐标变 0"这种问题无从定位
    match &msg {
        mav_core::MavMessage::MISSION_ITEM_INT(d) => tracing::info!(
            seq = d.seq, x = d.x, y = d.y, z = d.z, cmd = ?d.command, frame = ?d.frame,
            "tx MISSION_ITEM_INT"
        ),
        mav_core::MavMessage::MISSION_COUNT(d) => {
            tracing::info!(count = d.count, "tx MISSION_COUNT")
        }
        mav_core::MavMessage::MISSION_REQUEST_INT(d) => {
            tracing::debug!(seq = d.seq, "tx MISSION_REQUEST_INT")
        }
        _ => {}
    }
    let sender = session.sender();
    let hub = hub.clone();
    let _ = sender.try_send(msg);
    // 顺手把进度推给 UI（下载时按已收到条数）
    if let mission::transfer::MissionTx::RequestItem { seq } = tx {
        let frame = serde_json::json!({
            "type":"mission.progress","dir":"download","received":seq,"total":total,"stage":"running"
        });
        hub.broadcast_control(frame.to_string());
    }
}

/// 广播完整任务列表（下载完成或 mission.current 的答复）。
fn broadcast_mission_items(hub: &Arc<Hub>, m: &mission::Mission) {
    let items: Vec<serde_json::Value> = m
        .items
        .iter()
        .map(|w| {
            serde_json::json!({
                "seq": w.seq,
                "command": w.command,
                "frame": w.frame,
                "lat": w.lat,
                "lon": w.lon,
                "alt": w.alt,
                "param1": w.param1,
                "param2": w.param2,
                "param3": w.param3,
                "param4": w.param4,
                "current": w.current,
                "autocontinue": w.autocontinue,
            })
        })
        .collect();
    hub.broadcast_control(
        serde_json::json!({
            "type":"mission.items",
            "items": items,
        })
        .to_string(),
    );
    hub.broadcast_control(
        serde_json::json!({
            "type":"mission.progress","dir":"download",
            "received": m.items.len(),"total": m.items.len(),"stage":"done"
        })
        .to_string(),
    );
}

/// 执行集结点/围栏协调器产出的动作：发 MAVLink 或广播控制帧。
///
/// 用 `send().await` 把消息交给会话的发送队列（不再 `try_send` 静默丢包）。
/// 发送端已关闭（send 返回 Err）时中止后续动作、复位 SiteLink 的在途状态，
/// 并广播对应的 `rally.error` / `fence.error`（code = disconnected）。
async fn apply_site_actions(
    session: &mav_core::MavSession,
    hub: &Arc<Hub>,
    site: &mut site_link::SiteLink,
    actions: Vec<site_link::Action>,
) {
    for a in actions {
        match a {
            site_link::Action::Send(msg) => {
                if session.sender().send(msg).await.is_err() {
                    // 发送端已关闭：清理在途状态并广播断链错误，剩余动作不再执行
                    for a in site.on_send_failed(std::time::Instant::now()) {
                        if let site_link::Action::Broadcast(s) = a {
                            hub.broadcast_control(s);
                        }
                    }
                    break;
                }
            }
            site_link::Action::Broadcast(s) => hub.broadcast_control(s),
        }
    }
}

/// 自动连接的探测窗口：每个候选端点最多等这么久听到 MAVLink 字节。
///
/// 1.2 秒是权衡：太短则刚上电的飞控（心跳 1 Hz，可能晚一拍）会被漏掉；
/// 太长则「自动连接」在什么都没插的机器上要转半分钟。
const AUTO_PROBE: Duration = Duration::from_millis(1200);

/// 应用一条链路命令。
///
/// 只改「端点」和「暂停」两个变量，不碰链路本身——真断链是 pump 的返回值
/// 和调用方决定的。这样「命令」和「链路状态」就不会有两份互相打架的真值。
fn apply_link_cmd(
    cmd: server::hub::LinkCmd,
    ep: &mut transport::Endpoint,
    paused: &mut bool,
    hub: &Arc<Hub>,
) {
    match cmd {
        server::hub::LinkCmd::Connect(src) => match src.parse::<transport::Endpoint>() {
            Ok(next) => {
                info!(from = %ep, to = %next, "切换数据源");
                *ep = next;
                *paused = false;
            }
            Err(e) => {
                warn!(error = %e, source = %src, "切换失败：端点解析不了");
                let msg = format!("端点无法解析：{e}");
                hub.set_link_error(&msg);
                // 语法错误只有链路循环知道（server 不依赖 transport），所以 link.error
                // 必须在这里补发：只写 link.status.error 的话，用户点了「连接」之后
                // 界面当场没有任何反馈，要等下一帧 1 Hz 状态推送才看到一行灰字。
                hub.broadcast_control(
                    server::frames::Frame::LinkError {
                        code: "bad_endpoint",
                        message: msg,
                    }
                    .to_text(),
                );
            }
        },
        server::hub::LinkCmd::Disconnect => {
            info!("收到断开请求：停止重连");
            *paused = true;
        }
    }
}

/// 上次成功连上的端点记在这里（相对 cwd）。
///
/// 存在的意义只有一个：**让「自动连接」在一次成功之后变成秒连**。
/// 探测表再并发，也快不过「直接去试上次那个口」——现场重启地面站十次，
/// 九次连的还是同一个 USB 口。Mission Planner 也是这个行为。
///
/// 只记具体端点，不记 `auto` 本身：auto 是过程，不是目的地。
/// 文件名（相对数据目录）
const LAST_LINK_FILE: &str = "last-link.txt";

fn read_last_link(data_dir: &std::path::Path) -> Option<transport::Endpoint> {
    let s = std::fs::read_to_string(data_dir.join(LAST_LINK_FILE)).ok()?;
    let s = s.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("auto") {
        return None;
    }
    s.parse::<transport::Endpoint>().ok()
}

fn remember_link(data_dir: &std::path::Path, ep: &transport::Endpoint) {
    if matches!(ep, transport::Endpoint::Auto) {
        _ = data_dir;
        return;
    }
    // 失败不影响连接本身：这是加速用的提示，不是状态
    let _ = std::fs::write(data_dir.join(LAST_LINK_FILE), ep.to_string());
}

/// 把 `io error` 翻译成用户能照着做的话。
///
/// 原来直接把 `e.to_string()` 甩到界面上：
/// `io 错误: 由于目标计算机积极拒绝，无法连接。 (os error 10061)` ——
/// 这句话是对的，但对飞手没有任何可操作性：他不知道该去查 SITL、查端口号，
/// 还是以为地面站坏了（实测现场确实第一反应是「软件坏了」）。
///
/// 三个最常见的失败各自给一句「下一步做什么」；其余原样返回，不做过度解释。
fn friendly_link_error(raw: &str, endpoint: &str) -> String {
    let low = raw.to_ascii_lowercase();
    if endpoint.starts_with("serial:") {
        if [
            "拒绝访问",
            "access is denied",
            "permission denied",
            "busy",
            "占用",
        ]
        .iter()
        .any(|reason| low.contains(reason))
        {
            return format!("无法打开 {endpoint}：串口可能被其他程序占用，或 Windows 拒绝了访问。");
        }
        if ["not found", "cannot find", "找不到", "不存在"]
            .iter()
            .any(|reason| low.contains(reason))
        {
            return format!("找不到 {endpoint}：请确认设备仍连接，或重新选择串口。");
        }
        return format!("{endpoint}：{raw}");
    }
    // 10061 / connection refused：端口开着但没人接，或对端只接受一个连接
    if low.contains("10061") || low.contains("拒绝") || low.contains("refused") {
        return format!(
            "{endpoint} 上没有服务在监听（连接被拒绝）。\
             如果是 SITL：先确认模拟器已启动（5760 只接受一个客户端，别处占着就连不进来）；\
             如果是真机：检查数传/USB 是否上电、端口号对不对。\
             不确定的话点「自动连接」，让它把常见端点都试一遍。"
        );
    }
    // 超时：线没插 / 地址不可达
    if low.contains("timed out") || low.contains("超时") {
        return format!(
            "连接 {endpoint} 超时：地址不可达。检查网线/USB、确认两端在同一网段，\
             或者换一个端点试试。"
        );
    }
    // 串口被占用：现场最常见（MP / QGC / 另一个地面站先开了口）
    if low.contains("busy") || low.contains("占用") || low.contains("access is denied") {
        return format!("{endpoint} 被占用：先关掉 Mission Planner / QGC 之类占着这个串口的程序。");
    }
    raw.to_string()
}

#[test]
fn serial_access_denied_is_distinguished_from_tcp_connection_refused() {
    let serial = friendly_link_error("串口错误: 拒绝访问。", "serial:COM14:57600");
    assert!(serial.contains("串口可能被其他程序占用"));
    assert!(friendly_link_error("OS error 10061", "tcp:127.0.0.1:5760").contains("没有服务在监听"));
}

/// 建链的结果。
///
/// **必须区分 `NotFound` 与 `Cancelled`**：前者要报「没找到飞控」并按退避重试，
/// 后者只是因为用户刚发了新命令，报错误信息是纯噪音——命令已经在队列里等着了。
enum OpenOutcome {
    Link(Box<dyn transport::Duplex>),
    NotFound,
    Cancelled,
}

/// 建链。
///
/// auto 端点在这里展开成具体端点，并把展开结果写回 `ep`——界面上就能看到
/// 「自动连到了 serial:COM14:115200」，而不是一个抽象的 auto。
/// 这也是 Mission Planner 的行为：自动连接成功后显示真正用的那个口。
async fn open_link(
    ep: &mut transport::Endpoint,
    hub: &Arc<Hub>,
    cancel: tokio::sync::watch::Receiver<bool>,
    // 上次成功的端点记在数据目录里（不能依赖 cwd，见 RunConfig::data_dir）
    data_dir: &std::path::Path,
) -> OpenOutcome {
    if matches!(ep, transport::Endpoint::Auto) {
        hub.set_link_phase("connecting", "auto");
        // 并发探测：所有候选组同时试，谁先回 MAVLink 字节就用谁
        let mut groups = transport::auto_groups();
        // 用户在设置里填的候选表：**排在自动枚举之前**（先试它），但不再替换它。
        //
        // 原来的语义是「填了就用这张表」——用户填了 serial:COM14:115200 之后换了个口
        // （或者插了块新板子），自动连接就再也找不到飞控，看着像功能坏了。
        // 现在：指定候选优先，其余端口/网口继续自动枚举；同一个口只试一次（按端口去重）。
        // 每轮重连都读一次 settings.json：几 KB，比「改完要重启」划算得多。
        let custom =
            server::settings::AppSettings::load(&data_dir.join("settings.json")).auto_connect;
        if !custom.is_empty() {
            let mut mine: Vec<transport::Endpoint> = Vec::new();
            for s in &custom {
                match s.parse::<transport::Endpoint>() {
                    Ok(transport::Endpoint::Auto) => {}
                    Ok(ep) => mine.push(ep),
                    Err(e) => {
                        warn!(endpoint = %s, error = %e, "auto_connect 里的端点解析不了，跳过")
                    }
                }
            }
            if mine.is_empty() {
                warn!("auto_connect 全是无效端点，退回纯自动枚举");
            } else {
                // 「同一个口」：串口按端口名算（不看波特率），网络按地址算
                let key = |ep: &transport::Endpoint| -> String {
                    match ep {
                        transport::Endpoint::Serial { port, .. } => format!("serial:{port}"),
                        transport::Endpoint::Tcp(a) => format!("tcp:{a}"),
                        transport::Endpoint::UdpIn(a) => format!("udpin:{a}"),
                        transport::Endpoint::UdpOut(a) => format!("udpout:{a}"),
                        other => other.to_string(),
                    }
                };
                let taken: Vec<String> = mine.iter().map(key).collect();
                // 自动枚举里被用户点名的端口整组去掉（不然 COM14 会被试两遍）
                groups.retain(|g| !g.iter().any(|e| taken.contains(&key(e))));
                let n_custom = mine.len();
                for ep in mine.into_iter().rev() {
                    groups.insert(0, vec![ep]);
                }
                info!(
                    custom = n_custom,
                    total = groups.len(),
                    "自动连接：指定候选优先 + 其余端口自动枚举"
                );
            }
        }
        if let Some(last) = read_last_link(data_dir)
            && !groups.iter().any(|g| g.len() == 1 && g[0] == last)
        {
            info!(endpoint = %last, "自动连接：上次成功的端点排到最前");
            groups.insert(0, vec![last]);
        }
        info!(groups = groups.len(), "自动连接：并发探测");
        match transport::autoconnect(&groups, AUTO_PROBE, Some(cancel.clone())).await {
            Some(f) => {
                info!(endpoint = %f.endpoint, "自动连接命中");
                *ep = f.endpoint;
                OpenOutcome::Link(f.io)
            }
            None if *cancel.borrow() => OpenOutcome::Cancelled,
            None => {
                warn!("自动连接：所有候选端点都没有 MAVLink 响应");
                hub.set_link_error(
                    "自动连接没找到飞控：已并发试过设置里的候选端点、本机枚举到的每个串口（115200/57600）、\
                     TCP 5760/5763/5762 与 UDP 14550。请确认飞控已上电；蓝牙模块需要先在系统里配对\
                     （SPP 会生成 COM 口，BLE 用下拉里的设备名）。",
                );
                OpenOutcome::NotFound
            }
        }
    } else {
        match transport::open(ep).await {
            Ok(io) => OpenOutcome::Link(io),
            Err(e) => {
                let raw = e.to_string();
                warn!(error = %raw, endpoint = %ep, "连接失败");
                hub.set_link_error(&friendly_link_error(&raw, &ep.to_string()));
                OpenOutcome::NotFound
            }
        }
    }
}

/// 把一条链路上的消息泵进 hub，直到链路失效。
///
/// 链路失效的判定有两种：
///
///   * `broadcast` 关闭 —— 会话任务全部退出
///   * **5 秒没有心跳** —— 读任务死了但发送端还活着（TCP 半开、USB 拔出）
///
/// MISSION_REQUEST 已被 MAVLink 标为 deprecated（2020-06，推荐 MISSION_REQUEST_INT），
/// 但老固件仍会发它，我们必须识别 —— 所以整个函数允许 deprecated。//
// pump 为什么退出。三种原因对应外层循环里三种完全不同的后续：
// 换端点重连 / 停下来不重连 / 按退避重连。
//
// 用枚举而不是要 `Option<String>`：`None` 到底表示「链路断了」还是
// 「用户要求断开」，只能靠注释说明，而这两者的行为正好相反。
#[derive(Debug)]
enum PumpExit {
    /// 用户要求切到新端点
    Switch(String),
    /// 用户要求断开，**不重连**
    Disconnect,
    /// 链路自己结束了（对端关闭 / 心跳超时）
    Closed,
}

/// 链路假死的判定阈值（秒）：这么久**一条报文都没有**就认为 pump 已经不工作了。
///
/// 与 pump 内部那条「5 秒没心跳」的看门狗同值，但两者管的不是一件事：
/// 那条是**链路真的断了**（还会有呼吸，循环仍在跑），这条是**进程还在、循环停了**。
const PUMP_STALL_S: u32 = 5;

/// pump 的护栏：卡死与 panic 都收敛成一次「链路失效」，交回给 supervisor 重连。
///
/// ## 为什么需要它（PITFALLS F26，2026-12-14 真机卡死）
///
/// 实测一次卡死：界面显示「已连接 · 无心跳」，`hb_age_s` 从 5 涨到 157，
/// `rx_msgs` 一动不动，而进程 CPU 只有 1.6%（不是空转，是阻塞）。
/// 排查结论：**串口句柄已经释放**（`serialport` 的 `share_mode = 0` 是独占，
/// 那一刻另一个进程能直接打开 COM14 并读出 12 KB 积压），说明 supervisor
/// 任务在 `pump(...).await` 期间就结束了 —— pump 里一次 panic 会顺着 await
/// 一路上抛，把任务连同 `io` 一起 drop。而 1 Hz 的状态广播是另一个独立任务，
/// 它照旧按最后一次 `set_link_phase("connected")` 刷新，于是界面永远「已连接」。
///
/// 三个死法里只有第一个原本有出口：
///   1. 正常返回（Closed / Disconnect / Switch）—— 原有路径；
///   2. **panic** —— 连带杀死重连循环，链路再也回不来；
///   3. **卡在某个 await 上** —— pump 自己的心跳看门狗就在那个循环里，跑不到。
///
/// ## 判据为什么用「收帧计数」而不是心跳年龄
///
/// `rx_frames` 在 pump 收到每一帧的第一件事里自增，是「这个循环还在动」最直接的证据；
/// 心跳会受「从未收到过心跳」（`None`）和上一条链路的残留值干扰，而收帧计数
/// 单调、无单位、不需要任何语义假设。5 秒 0 帧在任何一条真链路上都不正常。
async fn guard_pump<F>(fut: F, hub: &std::sync::Arc<server::hub::Hub>) -> anyhow::Result<PumpExit>
where
    F: std::future::Future<Output = anyhow::Result<PumpExit>>,
{
    guard_pump_for(fut, hub, Duration::from_secs(u64::from(PUMP_STALL_S))).await
}

/// [`guard_pump`] 的可调版本：阈值是参数，测试用小值跑真时钟
/// （`tokio::test(start_paused)` 要开 `test-util` feature，为两条测试改依赖不值当）。
async fn guard_pump_for<F>(
    fut: F,
    hub: &std::sync::Arc<server::hub::Hub>,
    stall: Duration,
) -> anyhow::Result<PumpExit>
where
    F: std::future::Future<Output = anyhow::Result<PumpExit>>,
{
    use futures::FutureExt as _;
    use std::sync::atomic::Ordering::Relaxed;

    // 查得比阈值密 5 倍：判定误差最多 1/5 个阈值，而这是 1 Hz 量级的检查，代价可忽略
    let period = (stall / 5).max(Duration::from_millis(20));
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // 第一拍立即就绪，吃掉它 —— 否则建链瞬间就会先算一次「这段时间没帧」
    tick.tick().await;

    tokio::pin!(fut);

    let body = std::panic::AssertUnwindSafe(async {
        let mut last_count = (hub.rx_frames.load(Relaxed), hub.pump_ticks.load(Relaxed));
        let mut last_progress = std::time::Instant::now();
        loop {
            tokio::select! {
                r = &mut fut => return r,
                _ = tick.tick() => {
                    let now_count = (hub.rx_frames.load(Relaxed), hub.pump_ticks.load(Relaxed));
                    if now_count != last_count {
                        last_count = now_count;
                        last_progress = std::time::Instant::now();
                    } else if last_progress.elapsed() >= stall {
                        anyhow::bail!(
                            "链路 {} 秒没有任何报文：pump 已停摆（循环卡在某个 await 上），强制断开重连",
                            last_progress.elapsed().as_secs()
                        );
                    }
                }
            }
        }
    });

    match body.catch_unwind().await {
        Ok(r) => r,
        Err(p) => {
            // 把 panic 的信息带进日志：默认 panic hook 打的是 stderr，
            // 而 gcsd 常常被重定向到文件或管道，那行很容易丢。
            Err(anyhow::anyhow!("链路任务 panic：{}", panic_message(&p)))
        }
    }
}

/// 从 `catch_unwind` 的载荷里取一句人话（`&str` / `String` 是 `panic!` 的常见形态）。
fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "未知 panic 载荷".to_string()
    }
}

/// 当前链路实际采用的签名配置摘要（供 `signing.status`；绝不含密钥）。
struct SigningConfigSnapshot {
    enabled: bool,
    link_id: u8,
    allow_unsigned: bool,
    key_set: bool,
}

/// 组装 `signing.status` 帧（proto/signing.md）：配置摘要 + 会话计数快照 + 状态摘要。
fn signing_status_json(
    info: &SigningConfigSnapshot,
    counters: &mav_core::SigningCounters,
) -> serde_json::Value {
    let s = counters.snapshot();
    serde_json::json!({
        "type": "signing.status",
        "enabled": info.enabled,
        "link_id": info.link_id,
        "allow_unsigned": info.allow_unsigned,
        "key_set": info.key_set,
        "rx_signed": s.rx_signed,
        "rx_unsigned": s.rx_unsigned,
        "rx_bad": s.rx_bad,
        "rx_rejected": s.rx_rejected,
        "tx_signed": s.tx_signed,
        "state": s.state(info.enabled),
    })
}

/// 组装 `gnss.integrity` 帧（GAP 5.9，proto/gnss.md）：把 MAVLink 441 GNSS_INTEGRITY
/// 原样映射为 JSON，枚举按 MAVLink 定义数值保留（u8），system_errors 保留 32 位 bitmask。
/// 255/0xFFFF 等无效哨兵值不做替换，由前端显示为“不可用”。
fn gnss_integrity_json(
    d: &mav_core::mavlink::dialects::all::GNSS_INTEGRITY_DATA,
) -> serde_json::Value {
    serde_json::json!({
        "type": "gnss.integrity",
        "available": true,
        "id": d.id,
        "jamming_state": d.jamming_state as u8,
        "spoofing_state": d.spoofing_state as u8,
        "authentication_state": d.authentication_state as u8,
        "raim_state": d.raim_state as u8,
        "system_errors": d.system_errors.bits(),
        "raim_hfom": d.raim_hfom,
        "raim_vfom": d.raim_vfom,
        "corrections_quality": d.corrections_quality,
        "system_status_summary": d.system_status_summary,
        "gnss_signal_quality": d.gnss_signal_quality,
        "post_processing_quality": d.post_processing_quality,
    })
}

/// 串口直通状态快照（广播给所有前端，不含任何密钥/原始数据）。
fn serial_state_json(s: &console_link::SerialPassthrough) -> serde_json::Value {
    let (tx_bytes, rx_bytes, rx_frames) = s.stats();
    serde_json::json!({
        "type": "passthrough.state",
        "open": s.is_open(),
        "device": s.device(),
        "baud": s.baud(),
        "timeoutMs": s.timeout(),
        "exclusive": s.exclusive(),
        "txBytes": tx_bytes,
        "rxBytes": rx_bytes,
        "rxFrames": rx_frames,
    })
}

/// 把一块串口直通数据封成一帧 MAVLink `SERIAL_CONTROL`（最多 70 字节）。
fn send_serial_chunk(session: &mav_core::MavSession, chunk: console_link::SerialChunk) {
    use mav_core::mavlink::dialects::all as apm;
    let Some(device) = apm::SerialControlDev::from_u16(chunk.device) else {
        warn!(
            device = chunk.device,
            "未知的 SERIAL_CONTROL 设备号，跳过发送"
        );
        return;
    };
    let mut flags = apm::SerialControlFlag::empty();
    if chunk.respond {
        flags |= apm::SerialControlFlag::SERIAL_CONTROL_FLAG_RESPOND;
    }
    if chunk.multi {
        flags |= apm::SerialControlFlag::SERIAL_CONTROL_FLAG_MULTI;
    }
    if chunk.exclusive {
        flags |= apm::SerialControlFlag::SERIAL_CONTROL_FLAG_EXCLUSIVE;
    }
    let mut data = [0u8; 70];
    let n = chunk.data.len().min(70);
    data[..n].copy_from_slice(&chunk.data[..n]);
    let msg = MavMessage::SERIAL_CONTROL(apm::SERIAL_CONTROL_DATA {
        baudrate: chunk.baudrate,
        timeout: chunk.timeout,
        device,
        flags,
        count: chunk.count,
        data,
    });
    let _ = session.sender().try_send(msg);
}

/// 处理 server 转发的串口直通 / DShot 直通命令。
async fn apply_passthrough_cmd(
    cmd: server::passthrough_cmd::PassthroughCmd,
    session: &mav_core::MavSession,
    hub: &Arc<Hub>,
    serial: &mut console_link::SerialPassthrough,
    blheli: &mut blheli_link::BlheliRuntime,
    px4: &px4_esc::Px4EscHandle,
    raw_grace_until: &mut Option<std::time::Instant>,
) {
    use server::passthrough_cmd::PassthroughCmd as C;
    match cmd {
        C::SerialGet => hub.broadcast_control(serial_state_json(serial).to_string()),
        C::SerialOpen { device, baud, timeout, exclusive } => {
            if blheli.is_open() {
                hub.broadcast_control(
                    serde_json::json!({"type":"passthrough.denied","code":"busy","message":"DShot 直通占用链路中，请先断开"})
                        .to_string(),
                );
                return;
            }
            if px4.is_open() {
                hub.broadcast_control(
                    serde_json::json!({"type":"passthrough.denied","code":"busy","message":"PX4 链路电调直通占用中，请先关闭"})
                        .to_string(),
                );
                return;
            }
            match serial.open(device, baud, timeout, exclusive) {
                Ok(()) => hub.broadcast_control(serial_state_json(serial).to_string()),
                Err(msg) => hub.broadcast_control(
                    serde_json::json!({"type":"passthrough.denied","code":"bad_request","message":msg})
                        .to_string(),
                ),
            }
        }
        C::SerialClose => {
            let was = serial.is_open();
            serial.close();
            if was {
                hub.broadcast_control(serial_state_json(serial).to_string());
            }
        }
        C::SerialClear => {
            serial.clear();
            hub.broadcast_control(serial_state_json(serial).to_string());
        }
        C::SerialSend { data } => match serial.submit(&data) {
            Ok(chunks) => hub.broadcast_control(
                serde_json::json!({"type":"passthrough.accepted","bytes":data.len(),"chunks":chunks})
                    .to_string(),
            ),
            Err(msg) => hub.broadcast_control(
                serde_json::json!({"type":"passthrough.denied","code":"not_open","message":msg})
                    .to_string(),
            ),
        },
        C::BlheliGet => hub.broadcast_control(blheli.state_json(None).to_string()),
        C::BlheliOpen => {
            if serial.is_open() {
                hub.broadcast_control(
                    serde_json::json!({"type":"blheli.error","code":"busy","message":"串口直通会话进行中，请先关闭"})
                        .to_string(),
                );
                return;
            }
            if px4.is_open() {
                hub.broadcast_control(
                    serde_json::json!({"type":"blheli.error","code":"busy","message":"PX4 链路电调直通占用中，请先关闭"})
                        .to_string(),
                );
                return;
            }
            match blheli.open(session) {
            Ok(()) => hub.broadcast_control(blheli.state_json(None).to_string()),
            Err(msg) => hub.broadcast_control(
                serde_json::json!({"type":"blheli.error","code":"busy","message":msg}).to_string(),
            ),
        }
        }
        C::BlheliClose => {
            if blheli.close(session, true) {
                *raw_grace_until = Some(std::time::Instant::now() + Duration::from_secs(10));
                hub.broadcast_control(blheli.state_json(Some("closed")).to_string());
            }
        }
        C::BlheliRequest { id, cmd, address, payload, timeout_ms } => {
            if let Err((code, msg)) = blheli.request(session, id, cmd, address, &payload, timeout_ms) {
                hub.broadcast_control(
                    serde_json::json!({"type":"blheli.error","id":id,"code":code,"message":msg})
                        .to_string(),
                );
            }
        }
        C::Px4EscGet => {
            if !px4.submit(px4_esc::Px4EscCmd::Get) {
                hub.broadcast_control(
                    px4_esc::error_event(0, "link_down", "PX4 链路电调通道不可用").to_string(),
                );
            }
        }
        C::Px4EscOpen { channel } => {
            if blheli.is_open() {
                hub.broadcast_control(
                    px4_esc::error_event(0, "busy", "DShot 直通占用链路中，请先关闭").to_string(),
                );
                return;
            }
            if serial.is_open() {
                hub.broadcast_control(
                    px4_esc::error_event(0, "busy", "串口直通会话进行中，请先关闭").to_string(),
                );
                return;
            }
            if !px4.submit(px4_esc::Px4EscCmd::Open { channel }) {
                hub.broadcast_control(
                    px4_esc::error_event(0, "link_down", "MAVLink 链路已断开").to_string(),
                );
            }
        }
        C::Px4EscClose => {
            if !px4.submit(px4_esc::Px4EscCmd::Close) {
                hub.broadcast_control(
                    px4_esc::error_event(0, "link_down", "MAVLink 链路已断开").to_string(),
                );
            }
        }
        C::Px4EscRequest { id, cmd, address, payload, timeout_ms } => {
            if !px4.submit(px4_esc::Px4EscCmd::Request {
                id,
                cmd,
                address,
                payload,
                timeout_ms,
            }) {
                hub.broadcast_control(
                    px4_esc::error_event(id, "link_down", "MAVLink 链路已断开").to_string(),
                );
            }
        }
    }
}

/// 链路是否已经「没在说话」。有线链路按 HEARTBEAT 的新鲜度；BLE 按**任意一帧
/// 合法 MAVLink** 的新鲜度（1 Hz 心跳在拥塞时更容易整秒连丢，但其它消息还在到，
/// 此时断链重连只会打断原本还能用的链路）。`past_grace` 时的无限年龄也算失效。
fn link_stale(hb_age_s: f32, any_age_s: f32, ble: bool, past_grace: bool) -> bool {
    let age = if ble { any_age_s } else { hb_age_s };
    (age.is_finite() || past_grace) && age > 5.0
}

// 第 8 个参数是关停广播（见 run 的说明）；参数已多到值得单独 struct，
// 但本轮先保持调用点/行为不变，只补局部 allow。
#[allow(deprecated, clippy::too_many_arguments)]
async fn pump(
    io: Box<dyn transport::Duplex>,
    hub: Arc<Hub>,
    params_handle: Option<params::ParamsHandle>,
    tlog: Option<Arc<tlog_rec::TlogRecorder>>,
    // 机载日志下载的落盘目录（与 server 的日志分析目录同一个）
    log_dir: PathBuf,
    // 运行期链路控制：收到命令就退出，由外层循环决定重连还是停。
    link_rx: &mut tokio::sync::mpsc::Receiver<server::hub::LinkCmd>,
    // 数据目录：每条链路启动时从这里重新读取 settings.json 的签名配置，
    // 并把签名时间戳水位落到 <data_dir>/signing-state.json。
    data_dir: PathBuf,
    // 关停广播：/shutdown、Ctrl-C 或 server 返回时置 true。
    // 收到后立即退出 select 并走下面的正常 teardown（清通道、tlog flush、签名水位落盘）。
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> anyhow::Result<PumpExit> {
    // 关停已经发生：还没开始任何链路工作就直接返回，由 supervisor 收尾。
    if *shutdown_rx.borrow() {
        return Ok(PumpExit::Closed);
    }
    // 最终端点由 supervisor 在进 pump 前写进 Hub（auto 探测成功也展开成实际端点），
    // 规范化后的 BLE 端点前缀是 btle:。
    let ble_link = hub.link_endpoint().starts_with("btle:");
    // ---- MAVLink v2 消息签名（GAP 5.10）----
    // **读取时机**：每条链路（首次连接、掉线重连、切换数据源、保存签名设置后的自动重连）
    // 进入 pump 时都重新读一次 settings.json；因此保存后重开链路即生效，无需重启进程。
    // **严格读取，损坏即 fail-closed**：不能用宽松的 `load`（解析失败会回退默认值，
    // 默认 `mavlink_signing_enabled=false` → 静默建立未签名链路，等于把签名关掉）。
    // 文件不存在 = 首次运行，按默认（不启用）；存在但读不了/JSON 损坏 = 无法确认
    // 签名配置，拒绝建链并发布 rejected + error（与「启用但密钥非法」同一条处理）。
    let signing_settings_path = data_dir.join("settings.json");
    let signing_settings = match server::settings::AppSettings::try_load(&signing_settings_path) {
        Ok(Some(s)) => s,
        Ok(None) => server::settings::AppSettings::default(),
        Err(e) => {
            warn!(
                error = %e,
                path = %signing_settings_path.display(),
                "settings.json 不可读/损坏，无法确认签名配置；拒绝建立未签名链路（fail-closed）"
            );
            hub.set_signing_status(serde_json::json!({
                "type": "signing.status",
                // enabled=true 只为让前端走「签名配置无效」的红色提示；
                // 任何链路都不会真的建立（下面立刻 bail）。
                "enabled": true,
                "link_id": 0,
                "allow_unsigned": false,
                "key_set": false,
                "rx_signed": 0, "rx_unsigned": 0, "rx_bad": 0, "rx_rejected": 0, "tx_signed": 0,
                "state": "rejected",
                "error": format!("settings.json 不可读/损坏，无法确认 MAVLink 签名配置：{e}"),
            }));
            anyhow::bail!(
                "settings.json 不可读/损坏，无法确认 MAVLink 签名配置（fail-closed）：{e}"
            );
        }
    };
    let signing_state_path = data_dir.join("signing-state.json");
    let signing_info = SigningConfigSnapshot {
        enabled: signing_settings.mavlink_signing_enabled,
        link_id: signing_settings.mavlink_signing_link_id,
        allow_unsigned: signing_settings.mavlink_signing_allow_unsigned,
        key_set: !signing_settings.mavlink_signing_key.trim().is_empty(),
    };
    let mut signing_watermark: Option<Arc<AtomicU64>> = None;
    let signing_options = if signing_settings.mavlink_signing_enabled {
        match server::settings::parse_signing_key(&signing_settings.mavlink_signing_key) {
            Ok(key) => {
                // 跨重启防回退：从磁盘恢复上次用过的最大时间戳，会话首帧严格大于它。
                let persisted = match mav_core::signing::load_signing_timestamp(&signing_state_path)
                {
                    Ok(v) => v,
                    Err(e) => {
                        warn!(error = %e, path = %signing_state_path.display(), "签名时间戳状态文件不可读，从当前时间起步");
                        0
                    }
                };
                let wm = Arc::new(AtomicU64::new(persisted));
                signing_watermark = Some(wm.clone());
                info!(
                    link_id = signing_settings.mavlink_signing_link_id,
                    allow_unsigned = signing_settings.mavlink_signing_allow_unsigned,
                    restored_timestamp = persisted,
                    "MAVLink 签名已启用（本链路出站 v2 帧全部签名，入站按配置校验）"
                );
                Some(mav_core::SigningOptions {
                    enabled: true,
                    key,
                    link_id: signing_settings.mavlink_signing_link_id,
                    allow_unsigned: signing_settings.mavlink_signing_allow_unsigned,
                    min_timestamp: persisted,
                    timestamp: Some(wm),
                })
            }
            Err(e) => {
                // 配置写明要签名但密钥无效：fail-closed，不建立未签名的会话。
                // 广播 rejected + error 让界面可见；supervisor 退避重试期间每次都会重新读设置。
                warn!(error = %e, "MAVLink 签名已启用但密钥无效，拒绝建立未签名链路");
                hub.set_signing_status(serde_json::json!({
                    "type": "signing.status",
                    "enabled": true,
                    "link_id": signing_info.link_id,
                    "allow_unsigned": signing_info.allow_unsigned,
                    "key_set": signing_info.key_set,
                    "rx_signed": 0, "rx_unsigned": 0, "rx_bad": 0, "rx_rejected": 0, "tx_signed": 0,
                    "state": "rejected",
                    "error": format!("签名密钥无效：{e}"),
                }));
                anyhow::bail!("MAVLink 签名配置无效：{e}");
            }
        }
    } else {
        None
    };
    let (rd, wr) = tokio::io::split(io);
    // 原始直通（BLHeli 4way）：读取闸门与写任务共享同一个 raw 标志；
    // 普通模式完全透明，开启后读取字节改道到 raw_feed_rx、普通 MAVLink 出站帧被丢弃。
    let raw_flag = Arc::new(AtomicBool::new(false));
    let (raw_feed_tx, mut raw_feed_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let tapped_rd = rawgate::RawTap::new(rd, raw_feed_tx, raw_flag.clone());
    // BLE 的有线满速流表（90 msg/s）会把 T10 的窄带吞吐打满：参数同步的
    // PARAM_VALUE 突发期间 ATTITUDE 掉到 15~20 Hz、心跳成片丢，5 s 看门狗断链
    // 重连又重头拉参数，界面表现为「断断续续」。慢链路改发降速表（消息种类不变）。
    let mut session_cfg = mav_core::SessionConfig::default();
    if ble_link {
        session_cfg.stream_rates = mav_core::streams::BLE_STREAM_RATES;
        let total_hz: f32 = session_cfg.stream_rates.iter().map(|&(_, hz)| hz).sum();
        info!(
            total_hz,
            "BLE 慢链路：改用降速数据流表（消息种类不变，只降频率）"
        );
    }
    let session = mav_core::MavSession::start_with_signing_and_raw(
        tapped_rd,
        wr,
        session_cfg,
        signing_options,
        raw_flag,
    );
    let counters = session.counters();
    let signing_counters = session.signing_counters();
    let mut signing_persisted = signing_watermark
        .as_ref()
        .map(|w| w.load(Ordering::Relaxed))
        .unwrap_or(0);
    // 先发一次当前状态：新链路立即看到 enabled / link_id / allow_unsigned（不含密钥）。
    hub.set_signing_status(signing_status_json(&signing_info, &signing_counters));
    let mut rx = session.subscribe();
    let mut sec = tokio::time::interval(Duration::from_secs(1));
    sec.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    // ---- 参数状态机（每条链路一份；重连即重置，值由 handle 保留到新链路覆盖）----
    //
    // ParamService 有状态（在途请求、重传计数、超时），所以它活在这里而不是 server 里；
    // server 只拿到 ParamsHandle 的只读快照。
    let mut param_svc = params_handle
        .as_ref()
        .map(|h| params::ParamService::new(h.snapshot_meta()));
    // BLE 慢链路：把逐条补发的在途窗口从默认 12 收到 8。补发是 200 ms 一 tick，
    // 8 条/tick ≈ 40 条/s，给 15 Hz 姿态等降速流表和心跳留出余量（默认 12 条时
    // 实测 ATTITUDE 被挤到 2~6 Hz）。正常有线链路仍用默认值。
    if ble_link && let Some(svc) = param_svc.as_mut() {
        svc.set_config(params::FetchConfig {
            max_inflight: 8,
            ..svc.config()
        });
    }

    // 新链路：参数进度状态必须复位。
    // 链路断开时参数服务会从 Listing 转成 Retrying，这个状态被 handle 记住；
    // 重连后 fetching() 读的是旧缓存，自动拉取会误判成"已经在拉了"而跳过，
    // 表现为**重连后不重新拉参数**、界面停在上一次的旧值。实测过（见 handle.rs）。
    if let Some(h) = params_handle.as_ref() {
        h.reset_for_new_link();
        tracing::debug!(stage = ?h.progress().stage, "参数状态已复位");
    }

    // ---- 通用命令（proto/command.md）----
    let (ctx, crx) = tokio::sync::mpsc::channel::<server::command_cmd::CommandCmd>(4);
    hub.set_command(ctx);
    let commander = command_link::CommandSender::new(session.sender(), hub.clone());
    let mut command_rx: Option<tokio::sync::mpsc::Receiver<server::command_cmd::CommandCmd>> =
        Some(crx);

    // ---- OSD 屏幕（osd.read / osd.write）：状态机在本链路内独占，断开即丢弃基线与参数表 ----
    // 命令来自 server（`osd.*` 帧经 hub 入队）；这里消费命令、发 OSD_PARAM_* / PARAM_*、
    // 把回帧喂回状态机，并把结果/快照广播给所有客户端。
    let (osd_tx, mut osd_rx) = tokio::sync::mpsc::channel::<server::osd::OsdCmd>(4);
    hub.set_osd(osd_tx);
    let mut osd = server::osd::OsdMachine::new();

    // ---- 手动控制（虚拟摇杆）----
    // 与命令队列分开：手动控制是**高频无回执**的流，塞进命令队列会把队列打满。
    // 容量 2 就够了：满了丢当前帧，50 ms 后下一帧就到——积压反而让摇杆有延迟。
    let (mtx_manual, mrx_manual) = tokio::sync::mpsc::channel::<server::manual_cmd::ManualInput>(2);
    hub.set_manual(mtx_manual);
    let mut manual_rx: Option<tokio::sync::mpsc::Receiver<server::manual_cmd::ManualInput>> =
        Some(mrx_manual);
    let manual_sender = session.sender();

    // ---- RTCM 差分注入（GPS_RTCM_DATA 233）----
    //
    // NTRIP 客户端在 server 里（它要发 HTTP、读裸 TCP），拿到的字节通过这个通道
    // 送到这里，由**这条链路**的 session 发出去 —— 因为 MAVLink 的 target_system
    // 与 sysid 只有链路自己知道。
    //
    // 容量 32 片：RTCM 是可丢的流，积压只会让改正数变旧（延迟比丢失更糟）。
    let (rtx, mut rrx) = tokio::sync::mpsc::channel::<server::rtk::RtcmPacket>(32);
    hub.set_rtcm(rtx);
    // GPS_RTK(127) 的解算结果做 1 Hz 节流：它本身 1~5 Hz 来，逐条转发没有意义
    let mut last_rtk_gps = std::time::Instant::now() - Duration::from_secs(60);

    // ---- 执行器测试（MAV_CMD_ACTUATOR_TEST 310）----
    // 与手动控制同一类：高频、无回执、不排队。滑块按住时 10 Hz 重发，
    // 松手（或看门狗）发 NaN + 超时 0 停止。
    // 容量 128：actuator.stop_all 一次性最多要发 64 个活动功能号的停止帧（不能因为
    // 普通滑块流的 4 深浅队列把急停帧丢掉）；平常高频流仍按 try_send 丢帧处理。
    let (atx, arx) = tokio::sync::mpsc::channel::<server::actuator_cmd::ActuatorTest>(128);
    hub.set_actuator(atx);
    let mut actuator_rx: Option<tokio::sync::mpsc::Receiver<server::actuator_cmd::ActuatorTest>> =
        Some(arx);
    let actuator_sender = session.sender();

    // ---- GUIDED 位置目标（"点击飞到此处"）----
    // SET_POSITION_TARGET_GLOBAL_INT(86) 是**流式 setpoint**，不是 COMMAND_LONG：
    // 飞控不回 ACK，而且 ArduPilot 的位置目标有超时（GUID_TIMEOUT，默认 3 s）——
    // 只发一帧，飞机会在往目标飞的路上停住。所以这里保存"最后一个目标"，
    // 由 sec tick 按 1 Hz 重发，直到收到新目标 / 超过 HOLD / 飞控离开 GUIDED。
    let (gtx, grx) = tokio::sync::mpsc::channel::<server::guided_cmd::GotoTarget>(2);
    hub.set_guided(gtx);
    let mut guided_rx: Option<tokio::sync::mpsc::Receiver<server::guided_cmd::GotoTarget>> =
        Some(grx);
    let guided_sender = session.sender();
    // 目标 sysid 从心跳里学（默认 1，与 command_link 的默认一致；SITL 与多数
    // 飞控都是 1，收到心跳后立刻纠正）。不能挂在 writer 上——gcsd --no-params
    // 时 writer 是 None，那样 sysid 永远是猜的。
    let mut guided_sysid: u8 = 1;
    // 保持中的目标 + 停止重发的时刻
    let mut guided_hold: Option<(server::guided_cmd::GotoTarget, std::time::Instant)> = None;

    // ---- 飞控身份（HEARTBEAT + AUTOPILOT_VERSION → vehicle.info）----
    //
    // 三份状态各自独立，理由不同：
    // * `vehicle_hb`：autopilot/mavtype 只在 HEARTBEAT 里，是**解码版本号的前置**；
    // * `version_data`：AUTOPILOT_VERSION 可能比第一条心跳更早到，先存着；
    // * `ver_req`：链路建立后主动问一次（多数飞控不主动发），失败重试 2 次。
    //
    // 这条路**不能挂在 writer 上**：`gcsd --no-params` 时 writer 是 None，
    // 挂上去就再也不会有版本信息（sysid 就是这么踩过坑的）。
    let version_sender = session.sender();
    let mut vehicle_hb: Option<(u8, u8)> = None;
    let mut version_data: Option<mav_core::mavlink::dialects::all::AUTOPILOT_VERSION_DATA> = None;
    let mut ver_req = server::vehicle_info::VersionRequest::new();
    // 已经发出去的那一份，用于"心跳后到就补发一次"的去重
    let mut published_info: Option<server::vehicle_info::VehicleInfo> = None;

    // ---- 任务下载（阶段 3）----
    // 命令来自 server（mission.download / mission.current），状态机在 mission crate。
    let (mtx, mrx) = tokio::sync::mpsc::channel::<server::mission_cmd::MissionCmd>(4);
    hub.set_mission(mtx);
    tracing::info!("任务命令通道已就绪（mission.download / mission.current）");
    let mut mission_rx: Option<tokio::sync::mpsc::Receiver<server::mission_cmd::MissionCmd>> =
        Some(mrx);
    let mut downloader: Option<mission::transfer::Downloader> = None;
    let mut uploader: Option<mission::transfer::Uploader> = None;
    let mut mission_cached: mission::Mission = mission::Mission::new();

    // ---- 集结点 / 多边形围栏：参数握手 + 逐条推点，状态机在 site_link ----
    let (rl_tx, mut rl_rx) = tokio::sync::mpsc::channel::<server::rally_cmd::RallyCmd>(4);
    hub.set_rally(rl_tx);
    let (fn_tx, mut fn_rx) = tokio::sync::mpsc::channel::<server::fence_cmd::FenceCmd>(4);
    hub.set_fence(fn_tx);
    let mut site = site_link::SiteLink::new();

    // ---- MAVLink Console：console_link 负责排队与分片，这里只做 SERIAL_CONTROL 收发（不做命令筛选）----
    let (console_tx, mut console_rx) =
        tokio::sync::mpsc::channel::<server::console_cmd::ConsoleCmd>(8);
    hub.set_console(console_tx);
    let mut console = console_link::Console::new();

    // ---- 串口直通 / DShot（BLHeli 4way）直通（proto/passthrough.md）----
    let (pt_tx, mut pt_rx) =
        tokio::sync::mpsc::channel::<server::passthrough_cmd::PassthroughCmd>(64);
    hub.set_passthrough(pt_tx);
    let mut serial_pt = console_link::SerialPassthrough::new();
    let mut blheli = blheli_link::BlheliRuntime::new();
    // PX4 链路电调 4way 桥接（SERIAL_CONTROL ESC 通道 20..27）；随 pump 结束一起关闭。
    let (px4_handle, px4_in_tx) = px4_esc::Px4EscHandle::spawn(hub.clone(), session.sender());
    let mut raw_grace_until: Option<std::time::Instant> = None;
    let mut raw_rx_open = true;

    // ---- 机载日志下载（proto/log.md 的 log.remote.*）----
    //
    // 协议本身在 log_link::LogTransfer 里（可以脱离链路单测）；这里只做三件事：
    // 建队列、把入站 LOG_* 消息喂进去、每秒 tick 一次超时。
    let (ltx, lrx) = tokio::sync::mpsc::channel::<server::log_remote::LogRemoteCmd>(4);
    hub.set_log_remote(ltx);
    let mut log_transfer = log_link::LogTransfer::new(session.sender(), hub.clone(), log_dir);
    let mut log_remote_rx: Option<tokio::sync::mpsc::Receiver<server::log_remote::LogRemoteCmd>> =
        Some(lrx);

    // ---- 参数写入（阶段 2）----
    // 写入必须由持有会话的一方做（要发 PARAM_SET 并等 PARAM_VALUE），所以队列在这里建，
    // 把**发送端**注册到 hub 供 server 投递。链路断开后这个 sender 会变成 Closed，
    // server 就会回 not_writable —— 不需要额外清理。
    let mut writer: Option<std::sync::Arc<param_write::ParamWriter>> = None;
    let mut write_rx: Option<tokio::sync::mpsc::Receiver<server::param_write::WriteCmd>> = None;
    if params_handle.is_some() {
        let (wtx, wrx) = tokio::sync::mpsc::channel(8);
        hub.set_param_writer(wtx);
        writer = Some(param_write::ParamWriter::new(session.sender(), hub.clone()));
        write_rx = Some(wrx);
    }
    let mut param_tick = tokio::time::interval(Duration::from_millis(200));
    param_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    param_tick.tick().await; // 吃掉 tokio interval 的立即首次 tick
    // 建链后先等 1 秒（5 × 200 ms）再拉参数：别和飞控刚连上时的数据流协商抢带宽
    let mut autofetch_ticks: u32 = 5;
    // 本次拉取的起始时刻（用于"全量拉取耗时"日志）
    let mut fetch_started: Option<std::time::Instant> = None;
    let mut last_stage = params::ParamStage::Idle;
    // 任务传输的"上次有动静"时刻。Downloader/Uploader 都有 on_timeout()（重传/放弃），
    // 但**从来没人调用它** —— 丢一个包就会永久卡住，之后所有任务操作都返回 busy。
    // 这里用 sec tick（1s）做心跳：3 秒没有任何任务消息就调一次 on_timeout。
    let mut mission_idle = std::time::Instant::now();
    // tokio 的 interval 第一次 tick 立即就绪。此时还没收到任何消息，
    // counters 里 last_heartbeat 是 None（age = INFINITY），会在建链瞬间
    // 误判"5 秒无心跳"并立刻断链。先把这个立即 tick 吃掉。
    sec.tick().await;
    let established = std::time::Instant::now();
    // 机载日志的 FTP 超时检查按 100 ms 跑。
    // 1 Hz 的 sec tick 上做这件事的代价：一次 burst 丢包要等 1–2 s 才重发，
    // 而 PX4 一次 burst 只有 35 KB —— 恢复慢会直接把平均吞吐砍掉一半以上。
    // `LogTransfer::tick()` 内部全部按 elapsed 判断，多调几次是幂等的。
    let mut log_tick = tokio::time::interval(Duration::from_millis(100));
    log_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    log_tick.tick().await;

    // ---- 取消命令（cancel_command，P0.2）----
    // 每 100 ms 观察 Hub 的 cancel_epoch；变化时取消 pending/排队命令并停止 guided 续发。
    // 单独用 tick 而不是挂在 param_tick 上：--no-params 时 param_tick 分支整块不跑，
    // 取消不能依赖参数通道是否存在。
    let mut cancel_tick = tokio::time::interval(Duration::from_millis(100));
    cancel_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    cancel_tick.tick().await;
    let mut last_cancel_epoch = hub.cancel_epoch();

    let exit = loop {
        tokio::select! {
            frame = rx.recv() => {
                match frame {
                    Ok(f) => {
                        hub.update(&f.msg).await;
                        // Raw Messages 面板（proto/raw.md）：没人订阅时这一步直接返回，
                        // 不序列化、不付代价。
                        hub.publish_raw(&f.header, &f.msg);
                        // ---- GPS 干扰/欺骗指示（GAP 5.9，proto/gnss.md）----
                        // MAVLink 441 GNSS_INTEGRITY（development.xml，all 方言）：
                        // 每次收到直接映射并广播给所有客户端，同时刷新 Hub 快照供 gnss.get。
                        if let MavMessage::GNSS_INTEGRITY(d) = &f.msg {
                            hub.set_gnss_integrity(gnss_integrity_json(d));
                        }
                        // ---- 集结点 / 围栏：参数回读与 FETCH 回执 ----
                        {
                            let now = std::time::Instant::now();
                            if let mav_core::MavMessage::PARAM_VALUE(d) = &f.msg {
                                let (name, val) = rally_link::param_value_int(d);
                                let acts = site.on_param(&name, val, f.header.system_id as u8, now);
                                apply_site_actions(&session, &hub, &mut site, acts).await;
                            }
                            if matches!(
                                &f.msg,
                                mav_core::MavMessage::RALLY_POINT(_)
                                    | mav_core::MavMessage::FENCE_POINT(_)
                                    | mav_core::MavMessage::STATUSTEXT(_)
                            ) {
                                let acts = site.on_mav(&f.msg, now);
                                apply_site_actions(&session, &hub, &mut site, acts).await;
                            }
                        }
                        // tlog：记录**收到的**每一帧（地面站视角）
                        if let Some(t) = tlog.as_ref() {
                            let _ = t.write(f.version, &f.header, &f.msg).await;
                        }
                        // ---- 命令回执（proto/command.md）----
                        if let mav_core::MavMessage::COMMAND_ACK(d) = &f.msg {
                            commander.on_ack(d.command as u16, d.result as u8).await;
                        }
                        // ---- MAVLink Console 输出 / 串口直通回包（SERIAL_CONTROL）----
                        // 按设备号分流：SHELL 的回显给 Console；当前打开的串口直通设备的 REPLY 帧给
                        // SerialPassthrough。两者互不污染，直通设备本身的文本不做 ANSI 剥离。
                        if let mav_core::MavMessage::SERIAL_CONTROL(d) = &f.msg
                            && d.count > 0
                        {
                            let n = usize::from(d.count).min(d.data.len());
                            let bytes = &d.data[..n];
                            if d.device as u8 == 10 {
                                let added = console.on_rx(bytes);
                                if !added.is_empty() {
                                    hub.broadcast_control(
                                        serde_json::json!({"type":"console.output","text":added})
                                            .to_string(),
                                    );
                                }
                            } else if serial_pt.is_open()
                                && u16::from(d.device as u8) == serial_pt.device()
                            {
                                serial_pt.on_rx(bytes);
                                let (tx_bytes, rx_bytes, rx_frames) = serial_pt.stats();
                                hub.broadcast_control(
                                    serde_json::json!({
                                        "type":"passthrough.rx",
                                        "hex": blheli_link::to_hex(bytes),
                                        "txBytes": tx_bytes,
                                        "rxBytes": rx_bytes,
                                        "rxFrames": rx_frames,
                                    })
                                    .to_string(),
                                );
                            } else if (20..=27).contains(&(d.device as u8)) {
                                // PX4 SERIAL_CONTROL ESC 通道回包交给 PX4 电调桥接任务
                                let _ = px4_in_tx.send((d.device as u8, bytes.to_vec()));
                            }
                        }
                        // ---- 任务消息（阶段 3）：上传优先，因为只有上传时飞控才会 Request ----
                        if matches!(
                            &f.msg,
                            mav_core::MavMessage::MISSION_COUNT(_)
                                | mav_core::MavMessage::MISSION_ITEM_INT(_)
                                | mav_core::MavMessage::MISSION_REQUEST(_)
                                | mav_core::MavMessage::MISSION_REQUEST_INT(_)
                                | mav_core::MavMessage::MISSION_ACK(_)
                        ) {
                            mission_idle = std::time::Instant::now();
                        }
                        if let (Some(u), Some(m)) =
                            (uploader.as_mut(), mission_link::from_mavlink(&f.msg))
                        {
                            match u.on_message(m) {
                                Ok(Some(tx)) => send_mission_tx(&session, &hub, &tx, 0),
                                Ok(None) => {
                                    // 用**本次上传**的条数，不是下载缓存 —— 后者在上传时是 0/旧值，
                                    // 会让界面显示"上传完成 0 条"（实测踩到过）。
                                    let n = u.effective_len();
                                    tracing::debug!(n, "任务上传完成，广播 done");
                                    hub.broadcast_control(
                                        serde_json::json!({"type":"mission.progress","dir":"upload",
                                         "received":n,"total":n,
                                         "stage":"done"}).to_string());
                                    uploader = None;
                                }
                                Err(e) => {
                                    warn!(error = %e, "任务上传失败");
                                    hub.broadcast_control(
                                        serde_json::json!({"type":"mission.error","code":"rejected",
                                         "message":e}).to_string());
                                    uploader = None;
                                }
                            }
                        } else if let (Some(d), Some(m)) =
                            (downloader.as_mut(), mission_link::from_mavlink(&f.msg))
                        {
                            match d.on_message(m) {
                                Ok(Some(tx)) => {
                                    // 下载进度条的分母来自 MISSION_COUNT（downloader 记着的 total），
                                    // 不能像原来那样硬编码 0 —— 那会让 UI 显示 "8/0"。
                                    let (_, total) = d.progress();
                                    send_mission_tx(&session, &hub, &tx, total)
                                }
                                Ok(None) => {
                                    // 下载完成（或空任务）
                                    mission_cached =
                                        mission::Mission { items: d.items().to_vec() };
                                    broadcast_mission_items(&hub, &mission_cached);
                                    downloader = None;
                                }
                                Err(e) => {
                                    warn!(error = %e, "任务下载失败");
                                    hub.broadcast_control(
                                        serde_json::json!({"type":"mission.error","code":"rejected",
                                         "message":e}).to_string());
                                    downloader = None;
                                }
                            }
                        }
                        // ---- 机载日志传输（LOG_ENTRY / LOG_DATA）----
                        // 状态机自己判断这条消息属不属于它（不认识的直接返回 false）。
                        log_transfer
                            .on_message(&f.msg, f.header.system_id as u8, f.header.component_id)
                            .await;
                        // ---- OSD 屏幕：回包喂状态机（SHOW/CONFIG_REPLY、PARAM_VALUE、HEARTBEAT）----
                        {
                            let acts = osd.on_message(
                                &f.msg,
                                f.header.system_id as u8,
                                f.header.component_id,
                                std::time::Instant::now(),
                            );
                            apply_osd_actions(&session, &hub, acts).await;
                        }
                        // 记住飞控 sysid：PARAM_SET 必须发给它（收到心跳才知道对面是谁）
                        if matches!(f.msg, MavMessage::HEARTBEAT(_)) {
                            log_transfer.set_sysid(f.header.system_id as u8);
                        }
                        // 高精度位置：遥测字段是 f32（约 0.85 m 的量化台阶），画轨迹会成锯齿；
                        // 这里用 int32 原值算 f64，交给 hub 存一份，1 Hz 的 stats 帧带给前端。
                        if let MavMessage::GLOBAL_POSITION_INT(d) = &f.msg {
                            hub.set_last_pos(
                                f64::from(d.lat) * 1e-7,
                                f64::from(d.lon) * 1e-7,
                            );
                        }
                        if let (Some(w), MavMessage::HEARTBEAT(_)) = (writer.as_ref(), &f.msg) {
                            w.set_sysid(f.header.system_id as u8);
                            commander.set_sysid(f.header.system_id as u8);
                        }
                        // GUIDED 目标也要目标 sysid，但**不能**跟着 writer 走：
                        // gcsd --no-params 时 writer 是 None，上面的块根本不执行。
                        // ---- GPS_RTK(127)：基线与精度的唯一来源 ----
                        //
                        // 注意：**这条消息里没有「fix 类型」**（那是 GPS_RAW_INT.fix_type：
                        // 3=3D、4=DGPS、5=RTK 浮点、6=RTK 固定）。GPS_RTK 给的是
                        // 基线长度、精度估计、整周模糊度数量——「浮点解多久了、稳不稳」
                        // 全看这几个数。两个来源合起来才是完整的差分状态。
                        if let MavMessage::GPS_RTK(d) = &f.msg
                            && last_rtk_gps.elapsed() >= Duration::from_secs(1)
                        {
                            last_rtk_gps = std::time::Instant::now();
                            let fix_now = hub.with_aggregator(|a| a.value(27)).await;
                            let fix = match fix_now as u8 {
                                6 => "fixed",
                                5 => "float",
                                4 => "dgps",
                                3 => "3d",
                                _ => "none",
                            };
                            hub.broadcast_control(
                                serde_json::json!({
                                    "type": "rtk.gps",
                                    "fix": fix,
                                    "nsats": d.nsats,
                                    "baseline_mm": d.baseline_a_mm,
                                    "accuracy_mm": d.accuracy,
                                    "iar": d.iar_num_hypotheses,
                                    "tow": d.tow,
                                    "health": d.rtk_health,
                                    "dropped_bytes": hub.rtcm_dropped_bytes(),
                                })
                                .to_string(),
                            );
                        }

                        if matches!(&f.msg, MavMessage::HEARTBEAT(_)) {
                            guided_sysid = f.header.system_id as u8;
                            site.set_sysid(guided_sysid);
                            // 心跳年龄是界面上「飞控到底在不在」的唯一真值：
                            // 链路 connected 只说明字节流通了，串口对端可以是个哑巴。
                            hub.note_heartbeat();
                            // status 帧要带链路身份（旧前端读它判定 live/replay）。
                            hub.set_link_identity(
                                match f.version {
                                    mav_core::MavlinkVersion::V1 => 1,
                                    mav_core::MavlinkVersion::V2 => 2,
                                },
                                f.header.system_id as u8,
                                f.header.component_id,
                            );
                        }
                        // ---- 飞控身份（vehicle.info）----
                        // 心跳带 autopilot / mavtype：版本号怎么解、固件叫什么名字，
                        // 全看这两个字段（ArduPilot 与 PX4 的 version 编码不同）。
                        if let MavMessage::HEARTBEAT(d) = &f.msg {
                            let ap = d.autopilot as u8;
                            if vehicle_hb.map(|(p, _)| p) != Some(ap) {
                                //
                                // 固件号一变就切元数据源：PX4 用 `data/px4-parameters.xml`，
                                // ArduPilot 用 `data/apm.pdef.xml`。
                                //
                                // 不在这里切的话，PX4 上参数面板会拿 pdef 的 4691 条
                                // ArduPilot 参数当列表——名字一条都对不上，值全空。
                                if let Some(h) = params_handle.as_ref() {
                                    h.set_autopilot(ap);
                                    let src = h.meta_source();
                                    info!(
                                        autopilot = ap,
                                        source = %src.label,
                                        version = %src.version,
                                        count = src.count,
                                        "参数元数据源已切换"
                                    );
                                }
                            }
                            vehicle_hb = Some((ap, d.mavtype as u8));
                        }
                        if let MavMessage::AUTOPILOT_VERSION(d) = &f.msg {
                            info!(
                                flight_sw_version = format_args!("{:#010X}", d.flight_sw_version),
                                board_version = d.board_version,
                                vendor_id = d.vendor_id,
                                product_id = d.product_id,
                                uid = format_args!("{:#018X}", d.uid),
                                "收到 AUTOPILOT_VERSION"
                            );
                            version_data = Some(d.clone());
                            ver_req.on_version();
                        }
                        // 两个来源都到齐才组装：缺心跳就不知道 autopilot，
                        // 版本号会按错的那套布局解（差 256 倍）。
                        // 只在内容真的变了时广播 —— 心跳 1 Hz，否则会刷屏。
                        if ver_req.done()
                            && let (Some((ap, ty)), Some(d)) =
                                (vehicle_hb, version_data.as_ref())
                        {
                            let info = server::vehicle_info::VehicleInfo::from_autopilot_version(
                                d, ap, ty,
                            );
                            if published_info.as_ref() != Some(&info) {
                                info!(
                                    autopilot = info.autopilot_name,
                                    fw = %info.label,
                                    board_version = info.board_version,
                                    "飞控身份已识别，广播 vehicle.info"
                                );
                                hub.set_vehicle_info(info.to_frame());
                                published_info = Some(info);
                            }
                        }
                            // 参数：喂状态机 + 更新给 server 的快照
                            if let (Some(svc), Some(handle), MavMessage::PARAM_VALUE(d)) =
                                (param_svc.as_mut(), params_handle.as_ref(), &f.msg)
                            {
                                // `None` = 不是参数（PX4 的 `_HASH_CHECK` 校验帧），见 params_link。
                                if let Some(incoming) = params_link::incoming_from_value(d) {
                                    svc.on_param_value(incoming.clone());
                                    // 写入回执：名字匹配 pending 才算（飞控会周期性重发全部参数）
                                    let value = if vehicle_hb.is_some_and(|(ap, _)| ap == 12)
                                            && incoming.param_type == params::ParamType::I32
                                        {
                                            f64::from(incoming.value.to_bits() as i32)
                                        } else {
                                            f64::from(incoming.decoded_value())
                                        };
                                    if let Some(w) = writer.as_ref() {
                                        w.on_value(&incoming.name, value).await;
                                    }
                                    handle.publish_decoded(incoming, value);
                                    handle.set_progress(progress_of(svc, handle.progress().total));
                                }
                            }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        warn!(skipped = n, "聚合跟不上，丢弃旧帧");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break PumpExit::Closed,
                }
            }
            // ---- 手动控制（虚拟摇杆）----
            // **不 await 回执**：MANUAL_CONTROL 是流式输入，飞控不回 ACK。
            // 发不出去就丢（sender.try_send 失败返回 false，这里不处理——
            // 下一帧 50 ms 后就来，记一条日志反而会刷屏）。
            input = async { manual_rx.as_mut().expect("checked").recv().await }, if manual_rx.is_some() => {
                let Some(input) = input else { continue };
                let _ = manual_sender.try_send(mav_core::MavMessage::MANUAL_CONTROL(
                    mav_core::mavlink::dialects::all::MANUAL_CONTROL_DATA {
                        target: 1,
                        x: input.x as i16,
                        y: input.y as i16,
                        z: input.z as i16,
                        r: input.r as i16,
                        buttons: 0,
                    },
                ));
            }
            // ---- 执行器测试（MAV_CMD_ACTUATOR_TEST）----
            // param1 = 值（停止时 NaN）、param2 = 超时秒、param5 = 1000 + 输出功能号。
            // 与 QGC 的 ActuatorTesting.cc 完全一致；发不出去就丢，下一帧 100 ms 后到。
            test = async { actuator_rx.as_mut().expect("checked").recv().await }, if actuator_rx.is_some() => {
                let Some(test) = test else { continue };
                let _ = actuator_sender.try_send(mav_core::MavMessage::COMMAND_LONG(
                    mav_core::mavlink::dialects::all::COMMAND_LONG_DATA {
                        param1: test.value,
                        param2: test.timeout_s,
                        param3: 0.0,
                        param4: 0.0,
                        param5: test.function,
                        param6: 0.0,
                        param7: 0.0,
                        command: mav_core::mavlink::dialects::all::MavCmd::MAV_CMD_ACTUATOR_TEST,
                        target_system: 1,
                        target_component: 0,
                        ..Default::default()
                    },
                ));
            }
            // ---- GUIDED 位置目标（"点击飞到此处"）----
            // 不走 command_tx：不需要 ACK，不是一次性的"命令"。
            target = async { guided_rx.as_mut().expect("checked").recv().await }, if guided_rx.is_some() => {
                let Some(target) = target else { continue };
                // 取消请求先到（cancel_tick 还没来得及跑）：这条排队目标不再发送。
                if hub.cancel_epoch() != last_cancel_epoch {
                    hub.broadcast_control(
                        serde_json::json!({"type": "guided.cancelled", "reason": "cancelled"})
                            .to_string(),
                    );
                    continue;
                }
                info!(
                    lat = target.lat_deg,
                    lon = target.lon_deg,
                    alt_m = target.alt_m,
                    "发 SET_POSITION_TARGET_GLOBAL_INT"
                );
                send_goto_target(&guided_sender, guided_sysid, &target);
                guided_hold = Some((target, std::time::Instant::now() + server::guided_cmd::HOLD));
            }
            // ---- 机载日志下载命令（proto/log.md log.remote.*）----
            cmd = async { log_remote_rx.as_mut().expect("checked").recv().await }, if log_remote_rx.is_some() => {
                let Some(cmd) = cmd else { continue };
                log_transfer.submit(cmd).await;
            }
            // ---- 通用命令（proto/command.md）----
            cmd = async { command_rx.as_mut().expect("checked").recv().await }, if command_rx.is_some() => {
                let Some(cmd) = cmd else { continue };
                // 取消请求先到（cancel_tick 还没来得及跑）：排队中的这条命令不再发送，
                // 直接广播 cancelled；随后 cancel_tick 会统一清理 pending/其余排队/guided。
                if hub.cancel_epoch() != last_cancel_epoch {
                    hub.broadcast_control(
                        serde_json::json!({
                            "type": "command.error",
                            "id": cmd.id,
                            "command": cmd.command,
                            "code": "cancelled",
                            "message": "已由 cancel_command 取消（排队中，尚未发出）"
                        })
                        .to_string(),
                    );
                    continue;
                }
                commander.submit(cmd.id, cmd.command, cmd.params).await;
            }
            // ---- 取消等待 ACK/排队的命令与 guided 续发（cancel_command，P0.2）----
            // 安全动作：只停「等待/续发」，不撤回已经发到飞控的 COMMAND_LONG。
            // 执行器测试流不在这里清（另有 actuator.stop_all / NaN 停止帧）。
            _ = cancel_tick.tick() => {
                let epoch = hub.cancel_epoch();
                if epoch != last_cancel_epoch {
                    last_cancel_epoch = epoch;
                    // 1) 正在等 ACK 的通用命令：CommandSender 取出 pending 并广播 cancelled
                    commander.poll_cancel().await;
                    // 2) command_rx 里还没 submit 的排队命令：丢弃并逐条广播 cancelled
                    if let Some(rx) = command_rx.as_mut() {
                        while let Ok(queued) = rx.try_recv() {
                            hub.broadcast_control(
                                serde_json::json!({
                                    "type": "command.error",
                                    "id": queued.id,
                                    "command": queued.command,
                                    "code": "cancelled",
                                    "message": "已由 cancel_command 取消（排队中，尚未发出）"
                                })
                                .to_string(),
                            );
                        }
                    }
                    // 3) guided 目标续发：清 hold，丢弃排队中的旧目标，并广播 guided.cancelled
                    let mut guided_cancelled = guided_hold.take().is_some();
                    if let Some(rx) = guided_rx.as_mut() {
                        while rx.try_recv().is_ok() {
                            guided_cancelled = true;
                        }
                    }
                    if guided_cancelled {
                        hub.broadcast_control(
                            serde_json::json!({"type": "guided.cancelled", "reason": "cancelled"})
                                .to_string(),
                        );
                    }
                }
            }
            // ---- OSD 屏幕读写命令（osd.read / osd.write）----
            cmd = osd_rx.recv() => {
                let Some(cmd) = cmd else { continue };
                let acts = osd.submit(cmd, std::time::Instant::now());
                apply_osd_actions(&session, &hub, acts).await;
            }
            // ---- 任务命令（阶段 3）----
            cmd = async { mission_rx.as_mut().expect("checked").recv().await }, if mission_rx.is_some() => {
                let Some(cmd) = cmd else { continue };
                match cmd {
                    server::mission_cmd::MissionCmd::Upload(items) => {
                        // 下载与上传互斥：同一时刻只允许一个任务传输（proto/mission.md §7）
                        if downloader.is_some() || uploader.is_some() {
                            hub.broadcast_control(
                                serde_json::json!({"type":"mission.error","code":"busy",
                                 "message":"已有任务传输在进行"}).to_string());
                        } else if let Err(e) = mission_link::validate(&items) {
                            // 整批预检：有一条编码不出来就**在发 MISSION_COUNT 之前**拒绝，
                            // 否则飞控里会留下一个半截任务。
                            tracing::error!("任务上传被拒绝：{e}");
                            hub.broadcast_control(
                                serde_json::json!({"type":"mission.error","code":"unsupported",
                                 "message":e}).to_string());
                        } else {
                            let mut u = mission::transfer::Uploader::with_items(items);
                            let tx = u.start();
                            send_mission_tx(&session, &hub, &tx, 0);
                            uploader = Some(u);
                            hub.broadcast_control(
                                serde_json::json!({"type":"mission.progress","dir":"upload",
                                 "received":0,"total":0,"stage":"running"}).to_string());
                        }
                    }
                    server::mission_cmd::MissionCmd::Download => {
                        tracing::debug!(
                            up = uploader.is_some(),
                            down = downloader.is_some(),
                            "收到 mission.download"
                        );
                        if downloader.is_some() || uploader.is_some() {
                            hub.broadcast_control(
                                serde_json::json!({"type":"mission.error","code":"busy",
                                 "message":"已有任务传输在进行"}).to_string());
                        } else {
                            let mut d = mission::transfer::Downloader::new();
                            let tx = d.start();
                            send_mission_tx(&session, &hub, &tx, 0);
                            downloader = Some(d);
                            hub.broadcast_control(
                                serde_json::json!({"type":"mission.progress","dir":"download",
                                 "received":0,"total":0,"stage":"running"}).to_string());
                        }
                    }
                    server::mission_cmd::MissionCmd::Current => {
                        broadcast_mission_items(&hub, &mission_cached);
                    }
                }
            }
            // ---- 集结点命令 ----
            cmd = rl_rx.recv() => {
                let Some(cmd) = cmd else { continue };
                let acts = site.submit_rally(cmd, std::time::Instant::now());
                apply_site_actions(&session, &hub, &mut site, acts).await;
            }
            // ---- 多边形围栏命令 ----
            cmd = fn_rx.recv() => {
                let Some(cmd) = cmd else { continue };
                let acts = site.submit_fence(cmd, std::time::Instant::now());
                apply_site_actions(&session, &hub, &mut site, acts).await;
            }
            // ---- MAVLink Console 命令 ----
            cmd = console_rx.recv() => {
                let Some(cmd) = cmd else { continue };
                match cmd {
                    server::console_cmd::ConsoleCmd::Clear => {
                        console.clear();
                        hub.broadcast_control(
                            serde_json::json!({"type":"console.cleared"}).to_string(),
                        );
                    }
                    server::console_cmd::ConsoleCmd::Exec { cmd } => {
                        // 不做任何命令筛选：原样排队发给飞控（仅空命令 / 队列已满会被拒绝）
                        match console.submit(&cmd) {
                            Ok(_) => {
                                hub.broadcast_control(
                                    serde_json::json!({"type":"console.sent","cmd":cmd}).to_string(),
                                );
                            }
                            Err(reason) => {
                                hub.broadcast_control(
                                    serde_json::json!({"type":"console.denied","cmd":cmd,"reason":reason}).to_string(),
                                );
                            }
                        }
                    }
                }
            }
            // ---- 串口直通 / DShot 直通命令 ----
            cmd = pt_rx.recv() => {
                let Some(cmd) = cmd else { continue };
                apply_passthrough_cmd(
                    cmd,
                    &session,
                    &hub,
                    &mut serial_pt,
                    &mut blheli,
                    &px4_handle,
                    &mut raw_grace_until,
                )
                .await;
            }
            // ---- BLHeli 4way 原始回复字节（RawTap 改道而来，不经过 MAVLink 解析）----
            bytes = raw_feed_rx.recv(), if raw_rx_open => {
                match bytes {
                    Some(bytes) => {
                        for ev in blheli.on_bytes(&bytes) {
                            hub.broadcast_control(ev.to_string());
                        }
                    }
                    None => { raw_rx_open = false; }
                }
            }
            // ---- 参数写入请求（阶段 2，串行）----
            cmd = async { write_rx.as_mut().expect("checked").recv().await }, if write_rx.is_some() => {
                let Some(cmd) = cmd else { continue };
                if let (Some(w), Some(handle)) = (writer.as_ref(), params_handle.as_ref()) {
                    let px4_int32 = vehicle_hb.is_some_and(|(ap, _)| ap == 12)
                        && param_svc.as_ref().and_then(|svc| svc.param_types.get(&cmd.name))
                            == Some(&params::ParamType::I32);
                    w.submit(&handle.snapshot_meta(), cmd.id, cmd.name, cmd.value, px4_int32).await;
                }
            }
            // ---- 参数：超时重传 / 补拉 / 处理 WS 侧"重新拉全量"请求 ----
            _ = param_tick.tick(), if param_svc.is_some() => {
                let (Some(svc), Some(handle)) = (param_svc.as_mut(), params_handle.as_ref())
                else { continue };
                // 命令超时（5s 无 ACK 判失败）
                commander.tick().await;
                // 写入超时重传（3s × 3 次后判失败）
                if let Some(w) = writer.as_ref() {
                    w.tick().await;
                }
                if autofetch_ticks > 0 {
                    autofetch_ticks -= 1;
                    if autofetch_ticks == 0 {
                        // 判据用**本轮**状态机的 stage，而不是 handle 的跨轮缓存。
                        // handle.fetching() 读的是上一次链路遗留的进度（链路断开时参数服务
                        // 会转成 Retrying 并被记住），重连后会把"新链路还什么都没拉"
                        // 误判成"已经在拉了"，于是永远不拉 —— 这就是"重连后不重新拉参数"的真因。
                        // 判据：本轮状态机**已经有进展**才算"在拉"。
                        //
                        // 只看 stage 不够 —— 实测过一种情况：链路刚建立、飞控还没准备好时，
                        // 客户端（浏览器标签页会自动重连并 params.list）先触发了一次拉取，
                        // 状态机被推到 Listing，但一条 PARAM_VALUE 都没收到。
                        // 之后 autofetch 看到 Listing 就跳过 → **永远不拉**，界面上参数一直是空的。
                        // 所以额外要求 received > 0，否则视为"假在拉"，重新拉一次。
                        let (recv, _) = svc.progress();
                        if svc.stage() != params::ParamStage::Idle && recv > 0 {
                            info!(stage = ?svc.stage(), received = recv, "本轮已在拉参数，跳过自动拉取");
                        } else {
                            info!("建链已稳定，开始拉取全量参数（PARAM_REQUEST_LIST）");
                            handle.request_all();
                        }
                    }
                }
                if handle.take_fetch_request() {
                    let reqs = if ble_link {
                        // BLE 不能发 PARAM_REQUEST_LIST：PX4 会一口气喷出整张参数表
                        //（实测 ~150 msg/s / ~5.7 KB/s），窄带下姿态和心跳全被挤掉。
                        // 先单读 index 0 拿 param_count，再走上面已设 8 条窗口的逐条补发。
                        info!("BLE 慢链路：单读 index 0 探明参数总数，再按窗口逐条补发");
                        svc.request_all_paced(800)
                    } else {
                        svc.request_all()
                    };
                    for req in reqs {
                        send_param_request(&session, req).await;
                    }
                    fetch_started = Some(std::time::Instant::now());
                }
                for req in svc.poll() {
                    send_param_request(&session, req).await;
                }
                handle.set_progress(progress_of(svc, handle.progress().total));
                // 阶段变化打点："列表阶段"→"补发阶段"会让总耗时从 ~113 ms 跳到 ~800 ms，
                // 而这条转换在日志里原本完全看不到（只能从总耗时反推）。
                let stage_now = svc.stage();
                if stage_now != last_stage {
                    let (got, _) = svc.progress();
                    if last_stage == params::ParamStage::Listing && stage_now == params::ParamStage::Retrying {
                        warn!(
                            received = got,
                            "参数列表阶段未收齐，进入逐条补发（这会显著拉长总耗时）"
                        );
                    }
                    last_stage = stage_now;
                }
                // 收齐（或放弃）时打一条带耗时与条数的日志，方便验收时直接抄数字
                if svc.stage() == params::ParamStage::Done
                    && let Some(started) = fetch_started.take()
                {
                    let (received, total) = svc.progress();
                    info!(
                        received, total,
                        elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
                        "参数拉取结束"
                    );
                }
            }
            // RTCM → GPS_RTCM_DATA（233）。
            //
            // **分片是在 server 侧做好的**（crates/server/src/rtk.rs::fragment_rtcm，
            // 位布局照抄 QGC）：这里只负责把一片塞进 MAVLink 消息发出去。
            // 把分片放在收流的那一侧，是因为「一条 RTCM 报文 → 几片」需要序列号
            // 连续推进，跨任务拆开就要额外同步状态。
            Some(pkt) = rrx.recv() => {
                let n = pkt.data.len().min(180);
                let mut data = [0u8; 180];
                data[..n].copy_from_slice(&pkt.data[..n]);
                let msg = MavMessage::GPS_RTCM_DATA(
                    mav_core::mavlink::dialects::all::GPS_RTCM_DATA_DATA {
                        flags: pkt.flags,
                        len: n as u8,
                        data,
                    },
                );
                let _ = session.sender().send(msg).await;
            }            // 链路控制：立刻退出当前会话，把决定权交给外层循环
            Some(cmd) = link_rx.recv() => {
                match cmd {
                    server::hub::LinkCmd::Connect(src) => {
                        info!(source = %src, "收到切换请求，断开当前链路");
                        break PumpExit::Switch(src);
                    }
                    server::hub::LinkCmd::Disconnect => {
                        info!("收到断开请求，断开当前链路");
                        break PumpExit::Disconnect;
                    }
                }
            }
            _ = log_tick.tick() => {
                // 存活拍数：直通占用链路期间没有 MAVLink 帧，但 pump 仍在跑，看门狗据此不误判停摆。
                hub.pump_ticks.fetch_add(1, Ordering::Relaxed);
                // 机载日志下载：打开超时 / 分段重传 / 列表静默（协议细节在 log_link.rs）
                log_transfer.tick().await;
                // OSD 屏幕：参数列表收齐/稳定判定与各阶段超时（100 ms 粒度）
                let osd_acts = osd.tick(std::time::Instant::now());
                apply_osd_actions(&session, &hub, osd_acts).await;
                // 集结点/围栏：逐条推点节奏与握手超时重试
                let acts = site.tick(std::time::Instant::now());
                apply_site_actions(&session, &hub, &mut site, acts).await;
                // MAVLink Console：每 100 ms 发一片（SERIAL_CONTROL 单帧最多 70 字节）
                if let Some((chunk, count)) = console.next_chunk() {
                    use mav_core::mavlink::dialects::all as apm;
                    let mut data = [0u8; 70];
                    let n = chunk.len().min(70);
                    data[..n].copy_from_slice(&chunk[..n]);
                    let msg = MavMessage::SERIAL_CONTROL(apm::SERIAL_CONTROL_DATA {
                        baudrate: 0,
                        timeout: 0,
                        device: apm::SerialControlDev::SERIAL_CONTROL_DEV_SHELL,
                        flags: apm::SerialControlFlag::SERIAL_CONTROL_FLAG_RESPOND
                            | apm::SerialControlFlag::SERIAL_CONTROL_FLAG_EXCLUSIVE,
                        count,
                        data,
                    });
                    let _ = session.sender().try_send(msg);
                }
                // 串口直通：每 100 ms 最多一帧——有排队字节发数据片，否则发零长度轮询把回包读回来
                if !blheli.is_open()
                    && let Some(chunk) = serial_pt.next_chunk(true)
                {
                    send_serial_chunk(&session, chunk);
                }
                // BLHeli 直通：请求超时检测 + 空闲自动退出（发 InterfaceExit 并恢复 MAVLink 出站）
                let raw_now = std::time::Instant::now();
                for ev in blheli.tick(&session, raw_now) {
                    if ev.get("type").and_then(|v| v.as_str()) == Some("blheli.state")
                        && ev.get("reason").and_then(|v| v.as_str()) == Some("idle_timeout")
                    {
                        raw_grace_until = Some(raw_now + Duration::from_secs(10));
                    }
                    hub.broadcast_control(ev.to_string());
                }
            }
            _ = sec.tick() => {
                // 任务传输超时：3 秒无任何任务消息 -> 重传或放弃
                if mission_idle.elapsed() > std::time::Duration::from_secs(3) {
                    if let Some(d) = downloader.as_mut() {
                        match d.on_timeout() {
                            Some(tx) => {
                                warn!("任务下载超时，重发当前请求");
                                let (_, total) = d.progress();
                                send_mission_tx(&session, &hub, &tx, total);
                                mission_idle = std::time::Instant::now();
                            }
                            None => {
                                warn!("任务下载多次超时，放弃");
                                hub.broadcast_control(
                                    serde_json::json!({"type":"mission.error","code":"timeout",
                                     "message":"任务下载超时（飞控无响应）"}).to_string());
                                downloader = None;
                            }
                        }
                    } else if let Some(u) = uploader.as_mut() {
                        match u.on_timeout() {
                            Some(tx) => {
                                warn!("任务上传超时，重发 Count");
                                send_mission_tx(&session, &hub, &tx, 0);
                                mission_idle = std::time::Instant::now();
                            }
                            None => {
                                warn!("任务上传多次超时，放弃");
                                hub.broadcast_control(
                                    serde_json::json!({"type":"mission.error","code":"timeout",
                                     "message":"任务上传超时（飞控无响应）"}).to_string());
                                uploader = None;
                            }
                        }
                    } else {
                        // 没有在传的任务：只是把计时器推后，避免空转
                        mission_idle = std::time::Instant::now();
                    }
                }
                // GUIDED 目标保持：位置 setpoint 有超时，按 1 Hz 重发。
                if let Some((target, until)) = guided_hold {
                    let mode = hub.custom_mode().await;
                    if !mode.is_some_and(server::guided_cmd::is_guided) {
                        // 离开 GUIDED：飞控会忽略 setpoint，继续发只是占带宽。
                        // 这也是"用户手动接管/切模式后地面站不该抢控制权"的落点。
                        warn!(mode = ?mode, "已离开 GUIDED 模式，停止重发位置目标");
                        guided_hold = None;
                        hub.broadcast_control(
                            serde_json::json!({"type":"guided.cancelled","reason":"not_guided"})
                                .to_string());
                    } else if std::time::Instant::now() >= until {
                        info!("位置目标保持到期，停止重发");
                        guided_hold = None;
                        hub.broadcast_control(
                            serde_json::json!({"type":"guided.cancelled","reason":"timeout"})
                                .to_string());
                    } else {
                        send_goto_target(&guided_sender, guided_sysid, &target);
                    }
                }
                // 主动请求 AUTOPILOT_VERSION：多数飞控不会自己发，不问就永远没有版本信息。
                // 走 1 Hz 的 sec tick（**不是** param_tick：--no-params 时那个分支整块不跑），
                // 首发前等 1 秒，失败后隔 3 秒重试，共 3 次（见 VersionRequest）。
                if ver_req.tick() {
                    info!(
                        attempt = ver_req.attempts(),
                        target_system = guided_sysid,
                        "请求 AUTOPILOT_VERSION（MAV_CMD_REQUEST_MESSAGE 512, param1=148）"
                    );
                    send_version_request(&version_sender, guided_sysid);
                }
                counters.tick_second().await;
                // ---- 签名状态：每 tick 取一次快照；仅内容变化时 Hub 才广播 ----
                hub.set_signing_status(signing_status_json(&signing_info, &signing_counters));
                // 时间戳水位落盘（至多每秒一次；链路结束时再补一次最终值）。
                if let Some(wm) = signing_watermark.as_ref() {
                    let last = wm.load(Ordering::Relaxed);
                    if last != signing_persisted {
                        match mav_core::signing::save_signing_timestamp(&signing_state_path, last) {
                            Ok(()) => signing_persisted = last,
                            Err(e) => warn!(error = %e, "签名时间戳落盘失败（下次 tick 重试）"),
                        }
                    }
                }
                let hb_age = counters.heartbeat_age_s().await;
                let att_age = counters.attitude_age_s().await;
                // BLE 的看门狗看「任意合法 MAVLink 帧」的新鲜度：1 Hz HEARTBEAT 在
                // 拥塞时最容易连续整秒丢失，而 ATTITUDE 等仍在到。只按心跳判死会把
                // 一条还能用的链路主动断掉，触发重连+重拉参数，正是「断断续续」。
                let any_age = if ble_link {
                    counters.any_age_s().await
                } else {
                    hb_age
                };
                let rx_frames = counters.rx_last_second.load(std::sync::atomic::Ordering::Relaxed);
                let rxps = rx_frames as f32;
                // 同一 1 秒窗口的 MAVLink 上下行流量/发帧率 → 1 Hz `stats` 帧给顶栏 HUD。
                // 两个方向都只算写/读成功的 MAVLink 帧（raw 直通字节不计入）。
                hub.set_link_traffic(
                    counters
                        .rx_bytes_last_second
                        .load(std::sync::atomic::Ordering::Relaxed),
                    rx_frames,
                    counters
                        .tx_bytes_last_second
                        .load(std::sync::atomic::Ordering::Relaxed),
                    counters
                        .tx_last_second
                        .load(std::sync::atomic::Ordering::Relaxed),
                );
                hub.set_fields(|st| {
                    st.set(40, hb_age);
                    st.set(42, att_age);
                    // 期望帧率约 68 msg/s（见 docs/REVIEW.md 2.5），按此归一
                    st.set(41, (rxps / 68.0 * 100.0).min(100.0));
                }).await;
                // 只有"确实收到过 HEARTBEAT"或"建链已超过宽限期"时，才用心跳超时判链路失效。
                //
                // 这里以前用的是 rx_msgs > 0（收到过任何消息），实测会被 SITL 打死：
                // 建链后我们立刻请求参数，SITL 先把 PARAM_VALUE 吐回来（rx_msgs > 0），
                // 而它自己的 HEARTBEAT 要等 1 Hz tick 才发 —— hb_age 此时是 inf，
                // 于是「刚连上就判 5 秒没心跳」，链路被自己切断，SITL 也跟着退出。
                // 判据必须是"见过心跳"，不是"见过任何消息"。
                let past_grace = established.elapsed() > Duration::from_secs(10);
                // 原始直通期间飞控不回 MAVLink 心跳；退出后给 10 秒宽限等心跳恢复，避免误判断链。
                let raw_busy = session.raw_mode_flag().load(Ordering::Acquire);
                if !raw_busy {
                    if let Some(until) = raw_grace_until {
                        if std::time::Instant::now() >= until || hb_age <= 5.0 {
                            raw_grace_until = None;
                        }
                    }
                }
                let raw_grace = raw_busy || raw_grace_until.is_some();
                if !raw_grace && link_stale(hb_age, any_age, ble_link, past_grace) {
                    if ble_link {
                        warn!(
                            hb_age_s = hb_age,
                            any_age_s = any_age,
                            "5 秒没有收到任何 MAVLink 报文（BLE），判定链路失效"
                        );
                    } else {
                        warn!(hb_age_s = hb_age, "5 秒没有心跳，判定链路失效");
                    }
                    break PumpExit::Closed;
                }
            }
            // ---- 关停：正常结束当前链路，让 teardown（tlog flush / 清状态）跑到 ----
            _ = shutdown_rx.changed() => {
                info!("收到关停信号，结束当前链路");
                break PumpExit::Closed;
            }
        }
    };
    // 链路结束（心跳超时 / 接收通道关闭 / 主动切换或断开）：给所有在途操作发终止帧并清空状态，
    // 下一次 pump 从干净状态开始（site / console / log_transfer 都是本次链路独占的局部状态）。
    for a in site.on_link_down(std::time::Instant::now()) {
        if let site_link::Action::Broadcast(s) = a {
            hub.broadcast_control(s);
        }
    }
    // OSD：中止在途操作并作废基线/快照；下一次链路必须重新心跳 + Read 才能写。
    for a in osd.on_link_down() {
        match a {
            server::osd::OsdAction::Broadcast(s) => hub.broadcast_control(s),
            server::osd::OsdAction::Snapshot(_) => hub.set_osd_state(None),
            server::osd::OsdAction::Send(_) => {}
        }
    }
    hub.set_osd_state(None);
    let had_pending_console = console.has_pending();
    console.on_link_down();
    // 串口直通 / BLHeli 直通随链路结束一起收尾（旧路径的字节不会写进下一条链路）
    let serial_was_open = serial_pt.is_open();
    serial_pt.on_link_down();
    if serial_was_open {
        hub.broadcast_control(serial_state_json(&serial_pt).to_string());
    }
    if blheli.on_link_down() {
        hub.broadcast_control(blheli.state_json(Some("disconnected")).to_string());
    }
    if had_pending_console {
        hub.broadcast_control(
            serde_json::json!({
                "type":"console.error","code":"disconnected",
                "message":"链路已断开，未发送的命令已丢弃"
            })
            .to_string(),
        );
    }
    log_transfer.on_link_down();
    // 参数句柄：链路结束，旧进度/旧值不能再被当成在线飞控的 live 值。
    // （supervisor 在 guard_pump 之后也会标一次，覆盖 panic/卡死路径；幂等。）
    if let Some(h) = params_handle.as_ref() {
        h.mark_link_down();
    }
    // 链路结束（切换/断开/心跳超时）：补写最终时间戳水位，下一次会话严格从它之上起步。
    if let Some(wm) = signing_watermark.as_ref() {
        let last = wm.load(Ordering::Relaxed);
        if last != signing_persisted
            && let Err(e) = mav_core::signing::save_signing_timestamp(&signing_state_path, last)
        {
            warn!(error = %e, "链路结束时签名时间戳落盘失败");
        }
    }
    // 链路结束：把 tlog 缓冲刷到磁盘（tokio::fs::File 有内部缓冲）
    if let Some(t) = tlog.as_ref() {
        t.flush().await;
        info!(
            records = t.written.load(std::sync::atomic::Ordering::Relaxed),
            "tlog 已收尾"
        );
    }
    Ok(exit)
}

/// 把状态机的进度搬进共享句柄（server 的 1 Hz `params.progress` 就读它）。
///
/// `prev_total` 是句柄里上一次已知的总条数：飞控还没上报 `param_count` 时
/// [`params::ParamService::target_count`] 会退回 pdef 条数（5855），那个数字发到前端
/// 会让进度条先显示 0/5855 再跳回 0/1370。因此在"未知"阶段沿用上一次的真值（或 0）。
fn progress_of(svc: &params::ParamService, prev_total: usize) -> params::ParamsProgress {
    let (received, target) = svc.progress();
    let total = if svc.declared_count() > 0 || target == 0 {
        target
    } else if prev_total > 0 {
        prev_total
    } else {
        0
    };
    params::ParamsProgress {
        received,
        total,
        stage: svc.stage(),
    }
}

/// 发一条 GUIDED 位置目标（`SET_POSITION_TARGET_GLOBAL_INT`, msgid 86）。
///
/// **独立消息，不是 `COMMAND_LONG`**：飞控不回 ACK，位置目标在 ArduPilot 侧
/// 还有超时，所以要按 1 Hz 重复调用（调用点在 sec tick）。
///
/// 各维度的取舍见 `server::guided_cmd::TYPEMASK_POSITION_ONLY` 的逐位表：
/// 只写位置，速度/加速度/偏航全部 IGNORE，因此那些字段填 0 也无副作用。
///
/// `time_boot_ms` 填 0（未知）：MAVLink 规范说它用于让飞控补偿链路延迟，
/// 但我们没有飞控的 boot 时间基准；填 0 等于"不补偿"，比填本地时间更好——
/// 填错基准会让飞控把 setpoint 当成来自未来/过去的帧。
// `MAV_FRAME_GLOBAL_RELATIVE_ALT_INT`(6) 在 mavlink 0.21 里标了 deprecated，
// 提示可以用同义的 `MAV_FRAME_GLOBAL_RELATIVE_ALT`(3)。这里**故意保留 6**：
// 本消息的 lat/lon 就是 int32 deg×1e7，"INT" 才是准确的名字，而 3 是给
// 浮点帧用的写法（值不同，飞控对两者都接受，但日志里 6 更能自证坐标是定点）。
// mission_link.rs 出于同一个理由整模块 `#![allow(deprecated)]`。
#[allow(deprecated)]
fn send_goto_target(
    sender: &tokio::sync::mpsc::Sender<mav_core::MavMessage>,
    sysid: u8,
    t: &server::guided_cmd::GotoTarget,
) {
    use mav_core::mavlink::dialects::all::{
        MavFrame, PositionTargetTypemask, SET_POSITION_TARGET_GLOBAL_INT_DATA,
    };
    let d = SET_POSITION_TARGET_GLOBAL_INT_DATA {
        time_boot_ms: 0,
        // deg → deg×1e7：lat/lon 在 *_INT 帧里是定点整数
        lat_int: server::guided_cmd::deg_to_e7(t.lat_deg),
        lon_int: server::guided_cmd::deg_to_e7(t.lon_deg),
        // 单位是**米**（float），不是毫米；毫米那是 MISSION_ITEM_INT.z
        alt: t.alt_m,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
        afx: 0.0,
        afy: 0.0,
        afz: 0.0,
        yaw: 0.0,
        yaw_rate: 0.0,
        type_mask: PositionTargetTypemask::from_bits_truncate(
            server::guided_cmd::TYPEMASK_POSITION_ONLY,
        ),
        target_system: sysid,
        target_component: 0,
        coordinate_frame: MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT,
    };
    // 出站队列满就丢这一拍：sec tick 1 s 后还会再发。
    let _ = sender.try_send(mav_core::MavMessage::SET_POSITION_TARGET_GLOBAL_INT(d));
}

/// 请求一次 `AUTOPILOT_VERSION`（msgid 148）。
///
/// 走 `MAV_CMD_REQUEST_MESSAGE`(512)：`param1` 是要的消息编号，其余为 0。
/// 这是 ArduPilot 与 PX4 都实现的路径（`AUTOPILOT_VERSION_REQUEST`(246) 已废弃：
/// ArduPilot 的 `handle_command_request_message` 只认 512）。
///
/// `target_component` 用 0（所有组件）：飞控主控会应答，其他组件不会回。
/// 出站队列满就丢这一拍——下一拍还会再发（节奏由 `VersionRequest` 管）。
fn send_version_request(sender: &tokio::sync::mpsc::Sender<mav_core::MavMessage>, sysid: u8) {
    use mav_core::mavlink::dialects::all::{COMMAND_LONG_DATA, MavCmd};
    let d = COMMAND_LONG_DATA {
        // param1 是**消息编号**本身（148），不是频率也不是开关
        param1: server::vehicle_info::AUTOPILOT_VERSION_MSGID as f32,
        param2: 0.0,
        param3: 0.0,
        param4: 0.0,
        param5: 0.0,
        param6: 0.0,
        param7: 0.0,
        command: MavCmd::MAV_CMD_REQUEST_MESSAGE,
        target_system: sysid,
        target_component: 0,
        confirmation: 0,
    };
    if sender
        .try_send(mav_core::MavMessage::COMMAND_LONG(d))
        .is_err()
    {
        // 出站队列满（或被关）：这一拍不发，VersionRequest 的下一次重试会补上。
        debug!("请求 AUTOPILOT_VERSION 的信道暂时不可用");
    }
}

/// 发一条参数请求。目标 sys/comp 固定 1/1（ArduPilot 标准地址）。
async fn send_param_request(session: &mav_core::MavSession, req: params::ParamRequest) {
    let msg = params_link::request_to_msg(req, 1, 1);
    if !session.send(msg).await {
        warn!("参数请求发送失败（出站队列已关闭）");
    }
}

#[cfg(test)]
mod guided_tests {
    //! GUIDED 位置目标的线上表示。
    //!
    //! 这些断言的价值不在于"跑通"，而在于把**协议常量**钉住：
    //! `server::guided_cmd` 里的纯数值常量与 mavlink 方言枚举必须一致，
    //! 否则 type_mask / frame 会在不知不觉中变成另一套语义（飞错高度、忽略坐标）。

    use mav_core::mavlink::dialects::all::{
        MavFrame, PositionTargetTypemask, SET_POSITION_TARGET_GLOBAL_INT_DATA,
    };

    #[test]
    fn typemask_roundtrips_into_mavlink_enum() {
        let mask =
            PositionTargetTypemask::from_bits_truncate(server::guided_cmd::TYPEMASK_POSITION_ONLY);
        assert_eq!(mask.bits(), 0x0DF8);
        // from_bits_truncate 会丢掉未定义位；相等说明我们没有用到方言外的位
        assert_eq!(mask.bits(), server::guided_cmd::TYPEMASK_POSITION_ONLY);
    }

    #[test]
    #[allow(deprecated)]
    fn frame_constant_matches_dialect() {
        assert_eq!(
            MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT as u32,
            u32::from(server::guided_cmd::FRAME_GLOBAL_RELATIVE_ALT_INT),
        );
    }

    #[test]
    fn message_carries_target_verbatim() {
        let t = server::guided_cmd::GotoTarget {
            lat_deg: 47.3977419,
            lon_deg: 8.5455939,
            alt_m: 15.0,
        };
        let d = SET_POSITION_TARGET_GLOBAL_INT_DATA {
            time_boot_ms: 0,
            lat_int: server::guided_cmd::deg_to_e7(t.lat_deg),
            lon_int: server::guided_cmd::deg_to_e7(t.lon_deg),
            alt: t.alt_m,
            type_mask: PositionTargetTypemask::from_bits_truncate(
                server::guided_cmd::TYPEMASK_POSITION_ONLY,
            ),
            target_system: 1,
            target_component: 0,
            ..Default::default()
        };
        // 编解码走真实 MAVLink 线格式：定点数必须一位不差
        // （这一步能抓住"结构体填对了但字节布局理解错了"这类错误，
        //  比如把 alt 当成 i32 毫米塞进去。）
        let msg = mav_core::MavMessage::SET_POSITION_TARGET_GLOBAL_INT(d);
        let mut bytes: Vec<u8> = Vec::new();
        mav_core::mavlink::write_versioned_msg(
            &mut bytes,
            mav_core::MavlinkVersion::V2,
            mav_core::mavlink::MavHeader {
                system_id: u32::from(mav_core::GCS_SYSID),
                component_id: mav_core::GCS_COMPID,
                sequence: 0,
            },
            &msg,
        )
        .expect("编码失败");
        let mut reader = mav_core::mavlink::MavlinkReader::new(std::io::Cursor::new(bytes));
        let (header, back) = reader
            .read_message::<mav_core::MavMessage>(mav_core::MavlinkVersion::V2)
            .expect("解码失败");
        assert_eq!(header.system_id, u32::from(mav_core::GCS_SYSID));
        let mav_core::MavMessage::SET_POSITION_TARGET_GLOBAL_INT(back) = back else {
            panic!("解码成了别的消息");
        };
        assert_eq!(back.lat_int, 473_977_419);
        assert_eq!(back.lon_int, 85_455_939);
        assert_eq!(back.alt, 15.0);
        assert_eq!(back.type_mask.bits(), 0x0DF8);
        assert_eq!(back.target_system, 1);
    }
}

#[cfg(test)]
mod guided_link_tests {
    //! GUIDED 位置目标的**链路级**验证：一个假飞控 + 真实的 [`pump`]。
    //!
    //! 自动验证的是"帧真的出去了、字段一位不差、1 Hz 重发、离开 GUIDED 就停"。
    //! 唯一无法在这里验证的是**飞机会不会真的飞过去**——那要 SITL 或真机。

    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    /// MAVLink 的 CRC-16/MCRF4XX（X.25），与 mavlink crate 内部同一算法。
    fn x25(data: &[u8], mut crc: u16) -> u16 {
        for &b in data {
            let mut tmp = b ^ (crc & 0xFF) as u8;
            tmp ^= tmp << 4;
            crc = (crc >> 8) ^ ((tmp as u16) << 8) ^ ((tmp as u16) << 3) ^ ((tmp as u16) >> 4);
        }
        crc
    }

    /// 组一个 MAVLink v2 帧（无签名）。仅测试端使用。
    fn mav_frame(msgid: u32, payload: &[u8], seq: u8, extra_crc: u8) -> Vec<u8> {
        let mut body = vec![
            payload.len() as u8,
            0, // incompat_flags
            0, // compat_flags
            seq,
            1, // sysid
            1, // compid
            (msgid & 0xFF) as u8,
            ((msgid >> 8) & 0xFF) as u8,
            ((msgid >> 16) & 0xFF) as u8,
        ];
        body.extend_from_slice(payload);
        let crc = x25(&[extra_crc], x25(&body, 0xFFFF));
        let mut out = vec![0xFD];
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc.to_le_bytes());
        out
    }

    /// HEARTBEAT(0)：wire order 是 custom_mode(u32) 在前，其余 u8 依次排后面。
    fn heartbeat(custom_mode: u32, seq: u8) -> Vec<u8> {
        let mut p = Vec::with_capacity(9);
        p.extend_from_slice(&custom_mode.to_le_bytes());
        p.extend(std::iter::once(2)); // MAV_TYPE_QUADROTOR
        p.extend(std::iter::once(3)); // MAV_AUTOPILOT_ARDUPILOTMEGA
        p.extend(std::iter::once(0)); // base_mode：未解锁
        p.extend(std::iter::once(4)); // MAV_STATE_ACTIVE
        p.extend(std::iter::once(3)); // mavlink_version
        mav_frame(0, &p, seq, 50)
    }

    /// 从 `SET_POSITION_TARGET_GLOBAL_INT` 里读出来的、我们真正关心的几个字段。
    #[derive(Debug, Clone, Copy)]
    struct GotoFrame {
        lat_int: i32,
        lon_int: i32,
        alt: f32,
        type_mask: u16,
        target_system: u8,
        coordinate_frame: u8,
    }

    /// 假飞控：200 ms 一帧心跳（模式由 `mode` 实时控制），并把收到的 86 帧转出去。
    async fn fake_vehicle(
        sock: TcpStream,
        mode: std::sync::Arc<std::sync::atomic::AtomicU32>,
        sink: tokio::sync::mpsc::Sender<GotoFrame>,
    ) {
        let (mut rd, mut wr) = tokio::io::split(sock);
        tokio::spawn(async move {
            let mut seq = 0u8;
            loop {
                let mode = mode.load(std::sync::atomic::Ordering::Relaxed);
                if wr.write_all(&heartbeat(mode, seq)).await.is_err() {
                    return;
                }
                seq = seq.wrapping_add(1);
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        });

        let mut buf: Vec<u8> = Vec::new();
        let mut tmp = [0u8; 2048];
        loop {
            let n = match rd.read(&mut tmp).await {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            buf.extend_from_slice(&tmp[..n]);
            // 逐个切帧：GCS 会同时发心跳、数据流请求等，全部跳过。
            loop {
                let Some(pos) = buf.iter().position(|b| *b == 0xFD || *b == 0xFE) else {
                    buf.clear();
                    break;
                };
                buf.drain(..pos);
                let magic = buf[0];
                let hdr = if magic == 0xFD { 9 } else { 5 };
                if buf.len() < 1 + hdr {
                    break;
                }
                let plen = buf[1] as usize;
                let total = 1 + hdr + plen + 2;
                if buf.len() < total {
                    break;
                }
                let msgid: u32 = if magic == 0xFD {
                    u32::from(buf[7]) | (u32::from(buf[8]) << 8) | (u32::from(buf[9]) << 16)
                } else {
                    u32::from(buf[5])
                };
                let payload = buf[1 + hdr..1 + hdr + plen].to_vec();
                buf.drain(..total);
                if msgid == 86 && payload.len() >= 53 {
                    let g = GotoFrame {
                        lat_int: i32::from_le_bytes(payload[4..8].try_into().expect("4 字节")),
                        lon_int: i32::from_le_bytes(payload[8..12].try_into().expect("4 字节")),
                        alt: f32::from_le_bytes(payload[12..16].try_into().expect("4 字节")),
                        type_mask: u16::from_le_bytes(payload[48..50].try_into().expect("2 字节")),
                        target_system: payload[50],
                        coordinate_frame: payload[52],
                    };
                    if sink.send(g).await.is_err() {
                        return;
                    }
                }
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn guided_target_is_sent_at_1hz_and_stops_when_leaving_guided() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("绑定失败");
        let addr = listener.local_addr().expect("localhost 一定有地址");
        let mode = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(4)); // GUIDED
        let (tx, mut rx) = tokio::sync::mpsc::channel::<GotoFrame>(64);

        let m = mode.clone();
        tokio::spawn(async move {
            if let Ok((sock, _)) = listener.accept().await {
                fake_vehicle(sock, m, tx).await;
            }
        });

        let hub = Hub::new(64);
        let io = transport::open(&transport::Endpoint::Tcp(addr))
            .await
            .expect("连不上假飞控");
        let (link_tx, link_rx) = tokio::sync::mpsc::channel::<server::hub::LinkCmd>(4);
        let h = hub.clone();
        tokio::spawn(async move {
            let mut lr = link_rx;
            let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
            let _ = pump(
                io,
                h,
                None,
                None,
                std::env::temp_dir(),
                &mut lr,
                std::env::temp_dir(),
                shutdown_rx,
            )
            .await;
        });
        let _link_tx = link_tx; // 保持切换通道活着

        // 等心跳把 custom_mode 灌进聚合器（"点飞到此处"的模式判断就读它）
        let mut waited_ms = 0u32;
        while hub.custom_mode().await != Some(4.0) {
            tokio::time::sleep(Duration::from_millis(50)).await;
            waited_ms += 50;
            assert!(waited_ms < 4000, "4 秒内没等到心跳灌入 custom_mode");
        }

        hub.submit_guided(server::guided_cmd::GotoTarget {
            lat_deg: 47.3977419,
            lon_deg: 8.5455939,
            alt_m: 15.0,
        })
        .expect("通道没接上");
        let first = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("2 秒内没发出 SET_POSITION_TARGET_GLOBAL_INT")
            .expect("channel 关了");
        assert_eq!(first.lat_int, 473_977_419, "lat_int 不是 deg×1e7");
        assert_eq!(first.lon_int, 85_455_939, "lon_int 不是 deg×1e7");
        assert!((first.alt - 15.0).abs() < 1e-4, "alt 单位不是米");
        assert_eq!(first.type_mask, 0x0DF8, "type_mask 应是「纯位置」0x0DF8");
        assert_eq!(
            first.coordinate_frame,
            server::guided_cmd::FRAME_GLOBAL_RELATIVE_ALT_INT,
            "坐标系不是 GLOBAL_RELATIVE_ALT_INT"
        );
        assert_ne!(first.target_system, 0, "target_system 必须是飞控 sysid");

        // ArduPilot 的位置目标 3 秒超时，只发一帧飞机会半路停住 —— 必须 1 Hz 重发
        let again = tokio::time::timeout(Duration::from_millis(2500), rx.recv())
            .await
            .expect("没有按 1 Hz 重发位置目标")
            .expect("channel 关了");
        assert_eq!(again.lat_int, 473_977_419);

        // 切出 GUIDED（心跳里改成 STABILIZE=0）：重发必须停。
        mode.store(0, std::sync::atomic::Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(1600)).await;
        while rx.try_recv().is_ok() {}
        let late = tokio::time::timeout(Duration::from_millis(2500), rx.recv()).await;
        assert!(
            late.is_err(),
            "已经离开 GUIDED，仍在继续发位置目标：{late:?}"
        );
    }
}

#[cfg(test)]
mod guided_ws_tests {
    //! WS 层端到端：客户端发 \`guided.goto\` → server 校验模式 → 通道 → pump 发出 MAVLink。
    //!
    //! 这里**故意不引入 WebSocket 客户端依赖**（server/gcsd 都没有）：握手与文本帧
    //! 各十几行就能写清楚，比多一个依赖更划算，也让测试只依赖 tokio。

    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    fn x25(data: &[u8], mut crc: u16) -> u16 {
        for &b in data {
            let mut tmp = b ^ (crc & 0xFF) as u8;
            tmp ^= tmp << 4;
            crc = (crc >> 8) ^ ((tmp as u16) << 8) ^ ((tmp as u16) << 3) ^ ((tmp as u16) >> 4);
        }
        crc
    }

    fn mav_frame(msgid: u32, payload: &[u8], seq: u8, extra_crc: u8) -> Vec<u8> {
        let mut body = vec![
            payload.len() as u8,
            0,
            0,
            seq,
            1,
            1,
            (msgid & 0xFF) as u8,
            ((msgid >> 8) & 0xFF) as u8,
            ((msgid >> 16) & 0xFF) as u8,
        ];
        body.extend_from_slice(payload);
        let crc = x25(&[extra_crc], x25(&body, 0xFFFF));
        let mut out = vec![0xFD];
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc.to_le_bytes());
        out
    }

    fn heartbeat(custom_mode: u32, seq: u8) -> Vec<u8> {
        let mut p = Vec::with_capacity(9);
        p.extend_from_slice(&custom_mode.to_le_bytes());
        p.extend_from_slice(&[2, 3, 0, 4, 3]);
        mav_frame(0, &p, seq, 50)
    }

    /// 极简 WS 客户端：只支持不掩码的文本帧读取与掩码文本帧发送。
    ///
    /// `pub(super)`：`vehicle_info_link_tests` 验证 "hello 带不带 vehicle" 也用它，
    /// 不重复抄一遍握手与拆帧代码。
    pub(super) struct WsClient {
        stream: TcpStream,
        buf: Vec<u8>,
    }

    impl WsClient {
        pub(super) async fn connect(port: u16) -> Self {
            let mut stream = TcpStream::connect(("127.0.0.1", port))
                .await
                .expect("连不上 HTTP 端口");
            let req = format!(
                "GET /ws HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            );
            stream.write_all(req.as_bytes()).await.expect("写握手失败");
            let mut head = Vec::new();
            let mut b = [0u8; 1];
            loop {
                let n = stream.read(&mut b).await.expect("读握手失败");
                assert_eq!(n, 1, "服务端在握手阶段断开");
                head.push(b[0]);
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
                assert!(head.len() < 8192, "响应头异常长");
            }
            let text = String::from_utf8_lossy(&head).to_string();
            assert!(text.starts_with("HTTP/1.1 101"), "WS 握手失败：{text}");
            Self {
                stream,
                buf: Vec::new(),
            }
        }

        // pub(super)：`params_coverage_ws_tests` 也要发控制帧，不重复抄一份掩码编码
        pub(super) async fn send_text(&mut self, text: &str) {
            let payload = text.as_bytes();
            assert!(payload.len() < 126, "测试帧过长，需要扩展长度编码");
            let mask = [0x12u8, 0x34, 0x56, 0x78];
            let mut frame = vec![0x81u8, 0x80 | payload.len() as u8];
            frame.extend_from_slice(&mask);
            for (i, b) in payload.iter().enumerate() {
                frame.push(b ^ mask[i % 4]);
            }
            self.stream.write_all(&frame).await.expect("写帧失败");
        }

        /// Some(Some(text)) = 文本帧；Some(None) = 非文本帧（遥测二进制）；None = 数据不够。
        fn try_take_text(&mut self) -> Option<Option<String>> {
            if self.buf.len() < 2 {
                return None;
            }
            let opcode = self.buf[0] & 0x0F;
            let masked = self.buf[1] & 0x80 != 0;
            let mut len = (self.buf[1] & 0x7F) as usize;
            let mut off = 2;
            if len == 126 {
                if self.buf.len() < 4 {
                    return None;
                }
                len = u16::from_be_bytes([self.buf[2], self.buf[3]]) as usize;
                off = 4;
            } else if len == 127 {
                if self.buf.len() < 10 {
                    return None;
                }
                let mut a = [0u8; 8];
                a.copy_from_slice(&self.buf[2..10]);
                len = u64::from_be_bytes(a) as usize;
                off = 10;
            }
            let data_at = if masked { off + 4 } else { off };
            if self.buf.len() < data_at + len {
                return None;
            }
            let payload: Vec<u8> = if masked {
                let mask = [
                    self.buf[off],
                    self.buf[off + 1],
                    self.buf[off + 2],
                    self.buf[off + 3],
                ];
                (0..len)
                    .map(|i| self.buf[data_at + i] ^ mask[i % 4])
                    .collect()
            } else {
                self.buf[data_at..data_at + len].to_vec()
            };
            self.buf.drain(..data_at + len);
            if opcode == 1 {
                Some(Some(String::from_utf8_lossy(&payload).to_string()))
            } else {
                Some(None)
            }
        }

        async fn recv_text(&mut self, timeout: Duration) -> Option<String> {
            let deadline = tokio::time::Instant::now() + timeout;
            loop {
                match self.try_take_text() {
                    Some(Some(t)) => return Some(t),
                    Some(None) => continue,
                    None => {}
                }
                let remain = deadline.checked_duration_since(tokio::time::Instant::now())?;
                let mut tmp = [0u8; 4096];
                let n = tokio::time::timeout(remain, self.stream.read(&mut tmp))
                    .await
                    .ok()?
                    .ok()?;
                if n == 0 {
                    return None;
                }
                self.buf.extend_from_slice(&tmp[..n]);
            }
        }

        /// 一直读到出现含 \`needle\` 的文本帧为止。
        pub(super) async fn recv_until(
            &mut self,
            needle: &str,
            timeout: Duration,
        ) -> Option<String> {
            let deadline = tokio::time::Instant::now() + timeout;
            loop {
                let remain = deadline.checked_duration_since(tokio::time::Instant::now())?;
                let t = self.recv_text(remain).await?;
                if t.contains(needle) {
                    return Some(t);
                }
            }
        }
    }

    async fn fake_vehicle(
        sock: TcpStream,
        mode: std::sync::Arc<std::sync::atomic::AtomicU32>,
        sink: tokio::sync::mpsc::Sender<()>,
    ) {
        let (mut rd, mut wr) = tokio::io::split(sock);
        tokio::spawn(async move {
            let mut seq = 0u8;
            loop {
                let m = mode.load(std::sync::atomic::Ordering::Relaxed);
                if wr.write_all(&heartbeat(m, seq)).await.is_err() {
                    return;
                }
                seq = seq.wrapping_add(1);
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        });
        let mut buf: Vec<u8> = Vec::new();
        let mut tmp = [0u8; 2048];
        loop {
            let n = match rd.read(&mut tmp).await {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            buf.extend_from_slice(&tmp[..n]);
            loop {
                let Some(pos) = buf.iter().position(|b| *b == 0xFD || *b == 0xFE) else {
                    buf.clear();
                    break;
                };
                buf.drain(..pos);
                let hdr = if buf[0] == 0xFD { 9 } else { 5 };
                if buf.len() < 1 + hdr {
                    break;
                }
                let plen = buf[1] as usize;
                let total = 1 + hdr + plen + 2;
                if buf.len() < total {
                    break;
                }
                let msgid: u32 = if buf[0] == 0xFD {
                    u32::from(buf[7]) | (u32::from(buf[8]) << 8) | (u32::from(buf[9]) << 16)
                } else {
                    u32::from(buf[5])
                };
                buf.drain(..total);
                if msgid == 86 && sink.send(()).await.is_err() {
                    return;
                }
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn ws_guided_goto_validates_mode_and_bounds() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("绑定失败");
        let veh_addr = listener.local_addr().expect("有地址");
        let mode = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(4)); // GUIDED
        let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(64);
        let m = mode.clone();
        tokio::spawn(async move {
            if let Ok((sock, _)) = listener.accept().await {
                fake_vehicle(sock, m, tx).await;
            }
        });

        let hub = Hub::new(64);
        let io = transport::open(&transport::Endpoint::Tcp(veh_addr))
            .await
            .expect("连不上假飞控");
        let (link_tx, link_rx) = tokio::sync::mpsc::channel::<server::hub::LinkCmd>(4);
        let h = hub.clone();
        tokio::spawn(async move {
            let mut lr = link_rx;
            let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
            let _ = pump(
                io,
                h,
                None,
                None,
                std::env::temp_dir(),
                &mut lr,
                std::env::temp_dir(),
                shutdown_rx,
            )
            .await;
        });
        let _link_tx = link_tx;

        // 起 HTTP/WS
        let http = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("HTTP 绑定失败");
        let http_addr = http.local_addr().expect("有地址");
        let h2 = hub.clone();
        tokio::spawn(async move {
            let cfg = server::ServerConfig {
                listen: http_addr,
                token: None,
                tiles: None,
                web_dir: None,
                push_hz: 20.0,
                params: None,
                log_dir: None,
                data_dir: None,
                shutdown: None,
                #[cfg(feature = "domain-firmware")]
                firmware: None,
                // 测试只关心 WS/参数，这两项留空（agent 会让 serve 尝试启动 MCP）
                #[cfg(feature = "domain-ai")]
                agent: None,
                settings_path: None,
            };
            let _ = server::serve_on(cfg, h2, http).await;
        });

        let mut waited = 0u32;
        while hub.custom_mode().await != Some(4.0) {
            tokio::time::sleep(Duration::from_millis(50)).await;
            waited += 50;
            assert!(waited < 4000, "4 秒内没等到心跳灌入 custom_mode");
        }

        let mut ws = WsClient::connect(http_addr.port()).await;
        // 无 token 时服务端先发 hello
        let hello = ws
            .recv_until("hello", Duration::from_secs(2))
            .await
            .expect("没收到 hello");
        assert!(hello.contains("\"hello\""), "{hello}");

        // 1) 正常路径：GUIDED + 合法坐标 → ack，并且飞控真的收到 msgid 86
        ws.send_text(r#"{"type":"guided.goto","lat":47.3977419,"lon":8.5455939,"alt":15.0}"#)
            .await;
        let ack = ws
            .recv_until("guided.ack", Duration::from_secs(3))
            .await
            .expect("没收到 guided.ack");
        assert!(ack.contains("guided.ack"), "{ack}");
        tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("ack 了但飞控没收到 SET_POSITION_TARGET_GLOBAL_INT")
            .expect("channel 关了");

        // 2) 高度超范围 → bad_request（不 clamp，也不发出去）
        while rx.try_recv().is_ok() {}
        ws.send_text(r#"{"type":"guided.goto","lat":47.0,"lon":8.0,"alt":900.0}"#)
            .await;
        let bad = ws
            .recv_until("guided.error", Duration::from_secs(3))
            .await
            .expect("没收到 guided.error");
        assert!(bad.contains("bad_request"), "{bad}");
        assert!(bad.contains("alt"), "错误信息要指出是高度的问题：{bad}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(rx.try_recv().is_err(), "被拒绝的目标不该发上飞控");

        // 3) 离开 GUIDED → not_guided，且提示先切模式
        mode.store(0, std::sync::atomic::Ordering::Relaxed); // STABILIZE
        let mut waited = 0u32;
        while hub.custom_mode().await == Some(4.0) {
            tokio::time::sleep(Duration::from_millis(50)).await;
            waited += 50;
            assert!(waited < 3000, "假飞控的模式切换没生效");
        }
        while rx.try_recv().is_ok() {}
        ws.send_text(r#"{"type":"guided.goto","lat":47.0,"lon":8.0,"alt":15.0}"#)
            .await;
        let ng = ws
            .recv_until("not_guided", Duration::from_secs(3))
            .await
            .expect("没收到 not_guided");
        assert!(ng.contains("GUIDED"), "提示里要说明先切 GUIDED：{ng}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(rx.try_recv().is_err(), "非 GUIDED 时不该发位置目标");
    }
}

#[cfg(test)]
mod vehicle_info_link_tests {
    //! 飞控身份识别的**链路级**验证：假飞控 + 真实 [`pump`]。
    //!
    //! 自动验证四件事：
    //! 1. 建链后地面站**主动**发 `MAV_CMD_REQUEST_MESSAGE`(512)，`param1` 是 148；
    //! 2. 收到 `AUTOPILOT_VERSION` 后按 `autopilot` 选对版本解码布局（ArduPilot / PX4 各一条）；
    //! 3. 广播的 `vehicle.info` 帧字段齐全、uid 是 `0x…` 十六进制；
    //! 4. 拿到版本后**停止**请求（不会 1 Hz 反复问）。
    //!
    //! 唯一验证不到的：真飞控的 `flight_sw_version` 是不是真按这两套编码填的——
    //! 那需要对着真实固件源码或真机核对，测试里只能钉住"我们怎么解"。

    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    /// MAVLink 的 CRC-16/MCRF4XX（X.25），和 mavlink crate 内部同一算法。
    fn x25(data: &[u8], mut crc: u16) -> u16 {
        for &b in data {
            let mut tmp = b ^ (crc & 0xFF) as u8;
            tmp ^= tmp << 4;
            crc = (crc >> 8) ^ ((tmp as u16) << 8) ^ ((tmp as u16) << 3) ^ ((tmp as u16) >> 4);
        }
        crc
    }

    /// 组一个 MAVLink v2 帧（无签名）。仅测试端使用。
    fn mav_frame(msgid: u32, payload: &[u8], seq: u8, extra_crc: u8) -> Vec<u8> {
        let mut body = vec![
            payload.len() as u8,
            0, // incompat_flags
            0, // compat_flags
            seq,
            1, // sysid
            1, // compid
            (msgid & 0xFF) as u8,
            ((msgid >> 8) & 0xFF) as u8,
            ((msgid >> 16) & 0xFF) as u8,
        ];
        body.extend_from_slice(payload);
        let crc = x25(&[extra_crc], x25(&body, 0xFFFF));
        let mut out = vec![0xFD];
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc.to_le_bytes());
        out
    }

    /// HEARTBEAT(0)：wire order 是 custom_mode(u32) 在前，其余 u8 依次排后面。
    fn heartbeat(autopilot: u8, mavtype: u8, seq: u8) -> Vec<u8> {
        let mut p = Vec::with_capacity(9);
        p.extend_from_slice(&0u32.to_le_bytes()); // custom_mode
        p.push(mavtype);
        p.push(autopilot);
        p.push(0); // base_mode：未解锁
        p.push(4); // MAV_STATE_ACTIVE
        p.push(3); // mavlink_version
        mav_frame(0, &p, seq, 50)
    }

    /// 收到的一次 COMMAND_LONG，只看我们关心的字段。
    #[derive(Debug, Clone, Copy)]
    struct VersionReq {
        command: u16,
        param1: f32,
        target_system: u8,
    }

    /// 假飞控：200 ms 心跳（autopilot/mavtype 固定），收到 512/148 请求就回一帧
    /// `AUTOPILOT_VERSION`，并把看到的命令转出去。
    async fn fake_vehicle(
        sock: TcpStream,
        autopilot: u8,
        mavtype: u8,
        version: mav_core::mavlink::dialects::all::AUTOPILOT_VERSION_DATA,
        sink: tokio::sync::mpsc::Sender<VersionReq>,
    ) {
        // 写端只有一个任务持有（tokio::io::split 的两半不能两处同时用），
        // 心跳任务与应答都往这个 channel 里塞字节。
        let (mut rd, mut wr) = tokio::io::split(sock);
        let (otx, mut orx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
        tokio::spawn(async move {
            while let Some(bytes) = orx.recv().await {
                if wr.write_all(&bytes).await.is_err() {
                    return;
                }
            }
        });
        let hb_tx = otx.clone();
        tokio::spawn(async move {
            let mut seq = 0u8;
            loop {
                if hb_tx
                    .send(heartbeat(autopilot, mavtype, seq))
                    .await
                    .is_err()
                {
                    return;
                }
                seq = seq.wrapping_add(1);
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        });

        let mut buf: Vec<u8> = Vec::new();
        let mut tmp = [0u8; 2048];
        loop {
            let n = match rd.read(&mut tmp).await {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            buf.extend_from_slice(&tmp[..n]);
            loop {
                let Some(pos) = buf.iter().position(|b| *b == 0xFD || *b == 0xFE) else {
                    buf.clear();
                    break;
                };
                buf.drain(..pos);
                let hdr = if buf[0] == 0xFD { 9 } else { 5 };
                if buf.len() < 1 + hdr {
                    break;
                }
                let plen = buf[1] as usize;
                let total = 1 + hdr + plen + 2;
                if buf.len() < total {
                    break;
                }
                let msgid: u32 = if buf[0] == 0xFD {
                    u32::from(buf[7]) | (u32::from(buf[8]) << 8) | (u32::from(buf[9]) << 16)
                } else {
                    u32::from(buf[5])
                };
                let payload = buf[1 + hdr..1 + hdr + plen].to_vec();
                buf.drain(..total);
                // COMMAND_LONG(76)：param1..7 是 7 个 f32，然后 command(u16)、
                // target_system、target_component、confirmation。
                //
                // **长度不是固定的 33**：MAVLink v2 会把 payload 尾部的 0 截掉
                // (PITFALLS A5)，我们的帧 target_component/confirmation 都是 0，
                // 实测只剩 31 字节。所以按"字段偏移存在就取，不存在当 0"来读。
                if msgid != 76 || payload.len() < 30 {
                    continue;
                }
                let req = VersionReq {
                    param1: f32::from_le_bytes(payload[0..4].try_into().expect("4 字节")),
                    command: u16::from_le_bytes(payload[28..30].try_into().expect("2 字节")),
                    target_system: payload.get(30).copied().unwrap_or(0),
                };
                if sink.send(req).await.is_err() {
                    return;
                }
                // 只有"要 AUTOPILOT_VERSION"才应答；其余命令（流率设置等）不管。
                if req.command == server::vehicle_info::CMD_REQUEST_MESSAGE
                    && (req.param1 - server::vehicle_info::AUTOPILOT_VERSION_MSGID as f32).abs()
                        < 0.5
                {
                    let msg = mav_core::MavMessage::AUTOPILOT_VERSION(version.clone());
                    let mut bytes: Vec<u8> = Vec::new();
                    if mav_core::mavlink::write_versioned_msg(
                        &mut bytes,
                        mav_core::MavlinkVersion::V2,
                        mav_core::mavlink::MavHeader {
                            system_id: 1,
                            component_id: 1,
                            sequence: 0,
                        },
                        &msg,
                    )
                    .is_err()
                    {
                        return;
                    }
                    if otx.send(bytes).await.is_err() {
                        return;
                    }
                }
            }
        }
    }

    type CtlRx = tokio::sync::broadcast::Receiver<std::sync::Arc<String>>;

    /// 启动"假飞控 + pump"，返回 (hub, 命令接收端, 控制帧订阅端)。
    async fn start_link(
        autopilot: u8,
        mavtype: u8,
        version: mav_core::mavlink::dialects::all::AUTOPILOT_VERSION_DATA,
    ) -> (
        std::sync::Arc<Hub>,
        tokio::sync::mpsc::Receiver<VersionReq>,
        CtlRx,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("绑定失败");
        let addr = listener.local_addr().expect("localhost 一定有地址");
        let (tx, rx) = tokio::sync::mpsc::channel::<VersionReq>(64);
        tokio::spawn(async move {
            if let Ok((sock, _)) = listener.accept().await {
                fake_vehicle(sock, autopilot, mavtype, version, tx).await;
            }
        });

        let hub = Hub::new(64);
        let ctl = hub.subscribe_control();
        let io = transport::open(&transport::Endpoint::Tcp(addr))
            .await
            .expect("连不上假飞控");
        let (link_tx, link_rx) = tokio::sync::mpsc::channel::<server::hub::LinkCmd>(4);
        let h = hub.clone();
        // 切换通道要活到 pump 结束：提前 drop 会让它立刻以为"收到切换请求"而退出。
        tokio::spawn(async move {
            let mut lr = link_rx;
            let keep = link_tx;
            let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
            let _ = pump(
                io,
                h,
                None,
                None,
                std::env::temp_dir(),
                &mut lr,
                std::env::temp_dir(),
                shutdown_rx,
            )
            .await;
            drop(keep);
        });
        (hub, rx, ctl)
    }

    /// 等一帧 **512（请求消息）** 的 COMMAND_LONG。
    ///
    /// 必须过滤：链路建立时 session 自己会先发一批 511（SET_MESSAGE_INTERVAL）
    /// 请求数据流，它们同样走 COMMAND_LONG，混在这里会误导断言。
    async fn wait_version_request(
        reqs: &mut tokio::sync::mpsc::Receiver<VersionReq>,
        timeout: Duration,
    ) -> VersionReq {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let left = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .expect("超时仍没发出 AUTOPILOT_VERSION 请求");
            let req = tokio::time::timeout(left, reqs.recv())
                .await
                .expect("超时仍没发出 AUTOPILOT_VERSION 请求")
                .expect("请求通道关了");
            if req.command == server::vehicle_info::CMD_REQUEST_MESSAGE {
                return req;
            }
        }
    }

    /// 从控制帧流里等一条 [`vehicle.info`]。
    async fn wait_vehicle_info(ctl: &mut CtlRx, timeout: Duration) -> serde_json::Value {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let left = deadline
                .checked_duration_since(tokio::time::Instant::now())
                .expect("超时仍没收到 vehicle.info");
            let txt = tokio::time::timeout(left, ctl.recv())
                .await
                .expect("超时仍没收到 vehicle.info")
                .expect("控制帧通道关了");
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt)
                && v.get("type").and_then(|x| x.as_str()) == Some("vehicle.info")
            {
                return v;
            }
        }
    }

    /// ArduPilot 排布：0xFF|04|05|07 → 4.5.7
    fn ardu_version() -> mav_core::mavlink::dialects::all::AUTOPILOT_VERSION_DATA {
        mav_core::mavlink::dialects::all::AUTOPILOT_VERSION_DATA {
            // 排布：major<<24 | minor<<16 | patch<<8 | type（两族一致；
            // 早先"类型在高字节"是错的，见 server::vehicle_info::layout_of 的注释）
            flight_sw_version: u32::from_be_bytes([4, 5, 7, 0xFF]),
            middleware_sw_version: u32::from_be_bytes([4, 5, 7, 0xFF]),
            os_sw_version: u32::from_be_bytes([4, 5, 7, 0xFF]),
            board_version: 0x35,
            vendor_id: 0x1209,
            product_id: 0x5741,
            uid: 0x0033_0047_3830_510C,
            ..Default::default()
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn requests_version_and_broadcasts_vehicle_info_for_ardupilot() {
        // MAV_AUTOPILOT_ARDUPILOTMEGA = 3，MAV_TYPE_QUADROTOR = 2
        let (_hub, mut reqs, mut ctl) = start_link(3, 2, ardu_version()).await;

        // 1) 主动请求：建链约 1 s 后发一帧 512/param1=148，目标是飞控 sysid
        let req = wait_version_request(&mut reqs, Duration::from_secs(4)).await;
        assert_eq!(
            req.command,
            server::vehicle_info::CMD_REQUEST_MESSAGE,
            "请求用的命令号应该是 MAV_CMD_REQUEST_MESSAGE(512)"
        );
        assert!(
            (req.param1 - 148.0).abs() < 0.5,
            "param1 必须是 148（AUTOPILOT_VERSION 的 msgid），收到 {}",
            req.param1
        );
        assert_eq!(req.target_system, 1, "目标应该是心跳里学到的飞控 sysid");

        // 2) 版本解码 + 帧内容
        let info = wait_vehicle_info(&mut ctl, Duration::from_secs(4)).await;
        assert_eq!(info["autopilot"], 3);
        assert_eq!(info["autopilot_name"], "ArduPilot");
        assert_eq!(info["vehicle_type"], 2);
        assert_eq!(info["vehicle_type_name"], "Quadrotor");
        assert_eq!(info["fw_name"], "ArduCopter");
        assert_eq!(info["fw_version"], "4.5.7", "ArduPilot 布局解错了：{info}");
        assert_eq!(
            info["fw_version_raw"],
            i64::from(u32::from_be_bytes([4, 5, 7, 0xFF]))
        );
        assert_eq!(info["uid"], "0x003300473830510C");
        assert_eq!(info["board_version"], 0x35);
        assert_eq!(info["vendor_id"], 0x1209);
        assert_eq!(info["product_id"], 0x5741);
        assert!(
            info["label"]
                .as_str()
                .unwrap_or("")
                .starts_with("ArduCopter 4.5.7 · uid 0x"),
            "状态栏文案不对：{}",
            info["label"]
        );
        assert!(info["capabilities"].is_number(), "capabilities 必须是数字");

        // 3) 已经存进 hub（后连的客户端靠它拿，见 hub::vehicle_info）
        assert!(
            _hub.vehicle_info().is_some(),
            "hub 没记住 vehicle.info，后连的客户端会永远看不到飞控身份"
        );

        // 4) 拿到版本后停止请求：再等 4 秒不该再有 512 请求
        //    （511 数据流请求是链路建立时的一次性动作，允许它还在管道里）
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while let Some(left) = deadline.checked_duration_since(tokio::time::Instant::now()) {
            match tokio::time::timeout(left, reqs.recv()).await {
                Ok(Some(r)) => assert_ne!(
                    r.command,
                    server::vehicle_info::CMD_REQUEST_MESSAGE,
                    "已经收到 AUTOPILOT_VERSION 还在继续发请求"
                ),
                _ => break,
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn decodes_px4_layout_by_autopilot_field() {
        // MAV_AUTOPILOT_PX4 = 12；同样的原始字段在 PX4 布局下才是 1.14.0
        let mut d = ardu_version();
        // PX4 1.14.0 正式版：主版本在最高字节，类型在最低字节
        d.flight_sw_version = u32::from_be_bytes([1, 14, 0, 0xFF]);
        d.middleware_sw_version = u32::from_be_bytes([1, 14, 0, 0xFF]);
        d.os_sw_version = u32::from_be_bytes([1, 14, 0, 0xFF]);
        let (_hub, _reqs, mut ctl) = start_link(12, 2, d).await;

        let info = wait_vehicle_info(&mut ctl, Duration::from_secs(6)).await;
        assert_eq!(info["autopilot"], 12);
        assert_eq!(info["autopilot_name"], "PX4");
        assert_eq!(info["fw_name"], "PX4");
        assert_eq!(info["fw_version"], "1.14.0", "PX4 布局解错了：{info}");
        assert_eq!(
            info["fw_version_raw"],
            i64::from(u32::from_be_bytes([1, 14, 0, 0xFF]))
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn hello_carries_vehicle_info_for_late_clients() {
        let (hub, _reqs, mut ctl) = start_link(3, 2, ardu_version()).await;
        // 等身份识别完再起服务：模拟"页面在链路建立之后才打开"
        let info = wait_vehicle_info(&mut ctl, Duration::from_secs(4)).await;
        assert_eq!(info["fw_version"], "4.5.7");

        let http = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("HTTP 绑定失败");
        let http_addr = http.local_addr().expect("有地址");
        let h2 = hub.clone();
        tokio::spawn(async move {
            let cfg = server::ServerConfig {
                listen: http_addr,
                token: None,
                tiles: None,
                web_dir: None,
                push_hz: 20.0,
                params: None,
                log_dir: None,
                data_dir: None,
                shutdown: None,
                #[cfg(feature = "domain-firmware")]
                firmware: None,
                // 测试只关心 WS/参数，这两项留空（agent 会让 serve 尝试启动 MCP）
                #[cfg(feature = "domain-ai")]
                agent: None,
                settings_path: None,
            };
            let _ = server::serve_on(cfg, h2, http).await;
        });

        let mut ws = super::guided_ws_tests::WsClient::connect(http_addr.port()).await;
        let hello = ws
            .recv_until("\"hello\"", Duration::from_secs(3))
            .await
            .expect("没收到 hello");
        assert!(
            hello.contains("\"vehicle\""),
            "hello 里没有 vehicle 字段（后连的客户端就看不到飞控身份了）：{hello}"
        );
        assert!(hello.contains("ArduCopter 4.5.7"), "{hello}");
    }
}

/// `params.coverage` 的端到端接线：帧真的从 WS 出去，不只是「函数能编出这个形状」。
///
/// 为什么要在这一层再测一遍：`params_ws::coverage_frame` 的单测只钉住帧的**字段**，
/// 钉不住它有没有被挂进 `params.list` 的推送序列。接线漏了的话前端警告条永远不出现，
/// 而且**不报错** —— 正是本仓库反复踩的那类「看起来正常其实没做事」。
#[cfg(test)]
mod params_coverage_ws_tests {
    use super::*;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    /// 三条 pdef 元数据：两条旧名 + 一条飞控上不存在的旧名（`WPNAV_SPEED`）。
    /// 飞控侧只报「两条旧名 + 一条 pdef 里没有的新名」，于是覆盖率 = 2/3。
    const PDEF: &str = r#"<?xml version="1.0"?>
<paramfile>
  <vehicles>
    <parameters name="ArduCopter">
      <param humanName="Old XY P" name="ArduCopter:PSC_POSXY_P" documentation="d" user="Standard"><field name="Range">0 5</field></param>
      <param humanName="Old Z P" name="ArduCopter:PSC_POSZ_P" documentation="d" user="Standard"><field name="Range">0 5</field></param>
      <param humanName="Old WPNAV speed" name="ArduCopter:WPNAV_SPEED" documentation="d" user="Standard"><field name="Units">cm/s</field></param>
    </parameters>
  </vehicles>
</paramfile>"#;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn params_list_ends_with_coverage_frame() {
        let idx = params::parse_pdef_str(PDEF).expect("合成 pdef 解析失败");
        let handle = params::ParamsHandle::new(Arc::new(idx));
        // 飞控视角的三个参数：两个在 pdef 里有、一个没有
        for (i, name) in ["PSC_POSXY_P", "PSC_POSZ_P", "PSC_NE_POS_P"]
            .iter()
            .enumerate()
        {
            handle.publish(params::IncomingParam {
                name: (*name).to_string(),
                value: i as f32,
                param_type: params::ParamType::Real32,
                index: i as u16,
                count: 3,
            });
        }

        let hub = Hub::new(512);
        let http = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("HTTP 绑定失败");
        let addr = http.local_addr().expect("有地址");
        let h2 = hub.clone();
        tokio::spawn(async move {
            let cfg = server::ServerConfig {
                listen: addr,
                token: None,
                tiles: None,
                web_dir: None,
                push_hz: 20.0,
                params: Some(handle),
                log_dir: None,
                data_dir: None,
                shutdown: None,
                #[cfg(feature = "domain-firmware")]
                firmware: None,
                // 测试只关心 WS/参数，这两项留空（agent 会让 serve 尝试启动 MCP）
                #[cfg(feature = "domain-ai")]
                agent: None,
                settings_path: None,
            };
            let _ = server::serve_on(cfg, h2, http).await;
        });

        let mut ws = super::guided_ws_tests::WsClient::connect(addr.port()).await;
        ws.send_text(r#"{"type":"params.list"}"#).await;
        let frame = ws
            .recv_until("\"params.coverage\"", Duration::from_secs(3))
            .await
            .expect("params.list 之后没收到 params.coverage 帧");
        // 具体数字都要对上：宽度错了前端会算出一个假百分比
        for needle in [
            "\"fw_count\":3",
            "\"matched\":2",
            "\"missing_meta\":1",
            "\"pdef_total\":3",
            "\"pdef_stale\":1",
            "\"PSC_NE_POS_P\"",
            "\"WPNAV_SPEED\"",
        ] {
            assert!(frame.contains(needle), "覆盖率帧缺少 {needle}：{frame}");
        }

        // 还要证明它是**周期性**的：参数是分批到达的，只在 params.list 收尾时算一次的话，
        // 数字会永远停在「参数还没拉全」的那一刻。订阅期间 1 Hz 应当再推一条。
        //
        // 注意：紧接着的那一条可能**立刻**就到 —— WS 循环里 `tokio interval` 的首个 tick
        // 是立即就绪的，客户端订阅完它就会补发一轮（`params.progress` 一直也是这样，
        // 多一条无害）。所以这里要等的是「与上一条间隔 ≥400 ms 的那一条」。
        let mut last = std::time::Instant::now();
        let mut periodic = false;
        for _ in 0..4 {
            ws.recv_until("\"params.coverage\"", Duration::from_secs(3))
                .await
                .expect("订阅期间没有周期性的 params.coverage（界面上的数字会僵在旧值）");
            if last.elapsed() >= Duration::from_millis(400) {
                periodic = true;
                break;
            }
            last = std::time::Instant::now();
        }
        assert!(
            periodic,
            "连续几条覆盖率帧都是瞬时连发：1 Hz 周期推送没接上"
        );
    }

    // ---- 链路护栏（PITFALLS F26）：三种死法里只有「正常返回」原本有出口 ----

    #[tokio::test]
    async fn stalled_link_is_broken_by_guard() {
        let hub = std::sync::Arc::new(Hub::new(64));
        // 一个永不返回、也从不收帧的 pump：模拟「循环卡在某个 await 上」
        let never = std::future::pending::<anyhow::Result<PumpExit>>();
        let r = guard_pump_for(never, &hub, Duration::from_millis(300)).await;
        let e = r.expect_err("零帧必须被判停摆");
        assert!(
            format!("{e:#}").contains("停摆"),
            "错误信息应说明停摆，实际：{e:#}"
        );
    }

    #[tokio::test]
    async fn pump_panic_does_not_kill_supervisor() {
        let hub = std::sync::Arc::new(Hub::new(64));
        // 以前这个 panic 会顺着 await 上抛，杀掉整个 supervisor 任务：
        // 串口被 drop、界面永远停在 connected，重连循环也没了。
        let boom = async { panic!("模拟 pump 内部 panic") };
        let r = guard_pump_for(boom, &hub, Duration::from_millis(300)).await;
        let e = r.expect_err("panic 必须变成一次普通的链路失效");
        assert!(
            format!("{e:#}").contains("panic"),
            "错误信息应带上 panic 原因"
        );
    }

    #[tokio::test]
    async fn normal_pump_exit_passes_through() {
        let hub = std::sync::Arc::new(Hub::new(64));
        let r = guard_pump_for(
            async { Ok(PumpExit::Disconnect) },
            &hub,
            Duration::from_millis(300),
        )
        .await;
        assert!(matches!(r, Ok(PumpExit::Disconnect)), "正常退出应原样透传");
    }

    #[tokio::test]
    async fn active_link_is_not_treated_as_stalled() {
        let hub = std::sync::Arc::new(Hub::new(64));
        // 每 50 ms 进一帧的链路不该被误判成停摆
        let h = hub.clone();
        let counter = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(50)).await;
                h.rx_frames
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        });
        let never = std::future::pending::<anyhow::Result<PumpExit>>();
        let r = tokio::time::timeout(
            Duration::from_millis(1200),
            guard_pump_for(never, &hub, Duration::from_millis(300)),
        )
        .await;
        counter.abort();
        assert!(r.is_err(), "计数一直在涨，护栏不该判停摆");
    }
}

#[cfg(test)]
mod gnss_integrity_tests {
    use super::gnss_integrity_json;
    use mav_core::mavlink::dialects::all::{
        GNSS_INTEGRITY_DATA, GpsAuthenticationState, GpsJammingState, GpsRaimState,
        GpsSpoofingState, GpsSystemErrorFlags,
    };

    fn base() -> GNSS_INTEGRITY_DATA {
        GNSS_INTEGRITY_DATA {
            system_errors: GpsSystemErrorFlags::empty(),
            raim_hfom: 120,
            raim_vfom: 240,
            id: 1,
            authentication_state: GpsAuthenticationState::GPS_AUTHENTICATION_STATE_OK,
            jamming_state: GpsJammingState::GPS_JAMMING_STATE_NOT_JAMMED,
            spoofing_state: GpsSpoofingState::GPS_SPOOFING_STATE_NOT_SPOOFED,
            raim_state: GpsRaimState::GPS_RAIM_STATE_OK,
            corrections_quality: 8,
            system_status_summary: 9,
            gnss_signal_quality: 7,
            post_processing_quality: 6,
        }
    }

    #[test]
    fn maps_all_fields_with_raw_numeric_values() {
        let mut d = base();
        d.id = 2;
        d.jamming_state = GpsJammingState::GPS_JAMMING_STATE_DETECTED;
        d.spoofing_state = GpsSpoofingState::GPS_SPOOFING_STATE_MITIGATED;
        d.authentication_state = GpsAuthenticationState::GPS_AUTHENTICATION_STATE_ERROR;
        d.raim_state = GpsRaimState::GPS_RAIM_STATE_FAILED;
        d.system_errors = GpsSystemErrorFlags::GPS_SYSTEM_ERROR_ANTENNA
            | GpsSystemErrorFlags::GPS_SYSTEM_ERROR_CPU_OVERLOAD;
        let v = gnss_integrity_json(&d);
        assert_eq!(v["type"], "gnss.integrity");
        assert_eq!(v["available"], true);
        assert_eq!(v["id"], 2);
        assert_eq!(v["jamming_state"], 3);
        assert_eq!(v["spoofing_state"], 2);
        assert_eq!(v["authentication_state"], 2);
        assert_eq!(v["raim_state"], 3);
        assert_eq!(v["system_errors"], 8 | 32);
        assert_eq!(v["raim_hfom"], 120);
        assert_eq!(v["raim_vfom"], 240);
        assert_eq!(v["corrections_quality"], 8);
        assert_eq!(v["system_status_summary"], 9);
        assert_eq!(v["gnss_signal_quality"], 7);
        assert_eq!(v["post_processing_quality"], 6);
    }

    #[test]
    fn preserves_unknown_states_and_unavailable_sentinels() {
        let mut d = base();
        d.jamming_state = GpsJammingState::GPS_JAMMING_STATE_UNKNOWN;
        d.spoofing_state = GpsSpoofingState::GPS_SPOOFING_STATE_UNKNOWN;
        d.authentication_state = GpsAuthenticationState::GPS_AUTHENTICATION_STATE_UNKNOWN;
        d.raim_state = GpsRaimState::GPS_RAIM_STATE_UNKNOWN;
        d.raim_hfom = u16::MAX;
        d.raim_vfom = u16::MAX;
        d.corrections_quality = 255;
        d.system_status_summary = 255;
        d.gnss_signal_quality = 255;
        d.post_processing_quality = 255;
        let v = gnss_integrity_json(&d);
        for key in [
            "jamming_state",
            "spoofing_state",
            "authentication_state",
            "raim_state",
            "system_errors",
        ] {
            assert_eq!(v[key], 0, "{key} 应保留 0（UNKNOWN/无错误）");
        }
        assert_eq!(v["raim_hfom"], 65535);
        assert_eq!(v["raim_vfom"], 65535);
        for key in [
            "corrections_quality",
            "system_status_summary",
            "gnss_signal_quality",
            "post_processing_quality",
        ] {
            assert_eq!(v[key], 255, "{key} 应保留 255 哨兵");
        }
    }

    #[test]
    fn every_enum_variant_keeps_its_wire_value() {
        let jamming = [
            (GpsJammingState::GPS_JAMMING_STATE_UNKNOWN, 0u8),
            (GpsJammingState::GPS_JAMMING_STATE_NOT_JAMMED, 1),
            (GpsJammingState::GPS_JAMMING_STATE_MITIGATED, 2),
            (GpsJammingState::GPS_JAMMING_STATE_DETECTED, 3),
        ];
        for (state, want) in jamming {
            let mut d = base();
            d.jamming_state = state;
            assert_eq!(gnss_integrity_json(&d)["jamming_state"], want);
        }
        let spoofing = [
            (GpsSpoofingState::GPS_SPOOFING_STATE_UNKNOWN, 0u8),
            (GpsSpoofingState::GPS_SPOOFING_STATE_NOT_SPOOFED, 1),
            (GpsSpoofingState::GPS_SPOOFING_STATE_MITIGATED, 2),
            (GpsSpoofingState::GPS_SPOOFING_STATE_DETECTED, 3),
        ];
        for (state, want) in spoofing {
            let mut d = base();
            d.spoofing_state = state;
            assert_eq!(gnss_integrity_json(&d)["spoofing_state"], want);
        }
        let auth = [
            (
                GpsAuthenticationState::GPS_AUTHENTICATION_STATE_UNKNOWN,
                0u8,
            ),
            (
                GpsAuthenticationState::GPS_AUTHENTICATION_STATE_INITIALIZING,
                1,
            ),
            (GpsAuthenticationState::GPS_AUTHENTICATION_STATE_ERROR, 2),
            (GpsAuthenticationState::GPS_AUTHENTICATION_STATE_OK, 3),
            (GpsAuthenticationState::GPS_AUTHENTICATION_STATE_DISABLED, 4),
        ];
        for (state, want) in auth {
            let mut d = base();
            d.authentication_state = state;
            assert_eq!(gnss_integrity_json(&d)["authentication_state"], want);
        }
        let raim = [
            (GpsRaimState::GPS_RAIM_STATE_UNKNOWN, 0u8),
            (GpsRaimState::GPS_RAIM_STATE_DISABLED, 1),
            (GpsRaimState::GPS_RAIM_STATE_OK, 2),
            (GpsRaimState::GPS_RAIM_STATE_FAILED, 3),
        ];
        for (state, want) in raim {
            let mut d = base();
            d.raim_state = state;
            assert_eq!(gnss_integrity_json(&d)["raim_state"], want);
        }
    }

    #[test]
    fn system_error_bitflags_are_preserved() {
        let bits = [
            (
                GpsSystemErrorFlags::GPS_SYSTEM_ERROR_INCOMING_CORRECTIONS,
                1u32,
            ),
            (GpsSystemErrorFlags::GPS_SYSTEM_ERROR_CONFIGURATION, 2),
            (GpsSystemErrorFlags::GPS_SYSTEM_ERROR_SOFTWARE, 4),
            (GpsSystemErrorFlags::GPS_SYSTEM_ERROR_ANTENNA, 8),
            (GpsSystemErrorFlags::GPS_SYSTEM_ERROR_EVENT_CONGESTION, 16),
            (GpsSystemErrorFlags::GPS_SYSTEM_ERROR_CPU_OVERLOAD, 32),
            (GpsSystemErrorFlags::GPS_SYSTEM_ERROR_OUTPUT_CONGESTION, 64),
        ];
        for (flag, want) in bits {
            let mut d = base();
            d.system_errors = flag;
            assert_eq!(gnss_integrity_json(&d)["system_errors"], want);
        }
        let mut d = base();
        d.system_errors = GpsSystemErrorFlags::from_bits_retain(0x8000_0001);
        assert_eq!(gnss_integrity_json(&d)["system_errors"], 0x8000_0001u32);
    }
}

#[cfg(test)]
mod watchdog_tests {
    use super::link_stale;

    #[test]
    fn wired_link_still_uses_heartbeat_age() {
        assert!(!link_stale(0.3, 9.0, false, true));
        assert!(link_stale(5.1, 0.3, false, true));
    }

    #[test]
    fn ble_link_is_alive_while_any_valid_frame_arrives() {
        // 心跳丢了 6 秒但 ATTITUDE 还在到：BLE 不能据此断链重连。
        assert!(!link_stale(6.0, 0.2, true, true));
        // 连任意报文都没了 5 秒以上：该断。
        assert!(link_stale(f32::INFINITY, 5.2, true, true));
        // 建链宽限期内从未收到任何报文不算失效；过了宽限期才判。
        assert!(!link_stale(f32::INFINITY, f32::INFINITY, true, false));
        assert!(link_stale(f32::INFINITY, f32::INFINITY, true, true));
    }
}
