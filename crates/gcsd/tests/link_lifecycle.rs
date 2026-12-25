//! 统一连接管理（gcsd::link）的端到端生命周期测试。
//!
//! 用真实 `gcsd` 二进制 + 内存假飞控（TCP，周期性发合法 MAVLink v2 HEARTBEAT）+ 手写 WS 客户端：
//! 不需要 SITL，却能验证 `link.status` 的 phase/source/retry_*/probe_*/last_ok/recent/candidates 与
//! `link.connect` / `link.disconnect` 的命令语义：
//!
//! 1. auto 探测命中假飞控：source=auto、endpoint 展开为具体 TCP 端点、候选/最近使用/上次成功落盘；
//! 2. 失败 + `link_retry_s: 0`：只试一轮，停在 idle 并保留 error，不再后台重试；
//! 3. 已连接链路掉线：按 `link_retry_s` 进入 disconnected（retry_attempt=1、retry_in_s 倒计时），
//!    对端恢复后自动重连成功并复位 attempt；
//! 4. disconnected 等待期间 `link.disconnect`：立刻回 idle、不再重试（自动探测失败/重试阶段也有停止入口）。

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

// ---------- 假飞控：持续发合法 MAVLink v2 HEARTBEAT；cut() 断开现有连接但保留监听（可恢复） ----------

fn x25(data: &[u8], mut crc: u16) -> u16 {
    for &b in data {
        let mut tmp = b ^ (crc & 0xFF) as u8;
        tmp ^= tmp << 4;
        crc = (crc >> 8) ^ ((tmp as u16) << 8) ^ ((tmp as u16) << 3) ^ ((tmp as u16) >> 4);
    }
    crc
}

/// MAVLink v2 HEARTBEAT(0)（ArduPilot 四旋翼、未解锁）。
fn heartbeat_frame(seq: u8) -> Vec<u8> {
    let mut payload = Vec::with_capacity(9);
    payload.extend_from_slice(&0u32.to_le_bytes());
    payload.extend_from_slice(&[2, 3, 0, 4, 3]);
    let mut body = vec![payload.len() as u8, 0, 0, seq, 1, 1, 0, 0, 0];
    body.extend_from_slice(&payload);
    let crc = x25(&[50u8], x25(&body, 0xFFFF));
    let mut out = vec![0xFD];
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

struct FakeFc {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    cut: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

impl FakeFc {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let cut = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let cut_t = cut.clone();
        let accept = thread::spawn(move || {
            while !stop_t.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let stop_c = stop_t.clone();
                        let cut_c = cut_t.clone();
                        thread::spawn(move || {
                            let _ = stream.set_nodelay(true);
                            let mut writer = stream.try_clone().unwrap();
                            let mut reader = stream;
                            let mut seq = 0u8;
                            loop {
                                if stop_c.load(Ordering::Relaxed) || cut_c.load(Ordering::Relaxed) {
                                    break;
                                }
                                if writer.write_all(&heartbeat_frame(seq)).is_err() {
                                    break;
                                }
                                seq = seq.wrapping_add(1);
                                // 清掉 gcsd 发来的字节（流请求/参数请求等），避免写缓冲堵住
                                let _ = reader.set_read_timeout(Some(Duration::from_millis(20)));
                                let mut buf = [0u8; 512];
                                let _ = reader.read(&mut buf);
                                thread::sleep(Duration::from_millis(100));
                            }
                        });
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20))
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            cut,
            accept: Some(accept),
        }
    }

    fn endpoint(&self) -> String {
        format!("tcp:{}", self.addr)
    }

    /// 模拟掉线：断开现有连接；仍接受新连接直到 `resume()`（配合验证重连失败/成功）。
    fn cut(&self) {
        self.cut.store(true, Ordering::Relaxed);
    }

    fn resume(&self) {
        self.cut.store(false, Ordering::Relaxed);
    }
}

impl Drop for FakeFc {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.accept.take() {
            let _ = h.join();
        }
    }
}

// ---------- 同步最小 WS 客户端（文本帧） ----------

struct Ws {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl Ws {
    /// 尝试建一条 ws 连接并完成握手；失败返回 Err（由调用方重试并附带 gcsd 日志）。
    fn try_connect(port: u16) -> Result<Ws, String> {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(500))
            .map_err(|e| format!("TcpStream::connect: {e}"))?;
        stream
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        stream.set_nodelay(true).unwrap();
        let req = format!(
            "GET /ws HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("write WS handshake request: {e}"))?;
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        loop {
            match stream.read(&mut b) {
                Ok(1) => {
                    head.push(b[0]);
                    if head.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                Ok(_) => return Err("WS handshake: gcsd closed the connection".into()),
                Err(e) => return Err(format!("WS handshake read failed: {e}")),
            }
        }
        let text = String::from_utf8_lossy(&head).to_string();
        if !text.starts_with("HTTP/1.1 101") {
            return Err(format!("WS handshake failed: {text}"));
        }
        Ok(Ws {
            stream,
            buf: Vec::new(),
        })
    }

    fn send_json(&mut self, v: serde_json::Value) {
        let payload = v.to_string();
        let bytes = payload.as_bytes();
        let mut frame = vec![0x81u8];
        if bytes.len() < 126 {
            frame.push(0x80 | bytes.len() as u8);
        } else {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        }
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        frame.extend_from_slice(&mask);
        for (i, b) in bytes.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        self.stream.write_all(&frame).unwrap();
    }

    /// 从缓冲里解析一个完整 WS 帧；返回 (opcode, payload)。
    fn take_frame(&mut self) -> Option<(u8, Vec<u8>)> {
        if self.buf.len() < 2 {
            return None;
        }
        let opcode = self.buf[0] & 0x0F;
        let masked = self.buf[1] & 0x80 != 0;
        let mut len = (self.buf[1] & 0x7F) as usize;
        let mut off = 2usize;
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
            len = u64::from_be_bytes(self.buf[2..10].try_into().unwrap()) as usize;
            off = 10;
        }
        let mask_off = if masked {
            if self.buf.len() < off + 4 {
                return None;
            }
            let m = self.buf[off..off + 4].to_vec();
            off += 4;
            Some(m)
        } else {
            None
        };
        if self.buf.len() < off + len {
            return None;
        }
        let mut payload = self.buf[off..off + len].to_vec();
        if let Some(m) = mask_off {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= m[i % 4];
            }
        }
        self.buf.drain(..off + len);
        Some((opcode, payload))
    }

    /// 等到满足 `pred` 的 link.status 帧（同时把最新一帧存进 `last` 由调用方读取）。
    fn wait_status(
        &mut self,
        pred: impl Fn(&serde_json::Value) -> bool,
        timeout: Duration,
    ) -> Option<serde_json::Value> {
        let deadline = Instant::now() + timeout;
        let mut last = None;
        loop {
            while let Some((opcode, payload)) = self.take_frame() {
                if opcode != 0x1 {
                    continue;
                }
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&payload) {
                    if v.get("type").and_then(|x| x.as_str()) == Some("link.status") {
                        if pred(&v) {
                            return Some(v);
                        }
                        last = Some(v);
                    }
                }
            }
            if Instant::now() >= deadline {
                return last;
            }
            let mut tmp = [0u8; 4096];
            match self.stream.read(&mut tmp) {
                Ok(n) if n > 0 => self.buf.extend_from_slice(&tmp[..n]),
                Ok(_) => return last,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => return last,
            }
        }
    }
}

// ---------- gcsd 子进程辅助 ----------

/// 进程内唯一的测试端口：用固定高位区间 + 原子递增，避免并行测试各自 `bind(0)` 后关闭再被复用的 TOCTOU
/// （Linux 上实测两个用例可能拿到同一端口，导致 gcsd 绑定失败后把另一个用例的端口当成自己的）。
fn test_port() -> u16 {
    use std::sync::atomic::AtomicU16;
    static NEXT: AtomicU16 = AtomicU16::new(28710);
    for _ in 0..200 {
        let p = NEXT.fetch_add(1, Ordering::Relaxed);
        if TcpListener::bind(("127.0.0.1", p)).is_ok() {
            return p;
        }
    }
    panic!("no free test port available");
}

fn temp_data(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rgcs-link-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// 一次真实的 HTTP `/healthz` 请求：200 才说明 gcsd 的 axum 服务已经在 accept。
///
/// 只探 TCP connect 不够——gcsd 在初始化一开始就 `TcpListener::bind`（见 `run`），
/// 内核会替它完成握手进 backlog，但 axum `serve_on` 可能还没起来；Linux CI 慢机上
/// 这会骗过就绪检查，随后 `Ws::connect` 偶发 `ConnectionRefused`。
fn http_health_ok(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(200)) else {
        return false;
    };
    s.set_read_timeout(Some(Duration::from_millis(400))).ok();
    s.set_write_timeout(Some(Duration::from_millis(400))).ok();
    if s.write_all(b"GET /healthz HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 256];
    match s.read(&mut buf) {
        Ok(n) => String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"),
        Err(_) => false,
    }
}

/// 子进程日志尾部（panic 时贴出来，免得 CI 失败只剩一句 ConnectionRefused）。
fn read_tail(path: &std::path::Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(25);
    lines[from..].join("\n")
}

struct Gcsd {
    child: Child,
    port: u16,
    data: PathBuf,
    stderr_log: PathBuf,
}

impl Gcsd {
    fn start(tag: &str, source: &str, settings: serde_json::Value) -> Gcsd {
        let data = temp_data(tag);
        std::fs::write(data.join("settings.json"), settings.to_string()).unwrap();
        let port = test_port();
        let out_log = data.join("gcsd-stdout.log");
        let err_log = data.join("gcsd-stderr.log");
        let out_file = std::fs::File::create(&out_log).unwrap();
        let err_file = std::fs::File::create(&err_log).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_gcsd"))
            .args([
                "--listen",
                &format!("127.0.0.1:{port}"),
                "--source",
                source,
                "--data-dir",
                data.to_str().unwrap(),
                "--log-dir",
                data.join("logs").to_str().unwrap(),
                "--web",
                data.join("no-web").to_str().unwrap(),
                // 全并发探测会把本机串口的真飞控和测试端点一起探（开发机上 COM14 约 20ms 命中），
                // 测 auto 失败的用例会被真机抢走；测试只用 TCP 候选，跳过串口枚举。
                "--no-serial",
            ])
            .stdout(Stdio::from(out_file))
            .stderr(Stdio::from(err_file))
            .spawn()
            .unwrap();
        // 等真正的 HTTP /healthz 200（而不是只等 TCP connect 成功）：确保 axum 已开始 accept。
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                panic!(
                    "gcsd exited early after startup ({tag}, {status})\n--- stdout ---\n{}\n--- stderr ---\n{}",
                    read_tail(&out_log),
                    read_tail(&err_log)
                );
            }
            if http_health_ok(port) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "gcsd was not ready within 20s ({tag})\n--- stdout ---\n{}\n--- stderr ---\n{}",
                read_tail(&out_log),
                read_tail(&err_log)
            );
            thread::sleep(Duration::from_millis(50));
        }
        Gcsd {
            child,
            port,
            data,
            stderr_log: err_log,
        }
    }

    fn ws(&self) -> Ws {
        // /healthz 已 200，正常一次就成；仍留 5s 重试，并在最终失败时贴出 gcsd 日志尾部。
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match Ws::try_connect(self.port) {
                Ok(w) => return w,
                Err(e) => {
                    assert!(
                        Instant::now() < deadline,
                        "cannot connect to gcsd WebSocket (port {}): {e}\n--- stderr ---\n{}",
                        self.port,
                        read_tail(&self.stderr_log)
                    );
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}

impl Drop for Gcsd {
    fn drop(&mut self) {
        if let Ok(Some(_)) = self.child.try_wait() {
            let _ = std::fs::remove_dir_all(&self.data);
            return;
        }
        // 先试优雅 /shutdown，再兜底 kill；不依赖本文件的 gcsd 状态。
        let _ = TcpStream::connect(("127.0.0.1", self.port)).and_then(|mut s| {
            s.set_write_timeout(Some(Duration::from_millis(500))).ok();
            s.write_all(b"POST /shutdown HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

#[test]
fn auto_probe_hits_fake_controller_and_reports_diagnostics() {
    let fc = FakeFc::start();
    let g = Gcsd::start(
        "auto-hit",
        "auto",
        serde_json::json!({"auto_connect": [fc.endpoint()], "link_retry_s": 0}),
    );
    let mut ws = g.ws();
    let connected = ws
        .wait_status(|v| v["phase"] == "connected", Duration::from_secs(12))
        .expect("should receive link.status");
    assert_eq!(
        connected["phase"], "connected",
        "auto should connect after a candidate is hit: {connected}"
    );
    assert_eq!(
        connected["endpoint"],
        fc.endpoint().as_str(),
        "endpoint must resolve to the endpoint actually connected"
    );
    assert_eq!(connected["source"], "auto");
    assert_eq!(connected["retry_attempt"], 0);
    assert!(connected["retry_in_s"].is_null());
    assert_eq!(connected["retry_interval_s"], 0.0);
    assert!(connected["probe_done"].is_null() && connected["probe_total"].is_null());
    assert_eq!(connected["last_ok"], fc.endpoint().as_str());
    let recent = connected["recent"].as_array().unwrap();
    assert_eq!(
        recent[0],
        fc.endpoint().as_str(),
        "the successful endpoint should be first in recent"
    );
    let cands = connected["candidates"].as_array().unwrap();
    assert_eq!(
        cands[0],
        fc.endpoint().as_str(),
        "the first candidate should be the user-defined candidate"
    );
    assert!(!cands.is_empty());

    // 落盘：link-state.json（统一后的单一真源）
    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(g.data.join("link-state.json"))
            .expect("link-state.json should be written"),
    )
    .unwrap();
    assert_eq!(state["last_ok"], fc.endpoint().as_str());
    // 兼容：不再写旧 last-link.txt（单一真源）
    assert!(!g.data.join("last-link.txt").exists());

    // 已连接时 link.disconnect → idle，source 清空，不再自动重连
    ws.send_json(serde_json::json!({"type": "link.disconnect"}));
    let idle = ws
        .wait_status(
            |v| v["phase"] == "idle" && v["source"] == "",
            Duration::from_secs(4),
        )
        .expect("should receive idle");
    assert_eq!(idle["phase"], "idle");
    assert!(idle["endpoint"].as_str().unwrap_or("").is_empty());
    // 再等一会儿确认没有偷偷重连
    let after = ws.wait_status(|v| v["phase"] == "connected", Duration::from_millis(900));
    assert!(
        after
            .as_ref()
            .map(|v| v["phase"] != "connected")
            .unwrap_or(true),
        "must not reconnect automatically after the user disconnects"
    );
    drop(fc);
}

#[test]
fn manual_failure_with_retry_zero_stops_at_idle() {
    let dead_port = test_port();
    let ep = format!("tcp:127.0.0.1:{dead_port}");
    let g = Gcsd::start("manual-fail", &ep, serde_json::json!({"link_retry_s": 0}));
    let mut ws = g.ws();
    let idle = ws
        .wait_status(
            |v| v["phase"] == "idle" && v["error"].as_str().is_some_and(|e| !e.is_empty()),
            Duration::from_secs(8),
        )
        .expect("after failure it should stay idle with an error");
    assert_eq!(idle["phase"], "idle");
    assert_eq!(idle["source"], "manual");
    assert_eq!(idle["retry_attempt"], 0);
    assert!(idle["retry_in_s"].is_null());
    assert_eq!(idle["retry_interval_s"], 0.0);
    // D-029：结构化错误码 + 参数 + 英文回退（前端按 errors.<code> 词典渲染 zh-CN/en）
    assert_eq!(idle["error_code"], "link.tcp_refused");
    assert_eq!(idle["error_params"]["endpoint"], ep.as_str());
    let err = idle["error"].as_str().unwrap();
    assert!(
        err.contains("No service is listening"),
        "error should fall back to English and explain the reason: {err}"
    );
    // `link_retry_s: 0` = 只试一轮：1.5s 后仍是 idle（没有后台重试）
    let still = ws
        .wait_status(
            |v| v["phase"] == "connected" || v["phase"] == "disconnected",
            Duration::from_millis(1500),
        )
        .unwrap_or_else(|| idle.clone());
    assert_eq!(
        still["phase"], "idle",
        "with link_retry_s=0 it must not retry after failure: {still}"
    );
    assert_eq!(still["retry_attempt"], 0);
}

#[test]
fn failed_auto_probe_with_retry_zero_stops_at_idle() {
    let dead_port = test_port();
    let ep = format!("tcp:127.0.0.1:{dead_port}");
    let g = Gcsd::start(
        "auto-fail",
        "auto",
        serde_json::json!({"auto_connect": [ep.clone()], "link_retry_s": 0}),
    );
    let mut ws = g.ws();
    let idle = ws
        .wait_status(
            |v| v["phase"] == "idle" && v["error_code"] == "link.autoprobe_failed",
            Duration::from_secs(20),
        )
        .expect("after auto-probe failure it should stay idle with the link.autoprobe_failed error code");
    assert_eq!(idle["phase"], "idle");
    assert_eq!(idle["source"], "auto");
    assert_eq!(idle["retry_attempt"], 0);
    assert!(idle["retry_in_s"].is_null());
    let cands = idle["candidates"].as_array().unwrap();
    assert_eq!(cands[0], ep.as_str());
    // 1.5s 内不应重新进入 connecting（只试一轮，失败即停）
    let still = ws
        .wait_status(|v| v["phase"] == "connecting", Duration::from_millis(1500))
        .unwrap_or_else(|| idle.clone());
    assert_eq!(
        still["phase"], "idle",
        "with link_retry_s=0, auto failure must not retry in the background: {still}"
    );
    assert_eq!(still["error_code"], "link.autoprobe_failed");
    assert_eq!(
        still["error_params"]["groups"].as_u64().unwrap(),
        still["candidates"].as_array().unwrap().len() as u64,
        "error_params.groups should match the number of candidate groups"
    );
    assert!(
        still["error"]
            .as_str()
            .unwrap()
            .contains("Auto-connect found no vehicle")
    );
}

#[test]
fn dropped_link_reconnects_with_configured_interval_and_stops_on_disconnect() {
    let fc = FakeFc::start();
    let ep = fc.endpoint();
    let g = Gcsd::start("drop-retry", &ep, serde_json::json!({"link_retry_s": 0.5}));
    let mut ws = g.ws();
    let connected = ws
        .wait_status(|v| v["phase"] == "connected", Duration::from_secs(10))
        .expect("the manual endpoint should connect to the fake flight controller");
    assert_eq!(connected["source"], "manual");
    assert_eq!(connected["retry_interval_s"], 0.5);

    // 掉线：断开现有连接但保持监听（此时新连接会被立刻关闭 → 重试失败、attempt 递增）
    fc.cut();
    let disc = ws
        .wait_status(
            |v| {
                v["phase"] == "disconnected"
                    && v["retry_attempt"].as_u64().unwrap_or(0) >= 1
                    && v["retry_in_s"].as_f64().is_some()
            },
            Duration::from_secs(12),
        )
        .expect("after the link drops it should enter disconnected and retry every 0.5s");
    assert_eq!(disc["phase"], "disconnected");
    assert_eq!(disc["retry_interval_s"], 0.5);
    let attempt = disc["retry_attempt"].as_u64().unwrap();
    assert!(attempt >= 1);
    let retry_in = disc["retry_in_s"].as_f64().unwrap();
    assert!(
        retry_in > 0.0 && retry_in <= 0.6,
        "the countdown must not exceed the interval: {retry_in}"
    );
    assert_eq!(disc["error_code"], "link.interrupted");
    assert!(
        disc["error_params"]
            .as_object()
            .is_some_and(|o| o.is_empty())
    );
    let err = disc["error"].as_str().unwrap_or("");
    assert!(
        err.contains("Link interrupted"),
        "a dropped link should carry a reason: {disc}"
    );

    // 对端恢复：下一次重试应连上并复位 attempt / 清 error
    fc.resume();
    let again = ws
        .wait_status(
            |v| {
                v["phase"] == "connected"
                    && v["retry_attempt"] == 0
                    && v["error"] == ""
                    && v["error_code"] == ""
                    && v["error_params"].as_object().is_some_and(|o| o.is_empty())
            },
            Duration::from_secs(12),
        )
        .expect("after the peer recovers it should reconnect at the configured interval and reset attempt");
    assert_eq!(again["phase"], "connected");
    assert_eq!(again["endpoint"], ep.as_str());
    assert_eq!(again["last_ok"], ep.as_str());

    // 再掉线，在等待重试（disconnected）时点「停止/断开」：立刻回 idle，不再重试
    fc.cut();
    let waiting = ws
        .wait_status(
            |v| v["phase"] == "disconnected" && v["retry_in_s"].as_f64().is_some(),
            Duration::from_secs(12),
        )
        .expect("the second drop should enter disconnected");
    assert!(waiting["retry_attempt"].as_u64().unwrap() >= 1);
    ws.send_json(serde_json::json!({"type": "link.disconnect"}));
    let idle = ws
        .wait_status(|v| v["phase"] == "idle", Duration::from_secs(3))
        .expect("link.disconnect during disconnected should immediately return to idle");
    assert_eq!(idle["phase"], "idle");
    assert_eq!(idle["retry_attempt"], 0);
    assert!(idle["retry_in_s"].is_null());
    assert_eq!(idle["source"], "");
    // 恢复对端并等待：不应自动重连（用户已停止）
    fc.resume();
    let later = ws
        .wait_status(|v| v["phase"] == "connected", Duration::from_millis(1800))
        .unwrap_or_else(|| idle.clone());
    assert_eq!(
        later["phase"], "idle",
        "after the user stops it, no automatic reconnect even if the peer recovers: {later}"
    );
    drop(fc);
}
