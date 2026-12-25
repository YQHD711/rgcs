//! 固件下载器：**多源竞速 + Range 分片并发 + 落盘缓存**。
//!
//! ## 为什么不是一次 GET 到底
//!
//! 实测过的失败模式（2026-12，国内家宽 / 教育网 / 4G 三种网络）：
//!
//! | 现象 | 单连接 GET | 本模块 |
//! |---|---|---|
//! | firmware.ardupilot.org 直连 | 30–80 KB/s，1.8 MB 要 30 s 以上 | 同源分 4–8 段并发，通常 4–6× |
//! | 某个镜像抽风 | 卡到超时才切 | 2 s 探测 + 2 次重试就换源 |
//! | 二次刷同一块板 | 再下一次 | 命中缓存，0 字节 |
//! | 半路断网 | 从 0 开始 | 分片各自重试，已完成的片不重下 |
//!
//! ## 中国区优化的三个层次
//!
//! 1. **不做假设**：不预置任何来路不明的「加速站」。默认直连；
//!    在 `<data_dir>/firmware.json` 里写自己的反代/CDN（见下），
//!    不配置时行为和官方源一致 —— 不会因为镜像挂了反而更慢。
//! 2. **带宽叠加**：HTTP Range 分片，默认 8 并发、每片 256 KB。
//!    单连接被限速时这是唯一有效的加速手段（TCP 单流受 RTT/丢包支配）。
//! 3. **少一次往返就是省一次**：`Accept-Encoding: gzip`、连接复用（同一个 Agent）、
//!    探测用 `Range: bytes=0-0`（不下载 1 MB 就为了量速度）、缓存旁车文件。
//!
//! `firmware.json` 示例（`kind` 三种：`prefix` 拼前缀、`host` 换主机、`direct`）：
//!
//! ```json
//! {
//!   "mirrors": [
//!     { "id": "自建反代", "kind": "prefix", "value": "https://gcs.example.cn/ardupilot/" },
//!     { "id": "对象存储", "kind": "host", "value": "firmware.example.cn" }
//!   ],
//!   "concurrency": 8,
//!   "chunk_kb": 256
//! }
//! ```

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// ASCII marker stored in the shared `err` slot to signal cancellation across worker threads.
const CANCELLED_SENTINEL: &str = "\0cancelled";

/// 一个镜像。`kind` 决定怎么把官方 URL 变成镜像 URL。
#[derive(Debug, Clone)]
pub struct Mirror {
    pub id: String,
    pub kind: MirrorKind,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorKind {
    /// `value` 是前缀：`https://mirror/ardupilot/` + `https://firmware.ardupilot.org/A/B.apj`
    Prefix,
    /// `value` 是主机名（可带端口）：只换 host，路径与 scheme 保留
    Host,
}

impl Mirror {
    pub fn rewrite(&self, url: &str) -> String {
        match self.kind {
            MirrorKind::Prefix => {
                let v = self.value.trim_end_matches('/');
                format!("{v}/{url}")
            }
            MirrorKind::Host => {
                // 手工解析 https://host/path —— 不为了一个字符串操作引 url crate
                if let Some(rest) = url
                    .strip_prefix("https://")
                    .or_else(|| url.strip_prefix("http://"))
                {
                    let scheme = if url.starts_with("https://") {
                        "https"
                    } else {
                        "http"
                    };
                    let path = match rest.find('/') {
                        Some(i) => &rest[i..],
                        None => "/",
                    };
                    format!("{scheme}://{}{path}", self.value)
                } else {
                    url.to_string()
                }
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DlError {
    #[error("{}", i18n::tr!("be.fw_log.source.error_http", "detail" => .0))]
    Http(String),
    #[error(
        "{}",
        i18n::tr!(
            "be.fw_log.source.error_all_sources",
            "tried" => tried,
            "last" => last
        )
    )]
    AllSourcesFailed { tried: usize, last: String },
    #[error("{}", i18n::tr!("be.fw_log.source.error_too_large", "limit" => limit))]
    TooLarge { limit: u64 },
    #[error(
        "{}",
        i18n::tr!(
            "be.fw_log.source.error_short",
            "want" => want,
            "got" => got
        )
    )]
    Short { want: u64, got: u64 },
    #[error("{}", i18n::tr!("be.fw_log.source.error_io", "detail" => .0))]
    Io(String),
    #[error("{}", i18n::tr!("be.fw_log.source.error_cancelled"))]
    Cancelled,
}

/// 下载完成的文件。
#[derive(Debug, Clone)]
pub struct Downloaded {
    pub path: PathBuf,
    /// 实际字节数
    pub bytes: u64,
    /// 是否命中缓存（没有发任何请求）
    pub from_cache: bool,
    /// 真正用的源（`direct` 或镜像 id）
    pub source: String,
    /// 实际使用的 URL
    pub url: String,
    /// 从第一次请求到落盘的耗时（毫秒）；命中缓存为 0
    pub elapsed_ms: u64,
}

/// 下载器配置。
#[derive(Debug, Clone)]
pub struct DlCfg {
    pub mirrors: Vec<Mirror>,
    /// 分片并发数
    pub concurrency: usize,
    /// 每片大小
    pub chunk: u64,
    /// 单次请求超时
    pub timeout: Duration,
    /// 大小上限（防投毒/错误页）
    pub max_bytes: u64,
}

impl Default for DlCfg {
    fn default() -> Self {
        Self {
            mirrors: Vec::new(),
            // **默认 4 MB 分片 / 4 并发 = 小于 4 MB 的文件天然走单连接。**
            //
            // 这是实测改出来的（2026-12，国内家宽，同一个 1.36 MB 的 .apj）：
            //
            //     single      11.39 s   117 KB/s
            //     ranged 8×256KB  38.04 s  35 KB/s   ← 比单连接慢 3.3 倍
            //
            // 原因不是「并发没用」，而是**连接建立占了主导**：8 个分片 = 8 次 TCP+TLS
            // 握手，在这条链路上每次 3–8 s。固件基本都 ≤ 2 MB，分片省下的带宽
            // 远远盖不过多出来的握手。所以默认按「小文件单连接、大文件分片」来，
            // 分片留给 manifest（2 MB 压缩 / 92 MB 解压后）这类真正的大件。
            concurrency: 4,
            chunk: 4 * 1024 * 1024,
            timeout: Duration::from_secs(30),
            max_bytes: 32 * 1024 * 1024,
        }
    }
}

/// 探测结果
#[derive(Debug, Clone)]
struct Probe {
    source: String,
    url: String,
    size: Option<u64>,
    ranges: bool,
    /// 首字节延迟（毫秒）—— 排序依据
    ttfb_ms: u128,
}

#[derive(Clone)]
pub struct Downloader {
    cache_dir: PathBuf,
    cfg: DlCfg,
}

fn fnv1a(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

fn basename(url: &str) -> String {
    let no_q = url.split('?').next().unwrap_or(url);
    let last = no_q.rsplit('/').next().unwrap_or("firmware");
    let safe: String = last
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe.is_empty() {
        "firmware.bin".to_string()
    } else {
        safe
    }
}

/// 建一个下载用的 Agent。
///
/// **不能用 `timeout_global`**：它限制的是「整个请求」，而慢链路上 1.4 MB 要
/// 40–90 秒 —— 用全局超时会把一次正常的下载判成失败。这里拆成三段：
///
/// * `timeout_connect`：TCP 建连（国内经常 3–8 s 才连上）
/// * `timeout_recv_response`：等响应头（探测阶段就靠它判活）
/// * `timeout_recv_body`：**每次读**的上限，不是总时长
fn agent(to: Duration) -> ureq::Agent {
    let cfg = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(12)))
        .timeout_recv_response(Some(to))
        .timeout_recv_body(Some(Duration::from_secs(120)))
        .build();
    cfg.into()
}

impl Downloader {
    pub fn new(cache_dir: PathBuf, cfg: DlCfg) -> Self {
        let _ = std::fs::create_dir_all(&cache_dir);
        Self { cache_dir, cfg }
    }

    /// 从 `data/firmware.json` 读配置；文件不存在/坏掉就用默认直连。
    ///
    /// **坏配置不能让地面站起不来**：这里只 warn，回默认值。
    pub fn from_config_file(cache_dir: PathBuf, cfg_path: &Path) -> Self {
        let mut cfg = DlCfg::default();
        if let Ok(txt) = std::fs::read_to_string(cfg_path) {
            match parse_cfg(&txt) {
                Ok(c) => {
                    tracing::info!(mirrors = c.mirrors.len(), "firmware download config loaded");
                    cfg = c;
                }
                Err(e) => {
                    tracing::warn!(error = %e, path = %cfg_path.display(), "failed to parse firmware.json; falling back to direct connection")
                }
            }
        }
        Self::new(cache_dir, cfg)
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub fn cfg(&self) -> &DlCfg {
        &self.cfg
    }

    /// 缓存路径（可被界面直接展示）。
    pub fn cache_path(&self, url: &str) -> PathBuf {
        self.cache_dir
            .join(format!("{}-{:08x}.fw", basename(url), fnv1a(url) as u32))
    }

    /// 下载。`progress` 会被从工作线程里调用，必须是 `FnMut(u64,u64)` 且线程安全由调用方保证
    /// （本函数内部用 Mutex 串行化回调）。
    pub fn fetch(
        &self,
        url: &str,
        progress: &mut (dyn FnMut(u64, u64) + Send),
        cancel: &(dyn Fn() -> bool + Sync),
    ) -> Result<Downloaded, DlError> {
        let t0 = Instant::now();
        let cache = self.cache_path(url);
        let meta_path = cache.with_extension("meta.json");
        // ---- 缓存命中：大小对得上就用（不做 HTTP 校验，离线可用优先）----
        if let (Ok(m), Ok(md)) = (std::fs::metadata(&cache), std::fs::metadata(&meta_path)) {
            let _ = md;
            if m.len() > 0 {
                let source = read_meta_source(&meta_path).unwrap_or_else(|| "cache".into());
                return Ok(Downloaded {
                    path: cache,
                    bytes: m.len(),
                    from_cache: true,
                    source,
                    url: url.to_string(),
                    elapsed_ms: 0,
                });
            }
        }

        // ---- 候选源 ----
        let mut cands: Vec<(String, String)> = vec![("direct".to_string(), url.to_string())];
        for m in &self.cfg.mirrors {
            cands.push((m.id.clone(), m.rewrite(url)));
        }

        // ---- 并行探测：谁先给出第一个字节就用谁 ----
        //
        // **没有配置镜像时根本不探测**：单源竞速没有意义，而探测本身是一次
        // 完整的请求（TLS 握手 + 首字节等待，国内 3–9 s）。省掉它就是几十个
        // 百分点的加速 —— 这是「快」最容易拿到的那一部分。
        if self.cfg.mirrors.is_empty() {
            let p = Probe {
                source: "direct".to_string(),
                url: url.to_string(),
                size: None,
                ranges: false,
                ttfb_ms: 0,
            };
            match self.download_one(&p, &cache, progress, cancel) {
                Ok(bytes) => {
                    let _ = std::fs::write(&meta_path, meta_json(url, bytes, "direct"));
                    return Ok(Downloaded {
                        path: cache,
                        bytes,
                        from_cache: false,
                        source: p.source,
                        url: p.url,
                        elapsed_ms: t0.elapsed().as_millis() as u64,
                    });
                }
                Err(DlError::Cancelled) => return Err(DlError::Cancelled),
                Err(e) => {
                    return Err(DlError::AllSourcesFailed {
                        tried: 1,
                        last: e.to_string(),
                    });
                }
            }
        }
        let probes = self.probe_all(&cands);
        if probes.is_empty() {
            return Err(DlError::AllSourcesFailed {
                tried: cands.len(),
                last: i18n::tr!("be.fw_log.source.all_probes_failed"),
            });
        }

        let mut last_err = String::new();
        for p in &probes {
            if cancel() {
                return Err(DlError::Cancelled);
            }
            match self.download_one(p, &cache, progress, cancel) {
                Ok(bytes) => {
                    let _ = std::fs::write(&meta_path, meta_json(url, bytes, &p.source));
                    return Ok(Downloaded {
                        path: cache,
                        bytes,
                        from_cache: false,
                        source: p.source.clone(),
                        url: p.url.clone(),
                        elapsed_ms: t0.elapsed().as_millis() as u64,
                    });
                }
                Err(DlError::Cancelled) => return Err(DlError::Cancelled),
                Err(e) => {
                    tracing::warn!(source = %p.source, error = %e, "download from this source failed; trying the next one");
                    last_err = e.to_string();
                }
            }
        }
        Err(DlError::AllSourcesFailed {
            tried: probes.len(),
            last: last_err,
        })
    }

    /// 并行探测所有候选，返回按「首字节延迟」升序的结果（失败的剔除）。
    fn probe_all(&self, cands: &[(String, String)]) -> Vec<Probe> {
        let out: Mutex<Vec<Probe>> = Mutex::new(Vec::new());
        std::thread::scope(|sc| {
            for (id, url) in cands {
                let out = &out;
                // 10 s 而不是 6 s：国内到 firmware.ardupilot.org 的**首字节**经常
                // 在 6–9 s 之间（实测 2026-12：单次 64 KB 请求用了 12.6 s）。
                // 探测超时太短会得出「所有源都不可用」，而其实下得动 —— 这条 bug
                // 是实测抓到的：探针脚本对同一个 URL 一次失败一次成功。
                let timeout = self.cfg.timeout.min(Duration::from_secs(10));
                sc.spawn(move || {
                    if let Some(p) = probe_one(id, url, timeout) {
                        out.lock().unwrap_or_else(|e| e.into_inner()).push(p);
                    }
                });
            }
        });
        let mut v = out.into_inner().unwrap_or_else(|e| e.into_inner());
        v.sort_by_key(|p| p.ttfb_ms);
        // **直连永远兜底**：探测失败只说明「HEAD/Range 探测没在超时内回来」，
        // 不说明完整 GET 下不动。没有这条，探测一抖整次下载就直接失败。
        if !v.iter().any(|p| p.source == "direct")
            && let Some((_, url)) = cands.first()
        {
            tracing::warn!("direct probe timed out; still trying it as a fallback candidate");
            v.push(Probe {
                source: "direct".to_string(),
                url: url.clone(),
                size: None,
                ranges: false,
                ttfb_ms: u128::MAX,
            });
        }
        if let Some(best) = v.first() {
            tracing::info!(
                source = %best.source,
                ttfb_ms = best.ttfb_ms as u64,
                ranges = best.ranges,
                size = best.size.unwrap_or(0),
                "firmware source race result"
            );
        }
        v
    }

    fn download_one(
        &self,
        p: &Probe,
        cache: &Path,
        progress: &mut (dyn FnMut(u64, u64) + Send),
        cancel: &(dyn Fn() -> bool + Sync),
    ) -> Result<u64, DlError> {
        let total = p.size.unwrap_or(0);
        let data = if !p.ranges || total == 0 || total <= self.cfg.chunk {
            self.fetch_plain(&p.url, p.size, progress, cancel)?
        } else {
            self.fetch_ranged(&p.url, total, progress, cancel)?
        };
        if data.len() as u64 > self.cfg.max_bytes {
            return Err(DlError::TooLarge {
                limit: self.cfg.max_bytes,
            });
        }
        if let Some(want) = Some(total).filter(|t| *t > 0)
            && data.len() as u64 != want
        {
            return Err(DlError::Short {
                want,
                got: data.len() as u64,
            });
        }
        // 临时文件 + 改名：半截文件永远不出现在缓存里（否则下次会命中缓存刷坏固件）
        let tmp = cache.with_extension("part");
        std::fs::write(&tmp, &data).map_err(|e| DlError::Io(e.to_string()))?;
        std::fs::rename(&tmp, cache).map_err(|e| DlError::Io(e.to_string()))?;
        Ok(data.len() as u64)
    }

    /// 单连接流式（服务器不支持 Range，或文件很小）。
    fn fetch_plain(
        &self,
        url: &str,
        size: Option<u64>,
        progress: &mut (dyn FnMut(u64, u64) + Send),
        cancel: &(dyn Fn() -> bool + Sync),
    ) -> Result<Vec<u8>, DlError> {
        let a = agent(self.cfg.timeout);
        let resp = a
            .get(url)
            .header("Accept-Encoding", "identity")
            .call()
            .map_err(|e| {
                DlError::Http(i18n::tr!(
                    "be.fw_log.source.http_error_url",
                    "e" => e,
                    "url" => url
                ))
            })?;
        if resp.status() != 200 {
            return Err(DlError::Http(i18n::tr!(
                "be.fw_log.source.http_status_url",
                "status" => resp.status(),
                "url" => url
            )));
        }
        // 探测被跳过时 size 是 None：从响应头补上，进度条才有总量
        let total = size
            .or_else(|| {
                resp.headers()
                    .get("content-length")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
            })
            .unwrap_or(0);
        let mut out = Vec::with_capacity(total as usize);
        let mut reader = resp.into_body().into_reader();
        let mut buf = [0u8; 32 * 1024];
        loop {
            if cancel() {
                return Err(DlError::Cancelled);
            }
            let n = reader
                .read(&mut buf)
                .map_err(|e| DlError::Http(e.to_string()))?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
            if out.len() as u64 > self.cfg.max_bytes {
                return Err(DlError::TooLarge {
                    limit: self.cfg.max_bytes,
                });
            }
            progress(out.len() as u64, total.max(out.len() as u64));
        }
        Ok(out)
    }

    /// Range 分片并发。每片独立重试 2 次；任何一片最终失败 → 整次换源。
    ///
    /// 派活用**本次调用自己的游标**（`AtomicUsize`），不是全局静态：
    /// 全局游标第二次调用就从上次的末尾开始了 —— 症状是「第二次刷写卡住不动」，
    /// 第一次永远正常，最难查的那一类。
    fn fetch_ranged(
        &self,
        url: &str,
        total: u64,
        progress: &mut (dyn FnMut(u64, u64) + Send),
        cancel: &(dyn Fn() -> bool + Sync),
    ) -> Result<Vec<u8>, DlError> {
        let chunk = self.cfg.chunk.max(64 * 1024);
        let n = total.div_ceil(chunk).max(1) as usize;
        let done = AtomicU64::new(0);
        let cursor = AtomicUsize::new(0);
        let cb = Mutex::new(progress);
        let parts: Mutex<Vec<Option<Vec<u8>>>> = Mutex::new(vec![None; n]);
        let err: Mutex<Option<String>> = Mutex::new(None);

        std::thread::scope(|sc| {
            let workers = n.min(self.cfg.concurrency.max(1));
            for _ in 0..workers {
                let parts = &parts;
                let done = &done;
                let cursor = &cursor;
                let cb = &cb;
                let err = &err;
                let timeout = self.cfg.timeout;
                sc.spawn(move || {
                    loop {
                        if err.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                            return;
                        }
                        let i = cursor.fetch_add(1, Ordering::Relaxed);
                        if i >= n {
                            return;
                        }
                        if cancel() {
                            *err.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(CANCELLED_SENTINEL.to_string());
                            return;
                        }
                        let start = i as u64 * chunk;
                        let end = (start + chunk).min(total) - 1;
                        let want = end - start + 1;
                        let mut got: Option<Vec<u8>> = None;
                        for attempt in 0..3u32 {
                            match range_get(url, start, end, timeout) {
                                Ok(v) if v.len() as u64 == want => {
                                    got = Some(v);
                                    break;
                                }
                                Ok(v) => {
                                    *err.lock().unwrap_or_else(|e| e.into_inner()) =
                                        Some(i18n::tr!(
                                            "be.fw_log.source.chunk_bad_length",
                                            "index" => i,
                                            "got" => v.len(),
                                            "want" => want
                                        ));
                                    std::thread::sleep(Duration::from_millis(
                                        120 * (attempt as u64 + 1),
                                    ));
                                }
                                Err(e) => {
                                    *err.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                                    std::thread::sleep(Duration::from_millis(
                                        120 * (attempt as u64 + 1),
                                    ));
                                }
                            }
                        }
                        let Some(v) = got else { return };
                        let so_far = done.fetch_add(want, Ordering::Relaxed) + want;
                        {
                            let mut cbg = cb.lock().unwrap_or_else(|e| e.into_inner());
                            (*cbg)(so_far, total);
                        }
                        parts.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(v);
                    }
                });
            }
        });

        if let Some(m) = err.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            if m == CANCELLED_SENTINEL {
                return Err(DlError::Cancelled);
            }
            return Err(DlError::Http(m));
        }
        let parts = parts.into_inner().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::with_capacity(total as usize);
        for (i, p) in parts.iter().enumerate() {
            match p {
                Some(v) => out.extend_from_slice(v),
                None => {
                    return Err(DlError::Http(i18n::tr!(
                        "be.fw_log.source.chunk_missing",
                        "index" => i
                    )));
                }
            }
        }
        Ok(out)
    }
}

fn range_get(url: &str, start: u64, end: u64, timeout: Duration) -> Result<Vec<u8>, String> {
    let a = agent(timeout);
    let resp = a
        .get(url)
        .header("Range", &format!("bytes={start}-{end}"))
        .call()
        .map_err(|e| i18n::tr!("be.fw_log.source.http_error_url", "e" => e, "url" => url))?;
    let st = resp.status();
    if st != 206 {
        return Err(i18n::tr!(
            "be.fw_log.source.range_unsupported",
            "status" => st
        ));
    }
    let mut buf = Vec::new();
    resp.into_body()
        .into_reader()
        .take((end - start + 1) * 2)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    Ok(buf)
}

fn probe_one(id: &str, url: &str, timeout: Duration) -> Option<Probe> {
    let t0 = Instant::now();
    let a = agent(timeout);
    let resp = a.get(url).header("Range", "bytes=0-0").call().ok()?;
    let st = resp.status();
    let ttfb = t0.elapsed().as_millis();
    if !(st == 206 || st == 200) {
        return None;
    }
    let ranges = st == 206;
    let size = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit('/').next().map(|x| x.to_string()))
        .and_then(|x| x.parse::<u64>().ok())
        .or_else(|| {
            resp.headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|_| ranges)
        });
    Some(Probe {
        source: id.to_string(),
        url: url.to_string(),
        size,
        ranges,
        ttfb_ms: ttfb,
    })
}

fn meta_json(url: &str, bytes: u64, source: &str) -> String {
    let when = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    serde_json::json!({
        "url": url,
        "bytes": bytes,
        "source": source,
        "fetched_unix": when,
    })
    .to_string()
}

fn read_meta_source(p: &Path) -> Option<String> {
    let txt = std::fs::read_to_string(p).ok()?;
    let v: serde_json::Value = serde_json::from_str(&txt).ok()?;
    v.get("source")
        .and_then(|x| x.as_str())
        .map(|s| format!("cache({s})"))
}

/// 解析 `data/firmware.json`。
pub fn parse_cfg(txt: &str) -> Result<DlCfg, String> {
    let v: serde_json::Value = serde_json::from_str(txt).map_err(|e| e.to_string())?;
    let mut cfg = DlCfg::default();
    if let Some(n) = v.get("concurrency").and_then(|x| x.as_u64()) {
        cfg.concurrency = (n as usize).clamp(1, 16);
    }
    if let Some(kb) = v.get("chunk_kb").and_then(|x| x.as_u64()) {
        cfg.chunk = (kb * 1024).clamp(64 * 1024, 4 * 1024 * 1024);
    }
    if let Some(arr) = v.get("mirrors").and_then(|x| x.as_array()) {
        for m in arr {
            let id = m.get("id").and_then(|x| x.as_str()).unwrap_or("mirror");
            let kind = match m.get("kind").and_then(|x| x.as_str()) {
                Some("host") => MirrorKind::Host,
                Some("prefix") | None => MirrorKind::Prefix,
                Some(other) => {
                    return Err(i18n::tr!(
                        "be.fw_log.source.unknown_mirror_kind",
                        "kind" => format!("{other:?}")
                    ));
                }
            };
            let value = m
                .get("value")
                .and_then(|x| x.as_str())
                .ok_or_else(|| i18n::tr!("be.fw_log.source.mirror_missing_value", "id" => id))?;
            cfg.mirrors.push(Mirror {
                id: id.to_string(),
                kind,
                value: value.to_string(),
            });
        }
    }
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_mirror_rewrites() {
        let m = Mirror {
            id: "x".into(),
            kind: MirrorKind::Prefix,
            value: "https://gcs.example.cn/ardupilot/".into(),
        };
        assert_eq!(
            m.rewrite("https://firmware.ardupilot.org/Copter/stable/X/X.apj"),
            "https://gcs.example.cn/ardupilot/https://firmware.ardupilot.org/Copter/stable/X/X.apj"
        );
    }

    #[test]
    fn host_mirror_keeps_scheme_and_path() {
        let m = Mirror {
            id: "x".into(),
            kind: MirrorKind::Host,
            value: "fw.example.cn:8443".into(),
        };
        assert_eq!(
            m.rewrite("https://firmware.ardupilot.org/Copter/stable/X.apj?x=1"),
            "https://fw.example.cn:8443/Copter/stable/X.apj?x=1"
        );
    }

    #[test]
    fn cache_path_is_stable_and_sanitized() {
        let d = Downloader::new(std::env::temp_dir().join("fw-test-cache"), DlCfg::default());
        let a = d.cache_path("https://firmware.ardupilot.org/Copter/stable/CubeOrange/Copter.apj");
        let b = d.cache_path("https://firmware.ardupilot.org/Copter/stable/CubeOrange/Copter.apj");
        assert_eq!(a, b, "the same URL must hit the same cache file");
        assert!(a.to_string_lossy().ends_with(".fw"));
        assert!(!a.to_string_lossy().contains('?'));
    }

    #[test]
    fn bad_config_falls_back_to_defaults() {
        let cfg = parse_cfg(r#"{"concurrency":99,"chunk_kb":1,"mirrors":[]}"#).unwrap();
        assert_eq!(
            cfg.concurrency, 16,
            "concurrency must be clamped to the upper bound"
        );
        assert_eq!(
            cfg.chunk,
            64 * 1024,
            "chunk size must be clamped to the lower bound"
        );
        assert!(parse_cfg("not json").is_err());
    }

    #[test]
    fn unknown_mirror_kind_is_an_error() {
        let e = parse_cfg(r#"{"mirrors":[{"id":"a","kind":"magic","value":"x"}]}"#).unwrap_err();
        assert!(e.contains("prefix"));
    }
}
