//! 请求飞控的数据流频率。
//!
//! ## 为什么是 COMMAND_LONG 而不是 MESSAGE_INTERVAL 消息
//!
//! MAVLink 有两条名字很像的东西：
//!
//! | | id | 形态 | ArduPilot 是否处理 |
//! |---|---|---|---|
//! | `SET_MESSAGE_INTERVAL` 消息 | 244 | 一条独立消息 | **不处理**（源码里没有 `MAVLINK_MSG_ID_SET_MESSAGE_INTERVAL` 分支） |
//! | `MAV_CMD_SET_MESSAGE_INTERVAL` 命令 | 511 | `COMMAND_LONG`/`COMMAND_INT` 的 `command` 字段 | 处理，见 `GCS_Common.cpp: handle_command_set_message_interval` |
//!
//! 实测：只发消息 244 时，ArduPilot SITL 只回它自己的 1 Hz 心跳，ATTITUDE 一条都不发。
//! 改成命令 511 后流率立即生效。这是"按源码发现规格"而不是"按文档猜"的一次具体收获。
//!
//! 另外 ArduPilot 的 `cap_message_interval()` 会限制最高频率，超过上限会被夹紧，
//! 所以这里请求 50 Hz 实际可能拿到 40 Hz 左右，属正常。

use crate::MavMessage;
use crate::mavlink::dialects::all::*;

/// `(msgid, 期望频率 Hz)`；msgid 是 MAVLink common 方言的编号。
///
/// 频率不是随意定的：ATTITUDE 50 Hz 是姿态环需要的最小值，再高对地面站没有
/// 新增信息，只会打满数传带宽。
pub const STREAM_RATES: &[(u32, f32)] = &[
    (30, 50.0), // ATTITUDE
    (74, 10.0), // VFR_HUD
    (24, 5.0),  // GPS_RAW_INT
    (1, 2.0),   // SYS_STATUS
    (33, 10.0), // GLOBAL_POSITION_INT
    (0, 1.0),   // HEARTBEAT（飞控自己的心跳，不需要高频）
    //
    // ---- 以下七条是「状态总览」要显示的、原来**从来没请求过**的 ----
    //
    // 症状：EKF 那列全 `—`、振动 X/Y/Z 全 `—`、电池电流/温度/单节全 `—`、
    // 导航的离 home / 离航点 / 航点序号、环境的 RSSI / 温度 / 气压全 `—`。
    // 而 `telemetry` crate 其实**早就写好了这些消息的解码**（VIBRATION /
    // SCALED_PRESSURE / BATTERY_STATUS / EKF_STATUS_REPORT 都有），
    // 只是流表里没请求 —— 飞控根本不知道我们要这些，一条都不发。
    //
    // 频率按「面板一眼看得出变化」给，不是按「能有多高频」：这些量都是秒级的。
    (193, 2.0), // EKF_STATUS_REPORT  估计器收敛状态（EKF 那列）
    (241, 2.0), // VIBRATION          三轴振动（振动那列）
    (147, 1.0), // BATTERY_STATUS     电流/温度/单节电压/已耗容量
    (29, 1.0),  // SCALED_PRESSURE    气压 + 温度（环境那列）
    (65, 2.0),  // RC_CHANNELS        遥控 RSSI
    (42, 1.0),  // MISSION_CURRENT    航点序号
    (62, 2.0),  // NAV_CONTROLLER_OUTPUT 离下一个航点还有多远
    (242, 1.0), // HOME_POSITION      home 坐标（离 home 距离要它）
];

/// BLE（低功耗蓝牙）等慢链路用的降速流表。
///
/// 实测 T10（Microchip BM70）透传：USB/有线用的 [`STREAM_RATES`] 合计 90 msg/s
/// （约 3.5 KB/s）已贴近它的有效吞吐上限；此时再做参数同步，`PARAM_VALUE`
/// 的突发会把链路打满，ATTITUDE 从 50 Hz 掉到 15~20 Hz，心跳成片丢失。
/// 心跳超过 5 秒没到会触发看门狗断链重连，重连后又从头发参数 —— 界面就是
/// 「断断续续」。
///
/// 这里**消息种类一个不少**（遥测面板都要有值），只把频率降下来：合计 37 Hz、
/// 约 1.4 KB/s，给参数同步留出吞吐余量。ATTITUDE 15 Hz 对 20 Hz 的 UI 推送
/// 仍够用；需要改表时先看 [`ble_stream_rates_stay_within_budget`] 的预算断言。
pub const BLE_STREAM_RATES: &[(u32, f32)] = &[
    (30, 15.0), // ATTITUDE
    (74, 5.0),  // VFR_HUD
    (24, 2.0),  // GPS_RAW_INT
    (1, 1.0),   // SYS_STATUS
    (33, 5.0),  // GLOBAL_POSITION_INT
    (0, 1.0),   // HEARTBEAT
    (193, 1.0), // EKF_STATUS_REPORT
    (241, 1.0), // VIBRATION
    (147, 1.0), // BATTERY_STATUS
    (29, 1.0),  // SCALED_PRESSURE
    (65, 1.0),  // RC_CHANNELS
    (42, 1.0),  // MISSION_CURRENT
    (62, 1.0),  // NAV_CONTROLLER_OUTPUT
    (242, 1.0), // HOME_POSITION
];

///
/// 消息编号 → MAVLink 消息名。
///
/// **为什么要这张表**：`STREAM_RATES` 只存 msgid，而界面要显示「ATTITUDE 50 Hz」
/// 而不是「30 50 Hz」。前端拿不到 mavlink crate 的编号表，只能后端给。
///
/// 只列 `STREAM_RATES` 里那几个——多列会变成一份需要维护的重复数据，
/// 而这张表唯一的用途就是翻译我们自己请求的那几条。
pub fn msg_name(id: u32) -> &'static str {
    match id {
        0 => "HEARTBEAT",
        1 => "SYS_STATUS",
        24 => "GPS_RAW_INT",
        30 => "ATTITUDE",
        33 => "GLOBAL_POSITION_INT",
        74 => "VFR_HUD",
        193 => "EKF_STATUS_REPORT",
        241 => "VIBRATION",
        147 => "BATTERY_STATUS",
        29 => "SCALED_PRESSURE",
        65 => "RC_CHANNELS",
        42 => "MISSION_CURRENT",
        62 => "NAV_CONTROLLER_OUTPUT",
        242 => "HOME_POSITION",
        _ => "MSG",
    }
}

///
/// 一行「请求的数据流」：编号 + 名字 + 期望频率。
///
/// 供 frontend 显示「目标 vs 实际」（`proto/streams.md`）。
pub fn stream_table() -> Vec<(u32, &'static str, f32)> {
    stream_table_for(STREAM_RATES)
}

/// 任意流率表 → `(msgid, 名字, 期望 Hz)`，给 `hello.streams` 用。
/// BLE 链路的「目标」必须和实际发出的那份流表一致，不能永远显示有线表。
pub fn stream_table_for(rates: &[(u32, f32)]) -> Vec<(u32, &'static str, f32)> {
    rates
        .iter()
        .map(|&(id, hz)| (id, msg_name(id), hz))
        .collect()
}

/// 生成"请求数据流"的命令列表。
///
/// `target_system` 必须是飞控的 sysid（从它的 HEARTBEAT 里读到的），
/// `target_component` 用 0 表示"所有组件"。
pub fn stream_request_commands(target_system: u8, target_component: u8) -> Vec<MavMessage> {
    stream_request_commands_for(target_system, target_component, STREAM_RATES)
}

/// 同 [`stream_request_commands`]，但用调用方给的流率表（BLE 传 [`BLE_STREAM_RATES`]）。
pub fn stream_request_commands_for(
    target_system: u8,
    target_component: u8,
    rates: &[(u32, f32)],
) -> Vec<MavMessage> {
    rates
        .iter()
        .map(|&(msgid, hz)| {
            let interval_us = if hz <= 0.0 { -1.0 } else { 1_000_000.0 / hz };
            MavMessage::COMMAND_LONG(COMMAND_LONG_DATA {
                param1: msgid as f32,
                param2: interval_us,
                param3: 0.0,
                param4: 0.0,
                param5: 0.0,
                param6: 0.0,
                param7: 0.0,
                command: MavCmd::MAV_CMD_SET_MESSAGE_INTERVAL,
                target_system,
                target_component,
                confirmation: 0,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_count_matches_table() {
        assert_eq!(stream_request_commands(1, 0).len(), STREAM_RATES.len());
    }

    #[test]
    fn interval_is_microseconds_in_param2() {
        let first = stream_request_commands(1, 0).into_iter().next().unwrap();
        match first {
            MavMessage::COMMAND_LONG(d) => {
                assert_eq!(d.command, MavCmd::MAV_CMD_SET_MESSAGE_INTERVAL);
                assert!((d.param1 - 30.0).abs() < 1e-6, "param1 is msgid");
                assert!(
                    (d.param2 - 20_000.0).abs() < 1e-3,
                    "param2 is interval_us (50 Hz -> 20000 us)"
                );
                assert_eq!(d.target_system, 1);
                assert_eq!(d.target_component, 0);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn ble_stream_rates_cover_the_same_messages_at_a_lower_rate() {
        assert_eq!(BLE_STREAM_RATES.len(), STREAM_RATES.len());
        for (ble, full) in BLE_STREAM_RATES.iter().zip(STREAM_RATES) {
            assert_eq!(
                ble.0, full.0,
                "the BLE table must cover the same messages in the same order"
            );
            assert!(
                ble.1 > 0.0 && ble.1 <= full.1,
                "BLE rates may only decrease, not increase"
            );
        }
    }

    #[test]
    fn ble_stream_rates_stay_within_budget() {
        // 90 msg/s 的满速表会把 T10 的 3.5 KB/s 余量吃光；参数同步期间还要再加
        // ~70 msg/s 的 PARAM_VALUE。预算钉在 40 msg/s，并至少比满速表低一半。
        let total: f32 = BLE_STREAM_RATES.iter().map(|&(_, hz)| hz).sum();
        let full: f32 = STREAM_RATES.iter().map(|&(_, hz)| hz).sum();
        assert!(
            total <= 40.0,
            "BLE stream table totals {total} Hz, over budget"
        );
        assert!(
            total * 2.0 <= full,
            "BLE stream table must be at least half the full-rate table"
        );
    }

    #[test]
    fn ble_stream_commands_use_the_ble_intervals() {
        let cmds = stream_request_commands_for(1, 0, BLE_STREAM_RATES);
        assert_eq!(cmds.len(), BLE_STREAM_RATES.len());
        let first = match &cmds[0] {
            MavMessage::COMMAND_LONG(d) => d,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(first.param1, 30.0);
        assert!((first.param2 - 1_000_000.0 / 15.0).abs() < 1e-3);
        assert!((stream_table_for(BLE_STREAM_RATES)[0].2 - 15.0).abs() < 1e-6);
    }
}
