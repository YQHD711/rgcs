//! rgcs 外壳的核心逻辑。
//!
//! **为什么要有 lib 目标**：Tauri 的 Android 构建要求 crate 有 `[lib]`
//! （Android 通过 JNI 加载 .so，没有 bin 的概念）。所以逻辑放这里，
//! `main.rs` 只是薄薄一层调用。

use std::sync::Mutex;

use tauri::Manager;
#[cfg(desktop)]
use tauri::RunEvent;

#[cfg(desktop)]
use std::io::{Read, Write};
#[cfg(desktop)]
use std::time::{Duration, Instant};
#[cfg(desktop)]
use tauri_plugin_shell::ShellExt;
#[cfg(desktop)]
use tauri_plugin_shell::process::CommandEvent;

/// 后端子进程句柄（仅桌面）。
///
/// 移动端后端同进程运行，这两个字段用不上——但结构体本身还要 manage 进 Tauri 状态，
/// 所以保留并用 allow(dead_code) 说明原因。
#[cfg_attr(mobile, allow(dead_code))]
pub struct Backend(Mutex<Option<BackendChild>>, u16);

#[cfg(desktop)]
type BackendChild = tauri_plugin_shell::process::CommandChild;
#[cfg(mobile)]
type BackendChild = ();

/// 移动端的前端产物：**编译期嵌进 .so，启动时释放到数据目录**。
///
/// 为什么非这样不可：
///   - Android 不允许 exec 随包二进制，所以没有 sidecar 能带着 web/dist 一起走；
///   - Tauri 的 bundle.resources 在移动端不会落到文件系统里；
///   - 而 gcsd 的静态服务只认一个目录（--web）。
///
/// 所以把产物塞进二进制，首次启动摊到「数据目录/web」。
/// 释放用版本戳判重：内容没变就不重写，避免每次冷启动写 1 MB 闪存。
/// 桌面端要在 gcsd 起来之前，把 `<data_dir>` 里那几份**只读元数据**放到位上。
///
/// ## 为什么这是必须的
///
/// 桌面分支把 data_dir 解析到 `app_data_dir()/data`（打包后 cwd 下没有仓库的 data/），
/// 而那个目录在首次安装时是空的。这三份文件缺任何一个，对应功能就**静默降级**：
///
/// | 文件 | 缺了会怎样 |
/// |---|---|
/// | `providers.yaml` | `TileStore::new` 失败 → `/tile/*` 全 404 → **地图整块空白** |
/// | `apm.pdef.xml` | `load_pdef_file` 失败 → **参数通道整个关闭** |
/// | `px4-parameters.xml` | PX4 上参数名/单位大面积对不上（ArduPilot 不受影响） |
///
/// 这三个坑是同一个原因：以前只有移动端调 `web_assets::ensure_*`（那个模块是
/// `#[cfg(mobile)]`），**桌面端根本没有这条路**。而且它们的失败都只是一条 warn ——
/// 用户看到的是「地图一片空白」「拉取不到参数」，跟配置缺失完全联想不到一起。
///
/// ## 判重
///
/// 按**长度**比。三份都是构建期产物，长度碰撞的概率可以忽略；
/// 而每次冷启动读 3 MB 逐字节比对是白花钱（pdef 有 1.6 MB）。
#[cfg(desktop)]
fn ensure_data_files_desktop(data_dir: &std::path::Path) -> std::io::Result<()> {
    const FILES: [(&str, &str); 3] = [
        ("providers.yaml", include_str!("../../data/providers.yaml")),
        ("apm.pdef.xml", include_str!("../../data/apm.pdef.xml")),
        (
            "px4-parameters.xml",
            include_str!("../../data/px4-parameters.xml"),
        ),
    ];
    std::fs::create_dir_all(data_dir)?;
    for (name, content) in FILES {
        let p = data_dir.join(name);
        let same = std::fs::metadata(&p).is_ok_and(|m| m.len() as usize == content.len());
        if same {
            continue;
        }
        std::fs::write(&p, content)?;
        println!("[tauri] extracted {name} ({} KB)", content.len() / 1024);
    }
    Ok(())
}

/// 按显示器的**逻辑宽度**算一个默认界面缩放。
///
/// 为什么需要：整套 UI 是按 11–12px 排的密集仪表盘，在 2560×1440 这种宽屏上
/// （Windows 缩放 100%）11px 就是 11 个物理像素，看着像针尖。
///
/// 为什么是「按屏宽线性缩放 + 封顶 1.25」而不是之前那张分档表（2560 → 1.5）：
/// 实测 1.5 倍在 2560 屏上**太大** —— 逻辑宽度只剩 1706，仪表盘本来并排的三栏
/// 被挤成两栏，信息密度反而下降。字号要「跟着屏走」，不是「越大越舒服」。
///
/// 基准：1920 宽的屏 = 100%。再宽就按比例放大，**封顶 125%**：
///   - 1920 → 1.00
///   - 2240 → 1.17
///   - 2560 → 1.25（封顶）
///   - 3440 → 1.25（封顶）
///     用户仍可在设置面板里手调（80%–200%），这里只管「首次启动」的默认值。
///
/// 为什么用 WebView2 的 ZoomFactor 而不是 CSS `zoom`：ZoomFactor 是布局缩放，
/// 它会同时抬高 `devicePixelRatio`，所以 hud/map/plot 这些 canvas 会按新 DPR
/// 重新分配 backing store —— **放大但不糊**。CSS zoom 只合成缩放位图，HUD 会糊。
///
/// **两个平台都要有**：`set_ui_zoom` 在移动端也注册（前端同一份代码会调它），
/// 把 `#[cfg(desktop)]` 放在函数体内而不是函数上——否则 Android 构建时
/// `set_ui_zoom` 找不到这个函数，报 E0425（实测就是打包 APK 时才炸）。
fn default_ui_zoom(win: &tauri::WebviewWindow) -> f64 {
    #[cfg(desktop)]
    {
        let Some(mon) = win.current_monitor().ok().flatten() else {
            return 1.0;
        };
        let sf = mon.scale_factor().max(0.5);
        let logical_w = f64::from(mon.size().width) / sf;
        (logical_w / 1920.0).clamp(1.0, 1.25)
    }
    #[cfg(mobile)]
    {
        // 手机/iPad 上没有"大屏字太小"的问题，保持 100%
        let _ = win;
        1.0
    }
}

/// 前端设置里的「界面缩放」走这条命令（设置面板可调，存 localStorage）。
///
/// 传 0 = 回到「按屏幕自动」。
#[tauri::command]
fn set_ui_zoom(window: tauri::WebviewWindow, zoom: f64) -> Result<f64, String> {
    let z = if zoom <= 0.0 {
        default_ui_zoom(&window)
    } else {
        zoom.clamp(0.5, 3.0)
    };
    window.set_zoom(z).map_err(|e| e.to_string())?;
    Ok(z)
}

#[cfg(mobile)]
mod web_assets {
    use include_dir::{Dir, include_dir};
    use std::path::Path;

    static WEB: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../web/dist");

    /// 版本戳：结构或内容一变就换，确保旧释放结果会被覆盖。
    ///
    /// 为什么带 v2：第一版只用 `files().count()`（只数顶层），assets/ 子目录当时没写进磁盘，
    /// 而戳没变 → 老机器上永远不重写。加个代数前缀让它们强制刷新一次。
    fn stamp() -> String {
        format!("v2-{}-{}", env!("CARGO_PKG_VERSION"), WEB.files().count())
    }

    /// **必须递归**：`Dir::files()` 只给当前层的直接文件，
    /// 第一版就是用它，结果 assets/ 下的 js/css 一个都没落盘，页面白屏、请求全是 404。
    fn write_dir(dir: &Dir<'_>, dest: &Path) -> std::io::Result<()> {
        use include_dir::DirEntry;
        for entry in dir.entries() {
            match entry {
                DirEntry::File(f) => {
                    let path = dest.join(f.path());
                    // sourcemap 在 Android 上用不上（前端生产构建默认不产出，这里再兜一层）
                    if path.extension().is_some_and(|e| e == "map") {
                        continue;
                    }
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(&path, f.contents())?;
                }
                DirEntry::Dir(sub) => write_dir(sub, dest)?,
            }
        }
        Ok(())
    }

    /// 参数元数据（pdef / PX4 参数表）：**没有它 gcsd 直接关掉参数通道**。
    ///
    /// 原文是「参数元数据加载失败，参数通道关闭（遥测不受影响）」——
    /// 手机上表现为「飞控连上了、HUD 在动，但参数面板一片空白」。
    /// 两份加起来约 3 MB，release 里进 .so，换掉一个不可用的功能是划算的。
    pub fn ensure_params(data_dir: &Path) -> std::io::Result<()> {
        static PDEF: &str = include_str!("../../data/apm.pdef.xml");
        static PX4: &str = include_str!("../../data/px4-parameters.xml");
        write_if_changed(&data_dir.join("apm.pdef.xml"), PDEF)?;
        write_if_changed(&data_dir.join("px4-parameters.xml"), PX4)?;
        Ok(())
    }

    /// 内容不同才写：这两份文件 3 MB，没必要每次启动都重刷闪存。
    fn write_if_changed(path: &Path, content: &str) -> std::io::Result<()> {
        if let Ok(old) = std::fs::read_to_string(path)
            && old.len() == content.len()
        {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, content)
    }

    /// 瓦片代理要读 <data_dir>/providers.yaml，移动端没有 data/ 目录树，
    /// 就把仓库里那份编进 .so 释放一次（10 KB，代价可忽略）。
    /// 不释放的话 gcsd 只会打一条 warn，**地图整块空白**、/tile/* 全 404。
    pub fn ensure_providers(data_dir: &Path) -> std::io::Result<()> {
        static YAML: &str = include_str!("../../data/providers.yaml");
        let p = data_dir.join("providers.yaml");
        let need = match std::fs::read_to_string(&p) {
            Ok(old) => old != YAML,
            Err(_) => true,
        };
        if need {
            std::fs::create_dir_all(data_dir)?;
            std::fs::write(&p, YAML)?;
        }
        Ok(())
    }

    /// **每次启动都重写**，不做「内容没变就跳过」。
    ///
    /// 之前用「crate 版本 + 文件数」当指纹，结果是：改了前端内容但文件数不变
    /// （index.html / sw.js / 一个 js / 一个 css —— 永远是 4 个），指纹不变 →
    /// 手机上一直跑旧页面，**改了 UI 却看不到任何变化**。
    /// 全部资源约 1 MB，冷启动写一次十几毫秒，为这点时间换确定性是划算的。
    pub fn unpack(dest: &Path) -> std::io::Result<()> {
        let marker = dest.join(".web-stamp");
        std::fs::create_dir_all(dest)?;
        write_dir(&WEB, dest)?;
        std::fs::write(&marker, stamp())?;
        Ok(())
    }
}

/// 请后端起收尾流程（仅桌面）。
#[cfg(desktop)]
fn request_shutdown(port: u16) -> bool {
    let Ok(addr) = format!("127.0.0.1:{port}").parse() else {
        return false;
    };
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
    let req = concat!(
        "POST /shutdown HTTP/1.1\r\n",
        "Host: 127.0.0.1\r\n",
        "Content-Length: 0\r\n",
        "Connection: close\r\n\r\n"
    );
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 128];
    let _ = s.read(&mut buf);
    true
}

/// 壳层内部端口。
///
/// **故意避开 8080 / 8000 / 3000 / 5000 这类常用端口**：手机或 PC 上它们经常被
/// 别的服务占着，而 gcsd 绑定失败的表现是「界面空白 / 一直 disconnected」，
/// 现场很难联想到端口冲突。47823 在用户端口段里没有常见分配。
/// 改了这里，`tauri.android.conf.json` 的 windows[0].url 也要同步。
pub(crate) const SHELL_PORT: u16 = 47823;

/// 启动外壳。桌面与移动端共用。
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let port: u16 = std::env::var("RGCS_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(SHELL_PORT);

    let builder = tauri::Builder::default();
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_shell::init());

    let app = builder
        // 前端（http://127.0.0.1 这个远程源）要能调用 set_ui_zoom：
        // 权限由 tauri.conf.json 的 dangerousRemoteDomainIpcAccess 放行。
        .invoke_handler(tauri::generate_handler![set_ui_zoom])
        .manage(Backend(Mutex::new(None), port))
        .setup(move |app| {
            #[cfg(desktop)]
            {
                let handle = app.handle().clone();
                //
                // **必须显式传 `--web` 的绝对路径。**
                //
                // gcsd 的默认值是相对路径 `web/dist`，它相对的是 **gcsd 进程的 cwd**——
                // 而 sidecar 的 cwd 是 desktop/ 目录，于是它去找 `desktop/web/dist`，
                // 那里什么都没有，Tauri 窗口拿到 HTTP 404「找不到此 127.0.0.1 页」。
                //
                // 开发模式下仓库根就是 `desktop/..`；打包后资源被复制到 Tauri 的
                // resource 目录（见 tauri.conf.json 的 bundle.resources）。
                let web_dir = std::env::var("RGCS_WEB_DIR").ok().or_else(|| {
                    for cand in ["../web/dist", "web/dist"] {
                        if let Ok(abs) = std::fs::canonicalize(cand)
                            && abs.is_dir()
                        {
                            return Some(abs.to_string_lossy().to_string());
                        }
                    }
                    app.path()
                        .resolve("web", tauri::path::BaseDirectory::Resource)
                        .ok()
                        .filter(|p| p.is_dir())
                        .map(|p| p.to_string_lossy().to_string())
                });

                //
                // **数据目录也必须显式传。**
                //
                // gcsd 里所有 data 路径（providers.yaml / tiles 缓存 / 日志 / 参数表）
                // 原本都相对进程 cwd，而 sidecar 的 cwd 是 `desktop/`：于是它去
                // `desktop/data/` 找 providers.yaml —— 找不到就整块瓦片代理不启用，
                // 地图直接空白；瓦片缓存也落在另一个目录，跟命令行版互不相干。
                //
                // 解析顺序：环境变量 > 仓库根的 data/（开发模式，与命令行版共享同一份
                // 缓存）> 用户数据目录（打包后）。
                let data_dir = std::env::var("RGCS_DATA_DIR").ok().or_else(|| {
                    for cand in ["../data", "data"] {
                        if let Ok(abs) = std::fs::canonicalize(cand)
                            && abs.join("providers.yaml").is_file()
                        {
                            return Some(abs.to_string_lossy().to_string());
                        }
                    }
                    app.path()
                        .app_data_dir()
                        .ok()
                        .map(|p| p.join("data").to_string_lossy().to_string())
                });

                //
                // **端口被占用时先请旧后端退场。**
                //
                // 升级安装（NSIS 用 taskkill 结束本体）之后，sidecar `gcsd.exe` 可能还活着：
                // 新实例再 spawn 一个 gcsd 会 bind 失败直接退出，于是窗口永远停在
                // `tauri.localhost` —— 一个纯空白页，用户完全看不出发生了什么。
                //
                // 这里先探一下端口：有人应就发 POST /shutdown（那是 gcsd 自己提供的收尾入口，
                // 会正常落盘 mcap/tlog），再最多等 3 秒把端口让出来。
                //
                // 注意只在**端口已通**时才这么做：如果什么都没在跑，这次探测就是一次
                // 立刻失败的 connect，不增加启动延迟。
                if let Ok(addr) = format!("127.0.0.1:{port}").parse()
                    && std::net::TcpStream::connect_timeout(
                        &addr,
                        std::time::Duration::from_millis(300),
                    )
                    .is_ok()
                {
                    println!("[tauri] port {port} is still occupied by an old backend; asking it to shut down first");
                    let _ = request_shutdown(port);
                    for _ in 0..30 {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        if std::net::TcpStream::connect_timeout(
                            &addr,
                            std::time::Duration::from_millis(80),
                        )
                        .is_err()
                        {
                            break;
                        }
                    }
                }

                let mut cmd = app
                    .shell()
                    .sidecar("gcsd")?
                    .args(["--listen", &format!("127.0.0.1:{port}")]);
                if let Some(dir) = &data_dir {
                    // 顺序不能反：先保证 providers.yaml 在位，再让 gcsd 接手。
                    // 反过来的话 gcsd 启动那一刻读不到配置，瓦片代理就永久关闭了
                    // （TileStore 只在启动时建一次，没有热重载）。
                    if let Err(e) = ensure_data_files_desktop(std::path::Path::new(dir)) {
                        eprintln!("[tauri] failed to extract read-only metadata: {e} (the map will be blank and parameters unavailable)");
                    }
                    println!("[tauri] data directory {dir}");
                    cmd = cmd.args(["--data-dir", dir]);
                }
                if let Some(dir) = web_dir {
                    cmd = cmd.args(["--web", &dir]);
                } else {
                    eprintln!("[tauri] web/dist not found; the UI will return 404");
                }
                let (mut rx, child) = cmd.spawn()?;
                app.state::<Backend>()
                    .0
                    .lock()
                    .expect("lock")
                    .replace(child);

                tauri::async_runtime::spawn(async move {
                    // 只设一次：页面每次重载都会再进这个分支，反复设会把用户在
                    // 设置面板里调好的值冲掉。
                    let mut zoom_done = false;
                    while let Some(ev) = rx.recv().await {
                        match ev {
                            CommandEvent::Stdout(bytes) => {
                                let line = String::from_utf8_lossy(&bytes);
                                println!("[gcsd] {line}");
                                if line.contains("HTTP/WS")
                                    && let Some(win) = handle.get_webview_window("main")
                                {
                                    if !zoom_done {
                                        zoom_done = true;
                                        let z = default_ui_zoom(&win);
                                        if (z - 1.0).abs() > 0.01 {
                                            match win.set_zoom(z) {
                                                Ok(()) => println!("[tauri] UI zoom {z:.2} (automatic, from screen width)"),
                                                Err(e) => eprintln!("[tauri] failed to set UI zoom: {e}"),
                                            }
                                        }
                                    }
                                    let _ = win.navigate(
                                        format!("http://127.0.0.1:{port}").parse().expect("url"),
                                    );
                                }
                            }
                            CommandEvent::Stderr(bytes) => {
                                eprintln!("[gcsd] {}", String::from_utf8_lossy(&bytes));
                            }
                            CommandEvent::Terminated(payload) => {
                                eprintln!("[gcsd] exited code={:?}", payload.code);
                            }
                            _ => {}
                        }
                    }
                });
            }
            #[cfg(mobile)]
            {
                // 移动端不能 exec 二进制，后端**同进程**跑。
                // 用独立线程 + 自己的 runtime：gcsd::run 是长驻的，会一直 await serve，
                // 不能占用 Tauri 主线程。
                let data_dir = app
                    .path()
                    .app_data_dir()
                    .unwrap_or_else(|_| std::path::PathBuf::from("."));
                let _ = std::fs::create_dir_all(&data_dir);
                // 前端产物编在 .so 里，先摊到磁盘：gcsd 的 --web 只认目录
                let web_dir = data_dir.join("web");
                if let Err(e) = web_assets::unpack(&web_dir) {
                    eprintln!("[mobile] failed to extract frontend assets: {e} (the UI will return 404)");
                }
                // 瓦片代理的 provider 表：缺了它地图就是一片空白
                if let Err(e) = web_assets::ensure_providers(&data_dir) {
                    eprintln!("[mobile] failed to extract providers.yaml: {e} (the map will be blank)");
                }
                // 参数元数据：缺了它 gcsd 会关掉整个参数通道
                if let Err(e) = web_assets::ensure_params(&data_dir) {
                    eprintln!("[mobile] failed to extract parameter metadata: {e} (the parameter panel will be blank)");
                }
                let cfg = gcsd::RunConfig {
                    source: std::env::var("RGCS_SOURCE")
                        .unwrap_or_else(|_| "udpin:0.0.0.0:14550".to_string()),
                    listen: format!("127.0.0.1:{port}").parse()?,
                    web: web_dir,
                    token: None,
                    push_hz: 20.0,
                    reconnect_delay: 3.0,
                    log_dir: Some(data_dir.join("logs")),
                    record_tlog: None,
                    // 仅拓展版（domain-recorder 域）存在这两个字段；core/standard 档整个字段不参与初始化。
                    #[cfg(feature = "domain-recorder")]
                    record: None,
                    #[cfg(feature = "domain-recorder")]
                    foxglove_listen: None,
                    // pdef 在移动端需要有地方放；先允许缺失（遥测不受影响）
                    no_params: std::env::var("RGCS_NO_PARAMS").is_ok(),
                    // Android 上没有 SITL 探针的 --no-serial 需求：默认枚举本机串口行为与桌面端一致。
                    no_serial: false,
                    // 数据目录：Android 上就是 app_data_dir 下面（tiles / logs / pdef 都在里头）
                    data_dir: data_dir.clone(),
                    // None = 用 <data_dir>/apm.pdef.xml
                    pdef: None,
                    px4_meta: None,
                };
                std::thread::spawn(move || {
                    let rt = match tokio::runtime::Builder::new_multi_thread()
                        .enable_all()
                        .build()
                    {
                        Ok(rt) => rt,
                        Err(e) => {
                            eprintln!("[mobile] cannot create the tokio runtime: {e}");
                            return;
                        }
                    };
                    // **不再做运行时导航。**
                    //
                    // 网页的初始地址由 tauri.android.conf.json 的 `app.windows[0].url`
                    // 直接设成 http://127.0.0.1:<port>（WebviewUrl::External 分支），
                    // webview 创建时就加载本机页面。
                    //
                    // 之前用 navigate()/location.replace() 的做法全部失败：
                    // Android 的 WebViewClient 会拦掉页面脚本发起的跨 scheme 跳转；
                    // 而 loadUrl 那条路在实测里页面最终仍停在 http://tauri.localhost，
                    // 于是页面里的 ws/瓦片请求全打到 tauri 的协议处理器上 —— 表现为
                    // 「界面能显示、但永远 disconnected、地图一片黑」。别再试回去。
                    if let Err(e) = rt.block_on(gcsd::run(cfg)) {
                        eprintln!("[mobile] backend exited: {e}");
                    }
                });

                // **等端口就绪再返回 setup**：webview 是在 setup 之后创建的，
                // 它的初始地址已经写死成 http://127.0.0.1:SHELL_PORT（tauri.android.conf.json）。
                // 如果 gcsd 还没 bind 完，首次加载会拿到 ERR_CONNECTION_REFUSED，
                // 而失败的页面不会自己重试 —— 界面就停在错误页上了。
                // 实测 gcsd 启动到 bind 通常 < 300 ms，这里的等待几乎看不出来。
                let addr: std::net::SocketAddr = format!("127.0.0.1:{port}").parse()?;
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
                while std::time::Instant::now() < deadline {
                    if std::net::TcpStream::connect_timeout(
                        &addr,
                        std::time::Duration::from_millis(80),
                    )
                    .is_ok()
                    {
                        println!("[mobile] backend ready: http://{addr}");
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(30));
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build the Tauri app");

    app.run(|app_handle, event| {
        #[cfg(desktop)]
        if let RunEvent::ExitRequested { .. } = event {
            let Some(state) = app_handle.try_state::<Backend>() else {
                return;
            };
            let port = state.1;
            let child = state.0.lock().expect("lock").take();
            let asked = request_shutdown(port);
            println!(
                "[desktop] requested backend shutdown ({})",
                if asked { "delivered" } else { "not delivered" }
            );
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
                if std::net::TcpStream::connect_timeout(
                    &format!("127.0.0.1:{port}").parse().expect("addr"),
                    Duration::from_millis(100),
                )
                .is_err()
                {
                    println!("[desktop] backend exited on its own");
                    return;
                }
            }
            if let Some(child) = child {
                println!("[desktop] backend did not exit within 5 seconds; killing it");
                let _ = child.kill();
            }
        }
        #[cfg(mobile)]
        let _ = (&app_handle, &event);
    });
}
