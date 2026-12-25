//! 瓦片代理：并发抓取 + 磁盘缓存 + 优先级调度。
//!
//! ## 为什么搬到后端
//!
//! 浏览器里做这件事有三个绕不开的坑，全是平台限制而不是实现问题：
//!
//! 1. **CORS**：第三方瓦片服务器不给 `Access-Control-Allow-Origin`，前端只能拿到
//!    opaque response —— 能显示、能塞进 CacheStorage，但**读不出字节**，
//!    没法自己组织缓存、没法统计、没法判断是不是真的拿到了图。
//! 2. **持久化不可控**：CacheStorage 属浏览器配额，用户清一次浏览器数据就没了，
//!    程序层面拿不到「保证不丢」的手段。
//! 3. **并发与优先级受制于 HTTP 连接池**：同一域名 6 条连接，跨域瓦片的调度权在
//!    浏览器手里，我们没法说「先下屏幕中间那几张」。
//!
//! 放到 gcsd 里就没有这些限制：tokio 并发抓取、优先级自己排、缓存落磁盘、
//! 关掉程序也还在。前端只跟 `127.0.0.1` 打交道。
//!
//! ## 接口
//!
//! ```text
//! GET  /tile/{provider}/{z}/{x}/{y}[?ov=1]   取一张瓦片（命中磁盘直接回）
//! POST /tiles/prefetch                       {provider,z,tiles:[[x,y,pri],...]}
//! GET  /tiles/stats                          按来源/等级统计
//! POST /tiles/clear                          清空磁盘缓存
//! POST /tiles/refresh                        把所有瓦片标成过期（下次访问后台重下）
//! ```
//!
//! ## 缓存布局
//!
//! `data/tiles/<provider>/<z>/<x>/<y>.<ext>`，`ext` 取自上游 URL 的扩展名
//! （png / jpg / webp），用来回 `Content-Type`。叠加层（`?ov=1`）落 `y.ro.<ext>`。
//!
//! 这个布局天然满足「按来源 × 分辨率 × 区域」：目录层级就是这三个维度，
//! 清某个源、清某个等级都只是删一棵子树。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use axum::body::Body;
use axum::extract::{Path as AxPath, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use tokio::sync::{Semaphore, mpsc};
use tracing::{debug, info, warn};

/// 同时允许的下载数。
///
/// 16 是「比浏览器同域 6 条高、又不会把上游打疼」的位置：一屏 40 张瓦片，
/// 16 路并发大约 3 轮就能铺满，而 40 路并发会被 CDN 限速甚至返回 429。
const MAX_CONCURRENT_FETCH: usize = 16;

/// 磁盘缓存的保鲜期。过了就「先给旧图、后台再下新的」。
const TTL: Duration = Duration::from_secs(14 * 24 * 3600);

/// 清空缓存时先移到这个子目录（`data/tiles/.trash`）。
/// 以点开头，所以 scan_stats 会跳过它，界面上的统计不含回收站。
const TRASH_DIR: &str = ".trash";

/// 一张瓦片的大小上限。瓦片正常几 KB 到几十 KB，给到 4 MB 是防错误页/攻击。
const MAX_TILE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct TileOptions {
    /// `data/providers.yaml`（与前端读的是同一份，避免两套真值）
    pub providers_yaml: PathBuf,
    /// 缓存根目录，通常是 `data/tiles`
    pub root: PathBuf,
}

#[derive(Debug, Clone, Default)]
struct Provider {
    /// 上游模板，含 `{z}/{x}/{y}` 或 `{quadkey}`，可能含 `{1-4}` 子域范围
    template: String,
    /// 叠加层模板（混合图）
    overlay: Option<String>,
    tile_scheme: String,
    offline_download: bool,
    /// 该源实际提供的最高级别。
    ///
    /// 高德卫星只到 **18**：19 级会返回一张 200 的 PNG，上面印着
    /// 「此区域无卫星图」。那不是错误码，不看 z 上限就会在界面上铺一片灰块。
    max_zoom: u8,
}

#[derive(Default)]
struct Counters {
    hits: AtomicU64,
    misses: AtomicU64,
    fetched: AtomicU64,
    failed: AtomicU64,
    /// 上游回了「此处无数据」占位图的次数（这些瓦片**不会**落盘）
    blank: AtomicU64,
    prefetch_requests: AtomicU64,
    prefetched: AtomicU64,
}

/// 回源的产物：要么是一张可用的图，要么是上游承认「这地方没数据」。
enum TilePayload {
    Data(Vec<u8>, String),
    Blank,
}

pub struct TileStore {
    providers: HashMap<String, Provider>,
    root: PathBuf,
    ///
    /// 共享的 HTTP agent：**必须复用**。
    ///
    /// 一开始每张瓦片都 new 一个 Agent，等于每张都重做 TCP + TLS 握手：
    /// 实测首张 8.5 秒，一屏 40 张就是几十秒。ureq 的 Agent 内部带连接池
    /// （内部是 Arc，clone 很便宜），复用之后同一域名的后续请求直接走已有连接。
    agent: ureq::Agent,
    /// 手动刷新标记：比它旧的文件视为过期
    epoch: PathBuf,
    sem: Arc<Semaphore>,
    counters: Arc<Counters>,
    prefetch_tx: mpsc::Sender<PrefetchJob>,
    subdomain: AtomicU64,
}

pub struct PrefetchJob {
    provider: String,
    z: u32,
    /// (x, y, priority)，priority 越小越急
    tiles: Vec<(u32, u32, u32)>,
}

impl TileStore {
    /// 建店。provider 表读不懂时**不报错**：瓦片功能关闭，其余功能照常。
    /// 理由和参数元数据一样——一份可选的地图配置不该让地面站起不来。
    pub fn new(opts: TileOptions) -> Result<(Arc<Self>, mpsc::Receiver<PrefetchJob>), String> {
        let text = std::fs::read_to_string(&opts.providers_yaml).map_err(|e| {
            i18n::tr!(
                "be.srv_http.tiles.read_providers_failed",
                "path" => opts.providers_yaml.display(),
                "error" => e
            )
        })?;
        let providers = parse_providers(&text);
        if providers.is_empty() {
            return Err(i18n::tr!(
                "be.srv_http.tiles.no_providers",
                "path" => opts.providers_yaml.display()
            ));
        }
        std::fs::create_dir_all(&opts.root).map_err(|e| {
            i18n::tr!(
                "be.srv_http.tiles.create_cache_dir_failed",
                "path" => opts.root.display(),
                "error" => e
            )
        })?;

        // 一个 Agent 管所有上游：连接池 + 统一的超时策略。
        // 瓦片是小文件，超时给 12 秒——够慢网，又不至于让一张坏瓦片卡住整条流水线。
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(12)))
            .build()
            .into();

        let (prefetch_tx, prefetch_rx) = mpsc::channel::<PrefetchJob>(8);
        let store = Arc::new(Self {
            providers,
            agent,
            root: opts.root.clone(),
            epoch: opts.root.join(".epoch"),
            sem: Arc::new(Semaphore::new(MAX_CONCURRENT_FETCH)),
            counters: Arc::new(Counters::default()),
            prefetch_tx,
            subdomain: AtomicU64::new(0),
        });
        Ok((store, prefetch_rx))
    }

    pub fn provider_ids(&self) -> Vec<String> {
        self.providers.keys().cloned().collect()
    }
}

// ============================================================================
// provider 表
// ============================================================================

/// 解析 `data/providers.yaml` 的**极小子集**：只要 `id` / `url_template` /
/// `overlay_template` / `tile_scheme` 四个字段。
///
/// 为什么手写而不引 YAML 库：这个文件结构固定（列表 + 标量 + 折叠块），引一个库
/// 要多背一份依赖和一套错误语义，而解析失败的表现只是「瓦片不可用」。
/// **前端 providers.ts 也有一套同样的解析** —— 两边读的是同一个文件，所以没有
/// 两套数据；改字段时两边都要动（字段集合就这四个）。
fn parse_providers(text: &str) -> HashMap<String, Provider> {
    let mut out = HashMap::new();
    let mut cur_id: Option<String> = None;
    let mut cur = Provider::default();

    fn flush(id: &Option<String>, cur: &Provider, out: &mut HashMap<String, Provider>) {
        if let Some(id) = id
            && !cur.template.is_empty()
        {
            let mut p = cur.clone();
            // 没写 max_zoom 的源按 19 处理（多数源到 19）
            if p.max_zoom == 0 {
                p.max_zoom = 19;
            }
            out.insert(id.clone(), p);
        }
    }

    for raw in text.lines() {
        let t = raw.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some(rest) = t.strip_prefix("- ") {
            flush(&cur_id, &cur, &mut out);
            cur_id = None;
            cur = Provider::default();
            if let Some(v) = value_of(rest, "id") {
                cur_id = Some(v);
            }
            continue;
        }
        if let Some(v) = value_of(t, "url_template") {
            cur.template = v;
        } else if let Some(v) = value_of(t, "overlay_template") {
            cur.overlay = Some(v);
        } else if let Some(v) = value_of(t, "tile_scheme") {
            cur.tile_scheme = v;
        } else if let Some(v) = value_of(t, "offline_download") {
            cur.offline_download = v == "true";
        } else if let Some(v) = value_of(t, "max_zoom") {
            if let Ok(n) = v.parse::<u8>() {
                cur.max_zoom = n;
            }
        }
    }
    flush(&cur_id, &cur, &mut out);
    out
}

fn value_of(line: &str, key: &str) -> Option<String> {
    let rest = line.strip_prefix(key)?.strip_prefix(':')?;
    let v = rest.trim();
    if v.is_empty() {
        return None;
    }
    Some(v.to_string())
}

// ============================================================================
// 模板填充与路径
// ============================================================================

/// 必应的 quadkey：把 (z,x,y) 逐位编码成一串 0-3。
fn quadkey(z: u32, x: u32, y: u32) -> String {
    let mut s = String::with_capacity(z as usize);
    for i in (1..=z).rev() {
        let mask = 1u32 << (i - 1);
        let mut d = 0u32;
        if x & mask != 0 {
            d += 1;
        }
        if y & mask != 0 {
            d += 2;
        }
        s.push(std::char::from_digit(d, 10).unwrap_or('0'));
    }
    s
}

/// 填模板。**tms 翻转与 quadkey 都收在这里** —— 前端只交标准 xyz。
///
/// 这样坐标系差异只存在于后端一处：前端不再需要知道某个源是 tms 还是 quadkey，
/// 也就不可能出现「前端按 tms 翻了一次、后端又翻一次」的双重翻转。
fn fill_template(template: &str, p: &Provider, z: u32, x: u32, y: u32, sub: u64) -> String {
    let u = expand_subdomains(template, sub);
    if u.contains("{quadkey}") {
        return u.replace("{quadkey}", &quadkey(z, x, y));
    }
    let ty = if p.tile_scheme == "tms" {
        (1u32 << z).wrapping_sub(1).wrapping_sub(y)
    } else {
        y
    };
    u.replace("{z}", &z.to_string())
        .replace("{x}", &x.to_string())
        .replace("{y}", &ty.to_string())
}

/// `{1-4}` 展开。这里用**轮转**而不是哈希：后端缓存键是 (provider,z,x,y)，
/// 与选哪个子域无关，所以不需要 URL 稳定，轮转能把请求更均匀摊到镜像上。
fn expand_subdomains(template: &str, seed: u64) -> String {
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::with_capacity(template.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{'
            && let Some(off) = chars[i..].iter().position(|c| *c == '}')
        {
            let end = i + off;
            let inner: String = chars[i + 1..end].iter().collect();
            if let Some((lo_s, hi_s)) = inner.split_once('-')
                && let (Ok(lo), Ok(hi)) = (lo_s.parse::<u64>(), hi_s.parse::<u64>())
                && hi >= lo
            {
                let n = hi - lo + 1;
                out.push_str(&(lo + seed % n).to_string());
                i = end + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// 上游 URL 的扩展名决定落盘后缀与 Content-Type。认不出来按 png ——
/// 猜错的代价只是多一层解码，不会是黑屏。
fn ext_of(url: &str) -> &'static str {
    let path = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    if path.ends_with(".jpg") || path.ends_with(".jpeg") {
        "jpg"
    } else if path.ends_with(".webp") {
        "webp"
    } else {
        "png"
    }
}

fn content_type(ext: &str) -> &'static str {
    match ext {
        "jpg" => "image/jpeg",
        "webp" => "image/webp",
        _ => "image/png",
    }
}
// ============================================================================
// 磁盘缓存
// ============================================================================

/// 一张瓦片在磁盘上的位置：`<root>/<provider>/<z>/<x>/<y>[.ro].<ext>`。
fn tile_path(root: &Path, provider: &str, z: u32, x: u32, y: u32, overlay: bool) -> PathBuf {
    let name = if overlay {
        format!("{y}.ro.png")
    } else {
        format!("{y}.png")
    };
    root.join(provider)
        .join(z.to_string())
        .join(x.to_string())
        .join(name)
}

/// 找一张已缓存的瓦片。扩展名不确定（要按上游 URL 决定），所以按已知后缀试。
fn find_cached(
    root: &Path,
    provider: &str,
    z: u32,
    x: u32,
    y: u32,
    overlay: bool,
) -> Option<PathBuf> {
    let dir = root.join(provider).join(z.to_string()).join(x.to_string());
    for ext in ["png", "jpg", "webp"] {
        let name = if overlay {
            format!("{y}.ro.{ext}")
        } else {
            format!("{y}.{ext}")
        };
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// 「此处无数据」标记文件的路径：与瓦片同目录，后缀 `.empty`。
///
/// 内容为 0 字节，只用来表示「这张瓦片上游明确回了占位图」。
/// 没有它的话，每一屏都要重新回源问一遍那些永远不会有数据的格子。
fn blank_path(root: &Path, provider: &str, z: u32, x: u32, y: u32, overlay: bool) -> PathBuf {
    let name = if overlay {
        format!("{y}.ro.empty")
    } else {
        format!("{y}.empty")
    };
    root.join(provider)
        .join(z.to_string())
        .join(x.to_string())
        .join(name)
}

/// 判定「这是一张无数据占位图」。
///
/// ## 为什么需要
///
/// 上游对没有覆盖的区域**不返回 404**，而是回 200 + 一张灰底白字的
/// `Map data not yet available`。把它当正常瓦片存下来有两个后果：
///   1. 界面上是一片灰块（而不是「用上一级放大」）；
///   2. **永久缓存** —— 命中磁盘就不再回源，那张灰块永远在那儿。
///
/// ## 判据（实测对照，见 docs/PITFALLS.md E11）
///
/// 缩到 32×32、按 4 bit/通道量化后统计：**主色占比 ≥ 90% 且 色数 ≤ 6**。
///
/// | 样本 | 主色占比 | 量化色数 | 命中 |
/// |---|---|---|---|
/// | Esri 占位图（z19 无数据） | 94.3% | 3 | ✔ |
/// | Esri 纯色深蓝（z19 无数据） | 100% | 1 | ✔ |
/// | 城区卫星图 | 16.3% | 96 | ✘ |
/// | 海面卫星图 | 29.2% | 97 | ✘ |
/// | 高德路网（白底为主） | 76.2% | 25 | ✘ |
/// | OSM 标准样式 | 33.0% | 34 | ✘ |
///
/// 真实地图瓦片哪怕是大片海面也有近百种量化色，阈值留了很大余量。
fn looks_blank(bytes: &[u8]) -> bool {
    // 先按字节大小挡一道：占位图只有 2–3 KB，真实瓦片通常 8 KB 以上。
    // **只是快速路径**，不能单独用它判定（低缩放的纯色海面瓦片也可以很小）。
    let Ok(img) = image::load_from_memory(bytes) else {
        // 解不开的图（格式不认识）不判为占位：宁可显示一张怪图，也不要
        // 把正常瓦片误判掉之后无限回源。
        return false;
    };
    let small = img.thumbnail_exact(32, 32).to_rgb8();
    let mut hist: HashMap<u16, u32> = HashMap::with_capacity(64);
    for p in small.pixels() {
        let key = (u16::from(p[0] >> 4) << 8) | (u16::from(p[1] >> 4) << 4) | u16::from(p[2] >> 4);
        *hist.entry(key).or_default() += 1;
    }
    let total = 32u32 * 32;
    let top = hist.values().copied().max().unwrap_or(0);
    top * 100 >= total * 90 && hist.len() <= 6
}

fn is_stale(path: &Path, epoch: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return true;
    };
    let Ok(mtime) = meta.modified() else {
        return true;
    };
    // 手动「更新瓦片」会把 .epoch 的 mtime 刷新，比它旧的文件都算过期
    if let Ok(ep) = std::fs::metadata(epoch)
        && let Ok(ep_t) = ep.modified()
        && mtime < ep_t
    {
        return true;
    }
    match SystemTime::now().duration_since(mtime) {
        Ok(age) => age > TTL,
        // 文件时间在未来（时钟跳变）：当作新鲜，别把整库判成过期
        Err(_) => false,
    }
}

// ============================================================================
// 下载
// ============================================================================

/// 一次瓦片下载请求的全部输入。
///
/// 原来是一串位置参数（9 个）：z/x/y 与 overlay/sub 挨着传，两个调用点
/// （前台 miss 回源、后台预取）各自拼一遍，改一处忘一处不会报错，只会静默拼错坐标。
struct FetchReq<'a> {
    agent: &'a ureq::Agent,
    root: &'a Path,
    provider_id: &'a str,
    p: &'a Provider,
    z: u32,
    x: u32,
    y: u32,
    overlay: bool,
    sub: u64,
}

/// 一次回源的结果。
enum Fetched {
    /// 正常瓦片，已落盘
    Tile(PathBuf),
    /// 上游有应答，但内容是「这地方没有数据」的占位图（已写 `.empty` 标记）
    Blank,
}

/// 下载一张瓦片到磁盘。**同步**（ureq + 文件 IO），必须跑在 blocking 线程里。
///
/// 失败返回错误字符串（调用方转成 502，并给一个很短的缓存时间，
/// 避免前端对着一个坏 URL 疯狂重试）；占位图不算失败，返回 `Fetched::Blank`。
fn fetch_to_disk(req: FetchReq<'_>) -> Result<Fetched, String> {
    let FetchReq {
        agent,
        root,
        provider_id,
        p,
        z,
        x,
        y,
        overlay,
        sub,
    } = req;
    let template = if overlay {
        p.overlay.as_deref().unwrap_or(&p.template)
    } else {
        &p.template
    };
    let url = fill_template(template, p, z, x, y, sub);

    let resp = agent
        .get(&url)
        .call()
        .map_err(|e| i18n::tr!("be.srv_http.tiles.request_failed", "url" => url, "error" => e))?;
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    // 上游偶尔对越界瓦片回 200 + HTML/JSON 错误页。存下来只会让前端拿到一张坏图，
    // 而且**永远不会再重试**（缓存命中就不再回源）。所以按 content-type 拦一道。
    if !ct.starts_with("image/") {
        return Err(i18n::tr!(
            "be.srv_http.tiles.upstream_not_image",
            "content_type" => ct
        ));
    }
    let reader = resp.into_body().into_reader();
    let mut body = Vec::new();
    let mut limited = std::io::Read::take(reader, MAX_TILE_BYTES as u64 + 1);
    std::io::Read::read_to_end(&mut limited, &mut body)
        .map_err(|e| i18n::tr!("be.srv_http.tiles.read_response_failed", "error" => e))?;
    if body.is_empty() {
        return Err(i18n::tr!("be.srv_http.tiles.upstream_empty"));
    }
    if body.len() > MAX_TILE_BYTES {
        return Err(i18n::tr!(
            "be.srv_http.tiles.tile_too_large",
            "max_bytes" => MAX_TILE_BYTES
        ));
    }

    // ---- 占位图判定 ----
    //
    // 必须在落盘**之前**：一旦写进缓存，命中就不再回源，那张灰块会永远留着。
    //
    // **叠加层（overlay）跳过判定**：混合图的注记层本来就大面积透明，按底图那套
    // 「主色占比 ≥ 90%」判会把它当空白挡掉 —— 而「这片没有注记」本来就是正常语义，
    // 前端拿不到注记只是不画那一行字，不会出现灰块。实测 esri-hybrid 的 .ro.png
    // 有 875 字节的纯色页，就是无注记区域。
    if !overlay && looks_blank(&body) {
        let mark = blank_path(root, provider_id, z, x, y, overlay);
        if let Some(dir) = mark.parent()
            && let Err(e) = std::fs::create_dir_all(dir)
        {
            debug!(path = %dir.display(), error = %e, "failed to create the directory for the blank marker (this response is unaffected)");
        }
        let _ = std::fs::write(&mark, b"");
        // 同一位置如果之前存过一张真实的图（数据后来被上游撤了），一并删掉：
        // 留着的话下一次命中磁盘就又把那张图端出去了。
        for stale in ["png", "jpg", "webp"] {
            let _ = std::fs::remove_file(
                tile_path(root, provider_id, z, x, y, overlay).with_extension(stale),
            );
        }
        info!(
            provider = %provider_id,
            z,
            x,
            y,
            bytes = body.len(),
            "upstream returned a 'no data here' placeholder tile; scaling up the parent tile"
        );
        return Ok(Fetched::Blank);
    }

    let ext = ext_of(&url);
    let target = tile_path(root, provider_id, z, x, y, overlay).with_extension(ext);
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| i18n::tr!("be.srv_http.tiles.create_dir_failed", "error" => e))?;
    }
    // 先写临时文件再 rename：并发下两个请求同时写同一个 y.png 会写出半截文件，
    // 而半截 PNG 在浏览器里是「图裂」且会被长期缓存。
    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);
    let temp_id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let tmp = target.with_extension(format!("{ext}.tmp{}-{temp_id}", std::process::id()));
    std::fs::write(&tmp, &body)
        .map_err(|e| i18n::tr!("be.srv_http.common.write_file_failed", "error" => e))?;
    if let Err(e) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(i18n::tr!("be.srv_http.tiles.persist_failed", "error" => e));
    }
    // 之前判过占位、现在真的有图了：把标记撤掉，否则下次还会走 404 分支。
    let _ = std::fs::remove_file(blank_path(root, provider_id, z, x, y, overlay));
    Ok(Fetched::Tile(target))
}

// ============================================================================
// HTTP 处理
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct TileQuery {
    /// `ov=1` = 叠加层（混合图的透明注记）
    ov: Option<u8>,
    download: Option<u8>,
    check: Option<u8>,
}

fn bad(msg: &str) -> Response {
    (StatusCode::BAD_REQUEST, msg.to_string()).into_response()
}

/// 上游承认「此处没有数据」时的应答。
///
/// 用 **404** 而不是 200 + 一张灰色占位图：前端的瓦片层把「这一格没图」
/// 当作回退信号，会退回 z-1 / z-2 / z-3 找一张已经解码好的父瓦片放大铺上
/// （`web/src/render/map.ts` 的父层兜底）。回 200 的话前端只会照原样把灰块画上去 ——
/// 那正是要消掉的东西。
///
/// 缓存一天：这片区域不会因为我们多问几次就突然有数据。
fn blank_response(provider: &str, z: u32, x: u32, y: u32) -> Response {
    let mut r = (
        StatusCode::NOT_FOUND,
        i18n::tr!(
            "be.srv_http.tiles.blank_notice",
            "provider" => provider,
            "z" => z,
            "x" => x,
            "y" => y
        ),
    )
        .into_response();
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=86400"),
    );
    r
}

/// `GET /tile/{provider}/{z}/{x}/{y}`
pub(crate) async fn tile_handler(
    State(st): State<super::AppState>,
    AxPath((provider, z, x, y)): AxPath<(String, u32, u32, u32)>,
    Query(q): Query<TileQuery>,
) -> Response {
    serve_tile(st, (provider, z, x, y), q.ov == Some(1), false, false).await
}

pub(crate) async fn offline_handler(
    State(st): State<super::AppState>,
    AxPath((provider, z, x, y)): AxPath<(String, u32, u32, u32)>,
    Query(q): Query<TileQuery>,
) -> Response {
    let download = q.download == Some(1);
    let mut response = serve_tile(
        st,
        (provider, z, x, y),
        q.ov == Some(1),
        !download || q.check == Some(1),
        download,
    )
    .await;
    response.headers_mut().insert(
        "x-rgcs-offline-tiles",
        header::HeaderValue::from_static("1"),
    );
    response
}

async fn serve_tile(
    st: super::AppState,
    (provider, z, x, y): (String, u32, u32, u32),
    overlay: bool,
    cached_only: bool,
    offline_download: bool,
) -> Response {
    let Some(store) = st.tiles.clone() else {
        let code = if cached_only || offline_download {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::NOT_FOUND
        };
        return (code, i18n::tr!("be.srv_http.tiles.proxy_disabled")).into_response();
    };
    // 校验：z 上限 22（Web Mercator 实际到 22 就没人用了），x/y 必须在范围内。
    // 不校验的话，一个坏链接就能让后端去上游请求任意 x/y，把 404 页面存满磁盘。
    if z > 22 {
        return bad(&i18n::tr!("be.srv_http.tiles.zoom_out_of_range"));
    }
    let max = 1u32 << z;
    if x >= max || y >= max {
        return bad(&i18n::tr!("be.srv_http.tiles.xy_out_of_range"));
    }
    let Some(p) = store.providers.get(&provider) else {
        return (
            StatusCode::NOT_FOUND,
            i18n::tr!("be.srv_http.tiles.unknown_provider", "provider" => provider),
        )
            .into_response();
    };
    if offline_download && !p.offline_download {
        return (
            StatusCode::FORBIDDEN,
            i18n::tr!("be.srv_http.tiles.offline_download_disabled"),
        )
            .into_response();
    }
    if overlay && p.overlay.is_none() {
        return (
            StatusCode::NOT_FOUND,
            i18n::tr!("be.srv_http.tiles.no_overlay"),
        )
            .into_response();
    }
    // 超出该源的真实上限：返回 404 让前端走父层放大，
    // 而不是把上游那张「此区域无卫星图」的占位图当正常瓦片铺满屏幕。
    if z > u32::from(p.max_zoom) {
        return (
            StatusCode::NOT_FOUND,
            i18n::tr!(
                "be.srv_http.tiles.max_zoom_exceeded",
                "provider" => provider,
                "max_zoom" => p.max_zoom
            ),
        )
            .into_response();
    }

    // ---- 已知「此处无数据」----
    //
    // 标记与瓦片同 TTL：过期就再问一次上游（万一那块地方后来补了数据）。
    let mark = blank_path(&store.root, &provider, z, x, y, overlay);
    if cached_only {
        let cached = !(mark.is_file() && !is_stale(&mark, &store.epoch))
            && find_cached(&store.root, &provider, z, x, y, overlay)
                .is_some_and(|path| std::fs::File::open(path).is_ok());
        let mut response = if cached {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::NOT_FOUND
        }
        .into_response();
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        return response;
    }
    if mark.is_file() && !is_stale(&mark, &store.epoch) {
        store.counters.hits.fetch_add(1, Ordering::Relaxed);
        return blank_response(&provider, z, x, y);
    }

    if let Some(path) = find_cached(&store.root, &provider, z, x, y, overlay) {
        store.counters.hits.fetch_add(1, Ordering::Relaxed);
        let stale = is_stale(&path, &store.epoch);
        match tokio::fs::read(&path).await {
            Ok(bytes) => {
                if stale {
                    // stale-while-revalidate：本次先给旧图，同时后台拉新的。
                    spawn_refresh(store.clone(), provider.clone(), z, x, y, overlay);
                }
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("png")
                    .to_string();
                return image_response(bytes, &ext);
            }
            Err(e) => {
                warn!(path = %path.display(), error = %e, "cannot read cached tile, downloading again");
            }
        }
    }

    store.counters.misses.fetch_add(1, Ordering::Relaxed);
    let sub = store.subdomain.fetch_add(1, Ordering::Relaxed);
    match download_blocking(store.clone(), provider.clone(), z, x, y, overlay, sub).await {
        Ok(TilePayload::Data(bytes, ext)) => image_response(bytes, &ext),
        // 上游说这里没数据：404 让前端退回上一级放大，而不是画一片灰。
        Ok(TilePayload::Blank) => blank_response(&provider, z, x, y),
        Err(e) => {
            store.counters.failed.fetch_add(1, Ordering::Relaxed);
            warn!(provider = %provider, z, x, y, error = %e, "tile download failed");
            // 502 + 短缓存：让浏览器 30 秒内不要再问，但也不要缓存一整天
            let mut r = (StatusCode::BAD_GATEWAY, e).into_response();
            r.headers_mut().insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("public, max-age=30"),
            );
            r
        }
    }
}

fn image_response(bytes: Vec<u8>, ext: &str) -> Response {
    let mut r = Response::new(Body::from(bytes));
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_str(content_type(ext)).unwrap(),
    );
    // 本机缓存命中就是「不变」的：给强缓存，浏览器连请求都不用发。
    // 真正的内容新鲜度由后端 TTL + /tiles/refresh 控制。
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=604800, immutable"),
    );
    r
}

/// 走 blocking 线程下载（限流在 blocking 线程里拿许可，避免占着 async 任务等 IO）。
async fn download_blocking(
    store: Arc<TileStore>,
    provider: String,
    z: u32,
    x: u32,
    y: u32,
    overlay: bool,
    sub: u64,
) -> Result<TilePayload, String> {
    let Ok(_permit) = store.sem.clone().acquire_owned().await else {
        return Err(i18n::tr!("be.srv_http.tiles.download_permit_closed"));
    };
    let counters = store.counters.clone();
    let root = store.root.clone();
    let providers = store.providers.clone();
    let agent = store.agent.clone();
    let out = i18n::blocking(move || {
        let Some(p) = providers.get(&provider) else {
            return Err(i18n::tr!("be.srv_http.tiles.unknown_provider_plain"));
        };
        let got = fetch_to_disk(FetchReq {
            agent: &agent,
            root: &root,
            provider_id: &provider,
            p,
            z,
            x,
            y,
            overlay,
            sub,
        })?;
        let path = match got {
            Fetched::Tile(p) => p,
            Fetched::Blank => return Ok(TilePayload::Blank),
        };
        let bytes = std::fs::read(&path)
            .map_err(|e| i18n::tr!("be.srv_http.tiles.readback_failed", "error" => e))?;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("png")
            .to_string();
        Ok(TilePayload::Data(bytes, ext))
    })
    .await
    .map_err(|e| i18n::tr!("be.srv_http.tiles.download_task_failed", "error" => e))?;

    // fetched 与 hits/misses 分开计：misses 是「缓存里没有」（含失败），
    // fetched 是「真的从上游拿回了一张图」。两个数一起看才知道回源成本。
    // 占位图**不算** fetched：它没有产生任何可用数据，单独记 blank ——
    // 「回源 N 次却一张图都没拿到」正是要一眼看见的那种异常。
    match &out {
        Ok(TilePayload::Data(..)) => {
            counters.fetched.fetch_add(1, Ordering::Relaxed);
        }
        Ok(TilePayload::Blank) => {
            counters.blank.fetch_add(1, Ordering::Relaxed);
        }
        Err(_) => {}
    }
    out
}

fn spawn_refresh(store: Arc<TileStore>, provider: String, z: u32, x: u32, y: u32, overlay: bool) {
    tokio::spawn(async move {
        let sub = store.subdomain.fetch_add(1, Ordering::Relaxed);
        if let Err(e) = download_blocking(store, provider, z, x, y, overlay, sub).await {
            debug!(error = %e, "background tile refresh failed (the old image is still usable)");
        }
    });
}
// ============================================================================
// 预取（优先级调度）
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct PrefetchReq {
    provider: String,
    z: u32,
    /// 每项 `[x, y, priority]`，priority 越小越急（前端按「离屏幕中心的距离」给）
    tiles: Vec<[u32; 3]>,
}

/// `POST /tiles/prefetch`
///
/// 前端把**当前视野内的瓦片**按优先级送过来，后端并发下载。这样用户拖动地图时，
/// 屏幕中间那几张总是先落地——而不是按请求到达顺序碰运气。
///
/// 这个接口**不返回图片**：图片仍然走 `GET /tile/...`（浏览器看到的是普通 img 请求，
/// 命中磁盘就是几毫秒）。预取只是把「下载」提前，不改取图路径。
pub(crate) async fn prefetch_handler(
    State(st): State<super::AppState>,
    axum::Json(req): axum::Json<PrefetchReq>,
) -> Response {
    let Some(store) = st.tiles.clone() else {
        return (
            StatusCode::NOT_FOUND,
            i18n::tr!("be.srv_http.tiles.proxy_disabled"),
        )
            .into_response();
    };
    if req.z > 22 || req.tiles.is_empty() {
        return bad(&i18n::tr!("be.srv_http.tiles.prefetch_zoom_or_tiles"));
    }
    if !store.providers.contains_key(&req.provider) {
        return (
            StatusCode::NOT_FOUND,
            i18n::tr!("be.srv_http.tiles.unknown_provider_plain"),
        )
            .into_response();
    }
    // 一次最多 128 张：再多就是前端算错了视野，硬吃下来只会把下游打满
    let mut tiles: Vec<(u32, u32, u32)> = req
        .tiles
        .iter()
        .take(128)
        .map(|t| (t[0], t[1], t[2]))
        .collect();
    tiles.sort_by_key(|t| t.2);
    store
        .counters
        .prefetch_requests
        .fetch_add(1, Ordering::Relaxed);
    // try_send：队列满说明下游已经忙不过来，直接丢 —— 预取是可选的优化，
    // 不能因为预取排队把正常取图拖慢。
    let _ = store.prefetch_tx.try_send(PrefetchJob {
        provider: req.provider,
        z: req.z,
        tiles,
    });
    StatusCode::ACCEPTED.into_response()
}

/// 预取 worker：按优先级顺序、受同一个信号量限流地下载。
///
/// 与 `GET` 共用 `sem`，所以预取永远不会把正常取图饿死 —— 两边的优先级由
/// 「谁先拿到许可」决定，而许可只有 16 个，预取只是填满空档。
pub(crate) async fn run_prefetcher(store: Arc<TileStore>, mut rx: mpsc::Receiver<PrefetchJob>) {
    while let Some(job) = rx.recv().await {
        let Some(p) = store.providers.get(&job.provider).cloned() else {
            continue;
        };
        let mut tasks = Vec::with_capacity(job.tiles.len());
        for (x, y, _pri) in job.tiles {
            if find_cached(&store.root, &job.provider, job.z, x, y, false).is_some() {
                continue;
            }
            let store2 = store.clone();
            let provider = job.provider.clone();
            let p2 = p.clone();
            let z = job.z;
            tasks.push(tokio::spawn(async move {
                let Ok(_permit) = store2.sem.clone().acquire_owned().await else {
                    return;
                };
                let root = store2.root.clone();
                let agent = store2.agent.clone();
                let sub = store2.subdomain.fetch_add(1, Ordering::Relaxed);
                let prov = provider.clone();
                let r = i18n::blocking(move || {
                    fetch_to_disk(FetchReq {
                        agent: &agent,
                        root: &root,
                        provider_id: &provider,
                        p: &p2,
                        z,
                        x,
                        y,
                        overlay: false,
                        sub,
                    })
                })
                .await;
                match r {
                    Ok(Ok(_)) => {
                        store2.counters.prefetched.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(Err(e)) => debug!(provider = %prov, z, x, y, error = %e, "prefetch failed"),
                    Err(e) => debug!(error = %e, "prefetch task panicked"),
                }
            }));
        }
        // 等这一批落定再收下一批：否则拖动时请求一多，队列会堆成几十批同时跑
        for t in tasks {
            let _ = t.await;
        }
    }
}

// ============================================================================
// 统计 / 清空 / 刷新
// ============================================================================

/// `GET /tiles/stats` —— 按「来源 × 等级」统计磁盘缓存。
pub(crate) async fn stats_handler(State(st): State<super::AppState>) -> Response {
    let Some(store) = st.tiles.clone() else {
        return (
            StatusCode::NOT_FOUND,
            i18n::tr!("be.srv_http.tiles.proxy_disabled"),
        )
            .into_response();
    };
    let root = store.root.clone();
    let counters = store.counters.clone();
    let out = i18n::blocking(move || scan_stats(&root))
        .await
        .unwrap_or_else(|_| serde_json::json!({}));
    let mut obj = out;
    if let Some(o) = obj.as_object_mut() {
        o.insert(
            "hits".into(),
            serde_json::json!(counters.hits.load(Ordering::Relaxed)),
        );
        o.insert(
            "misses".into(),
            serde_json::json!(counters.misses.load(Ordering::Relaxed)),
        );
        o.insert(
            "failed".into(),
            serde_json::json!(counters.failed.load(Ordering::Relaxed)),
        );
        o.insert(
            "fetched".into(),
            serde_json::json!(counters.fetched.load(Ordering::Relaxed)),
        );
        o.insert(
            "prefetched".into(),
            serde_json::json!(counters.prefetched.load(Ordering::Relaxed)),
        );
        // 上游承认「此处无数据」的次数：这些格子界面上是用上一级瓦片放大的，
        // 不是坏的 —— 但数字一直涨说明这个视图超出了数据源的覆盖范围。
        o.insert(
            "blank".into(),
            serde_json::json!(counters.blank.load(Ordering::Relaxed)),
        );
    }
    axum::Json(obj).into_response()
}

fn scan_stats(root: &Path) -> serde_json::Value {
    let mut sources: Vec<serde_json::Value> = Vec::new();
    let mut total = 0u64;
    let mut bytes = 0u64;
    let Ok(providers) = std::fs::read_dir(root) else {
        return serde_json::json!({ "total": 0, "bytes": 0, "sources": [] });
    };
    for prov in providers.flatten() {
        if !prov.path().is_dir() {
            continue;
        }
        let site = prov.file_name().to_string_lossy().to_string();
        // 点开头的是内部目录（.trash 回收站），不是地图源
        if site.starts_with('.') {
            continue;
        }
        let mut levels: Vec<serde_json::Value> = Vec::new();
        let mut site_tiles = 0u64;
        if let Ok(level_dirs) = std::fs::read_dir(prov.path()) {
            for lv in level_dirs.flatten() {
                if !lv.path().is_dir() {
                    continue;
                }
                let z: i64 = lv.file_name().to_string_lossy().parse().unwrap_or(-1);
                let (n, b) = count_files(&lv.path());
                if n > 0 {
                    site_tiles += n;
                    levels.push(serde_json::json!({ "z": z, "tiles": n }));
                    total += n;
                    bytes += b;
                }
            }
        }
        levels.sort_by_key(|v| v["z"].as_i64().unwrap_or(0));
        sources.push(serde_json::json!({
            "site": site, "tiles": site_tiles, "levels": levels
        }));
    }
    sources.sort_by_key(|v| -(v["tiles"].as_i64().unwrap_or(0)));
    // 带上**绝对路径**：data/tiles 是相对进程 cwd 的，用不同方式启动 gcsd
    // （快捷方式 / Start-Process / 计划任务）时 cwd 可能完全不同，于是
    // 「界面上有 6000 张、磁盘上找不到」会变成要查半天的问题。
    let abs = std::path::absolute(root)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| root.display().to_string());
    serde_json::json!({ "total": total, "bytes": bytes, "sources": sources, "root": abs })
}

fn count_files(dir: &Path) -> (u64, u64) {
    let mut n = 0u64;
    let mut b = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|x| x == "empty") {
                // `.empty` 是「此处无数据」的标记文件，不是瓦片：算进去会让
                // 界面上的瓦片数虚高，而用户看到的地图上并没有那张图。
                continue;
            } else {
                n += 1;
                b += e.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    (n, b)
}

/// 把每个地图源目录**移**进 `data/tiles/.trash`，返回 (张数, 回收目录)。
///
/// 为什么是 rename 而不是 remove_dir_all：删缓存不可撤销，而这些瓦片是用户
/// 一个区域一个区域浏览出来的。误删之后能 `mv` 回来，比「对不起」有用。
/// rename 在同一个卷上是瞬时操作，代价可以忽略；磁盘最多多占一份。
fn clear_to_trash(root: &Path) -> (u64, String) {
    let trash = root.join(TRASH_DIR);
    let mut n = 0u64;
    // 上一次的回收站先清掉（只保留最近一次）
    let _ = std::fs::remove_dir_all(&trash);
    if std::fs::create_dir_all(&trash).is_err() {
        return (0, String::new());
    }
    if let Ok(entries) = std::fs::read_dir(root) {
        for e in entries.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            // 点开头的是内部目录（.trash 自身），别把自己搬进自己
            if name.starts_with('.') {
                continue;
            }
            let (c, _) = count_files(&p);
            n += c;
            let _ = std::fs::rename(&p, trash.join(&name));
        }
    }
    (n, trash.display().to_string())
}

#[derive(Debug, Deserialize)]
pub struct ClearReq {
    /// 必须是 `tiles`。
    ///
    /// 为什么连一个本机接口都要这个：删缓存是**不可撤销**的破坏性操作，
    /// 而这些瓦片是「一个区域一个区域浏览出来」的——现场没网的时候，
    /// 删掉就等于那几片地再看不了了。前端有输入确认，但前端代码会被改、
    /// 会被绕过（浏览器控制台一行 fetch 就能调）。要求显式动词是最便宜的一道门。
    confirm: Option<String>,
}

/// `POST /tiles/clear` —— 清空磁盘缓存（**移入回收目录**，不是直接删）
///
/// 保留一份到 `data/tiles/.trash`：误删之后还能手工找回。
/// 下一次清空时才真正覆盖它——所以磁盘最多多占一份缓存的空间。
pub(crate) async fn clear_handler(
    State(st): State<super::AppState>,
    // 用 Bytes 而不是 Option<Json<..>>：axum 的 Json 提取器在没有 content-type 时
    // 直接回 415，用户（和调用方）看到的是「不支持的类型」而不是「你没确认」。
    // 这里自己解析，好把话说清楚。
    body: axum::body::Bytes,
) -> Response {
    let Some(store) = st.tiles.clone() else {
        return (
            StatusCode::NOT_FOUND,
            i18n::tr!("be.srv_http.tiles.proxy_disabled"),
        )
            .into_response();
    };
    let ok = serde_json::from_slice::<ClearReq>(&body)
        .ok()
        .and_then(|c| c.confirm)
        .is_some_and(|c| c.trim().eq_ignore_ascii_case("tiles"));
    if !ok {
        return (
            StatusCode::BAD_REQUEST,
            i18n::tr!("be.srv_http.tiles.clear_confirm_required"),
        )
            .into_response();
    }

    let root = store.root.clone();
    let (removed, trash) = i18n::blocking(move || clear_to_trash(&root))
        .await
        .unwrap_or((0, String::new()));
    info!(removed, trash = %trash, "tile cache moved to the trash directory");
    axum::Json(serde_json::json!({ "removed": removed, "trash": trash })).into_response()
}

/// `POST /tiles/refresh` —— 把所有瓦片标成过期（不清空，下次访问后台重下）
pub(crate) async fn refresh_handler(State(st): State<super::AppState>) -> Response {
    let Some(store) = st.tiles.clone() else {
        return (
            StatusCode::NOT_FOUND,
            i18n::tr!("be.srv_http.tiles.proxy_disabled"),
        )
            .into_response();
    };
    // 只要把 .epoch 的 mtime 刷到现在，比它旧的文件就都算过期（见 is_stale）
    match tokio::fs::write(&store.epoch, b"refresh").await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{e}")).into_response(),
    }
}

// ============================================================================
// 测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn prov(tpl: &str) -> Provider {
        Provider {
            template: tpl.to_string(),
            overlay: None,
            tile_scheme: "xyz".to_string(),
            max_zoom: 19,
            offline_download: false,
        }
    }

    #[test]
    fn parse_minimal_yaml() {
        let text = "providers:\n  - id: osm-de\n    url_template: https://x/{z}/{x}/{y}.png\n\n  - id: amap\n    url_template: https://y?x={x}&y={y}&z={z}\n    overlay_template: https://y/ov?x={x}\n";
        let m = parse_providers(text);
        assert_eq!(m.len(), 2);
        assert!(m["amap"].overlay.is_some());
        assert!(m["osm-de"].template.contains("{z}"));
    }

    #[test]
    fn tms_flip_and_quadkey() {
        let p = prov("https://x/{z}/{x}/{y}.png");
        assert_eq!(
            fill_template(&p.template, &p, 1, 0, 0, 0),
            "https://x/1/0/0.png"
        );
        let mut tms = p.clone();
        tms.tile_scheme = "tms".to_string();
        // z=1 时 y=0 翻成 1（tms：y 向上，南极是 0）
        assert_eq!(
            fill_template(&tms.template, &tms, 1, 0, 0, 0),
            "https://x/1/0/1.png"
        );
        // quadkey 是**定长**的：z=2 就是两位。x=1,y=1 → 第 2 位(mask2) 0，第 1 位(mask1) 1+2=3
        let bing = prov("https://t/tiles/a{quadkey}.jpeg");
        assert_eq!(
            fill_template(&bing.template, &bing, 2, 1, 1, 0),
            "https://t/tiles/a03.jpeg"
        );
        assert_eq!(
            fill_template(&bing.template, &bing, 1, 0, 0, 0),
            "https://t/tiles/a0.jpeg"
        );
    }

    #[test]
    fn subdomain_range_cycles() {
        let t = "https://webrd0{1-4}.x/t";
        let a: Vec<String> = (0..5).map(|s| expand_subdomains(t, s)).collect();
        assert_eq!(a[0], "https://webrd01.x/t");
        assert_eq!(a[3], "https://webrd04.x/t");
        assert_eq!(a[4], "https://webrd01.x/t");
    }

    #[test]
    fn cache_path_layout() {
        let root = Path::new("data/tiles");
        let p = tile_path(root, "amap", 16, 53980, 24832, false);
        assert!(p.ends_with("amap/16/53980/24832.png"), "{p:?}");
        let o = tile_path(root, "amap", 16, 53980, 24832, true);
        assert!(o.ends_with("24832.ro.png"), "{o:?}");
    }

    /// 造一张测试图：`noise = false` 时是纯灰底（模拟上游占位图），
    /// `noise = true` 时是杂乱色块（模拟真实地图瓦片）。
    fn make_png(noise: bool) -> Vec<u8> {
        let mut img = image::RgbImage::new(64, 64);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = if noise {
                // 两条对角条纹 + 变化的通道，量化后色数很多
                let v = ((x * 37 + y * 91) % 256) as u8;
                image::Rgb([v, v.wrapping_mul(3), v.wrapping_add(97)])
            } else {
                // 占位图的样子：204 灰底 + 少量白色文字像素
                if (x % 16 < 3) && (y % 22 < 4) {
                    image::Rgb([255, 255, 255])
                } else {
                    image::Rgb([204, 204, 204])
                }
            }
        }
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("encode png");
        out.into_inner()
    }

    /// 占位图必须被认出来：它是 200 + 灰底白字，不是错误码。
    #[test]
    fn placeholder_tile_is_detected() {
        assert!(
            looks_blank(&make_png(false)),
            "a gray placeholder tile should count as no data"
        );
    }

    /// 真实瓦片不能被误判 —— 误判的后果是「明明有图却一直回源」。
    #[test]
    fn real_tile_is_not_placeholder() {
        assert!(
            !looks_blank(&make_png(true)),
            "a colored tile must not be treated as a placeholder"
        );
    }

    /// 解码不了的字节（HTML 错误页之类）不当占位处理，交给上游错误路径。
    #[test]
    fn garbage_is_not_placeholder() {
        assert!(!looks_blank(b"<html>404 Not Found</html>"));
    }

    /// 标记文件与瓦片同目录、同 `y`，只是后缀不同 —— 清缓存时会被一起移走。
    #[test]
    fn blank_mark_path_matches_tile_dir() {
        let root = Path::new("data/tiles");
        let m = blank_path(root, "esri-world-imagery", 19, 200000, 200000, false);
        assert!(
            m.ends_with("esri-world-imagery/19/200000/200000.empty"),
            "{m:?}"
        );
        let o = blank_path(root, "esri-hybrid", 19, 1, 2, true);
        assert!(o.ends_with("esri-hybrid/19/1/2.ro.empty"), "{o:?}");
    }

    #[test]
    fn clear_moves_into_trash_not_delete() {
        let root = std::env::temp_dir().join(format!("rgcs-tiles-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("amap-road/16/53980");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("24832.png"), b"png").unwrap();
        std::fs::write(root.join(".epoch"), b"x").unwrap();

        let (n, trash) = clear_to_trash(&root);
        assert_eq!(n, 1, "should count 1 tile");
        assert!(
            Path::new(&trash)
                .join("amap-road/16/53980/24832.png")
                .is_file()
        );
        assert!(
            !root.join("amap-road").exists(),
            "the original directory should have been moved"
        );
        assert!(
            root.join(".epoch").exists(),
            "internal files must be left alone"
        );

        // 统计不应把回收站算进去
        let s = scan_stats(&root);
        assert_eq!(
            s["total"].as_u64().unwrap(),
            0,
            "the trash must not count toward the total"
        );

        // 再清一次：旧回收站被覆盖，不会越攒越多
        let dir2 = root.join("osm-de/10/1");
        std::fs::create_dir_all(&dir2).unwrap();
        std::fs::write(dir2.join("2.png"), b"png").unwrap();
        let (n2, _) = clear_to_trash(&root);
        assert_eq!(n2, 1);
        assert!(
            !Path::new(&trash).join("amap-road").exists(),
            "keep only the most recent trash"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
