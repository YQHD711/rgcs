//! 参数链路适配层：MAVLink 消息 ↔ `params` crate 的纯数据结构。
//!
//! 设计上 `params` crate **不认识** `mavlink`（T1-002 的解耦要求：状态机可以脱网单测）。
//! 于是"翻译"这件事只能发生在这里：gcsd 是唯一同时依赖 `mav-core` 与 `params` 的地方。
//! 这一层薄到只有两个函数，改起来不会碰到状态机。

use mav_core::MavMessage;
use mav_core::mavlink::dialects::all::{PARAM_REQUEST_READ_DATA, PARAM_VALUE_DATA};
use params::{IncomingParam, ParamRequest, ParamType};

/// `PARAM_VALUE`（msg id 22）→ 内部入站结构。
///
/// 注意 `param_id` 是 16 字节定长字符数组，用 `to_str()` 取到第一个 NUL 之前的部分；
/// 尾部可能带 NUL 填充，这里一并去掉。
///
/// **返回 `None` 表示这条帧不是参数**：PX4 在响应 `PARAM_REQUEST_LIST` 时会先发一条
/// hash 校验帧（`param_index = -1`、`param_id = "_HASH_CHECK"`），用于让地面站判断
/// 本地缓存是否还有效。它不是可读写参数：混进参数表会多出一行没有元数据的
/// `_HASH_CHECK`，覆盖率也永远到不了 100%（实测 1199/1200 = 99.9%）。
///
/// 只按名字过滤、**不按 `index == -1` 过滤**：`PARAM_REQUEST_READ` 的单条应答
/// 同样是 `index = -1`，那些是真实参数，必须保留。
pub fn incoming_from_value(d: &PARAM_VALUE_DATA) -> Option<IncomingParam> {
    let name = d
        .param_id
        .to_str()
        .unwrap_or_default()
        .trim_end_matches('\0')
        .to_string();
    if name == "_HASH_CHECK" {
        return None;
    }
    Some(IncomingParam {
        name,
        value: d.param_value,
        // MavParamType 是 #[repr(u32)] 字段枚举，窄化成 u8 就是 MAV_PARAM_TYPE_*
        param_type: ParamType::from_u8(d.param_type as u32 as u8),
        // 单条读取的应答里 param_index = 0xFFFF（-1），服务层会按"只按名字记账"处理
        index: d.param_index,
        count: d.param_count,
    })
}

/// 内部请求 → MAVLink 消息。
///
/// 目标 sys/comp 由调用方决定：这里固定 1/1（ArduPilot 的标准自动驾驶仪地址）。
/// 多机场景要改成"跟随最近一次 HARBEAT 的来源"，那是阶段 3 的事。
pub fn request_to_msg(req: ParamRequest, target_system: u8, target_component: u8) -> MavMessage {
    match req {
        ParamRequest::RequestList { .. } => {
            // 注意：本仓 mavlink 0.21 打包的 common.xml 里 PARAM_REQUEST_LIST 只有
            // target_system / target_component（没有 start/end index），ArduPilot 本来
            // 也忽略这两个字段，全表拉取照常。
            MavMessage::PARAM_REQUEST_LIST(
                mav_core::mavlink::dialects::all::PARAM_REQUEST_LIST_DATA {
                    target_system,
                    target_component,
                },
            )
        }
        ParamRequest::RequestRead { name, index } => {
            MavMessage::PARAM_REQUEST_READ(PARAM_REQUEST_READ_DATA {
                target_system,
                target_component,
                param_id: name.as_str().into(),
                param_index: index,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mav_core::mavlink::dialects::all::{MavParamType, PARAM_REQUEST_LIST_DATA};

    #[test]
    fn param_value_converts() {
        let d = PARAM_VALUE_DATA {
            param_id: "ATC_RAT_RLL_P".into(),
            param_value: 0.135,
            param_type: MavParamType::MAV_PARAM_TYPE_REAL32,
            param_count: 1370,
            param_index: 42,
        };
        let p = incoming_from_value(&d).expect("ordinary parameters must not be filtered out");
        assert_eq!(p.name, "ATC_RAT_RLL_P");
        assert_eq!(p.param_type, ParamType::Real32);
        assert_eq!(p.index, 42);
        assert_eq!(p.count, 1370);
        assert!((p.value - 0.135).abs() < 1e-6);
    }

    /// PX4 的 hash 校验帧不是参数：混进参数表会多一行 `_HASH_CHECK`，
    /// 覆盖率永远到不了 100%（实测 1199/1200）。
    #[test]
    fn hash_check_frame_is_not_a_param() {
        let d = PARAM_VALUE_DATA {
            param_id: "_HASH_CHECK".into(),
            param_value: 12345.0,
            param_type: MavParamType::MAV_PARAM_TYPE_UINT32,
            param_count: 1199,
            param_index: u16::MAX, // -1
        };
        assert!(
            incoming_from_value(&d).is_none(),
            "_HASH_CHECK is a checksum frame and must not enter the parameter table"
        );
    }

    /// 单条读取的应答同样是 `index = -1`，但它是真实参数，不能一起滤掉。
    #[test]
    fn single_read_with_index_minus_one_is_kept() {
        let d = PARAM_VALUE_DATA {
            param_id: "SYS_AUTOSTART".into(),
            param_value: 4001.0,
            param_type: MavParamType::MAV_PARAM_TYPE_INT32,
            param_count: 1199,
            param_index: u16::MAX,
        };
        let p = incoming_from_value(&d).expect("a single-read response is a real parameter");
        assert_eq!(p.name, "SYS_AUTOSTART");
        assert_eq!(p.index, u16::MAX);
    }

    #[test]
    fn single_read_index_minus_one_is_preserved() {
        let d = PARAM_VALUE_DATA {
            param_id: "FORMAT_VERSION".into(),
            param_value: 120.0,
            param_type: MavParamType::MAV_PARAM_TYPE_INT16,
            param_count: 1370,
            param_index: u16::MAX, // -1
        };
        let p = incoming_from_value(&d).expect(
            "a single-read response is a real parameter and must not be filtered by index=-1",
        );
        assert_eq!(p.index, u16::MAX);
        assert_eq!(p.param_type, ParamType::I16);
    }

    #[test]
    fn request_list_maps_to_official_message() {
        let msg = request_to_msg(
            ParamRequest::RequestList {
                start_index: 0,
                end_index: u16::MAX,
            },
            1,
            1,
        );
        match msg {
            MavMessage::PARAM_REQUEST_LIST(d) => {
                assert_eq!(d.target_system, 1);
                assert_eq!(d.target_component, 1);
            }
            other => panic!("expected PARAM_REQUEST_LIST, got {other:?}"),
        }
        // 确认我们用对了官方消息类型（id 21）
        let _ = PARAM_REQUEST_LIST_DATA {
            target_system: 1,
            target_component: 1,
        };
    }

    #[test]
    fn request_read_carries_name_and_index() {
        let msg = request_to_msg(
            ParamRequest::RequestRead {
                name: "ATC_RAT_RLL_P".into(),
                index: -1,
            },
            1,
            1,
        );
        match msg {
            MavMessage::PARAM_REQUEST_READ(d) => {
                assert_eq!(d.param_id.to_str().unwrap(), "ATC_RAT_RLL_P");
                assert_eq!(d.param_index, -1);
            }
            other => panic!("expected PARAM_REQUEST_READ, got {other:?}"),
        }
    }
}
