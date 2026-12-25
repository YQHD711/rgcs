//! 联机冒烟（`#[ignore]`）：对着**活的** ArduCopter SITL 跑一遍 T1-002 的真实链路。
//!
//! 运行方式（默认连 `tcpout:127.0.0.1:5762`）：
//!
//! ```powershell
//! $env:SITL_TCP = "tcpout:127.0.0.1:5762"
//! cargo test -p params --release --test sitl_live -- --ignored --nocapture
//! ```
//!
//! 为什么默认用 5762 而不是 5760：本机 SITL（ArduCopter，pid 常驻）同时监听
//! 5760 / 5762 / 5763 三路 TCP。5760 被 gcsd 独占（SITL 的虚拟串口是单客户端语义），
//! 5762 没有客户端连接、且同样在推 MAVLink v2 帧，因此在这里做实测不会抢别人的链路。
//!
//! 本测试验证两件事：
//! 1. **重传路径**：`PARAM_REQUEST_READ`（按名字，index=-1）能被飞控正确应答；
//! 2. **全量路径**：`PARAM_REQUEST_LIST` -> 连续 `PARAM_VALUE` -> 收齐，
//!    并把收到的名字与 pdef 元数据对账（能命中的比例 / 未知参数 / 展示精度）。

use std::time::{Duration, Instant};

use mavlink::MavConnection;
use mavlink::dialects::all::*;
use params::{FetchConfig, IncomingParam, ParamRequest, ParamService, ParamType, load_pdef_file};

// mavlink crate 的地址 scheme 是 `tcpout:`（客户端）/`tcpin:`（服务端），不是 `tcp:`
const DEFAULT_ADDR: &str = "tcpout:127.0.0.1:5762";

fn gcs_header() -> mavlink::MavHeader {
    mavlink::MavHeader {
        system_id: 255,
        component_id: 190, // MAV_COMP_ID_MISSIONPLANNER：避免和 gcsd 的 sysid 撞
        sequence: 0,
    }
}

/// 把内部 `ParamRequest` 翻译成 MAVLink 消息（这就是 gcsd 需要写的那层适配）。
fn to_mav_message(req: ParamRequest) -> MavMessage {
    match req {
        ParamRequest::RequestList {
            start_index: _,
            end_index: _,
        } => MavMessage::PARAM_REQUEST_LIST(PARAM_REQUEST_LIST_DATA {
            target_system: 1,
            target_component: 1,
            // 注意：本仓库 mavlink 0.21 打进的 common.xml 版本里 PARAM_REQUEST_LIST 只有
            // target_system / target_component 两个字段（DIALECT 较老），因此 start/end
            // 无处可放 —— ArduPilot 本来也忽略它们，全表拉取照常工作。
        }),
        ParamRequest::RequestRead { name, index } => {
            MavMessage::PARAM_REQUEST_READ(PARAM_REQUEST_READ_DATA {
                target_system: 1,
                target_component: 1,
                param_id: name.as_str().into(),
                param_index: index,
            })
        }
    }
}

/// 读一帧；`mavlink` 的 TCP 同步连接自带 100 ms 读超时（tcp/sync.rs:16），
/// 超时只是"暂时没数据"，不能当致命错误 —— 这正是轮询式状态机要处理的情况。
fn recv_msg(conn: &mavlink::Connection<MavMessage>) -> Option<MavMessage> {
    match conn.recv() {
        Ok((_header, msg)) => Some(msg),
        Err(mavlink::error::MessageReadError::Io(err))
            if err.kind() == std::io::ErrorKind::TimedOut =>
        {
            None
        }
        // 其它错误（对端关闭等）也返回 None，让外层按预算退出
        Err(_) => None,
    }
}

/// 把飞控的 `PARAM_VALUE` 翻译成内部 `IncomingParam`。
fn from_param_value(d: &PARAM_VALUE_DATA) -> IncomingParam {
    let name = d
        .param_id
        .to_str()
        .unwrap_or_default()
        .trim_end_matches('\0')
        .to_string();
    IncomingParam {
        name,
        value: d.param_value,
        // MavParamType 是 #[repr(u32)] 的字段枚举，直接窄化成 u8 就是 MAV_PARAM_TYPE_* 取值
        param_type: ParamType::from_u8(d.param_type as u32 as u8),
        index: d.param_index,
        count: d.param_count,
    }
}

#[test]
#[ignore = "requires a running SITL (default tcpout:127.0.0.1:5762)"]
fn sitl_full_param_fetch() {
    let addr = std::env::var("SITL_TCP").unwrap_or_else(|_| DEFAULT_ADDR.to_string());
    println!("Connecting to {}", addr);
    let conn = mavlink::connect::<MavMessage>(&addr).expect("failed to connect to SITL");
    let header = gcs_header();

    // 飞控需要先认识我们（HEARTBEAT），再谈参数
    conn.send(
        &header,
        &mavlink::dialects::all::MavMessage::HEARTBEAT(HEARTBEAT_DATA {
            custom_mode: 0,
            mavtype: MavType::MAV_TYPE_GCS,
            autopilot: MavAutopilot::MAV_AUTOPILOT_INVALID,
            base_mode: MavModeFlag::empty(),
            system_status: MavState::MAV_STATE_ACTIVE,
            mavlink_version: 3,
        }),
    )
    .expect("failed to send HEARTBEAT");

    // 本地元数据（真实 pdef.xml）
    let meta_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/apm.pdef.xml");
    let t_load = Instant::now();
    let idx = std::sync::Arc::new(load_pdef_file(&meta_path).expect("failed to parse pdef"));
    println!(
        "pdef metadata: {} entries, loaded in {:?}",
        idx.len(),
        t_load.elapsed()
    );

    let mut svc = ParamService::new(idx.clone());
    svc.set_config(FetchConfig {
        timeout_ms: 1500,
        max_inflight: 12,
        max_retry_rounds: 5,
    });

    // ---------- 阶段 A：按名字补拉一条（PARAM_REQUEST_READ, index=-1） ----------
    println!("--- Phase A: PARAM_REQUEST_READ (by name) ---");
    // 注意：本机 SITL 没有 SYSID_THISMAV（实测 0 回应），用 FORMAT_VERSION 作探针
    let probe = "FORMAT_VERSION";
    conn.send(
        &header,
        &to_mav_message(ParamRequest::RequestRead {
            name: probe.to_string(),
            index: -1,
        }),
    )
    .expect("failed to send PARAM_REQUEST_READ");

    let deadline = Instant::now() + Duration::from_secs(8);
    let mut probe_got = false;
    while Instant::now() < deadline && !probe_got {
        let Some(msg) = recv_msg(&conn) else { continue };
        if let MavMessage::PARAM_VALUE(d) = msg {
            let incoming = from_param_value(&d);
            if incoming.name == probe {
                println!(
                    "Retry fetch succeeded: {} = {:?} (type {:?}, index {}/{})",
                    incoming.name,
                    incoming.value,
                    incoming.param_type,
                    incoming.index,
                    incoming.count
                );
                probe_got = true;
            }
        }
    }
    assert!(
        probe_got,
        "PARAM_REQUEST_READ was not answered: the retry path is unavailable"
    );

    // ---------- 阶段 B：PARAM_REQUEST_LIST 全量拉取 ----------
    println!("--- Phase B: PARAM_REQUEST_LIST full fetch ---");
    let t0 = Instant::now();
    for req in svc.request_all() {
        conn.send(&header, &to_mav_message(req))
            .expect("failed to send request");
    }

    let budget = Duration::from_secs(60);
    let mut last_report = 0usize;
    let mut mav_values = 0usize;
    let mut foreign = 0usize; // 不是发给我们的（sysid!=1 或 compid 不匹配）—— 这里只统计
    while t0.elapsed() < budget {
        if let Some(msg) = recv_msg(&conn)
            && let MavMessage::PARAM_VALUE(d) = msg
        {
            mav_values += 1;
            let incoming = from_param_value(&d);
            if incoming.count == 0 {
                foreign += 1;
            }
            svc.on_param_value(incoming);
        }
        // 每收到一帧都推进状态机（真实接线就是这个节奏）
        for req in svc.poll() {
            conn.send(&header, &to_mav_message(req))
                .expect("failed to send retry request");
        }
        let (got, want) = svc.progress();
        if got >= last_report + 200 {
            last_report = got;
            println!("Progress {got}/{want}, elapsed {:?}", t0.elapsed());
        }
        if svc.is_complete() {
            break;
        }
    }
    let elapsed = t0.elapsed();

    let (got, want) = svc.progress();
    println!("=== Measured results ===");
    println!("PARAM_VALUE frames: {mav_values} (anomalous count==0 frames: {foreign})");
    println!("Received: {got}/{want}, total time {:?}", elapsed);
    println!("Stage: {:?}", svc.stage());

    // 与 pdef 对账
    let exported = svc.export_all();
    let mut matched = 0usize;
    let mut unknown: Vec<&str> = Vec::new();
    for (name, _v) in &exported {
        if idx.get(name).is_some() {
            matched += 1;
        } else if unknown.len() < 10 {
            unknown.push(name);
        }
    }
    println!(
        "Reconciled with pdef: matched {matched}/{} ({}%), unknown samples {:?}",
        exported.len(),
        matched * 100 / exported.len().max(1),
        unknown
    );
    // 抽 5 条带 increment 的参数，验证展示层按真实步进收敛
    let mut shown = 0;
    for (name, raw) in &exported {
        if let Some(m) = idx.get(name) {
            if m.increment.is_some() && shown < 5 {
                shown += 1;
                println!(
                    "  {name} = {raw:?} -> display {:?} (increment {:?}, units {:?})",
                    svc.display_value(name),
                    m.increment,
                    m.units
                );
            }
        }
    }

    assert!(got > 500, "unexpected parameter count: {got}");
    assert!(
        got * 100 / want.max(1) >= 95,
        "completion rate below 95%: {got}/{want}"
    );
}
