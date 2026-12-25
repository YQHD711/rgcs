//! GUIDED 位置目标的线上表示。
//!
//! 这些断言的价值不在于"跑通"，而在于把**协议常量**钉住：
//! `server::guided_cmd` 里的纯数值常量与 mavlink 方言枚举必须一致，
//! 否则 type_mask / frame 会在不知不觉中变成另一套语义（飞错高度、忽略坐标）。

use mav_core::mavlink::dialects::all::{
    MavFrame, PositionTargetTypemask, SET_POSITION_TARGET_GLOBAL_INT_DATA,
};

#[test]
fn typemask_roundtrips_into_mavlink_enum() {
    let mask =
        PositionTargetTypemask::from_bits_truncate(server::guided_cmd::TYPEMASK_POSITION_ONLY);
    assert_eq!(mask.bits(), 0x0DF8);
    // from_bits_truncate 会丢掉未定义位；相等说明我们没有用到方言外的位
    assert_eq!(mask.bits(), server::guided_cmd::TYPEMASK_POSITION_ONLY);
}

#[test]
#[allow(deprecated)]
fn frame_constant_matches_dialect() {
    assert_eq!(
        MavFrame::MAV_FRAME_GLOBAL_RELATIVE_ALT_INT as u32,
        u32::from(server::guided_cmd::FRAME_GLOBAL_RELATIVE_ALT_INT),
    );
}

#[test]
fn message_carries_target_verbatim() {
    let t = server::guided_cmd::GotoTarget {
        lat_deg: 47.3977419,
        lon_deg: 8.5455939,
        alt_m: 15.0,
    };
    let d = SET_POSITION_TARGET_GLOBAL_INT_DATA {
        time_boot_ms: 0,
        lat_int: server::guided_cmd::deg_to_e7(t.lat_deg),
        lon_int: server::guided_cmd::deg_to_e7(t.lon_deg),
        alt: t.alt_m,
        type_mask: PositionTargetTypemask::from_bits_truncate(
            server::guided_cmd::TYPEMASK_POSITION_ONLY,
        ),
        target_system: 1,
        target_component: 0,
        ..Default::default()
    };
    // 编解码走真实 MAVLink 线格式：定点数必须一位不差
    // （这一步能抓住"结构体填对了但字节布局理解错了"这类错误，
    //  比如把 alt 当成 i32 毫米塞进去。）
    let msg = mav_core::MavMessage::SET_POSITION_TARGET_GLOBAL_INT(d);
    let mut bytes: Vec<u8> = Vec::new();
    mav_core::mavlink::write_versioned_msg(
        &mut bytes,
        mav_core::MavlinkVersion::V2,
        mav_core::mavlink::MavHeader {
            system_id: u32::from(mav_core::GCS_SYSID),
            component_id: mav_core::GCS_COMPID,
            sequence: 0,
        },
        &msg,
    )
    .expect("encode failed");
    let mut reader = mav_core::mavlink::MavlinkReader::new(std::io::Cursor::new(bytes));
    let (header, back) = reader
        .read_message::<mav_core::MavMessage>(mav_core::MavlinkVersion::V2)
        .expect("decode failed");
    assert_eq!(header.system_id, u32::from(mav_core::GCS_SYSID));
    let mav_core::MavMessage::SET_POSITION_TARGET_GLOBAL_INT(back) = back else {
        panic!("decoded into a different message");
    };
    assert_eq!(back.lat_int, 473_977_419);
    assert_eq!(back.lon_int, 85_455_939);
    assert_eq!(back.alt, 15.0);
    assert_eq!(back.type_mask.bits(), 0x0DF8);
    assert_eq!(back.target_system, 1);
}
