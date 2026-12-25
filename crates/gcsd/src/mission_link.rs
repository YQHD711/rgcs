//! MAVLink ↔ `mission::transfer` 的转换层。
//!
//! 这里只做"消息形态转换"，协议状态机在 `crates/mission/src/transfer.rs`（那边可以脱离飞控单测）。
//!
//! ## 单位
//!
//! `MISSION_ITEM_INT.x/y` 是 **int32 度的 1e7 倍**（PITFALLS B1）。
//! 转换只在 `mission::deg_to_int32` / `int32_to_deg` 里做，**别的地方不许自己乘 1e7**。

// MISSION_REQUEST / MAV_FRAME_*_INT 在 MAVLink 里已标 deprecated，但它们仍是**线缆上真实存在的值**：
// 老固件（ArduPilot 3.5 及更早）只会发 MISSION_REQUEST，而 frame=5/6 是 ArduPilot 至今仍在用的
// 相对/绝对高度坐标系。这里允许 deprecated 是为了兼容，不是因为没注意到。
#![allow(deprecated)]

use mav_core::MavMessage;
use mav_core::mavlink::dialects::all::*;
use mission::Waypoint;
use mission::transfer::{MissionMsg, MissionTx};
use num_traits::FromPrimitive;

/// 把收到的 MAVLink 消息转成任务状态机能懂的形式。不是任务消息就返回 `None`。
pub fn from_mavlink(msg: &MavMessage) -> Option<MissionMsg> {
    match msg {
        MavMessage::MISSION_COUNT(d) => Some(MissionMsg::Count { count: d.count }),
        MavMessage::MISSION_ITEM_INT(d) => Some(MissionMsg::Item {
            item: Waypoint {
                seq: d.seq,
                // MavCmd 是枚举，转 u16 保留原值（未知命令也要能显示，不能丢）
                command: d.command as u16,
                frame: d.frame as u8,
                lat: mission::int32_to_deg(d.x),
                lon: mission::int32_to_deg(d.y),
                alt: f64::from(d.z),
                param1: d.param1,
                param2: d.param2,
                param3: d.param3,
                param4: d.param4,
                current: d.current != 0,
                autocontinue: d.autocontinue != 0,
            },
        }),
        MavMessage::MISSION_REQUEST_INT(d) => Some(MissionMsg::Request { seq: d.seq }),
        // 老固件可能只发 MISSION_REQUEST（非 INT）。语义相同，也要认。
        MavMessage::MISSION_REQUEST(d) => Some(MissionMsg::Request { seq: d.seq }),
        MavMessage::MISSION_ACK(d) => Some(MissionMsg::Ack {
            kind: d.mavtype as u8,
        }),
        _ => None,
    }
}

/// 把状态机要发的东西转成 MAVLink 消息。
///
/// 编码不出来（未知命令编号 / 未知坐标系编号）时返回 `Err`，**绝不替换成一条别的
/// 消息发出去**。上传前应先调 [`validate`] 整批过一遍。
pub fn to_mavlink(
    tx: &MissionTx,
    target_system: u8,
    target_component: u8,
) -> Result<MavMessage, String> {
    Ok(match tx {
        MissionTx::RequestList => MavMessage::MISSION_REQUEST_LIST(MISSION_REQUEST_LIST_DATA {
            target_system,
            target_component,
        }),
        MissionTx::RequestItem { seq } => {
            MavMessage::MISSION_REQUEST_INT(MISSION_REQUEST_INT_DATA {
                seq: *seq,
                target_system,
                target_component,
            })
        }
        MissionTx::Count { count } => MavMessage::MISSION_COUNT(MISSION_COUNT_DATA {
            count: *count,
            target_system,
            target_component,
        }),
        MissionTx::Item { item } => {
            let command = mav_cmd_of(item.command).ok_or_else(|| {
                i18n::tr!(
                    "be.gcsd.mission_link.unsupported_command_for_upload",
                    "seq" => item.seq,
                    "command" => item.command
                )
            })?;
            let frame = mav_frame_of(item.frame).ok_or_else(|| {
                i18n::tr!(
                    "be.gcsd.mission_link.unsupported_frame_for_upload",
                    "seq" => item.seq,
                    "frame" => item.frame
                )
            })?;
            MavMessage::MISSION_ITEM_INT(MISSION_ITEM_INT_DATA {
                seq: item.seq,
                command,
                frame,
                x: mission::deg_to_int32(item.lat),
                y: mission::deg_to_int32(item.lon),
                z: item.alt as f32,
                param1: item.param1,
                param2: item.param2,
                param3: item.param3,
                param4: item.param4,
                current: u8::from(item.current),
                autocontinue: u8::from(item.autocontinue),
                target_system,
                target_component,
            })
        }
    })
}

/// 上传前把整条任务过一遍：有任何一条编码不出来的航点就**整批拒绝**。
///
/// 为什么必须在开始之前查：上传一旦发出 `MISSION_COUNT`，飞控就已经进入接收状态，
/// 中途失败会在飞控里留下一个半截任务。
pub fn validate(items: &[Waypoint]) -> Result<(), String> {
    for item in items {
        if mav_cmd_of(item.command).is_none() {
            return Err(i18n::tr!(
                "be.gcsd.mission_link.unsupported_command",
                "seq" => item.seq,
                "command" => item.command
            ));
        }
        if mav_frame_of(item.frame).is_none() {
            return Err(i18n::tr!(
                "be.gcsd.mission_link.unsupported_frame",
                "seq" => item.seq,
                "frame" => item.frame
            ));
        }
    }
    Ok(())
}

/// `MavCmd` 是 `#[repr(u16)]` 的 C 枚举，`as u16` 就是 wire 值；反向要防未知值。
///
/// 用方言自己的 `FromPrimitive` 而不是手抄一张映射表：手抄表只覆盖我们当时想到的
/// 十几个命令，漏掉的那个会被兜底成 `NAV_WAYPOINT` —— 飞控照着「飞到这一个点」
/// 执行，而界面上显示的还是原来那条命令。同 crate 的 `command_link.rs` 对同类
/// 情况是**拒绝发送**，两份判据必须一致。
fn mav_cmd_of(v: u16) -> Option<MavCmd> {
    MavCmd::from_u16(v)
}

fn mav_frame_of(v: u8) -> Option<MavFrame> {
    MavFrame::from_u8(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_int_roundtrip_preserves_int32_exactly() {
        let d = MISSION_ITEM_INT_DATA {
            x: 473_977_419,
            y: 85_455_939,
            z: 50.0,
            seq: 3,
            command: MavCmd::MAV_CMD_NAV_WAYPOINT,
            frame: MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT,
            current: 0,
            autocontinue: 1,
            ..Default::default()
        };
        let msg = MavMessage::MISSION_ITEM_INT(d);
        let MissionMsg::Item { item } =
            from_mavlink(&msg).expect("should be recognized as a mission message")
        else {
            panic!("unexpected message variant");
        };
        assert_eq!(item.seq, 3);
        // 转回去必须**逐位相同**（阶段 3 的验收要求）
        let MavMessage::MISSION_ITEM_INT(back) =
            to_mavlink(&MissionTx::Item { item }, 1, 0).expect("a known command must encode")
        else {
            panic!("should encode as MISSION_ITEM_INT");
        };
        assert_eq!(back.x, 473_977_419);
        assert_eq!(back.y, 85_455_939);
        assert_eq!(back.seq, 3);
    }

    /// 回归钉：手抄映射表漏掉的命令（这里是 205 = DO_MOUNT_CONTROL）以前会被
    /// 兜底成 NAV_WAYPOINT 悄悄发出去，飞控照着「飞到这一个点」执行。
    #[test]
    fn dialect_commands_survive_instead_of_being_rewritten() {
        let item = Waypoint::from_int(0, 205 /* MAV_CMD_DO_MOUNT_CONTROL */, 6, 0, 0, 0.0);
        let MavMessage::MISSION_ITEM_INT(d) =
            to_mavlink(&MissionTx::Item { item }, 1, 0).expect("205 is in the dialect enum")
        else {
            panic!("should encode as MISSION_ITEM_INT");
        };
        assert_eq!(
            d.command,
            MavCmd::MAV_CMD_DO_MOUNT_CONTROL,
            "must not be rewritten to NAV_WAYPOINT"
        );
    }

    /// 未知编号必须**拒绝**，不能替换成一条别的命令发出去。
    #[test]
    fn unknown_command_is_rejected_not_rewritten() {
        let item = Waypoint::from_int(7, 60000 /* 方言里没有 */, 6, 0, 0, 0.0);
        let err = to_mavlink(&MissionTx::Item { item: item.clone() }, 1, 0)
            .expect_err("an unknown command must be rejected");
        assert!(err.contains("60000") && err.contains("7"), "{err}");
        assert!(
            validate(&[item]).is_err(),
            "pre-upload validation must also reject it"
        );
    }

    #[test]
    fn unknown_frame_is_rejected_not_rewritten() {
        let item = Waypoint::from_int(2, 16, 200 /* 方言里没有 */, 0, 0, 0.0);
        assert!(
            to_mavlink(&MissionTx::Item { item: item.clone() }, 1, 0).is_err(),
            "rewriting the frame would silently change the altitude reference"
        );
        assert!(validate(&[item]).is_err());
    }

    #[test]
    fn validate_accepts_an_ordinary_mission() {
        let items: Vec<Waypoint> = (0..3)
            .map(|i| Waypoint::from_int(i, 16, 6, 0, 0, 0.0))
            .collect();
        assert!(validate(&items).is_ok());
    }

    #[test]
    fn non_mission_message_is_ignored() {
        let msg = MavMessage::HEARTBEAT(HEARTBEAT_DATA::default());
        assert!(from_mavlink(&msg).is_none());
    }

    #[test]
    fn ack_maps_to_kind() {
        let d = MISSION_ACK_DATA {
            mavtype: MavMissionResult::MAV_MISSION_ACCEPTED,
            ..Default::default()
        };
        assert_eq!(
            from_mavlink(&MavMessage::MISSION_ACK(d)),
            Some(MissionMsg::Ack { kind: 0 })
        );
    }
}
