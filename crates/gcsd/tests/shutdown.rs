use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::sleep,
    time::{Duration, Instant},
};

#[test]
fn shutdown_without_recording() {
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let data = std::env::temp_dir().join(format!("rgcs-shutdown-{}", std::process::id()));
    std::fs::create_dir(&data).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gcsd"))
        .args([
            "--listen",
            &addr.to_string(),
            "--source",
            "udpin:127.0.0.1:0",
            "--data-dir",
        ])
        .arg(&data)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut response = String::new();
    while Instant::now() < deadline {
        if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(100)) {
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            stream.write_all(b"POST /shutdown HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            let _ = stream.read_to_string(&mut response);
            break;
        }
        sleep(Duration::from_millis(50));
    }
    let deadline = Instant::now() + Duration::from_secs(4);
    while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
        sleep(Duration::from_millis(50));
    }
    let exited = child.try_wait().unwrap();
    if exited.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    std::fs::remove_dir_all(&data).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        exited.is_some_and(|s| s.success()),
        "shutdown did not stop the server"
    );
}

/// MAVLink 的 CRC-16/MCRF4XX（X.25）—— 与 `mavlink` crate / 假飞控测试同一算法。
fn x25(data: &[u8], mut crc: u16) -> u16 {
    for &b in data {
        let mut tmp = b ^ (crc & 0xFF) as u8;
        tmp ^= tmp << 4;
        crc = (crc >> 8) ^ ((tmp as u16) << 8) ^ ((tmp as u16) << 3) ^ ((tmp as u16) >> 4);
    }
    crc
}

/// 组一个 MAVLink v2 HEARTBEAT(0) 帧（未解锁、ArduPilot、四旋翼），仅测试端使用。
fn heartbeat_frame(seq: u8) -> Vec<u8> {
    let mut payload = Vec::with_capacity(9);
    payload.extend_from_slice(&0u32.to_le_bytes()); // custom_mode
    payload.push(2); // MAV_TYPE_QUADROTOR
    payload.push(3); // MAV_AUTOPILOT_ARDUPILOTMEGA
    payload.push(0); // base_mode: 未解锁
    payload.push(4); // MAV_STATE_ACTIVE
    payload.push(3); // mavlink_version
    let mut body = vec![payload.len() as u8, 0, 0, seq, 1, 1, 0, 0, 0];
    body.extend_from_slice(&payload);
    let crc = x25(&[50u8], x25(&body, 0xFFFF)); // HEARTBEAT 的 extra CRC = 50
    let mut out = vec![0xFD];
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

/// 按 tlog 线格式（8 字节大端时间戳 + 一个完整 MAVLink 帧）逐条走完整个文件，
/// 返回记录数；任何截断/半帧都会 panic。
fn tlog_record_count(bytes: &[u8]) -> usize {
    let mut i = 0usize;
    let mut n = 0usize;
    while i < bytes.len() {
        assert!(
            i + 8 <= bytes.len(),
            "trailing partial timestamp at the end of the tlog @ {i}"
        );
        i += 8;
        assert!(
            i < bytes.len(),
            "MAVLink frame header missing after the tlog timestamp @ {i}"
        );
        let magic = bytes[i];
        let frame_len = match magic {
            0xFD => {
                assert!(i + 3 <= bytes.len(), "incomplete v2 frame header @ {i}");
                let len = bytes[i + 1] as usize;
                let signed = bytes[i + 2] & 0x01 != 0;
                10 + len + 2 + if signed { 13 } else { 0 }
            }
            0xFE => {
                assert!(i + 2 <= bytes.len(), "incomplete v1 frame header @ {i}");
                let len = bytes[i + 1] as usize;
                8 + len
            }
            other => panic!("invalid MAVLink frame header 0x{other:02x} in the tlog record @ {i}"),
        };
        assert!(
            i + frame_len <= bytes.len(),
            "half frame at the end of the tlog (record {n}, frame length {frame_len}, {} bytes left) -- shutdown did not flush completely",
            bytes.len() - i
        );
        i += frame_len;
        n += 1;
    }
    n
}

/// `/shutdown` 的关停路径必须真的收尾：
/// * 链路 pump 在关停广播后退出，走正常 teardown + tlog flush；
/// * run 在合理时间内返回（进程成功退出）；
/// * tlog 文件里是完整的记录（没有半帧/半截时间戳），且至少有链路收到的心跳帧。
///
/// 以前 pump/supervisor 是 detached 任务：/shutdown 只让 serve 结束，pump 仍停在
/// 自己的 select 里，tlog 的收尾代码根本跑不到，只能靠进程被直接终止。
#[test]
fn shutdown_flushes_tlog_records() {
    // ---- 假飞控：接受 gcsd 的 TCP 连接并持续发心跳（让 pump 有帧可写 tlog） ----
    let veh_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let veh_addr = veh_listener.local_addr().unwrap();
    let stop_vehicle = Arc::new(AtomicBool::new(false));
    let stop_for_thread = stop_vehicle.clone();
    let vehicle = std::thread::spawn(move || {
        let Ok((mut sock, _)) = veh_listener.accept() else {
            return;
        };
        sock.set_write_timeout(Some(Duration::from_millis(500)))
            .ok();
        let mut seq = 0u8;
        while !stop_for_thread.load(Ordering::Relaxed) {
            if sock.write_all(&heartbeat_frame(seq)).is_err() {
                break;
            }
            seq = seq.wrapping_add(1);
            sleep(Duration::from_millis(40));
        }
    });

    // gcsd 自己 bind：先探一个空闲端口再放掉（和既有 shutdown 用例同法）。
    let http_addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let data = std::env::temp_dir().join(format!("rgcs-shutdown-tlog-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    let tlog_path = data.join("shutdown.tlog");

    let mut child = Command::new(env!("CARGO_BIN_EXE_gcsd"))
        .args([
            "--listen",
            &http_addr.to_string(),
            "--source",
            &format!("tcp:{veh_addr}"),
            "--data-dir",
        ])
        .arg(&data)
        .arg("--record-tlog")
        .arg(&tlog_path)
        // 捕获 stdout：要断言 pump 真的走了正常 teardown（tlog flush 那条 info 日志），
        // 而不只是进程靠 runtime drop 被强行终止。
        .env(
            "RUST_LOG",
            "gcsd=info,server=warn,transport=warn,mav_core=warn",
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    // 等到 HTTP 可连且 tlog 已有内容（说明链路已建立、pump 正在把收到的帧写进 tlog），
    // 再发 /shutdown —— 这样才真正覆盖「链路/录制进行中」的关停路径。
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut response = String::new();
    let mut ready = false;
    while Instant::now() < deadline {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        let tlog_has_data = std::fs::metadata(&tlog_path)
            .map(|m| m.len() > 0)
            .unwrap_or(false);
        if tlog_has_data
            && let Ok(mut stream) =
                TcpStream::connect_timeout(&http_addr, Duration::from_millis(100))
        {
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            stream
                .write_all(b"POST /shutdown HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
            let _ = stream.read_to_string(&mut response);
            ready = true;
            break;
        }
        sleep(Duration::from_millis(50));
    }

    // 等进程退出（关停应让 run 在合理时间内返回）。
    let deadline = Instant::now() + Duration::from_secs(6);
    while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
        sleep(Duration::from_millis(50));
    }
    let exited = child.try_wait().unwrap();
    if exited.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let mut logs = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut logs);
    }
    // tracing 在 CI（Linux/Windows 的管道输出）会带 ANSI 颜色码，例如 phase\x1b[0m=\x1b[0midle；
    // 先剥掉转义序列再断言文案，避免只在本地无颜色环境通过。
    let logs = strip_ansi(&logs);
    stop_vehicle.store(true, Ordering::Relaxed);
    let _ = vehicle.join();

    let bytes = std::fs::read(&tlog_path).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&data);

    assert!(
        ready,
        "gcsd did not establish the link and write a tlog within 15 s (response={response:?})"
    );
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        exited.is_some_and(|s| s.success()),
        "gcsd did not exit successfully within 6 s after shutdown"
    );
    assert!(!bytes.is_empty(), "the tlog file is empty after shutdown");
    let records = tlog_record_count(&bytes);
    assert!(
        records >= 1,
        "the tlog should contain at least one heartbeat record from the link, actual {records}"
    );
    assert!(
        logs.contains("Shutdown signal received"),
        "the pump should exit its select via the shutdown broadcast instead of being killed by the runtime; logs:\n{logs}"
    );
    assert!(
        logs.contains("tlog finalized"),
        "the pump should reach normal teardown and flush the tlog; logs:\n{logs}"
    );
    assert!(
        logs.contains("Shutdown complete") && logs.contains("phase=idle"),
        "hub.link_phase must be back to idle when run finishes; logs:\n{logs}"
    );
}

/// 去掉 ANSI SGR 颜色转义（tracing 的彩色输出），让日志断言不受 CI 终端环境差异影响。
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                while let Some(&n) = chars.peek() {
                    chars.next();
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[test]
fn strip_ansi_removes_sgr_sequences() {
    // 与 CI 日志一致：tracing 在 phase / = / idle 之间插入 SGR 转义。
    let raw = "Shutdown complete \u{1b}[3mphase\u{1b}[0m\u{1b}[2m=\u{1b}[0midle";
    let plain = strip_ansi(raw);
    assert_eq!(plain, "Shutdown complete phase=idle");
    assert!(plain.contains("Shutdown complete") && plain.contains("phase=idle"));
}
