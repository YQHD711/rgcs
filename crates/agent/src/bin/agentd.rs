//! rgcs-agent：MCP 服务 + 站内 AI 的独立进程。
//!
//! 两种形态：
//!   agentd --stdio                      MCP over stdio（给 Claude Desktop / Codex CLI）
//!   agentd --http 127.0.0.1:8090 --log DIR
//!                                       MCP over HTTP(POST /mcp) + 站内 AI(POST /ai/ask)
//!
//! HTTP 形态的鉴权见 `serve_http` 的文档：默认只接受回环来源；绑到非回环地址
//! 必须同时给 `--token`（或环境变量 `RGCS_AGENT_TOKEN`）。
//!
//! ## 为什么先做成独立进程
//!
//! gcsd 是 4.56 MB 的 sidecar，进程里同时压着飞控链路。把 HTTP 服务、
//! TLS、模型调用塞进去，一次模型超时就会拖住飞控线程。Backend 是个 trait，
//! 将来要让 gcsd 内嵌，只需要在 gcsd 里实现它，协议层一行都不用改。

use agent::{
    Backend, Ctx,
    audit::Audit,
    llm::{self, LlmCfg},
    mcp,
    policy::Policy,
};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// 最简数据源：从磁盘上的日志取参数与固件家族。
///
/// 接真机时换成 gcsd 的实现（它持有 Hub）。这里保留是因为
/// **离线排障也要能用**：拿着飞手发来的日志，就能出诊断与建议。
struct FileBackend {
    params: Mutex<Vec<(String, f64)>>,
    fw: Mutex<tuning::Firmware>,
    log_dir: PathBuf,
}

impl Backend for FileBackend {
    fn snapshot(&self) -> Value {
        json!({
            "note": i18n::tr!("be.agent.agentd.standalone_note"),
            "link": { "phase": "offline" },
        })
    }
    fn params(&self) -> Vec<(String, f64)> {
        self.params.lock().unwrap().clone()
    }
    fn firmware(&self) -> tuning::Firmware {
        *self.fw.lock().unwrap()
    }
    fn link_status(&self) -> Value {
        json!({ "phase": "offline" })
    }
    fn submit_command(&self, _c: u16, _p: [f32; 7]) -> Result<u64, String> {
        Err(i18n::tr!("be.agent.agentd.standalone_no_fc"))
    }
    fn armed(&self) -> bool {
        false
    }
    fn log_dir(&self) -> PathBuf {
        self.log_dir.clone()
    }
}

impl FileBackend {
    fn load(&self, path: &str) {
        let p = PathBuf::from(path);
        let Ok(lf) = logparse::parse_any_file(&p) else {
            eprintln!("[agentd] cannot parse {path} (parameters and session will be empty)");
            return;
        };
        let fw = match lf.kind {
            logparse::FileKind::DataFlash => tuning::Firmware::ArduPilot,
            _ => tuning::Firmware::Px4,
        };
        *self.fw.lock().unwrap() = fw;
        *self.params.lock().unwrap() = lf.params.clone();
        eprintln!(
            "[agentd] loaded {path}: {} parameters, firmware {}",
            lf.params.len(),
            fw.name()
        );
    }
}

/// 取 `--key value` 形式的命令行参数。
fn arg(k: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    args.iter()
        .position(|a| a == k)
        .and_then(|i| args.get(i + 1).cloned())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let log_dir = PathBuf::from(arg("--log").unwrap_or_else(|| "data/logs".into()));
    let backend = Arc::new(FileBackend {
        params: Mutex::new(Vec::new()),
        fw: Mutex::new(tuning::Firmware::ArduPilot),
        log_dir,
    });
    if let Some(p) = arg("--params-from") {
        backend.load(&p);
    }
    let ctx = Ctx {
        backend: backend.clone(),
        policy: Arc::new(Policy::default()),
        audit: Arc::new(Audit::new(&PathBuf::from("data"))),
    };

    if args.iter().any(|a| a == "--stdio") {
        eprintln!("[agentd] MCP over stdio ready");
        if let Err(e) = mcp::serve_stdio(ctx) {
            eprintln!("[agentd] stdio exited: {e}");
            std::process::exit(1);
        }
        return;
    }

    let addr = arg("--http").unwrap_or_else(|| "127.0.0.1:8090".into());
    serve_http(&addr, ctx, backend);
}

/// 极简 HTTP：只支持 POST /mcp 与 POST /ai/ask，够用且没有依赖。
///
/// ## 安全边界（改动前这里是个洞）
///
/// 早先的实现「能连上就能调」：绑到任意地址、无鉴权、读请求没有超时、每条连接
/// 开一个线程且不设上限，还带 `access-control-allow-origin: *` —— 局域网里任何
/// 设备、乃至任何一个网页都能驱动这个进程去读日志、发命令。
///
/// 现在的规则与 `server` 的 `/mcp` 一致：
///
///   * 默认只接受**回环**来源；绑到非回环地址必须同时给 `--token`；
///   * 给了 token 就一律要 `x-gcs-token` 请求头（不用 query：MCP 客户端会把 URL
///     写进配置文件并同步到云端）；
///   * 读请求 10 秒超时 —— 否则一条不发的连接能永久占住一个线程（slowloris）；
///   * 并发连接上限 32，超出直接 503 —— 否则连接数就是线程数；
///   * 不再默认放开 CORS：要跨源访问显式给 `--cors-origin`。
fn serve_http(addr: &str, ctx: Ctx, backend: Arc<FileBackend>) {
    let token = std::env::var("RGCS_AGENT_TOKEN")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| arg("--token"));
    let cors_origin = arg("--cors-origin");

    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[agentd] failed to bind {addr}: {e}");
            std::process::exit(1);
        }
    };
    // 绑到非回环地址却没给 token：直接拒绝启动，而不是"能连上就能调"。
    let loopback = listener
        .local_addr()
        .map(|a| a.ip().is_loopback())
        .unwrap_or(false);
    if !loopback && token.is_none() {
        eprintln!(
            "[agentd] {addr} is not a loopback address: --token (or RGCS_AGENT_TOKEN) is required, \
             otherwise any device on the LAN can drive this process"
        );
        std::process::exit(1);
    }
    eprintln!(
        "[agentd] listening on http://{addr}  POST /mcp  POST /ai/ask  GET /ai/status (auth: {})",
        if token.is_some() {
            "x-gcs-token"
        } else {
            "loopback only"
        }
    );

    let in_flight = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for conn in listener.incoming() {
        let Ok(mut s) = conn else { continue };
        // 连接数就是线程数：超限直接拒，不排队。
        if in_flight.load(std::sync::atomic::Ordering::Relaxed) >= MAX_CONNS {
            let _ = s.write_all(
                b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
            continue;
        }
        let (ctx, backend) = (ctx.clone(), backend.clone());
        let (token, cors_origin) = (token.clone(), cors_origin.clone());
        let in_flight = in_flight.clone();
        in_flight.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::thread::spawn(move || {
            // 无论怎么退出都要把名额还回去，否则跑满 32 之后再也进不来。
            let _guard = ConnGuard(in_flight);
            handle_conn(
                &mut s,
                &ctx,
                &backend,
                token.as_deref(),
                cors_origin.as_deref(),
            );
        });
    }
}

/// 并发连接上限。超过就在 accept 之后立刻 503，不排队、不开线程。
const MAX_CONNS: usize = 32;
/// 读整个请求（含 body）的上限时间。
const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// 写响应的上限时间。
const WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// body 上限。MCP 的一行 JSON 不会有这么大，再大就是攻击。
const MAX_BODY: usize = 1 << 20;

/// 连接结束（正常返回、panic、提前 return）时归还并发名额。
struct ConnGuard(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        503 => "Service Unavailable",
        502 => "Bad Gateway",
        _ => "OK",
    }
}

fn handle_conn(
    s: &mut std::net::TcpStream,
    ctx: &Ctx,
    backend: &Arc<FileBackend>,
    token: Option<&str>,
    cors_origin: Option<&str>,
) {
    // 没有超时 = 一条不发的连接能永久占住一个线程（slowloris）。
    let _ = s.set_read_timeout(Some(READ_TIMEOUT));
    let _ = s.set_write_timeout(Some(WRITE_TIMEOUT));

    let mut buf = vec![0u8; MAX_BODY];
    let mut filled = 0usize;
    // 一次 read 未必读得完（TCP 分片），要按 content-length 补齐。
    let head_end = loop {
        if filled == buf.len() {
            let _ = s.write_all(
                b"HTTP/1.1 413 Payload Too Large\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
            return;
        }
        match s.read(&mut buf[filled..]) {
            Ok(0) => break None,
            Ok(n) => {
                filled += n;
                if let Some(i) = find_subslice(&buf[..filled], b"\r\n\r\n") {
                    break Some(i + 4);
                }
            }
            Err(_) => return, // 超时或连接断了：直接关，不回任何东西
        }
    };
    let Some(head_end) = head_end else { return };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let line = head.lines().next().unwrap_or_default();
    let mut it = line.split_whitespace();
    let method = it.next().unwrap_or_default().to_string();
    let path = it.next().unwrap_or_default().to_string();
    // content-length 更可靠：body 里可能有 \r\n\r\n
    let clen: usize = head
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
        .and_then(|l| l.split(':').nth(1))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    if clen > MAX_BODY {
        let _ = s.write_all(
            b"HTTP/1.1 413 Payload Too Large\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        );
        return;
    }
    // body 可能还没收全：按 content-length 补齐（受同一个读超时约束）。
    while filled < head_end + clen && filled < buf.len() {
        match s.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(_) => return,
        }
    }
    let end = (head_end + clen).min(filled);
    let body = String::from_utf8_lossy(&buf[head_end..end]).to_string();

    // 鉴权：给了 token 就一律要请求头（与 server 的 /mcp 同一套）。
    if let Some(want) = token {
        let got = head
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("x-gcs-token:"))
            .and_then(|l| l.split_once(':'))
            .map(|(_, v)| v.trim());
        if got != Some(want) {
            let out = json!({"error": i18n::tr!("be.agent.agentd.bad_token")}).to_string();
            let resp = format!(
                "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{out}",
                out.len()
            );
            let _ = s.write_all(resp.as_bytes());
            return;
        }
    }

    let (code, ctype, out) = match (method.as_str(), path.as_str()) {
        ("POST", "/mcp") => (
            200,
            "application/json",
            mcp::handle_line(ctx, &body).unwrap_or_else(|| "{}".into()),
        ),
        ("GET", "/ai/status") => {
            let cfg = LlmCfg::from_env();
            (
                200,
                "application/json",
                json!({
                    "available": cfg.is_some(),
                    "llm": cfg.map(|c| c.describe()),
                })
                .to_string(),
            )
        }
        ("POST", "/ai/ask") => {
            let v: Value = serde_json::from_str(&body).unwrap_or(json!({}));
            let q = v
                .get("question")
                .and_then(|x| x.as_str())
                .unwrap_or_default();
            let log = v.get("log").and_then(|x| x.as_str());
            if q.is_empty() {
                (
                    400,
                    "application/json",
                    json!({"error": i18n::tr!("be.agent.agentd.missing_question")}).to_string(),
                )
            } else {
                match LlmCfg::from_env() {
                    None => (
                        503,
                        "application/json",
                        json!({"error": i18n::tr!("be.agent.agentd.model_not_configured")})
                            .to_string(),
                    ),
                    Some(cfg) => {
                        if let Some(p) = log {
                            backend.load(p);
                        }
                        match llm::ask(ctx, &cfg, q, log) {
                            Ok(a) => (
                                200,
                                "application/json",
                                json!({"answer": a.text, "model": a.model, "context": a.context})
                                    .to_string(),
                            ),
                            Err(e) => (502, "application/json", json!({"error": e}).to_string()),
                        }
                    }
                }
            }
        }
        _ => (
            404,
            "application/json",
            json!({"error":"not found"}).to_string(),
        ),
    };
    // CORS 只在显式给了来源时才回：默认 `*` 会让任意网页都能驱动本进程。
    let cors = cors_origin
        .map(|o| format!("access-control-allow-origin: {o}\r\n"))
        .unwrap_or_default();
    let resp = format!(
        "HTTP/1.1 {code} {}\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\n{cors}connection: close\r\n\r\n{out}",
        reason(code),
        out.len()
    );
    let _ = s.write_all(resp.as_bytes());
}

/// 在 `hay` 里找 `needle` 的起始下标。
fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}
