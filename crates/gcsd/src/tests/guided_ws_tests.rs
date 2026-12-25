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
            .expect("cannot connect to the HTTP port");
        let req = format!(
            "GET /ws HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .await
            .expect("handshake write failed");
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        loop {
            let n = stream.read(&mut b).await.expect("handshake read failed");
            assert_eq!(n, 1, "the server disconnected during the handshake");
            head.push(b[0]);
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
            assert!(head.len() < 8192, "response headers are unusually long");
        }
        let text = String::from_utf8_lossy(&head).to_string();
        assert!(
            text.starts_with("HTTP/1.1 101"),
            "WS handshake failed: {text}"
        );
        Self {
            stream,
            buf: Vec::new(),
        }
    }

    // pub(super)：`params_coverage_ws_tests` 也要发控制帧，不重复抄一份掩码编码
    pub(super) async fn send_text(&mut self, text: &str) {
        let payload = text.as_bytes();
        assert!(
            payload.len() < 126,
            "test frame is too long; extended length encoding is needed"
        );
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        let mut frame = vec![0x81u8, 0x80 | payload.len() as u8];
        frame.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        self.stream
            .write_all(&frame)
            .await
            .expect("frame write failed");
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
    pub(super) async fn recv_until(&mut self, needle: &str, timeout: Duration) -> Option<String> {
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
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind failed");
    let veh_addr = listener.local_addr().expect("has an address");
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
        .expect("cannot connect to the fake FC");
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
        .expect("HTTP bind failed");
    let http_addr = http.local_addr().expect("has an address");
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
        assert!(
            waited < 4000,
            "heartbeat did not feed custom_mode within 4 s"
        );
    }

    let mut ws = WsClient::connect(http_addr.port()).await;
    // 无 token 时服务端先发 hello
    let hello = ws
        .recv_until("hello", Duration::from_secs(2))
        .await
        .expect("did not receive hello");
    assert!(hello.contains("\"hello\""), "{hello}");

    // 1) 正常路径：GUIDED + 合法坐标 → ack，并且飞控真的收到 msgid 86
    ws.send_text(r#"{"type":"guided.goto","lat":47.3977419,"lon":8.5455939,"alt":15.0}"#)
        .await;
    let ack = ws
        .recv_until("guided.ack", Duration::from_secs(3))
        .await
        .expect("did not receive guided.ack");
    assert!(ack.contains("guided.ack"), "{ack}");
    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("acked, but the FC never received SET_POSITION_TARGET_GLOBAL_INT")
        .expect("channel closed");

    // 2) 高度超范围 → bad_request（不 clamp，也不发出去）
    while rx.try_recv().is_ok() {}
    ws.send_text(r#"{"type":"guided.goto","lat":47.0,"lon":8.0,"alt":900.0}"#)
        .await;
    let bad = ws
        .recv_until("guided.error", Duration::from_secs(3))
        .await
        .expect("did not receive guided.error");
    assert!(bad.contains("bad_request"), "{bad}");
    assert!(
        bad.contains("alt"),
        "the error message should point at altitude: {bad}"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        rx.try_recv().is_err(),
        "a rejected target must not be sent to the FC"
    );

    // 3) 离开 GUIDED → not_guided，且提示先切模式
    mode.store(0, std::sync::atomic::Ordering::Relaxed); // STABILIZE
    let mut waited = 0u32;
    while hub.custom_mode().await == Some(4.0) {
        tokio::time::sleep(Duration::from_millis(50)).await;
        waited += 50;
        assert!(waited < 3000, "the fake FC mode switch did not take effect");
    }
    while rx.try_recv().is_ok() {}
    ws.send_text(r#"{"type":"guided.goto","lat":47.0,"lon":8.0,"alt":15.0}"#)
        .await;
    let ng = ws
        .recv_until("not_guided", Duration::from_secs(3))
        .await
        .expect("did not receive not_guided");
    assert!(
        ng.contains("GUIDED"),
        "the hint should say to switch to GUIDED first: {ng}"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        rx.try_recv().is_err(),
        "no position target when not in GUIDED"
    );
}
