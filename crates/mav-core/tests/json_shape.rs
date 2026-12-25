//! 确认 `MavMessage` 的 serde 形状，供 Raw Messages 面板使用（proto/raw.md §3）。
//!
//! 实测形状是**扁平**的：所有字段与一个 `"type": "<消息名>"` 平铺在同一层。
//! 服务端需要把它重新组装成 `{"type":"raw","msg":"ATTITUDE","fields":{...}}`
//! ——注意 `"type"` 这个键会与我们的控制帧类型冲突，**必须改名**。

use mav_core::mavlink::dialects::all::*;

fn sample() -> MavMessage {
    MavMessage::ATTITUDE(ATTITUDE_DATA {
        time_boot_ms: 123,
        roll: 0.5,
        pitch: -0.25,
        yaw: 1.0,
        rollspeed: 0.0,
        pitchspeed: 0.0,
        yawspeed: 0.0,
    })
}

#[test]
fn shape_is_flat_with_type_key() {
    let v = serde_json::to_value(sample()).expect("serialize");
    let obj = v.as_object().expect("object");
    assert_eq!(obj.get("type").and_then(|x| x.as_str()), Some("ATTITUDE"));
    assert!(
        obj.contains_key("roll"),
        "field name should be the dialect's original name"
    );
    assert!(obj.contains_key("time_boot_ms"));
    assert!((obj["roll"].as_f64().unwrap() - 0.5).abs() < 1e-6);
}

#[test]
fn fields_can_be_split_out_of_type_key() {
    let v = serde_json::to_value(sample()).expect("serialize");
    let mut obj = v.as_object().expect("object").clone();
    let name = obj
        .remove("type")
        .and_then(|x| x.as_str().map(str::to_owned));
    assert_eq!(name.as_deref(), Some("ATTITUDE"));
    // 去掉 type 之后剩下的就是纯字段表
    assert_eq!(obj.len(), 7, "ATTITUDE has 7 fields");
    assert!(!obj.contains_key("type"));
}
