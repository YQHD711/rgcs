//! JSON 载荷编码 + JSON Schema。
//!
//! 为什么用 JSON 而不是 protobuf（Lead 已定）：
//! * 零 protobuf 依赖；
//! * Foxglove Studio 原生支持 `message_encoding = "json"`；
//! * 字段用**名字**不用 id，打开就能直接看，不必先读字典。
//!
//! 字段名/单位唯一来源是 `telemetry::FIELDS`（契约见 proto/frames.md §3），
//! 这里不重新定义任何名字或单位。

use serde_json::{Value, json};
use telemetry::FIELDS;

/// 单帧遥测载荷：`{"roll":0.1,"pitch":-0.02,...}`
///
/// 未知 id 直接跳过（向前兼容：客户端不认识就忽略，同 frames.md §1 规则 4）。
pub(crate) fn telemetry_json(values: &[(u16, f32)]) -> String {
    let mut s = String::with_capacity(values.len() * 24 + 2);
    s.push('{');
    let mut first = true;
    for &(id, v) in values {
        // 字段表是唯一契约：不在表里的 id 一律不写
        let Some(def) = telemetry::fields::def(id) else {
            continue;
        };
        if !first {
            s.push(',');
        }
        first = false;
        s.push('"');
        s.push_str(def.name);
        s.push_str("\":");
        push_f32(&mut s, v);
    }
    s.push('}');
    s
}

/// JSON 没有 NaN/Infinity 字面量，写成 `null`（与 serde_json 行为一致）。
/// 真出现 NaN 说明上游聚合出了非有限值，静默变 null 比编造 0.0 诚实。
fn push_f32(out: &mut String, v: f32) {
    use std::fmt::Write as _;
    if v.is_finite() {
        // Display 给出最短可回读表示（0.1 而不是 0.100000001）
        let _ = write!(out, "{v}");
    } else {
        out.push_str("null");
    }
}

/// 链路状态载荷：`{"link":"connected","endpoint":"...","mavlink_version":2}`
pub(crate) fn status_json(link: &str, endpoint: &str, mavlink_version: u8) -> String {
    json!({
        "link": link,
        "endpoint": endpoint,
        "mavlink_version": mavlink_version,
    })
    .to_string()
}

/// 遥测通道的 JSON Schema（schema.encoding = "jsonschema"）。
///
/// `additionalProperties: true` 是故意的：以后加字段时旧 Schema 仍能读，
/// Foxglove 不会因为 schema 没列出新字段就丢掉它。
pub(crate) fn telemetry_schema() -> String {
    let mut props = serde_json::Map::with_capacity(FIELDS.len());
    for f in FIELDS {
        props.insert(
            f.name.to_string(),
            json!({
                "type": "number",
                // 单位写进 description：Foxglove 的 plot 会显示它
                "description": format!("field_id {}, unit {}", f.id, f.unit),
            }),
        );
    }
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "rgcs.Telemetry",
        "type": "object",
        "properties": Value::Object(props),
        "additionalProperties": true,
    })
    .to_string()
}

pub(crate) fn status_schema() -> String {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "rgcs.LinkStatus",
        "type": "object",
        "properties": {
            "link": { "type": "string", "description": "connecting | connected | disconnected" },
            "endpoint": { "type": "string", "description": i18n::tr!("be.mission_misc.payload.endpoint_description") },
            "mavlink_version": { "type": "integer", "description": i18n::tr!("be.mission_misc.payload.mavlink_version_description") },
        },
        "required": ["link", "endpoint"],
        "additionalProperties": true,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_json_uses_names_not_ids() {
        let s = telemetry_json(&[(1, 0.5), (21, 12.34)]);
        assert_eq!(s, r#"{"roll":0.5,"battery_voltage":12.34}"#);
    }

    #[test]
    fn unknown_ids_are_skipped() {
        assert_eq!(telemetry_json(&[(0, 1.0), (999, 2.0)]), "{}");
    }

    #[test]
    fn non_finite_becomes_null() {
        assert_eq!(telemetry_json(&[(1, f32::NAN)]), r#"{"roll":null}"#);
    }

    #[test]
    fn schema_covers_every_field() {
        let s = telemetry_schema();
        let v: Value = serde_json::from_str(&s).unwrap();
        let props = v["properties"].as_object().unwrap();
        for f in FIELDS {
            assert!(
                props.contains_key(f.name),
                "schema is missing field {}",
                f.name
            );
        }
    }
}
