//! gcsd 命令行入口。逻辑在 lib.rs（Android 要求后端能编成库）。

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;

use gcsd::{RunConfig, init_tracing, run};

/// --version 同时给出编译期裁剪出的发行版，避免三档二进制只靠版本号分不清。
#[cfg(feature = "edition-extended")]
const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (edition: extended)");
#[cfg(all(not(feature = "edition-extended"), feature = "edition-standard"))]
const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (edition: standard)");
#[cfg(all(not(feature = "edition-extended"), not(feature = "edition-standard")))]
const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (edition: core)");

/// gcsd 命令行参数。
///
/// 真正的实现在 lib.rs 的 `run()` —— 桌面壳和 Android 复用同一份后端。
/// 这个文件只负责把命令行参数翻译成 [`RunConfig`]。
#[derive(Parser, Debug)]
#[command(name = "gcsd", version = VERSION, about = i18n::tr!("be.gcsd.main.about"))]
struct Args {
    /// 链路端点：tcp:HOST:PORT / udpin:ADDR / udpout:ADDR / serial:PORT:BAUD / file:path.tlog
    //
    // **默认必须是 auto，不能写死某个端口。**
    //
    // 踩过：这里原来是 `tcp:127.0.0.1:5760`。桌面壳启动 sidecar 时不传 --source，
    // 于是全新安装第一次打开就直奔 5760 —— 而 SITL 的 5760 只接受一个客户端，「目标
    // 计算机积极拒绝 (os error 10061)」就常驻在连接面板上，看起来像地面站坏了。
    // 同一台机器上 5762 明明是通的。
    //
    // auto 会走「用户的候选表 → 内置默认表」并发探测（见 open_link），
    // 并且优先试 last-link.txt 里上次成功的端点 —— 换端口、换飞机都不用手工改。
    #[arg(long, default_value = "auto")]
    source: String,

    /// HTTP/WS 监听地址
    #[arg(long, default_value = "127.0.0.1:8080")]
    listen: SocketAddr,

    /// 前端静态目录
    #[arg(long, default_value = "web/dist")]
    web: PathBuf,

    /// 访问 token（绑定非回环地址时必须给）
    #[arg(long)]
    token: Option<String>,

    /// 数据帧推送频率 Hz。
    ///
    /// **不给就用设置面板里存的值**（`<data-dir>/settings.json` 的 `push_hz`，缺省 20）。
    /// 设置页写着「改完要重启 gcsd 生效」，那启动时就必须真读一次这个文件 ——
    /// 之前只写不读，那个输入框改了没用（推送任务只认命令行默认值 20）。
    #[arg(long)]
    push_hz: Option<f32>,

    /// 断线重连间隔（秒）
    #[arg(long, default_value_t = 3.0)]
    reconnect_delay: f64,

    /// 日志分析目录（DataFlash .bin / tlog）
    #[arg(long)]
    log_dir: Option<PathBuf>,

    /// 录制 .tlog（地面站视角的原始 MAVLink 帧，QGC/MAVProxy 兼容）
    #[arg(long)]
    record_tlog: Option<PathBuf>,

    /// MCAP 录制输出路径（.mcap）。给了就录：10 Hz 落一帧遥测全量快照 + 链路状态。
    #[cfg(feature = "domain-recorder")]
    #[arg(long, value_name = "PATH")]
    record: Option<PathBuf>,

    /// 起 Foxglove Studio 的实时数据源（默认关闭）。例：127.0.0.1:8765
    #[cfg(feature = "domain-recorder")]
    #[arg(long, value_name = "ADDR")]
    foxglove_listen: Option<SocketAddr>,

    /// 关闭参数通道（默认开启：解析 pdef.xml 建索引，链路收到 PARAM_VALUE 就喂进去）
    #[arg(long)]
    no_params: bool,

    /// 自动探测时跳过本机串口枚举，只探 TCP / UDP 默认候选（SITL 探针用；避免插着的真飞控
    /// 在并发探测中比 SITL 先命中而占掉链路）。不影响手动指定的串口端点。
    #[arg(long)]
    no_serial: bool,

    ///
    /// 数据目录：providers.yaml / 瓦片缓存 / 日志 / 参数表都在它下面。
    ///
    /// **为什么要显式给**：所有 data 路径默认相对进程 cwd，而 cwd 取决于谁拉起
    /// gcsd —— 命令行、Tauri sidecar、计划任务各不相同。桌面壳的 sidecar cwd 是
    /// `desktop/`，于是它会去 `desktop/data/` 找 providers.yaml：找不到就整块
    /// 瓦片代理不启用，地图直接空。给一个显式目录，这一整类问题就没了。
    #[arg(long, value_name = "DIR", default_value = "data")]
    data_dir: PathBuf,

    /// 参数元数据 pdef.xml 路径（默认 <data-dir>/apm.pdef.xml，ArduPilot 官方参数文档）
    #[arg(long, value_name = "PATH")]
    pdef: Option<PathBuf>,

    ///
    /// PX4 参数表路径（默认 data/px4-parameters.xml）。
    ///
    /// 与 `--pdef` 是两套独立的文件，两份都加载、按固件选一份用。
    /// **QGC 用的也是同样的文件**（它缓存在 `<UserData>/ParameterFactMetaData.xml`）——
    /// PX4 固件不通过 MAVLink 发送参数元数据，所以这份文件是唯一来源。
    #[arg(long, value_name = "PATH")]
    px4_meta: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    init_tracing();

    // 安全闸门（docs/REVIEW.md 1.6）：绑定非回环必须给 token
    if !args.listen.ip().is_loopback() && args.token.is_none() {
        tracing::error!(
            "Binding to a non-loopback address {} requires --token (otherwise anyone on the same network can read and write the flight controller)",
            args.listen
        );
        std::process::exit(2);
    }

    // 推送频率：命令行显式给了就以它为准（现场临时调），否则读设置面板存的值。
    let push_hz = args.push_hz.unwrap_or_else(|| {
        server::settings::AppSettings::load(&args.data_dir.join("settings.json")).push_hz
    });

    run(RunConfig {
        source: args.source,
        listen: args.listen,
        web: args.web,
        token: args.token,
        push_hz,
        reconnect_delay: args.reconnect_delay,
        log_dir: args.log_dir,
        record_tlog: args.record_tlog,
        #[cfg(feature = "domain-recorder")]
        record: args.record,
        #[cfg(feature = "domain-recorder")]
        foxglove_listen: args.foxglove_listen,
        no_params: args.no_params,
        no_serial: args.no_serial,
        data_dir: args.data_dir,
        pdef: args.pdef,
        px4_meta: args.px4_meta,
    })
    .await
}
