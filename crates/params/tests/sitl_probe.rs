//! 诊断用（`#[ignore]`）：验证 PARAM_REQUEST_READ 的两种定位方式在本机 SITL 上是否被应答。
//!
//! ```powershell
//! cargo test -p params --release --test sitl_probe -- --ignored --nocapture
//! ```

use std::time::{Duration, Instant};

use mavlink::MavConnection;
use mavlink::dialects::all::*;

fn recv_msg(conn: &mavlink::Connection<MavMessage>) -> Option<MavMessage> {
    conn.recv().ok().map(|(_h, m)| m)
}

#[test]
#[ignore = "diagnostic only; requires a live SITL"]
fn probe_param_request_read() {
    let addr = std::env::var("SITL_TCP").unwrap_or_else(|_| "tcpout:127.0.0.1:5762".to_string());
    let conn = mavlink::connect::<MavMessage>(&addr).expect("connection failed");
    let header = mavlink::MavHeader {
        system_id: 255,
        component_id: 190,
        sequence: 0,
    };
    let _ = conn.send(
        &header,
        &MavMessage::HEARTBEAT(HEARTBEAT_DATA {
            custom_mode: 0,
            mavtype: MavType::MAV_TYPE_GCS,
            autopilot: MavAutopilot::MAV_AUTOPILOT_INVALID,
            base_mode: MavModeFlag::empty(),
            system_status: MavState::MAV_STATE_ACTIVE,
            mavlink_version: 3,
        }),
    );

    // 1) 按名字：param_index = -1
    for name in ["SYSID_THISMAV", "FORMAT_VERSION", "ATC_RAT_RLL_P"] {
        println!("--- REQUEST_READ(by name) {name}");
        let _ = conn.send(
            &header,
            &MavMessage::PARAM_REQUEST_READ(PARAM_REQUEST_READ_DATA {
                target_system: 1,
                target_component: 1,
                param_id: name.into(),
                param_index: -1,
            }),
        );
        let t0 = Instant::now();
        let mut got = 0;
        while t0.elapsed() < Duration::from_secs(3) {
            if let Some(MavMessage::PARAM_VALUE(d)) = recv_msg(&conn) {
                got += 1;
                println!(
                    "  <- {} = {} ({}/{}) type {:?}",
                    d.param_id.to_str().unwrap_or("?"),
                    d.param_value,
                    d.param_index,
                    d.param_count,
                    d.param_type
                );
            }
        }
        println!("  {got} PARAM_VALUE messages");
    }

    // 2) 按序号：param_index = 7，名字留空
    println!("--- REQUEST_READ(by index) 7");
    let _ = conn.send(
        &header,
        &MavMessage::PARAM_REQUEST_READ(PARAM_REQUEST_READ_DATA {
            target_system: 1,
            target_component: 1,
            param_id: "".into(),
            param_index: 7,
        }),
    );
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(3) {
        if let Some(MavMessage::PARAM_VALUE(d)) = recv_msg(&conn) {
            println!(
                "  <- {} = {} ({}/{})",
                d.param_id.to_str().unwrap_or("?"),
                d.param_value,
                d.param_index,
                d.param_count
            );
        }
    }
}
