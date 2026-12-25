//! 集结点命令通道：类型定义、JSON ⇄ 结构转换。协议在 `gcsd`（`rally_link.rs`）。

use serde_json::{Value, json};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum RallyCmd {
    /// 读取飞控当前的集结点列表
    Download,
    /// 上传整份列表（先设 RALLY_TOTAL 再推点）
    Upload(Vec<mission::rally::RallyPoint>),
    /// 清空（RALLY_TOTAL = 0）
    Clear,
}

pub type RallyTx = mpsc::Sender<RallyCmd>;

/// 解析 `rally.upload` 的 points。字段与 `proto/rally.md` §2 同名。
///
/// `flags` 只允许单个合法枚举值（1/2/4），缺省按默认 1（顺风降落）处理——
/// 0 会让 rust-mavlink 解码回执时直接 InvalidEnum 丢帧。
/// 经纬度必须显式给出有限数字且在范围内，缺省不再当 0,0（几内亚湾海面）。
pub fn parse_points(v: &Value) -> Result<Vec<mission::rally::RallyPoint>, String> {
    let arr = v
        .get("points")
        .and_then(|x| x.as_array())
        .ok_or(i18n::tr!("be.srv_http.rally.missing_points"))?;
    if arr.is_empty() {
        return Err(i18n::tr!("be.srv_http.rally.points_empty"));
    }
    let mut out = Vec::with_capacity(arr.len());
    for (i, it) in arr.iter().enumerate() {
        let int = |k: &str, lo: f64, hi: f64, default: f64| -> Result<f64, String> {
            let x = it.get(k).and_then(|x| x.as_f64()).unwrap_or(default);
            if !x.is_finite() || x < lo || x > hi {
                return Err(i18n::tr!(
                    "be.srv_http.rally.field_out_of_range",
                    "index" => i,
                    "field" => k,
                    "value" => x,
                    "min" => lo,
                    "max" => hi
                ));
            }
            Ok(x.round())
        };
        let coord = |k: &str| -> Result<f64, String> {
            match it.get(k).and_then(|x| x.as_f64()) {
                Some(x) if x.is_finite() => Ok(x),
                Some(x) => Err(i18n::tr!(
                    "be.srv_http.rally.not_finite",
                    "index" => i,
                    "field" => k,
                    "value" => x
                )),
                None => Err(i18n::tr!(
                    "be.srv_http.rally.missing_coord",
                    "index" => i,
                    "field" => k
                )),
            }
        };
        let lat = coord("lat")?;
        let lng = coord("lng")?;
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lng) {
            return Err(i18n::tr!(
                "be.srv_http.rally.latlng_out_of_range",
                "index" => i,
                "lat" => lat,
                "lng" => lng
            ));
        }
        let alt = int("alt", f64::from(i16::MIN), f64::from(i16::MAX), 0.0)? as i16;
        let break_alt = int("break_alt", f64::from(i16::MIN), f64::from(i16::MAX), 0.0)? as i16;
        let land_dir = int("land_dir", 0.0, 35999.0, 0.0)? as u16;
        // 存在时必须是非负整数且能装进 u8（257 不能截断成 1），再限定为单个枚举值。
        // 缺失才用默认 1；1.5 / 负数 / 字符串 / 超界都报错。
        let flags = match it.get("flags") {
            None => 1u8,
            Some(x) => {
                let raw = x.as_u64().ok_or_else(|| {
                    i18n::tr!(
                        "be.srv_http.rally.flags_non_negative",
                        "index" => i
                    )
                })?;
                let flag = u8::try_from(raw).map_err(|_| {
                    i18n::tr!(
                        "be.srv_http.rally.flags_out_of_range",
                        "index" => i,
                        "value" => raw
                    )
                })?;
                if !matches!(flag, 1 | 2 | 4) {
                    return Err(i18n::tr!(
                        "be.srv_http.rally.flags_invalid",
                        "index" => i,
                        "flag" => flag
                    ));
                }
                flag
            }
        };
        let p = mission::rally::RallyPoint::new(lat, lng, alt, break_alt, land_dir, flags)
            .ok_or_else(|| {
                i18n::tr!(
                    "be.srv_http.rally.point_invalid",
                    "index" => i,
                    "flags" => flags
                )
            })?;
        out.push(p);
    }
    if out.len() > mission::rally::MAX_POINTS {
        return Err(i18n::tr!(
            "be.srv_http.rally.too_many_points",
            "max" => mission::rally::MAX_POINTS
        ));
    }
    Ok(out)
}

pub fn points_json(points: &[mission::rally::RallyPoint]) -> Vec<Value> {
    points
        .iter()
        .map(|p| {
            json!({
                "lat": p.lat, "lng": p.lng,
                "alt": p.alt, "break_alt": p.break_alt,
                "land_dir": p.land_dir, "flags": p.flags,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_points_with_defaults() {
        let pts = parse_points(&json!({"points": [{"lat": 47.0, "lng": 8.0}]})).unwrap();
        assert_eq!(pts.len(), 1);
        assert_eq!(pts[0].flags, 1, "default flags must be a valid enum value");
        assert_eq!(pts[0].alt, 0);
    }

    #[test]
    fn rejects_empty_and_invalid() {
        assert!(parse_points(&json!({"points": []})).is_err());
        assert!(parse_points(&json!({})).is_err());
        assert!(parse_points(&json!({"points": [{"lat": 91.0, "lng": 0.0}]})).is_err());
        assert!(parse_points(&json!({"points": [{"lat": 0.0, "lng": 0.0, "flags": 5}]})).is_err());
        assert!(
            parse_points(&json!({"points": [{"lat": 0.0, "lng": 0.0, "alt": 99999}]})).is_err()
        );
    }

    #[test]
    fn rejects_missing_or_non_numeric_coordinates() {
        // 缺 lat/lng：不能默认成 0,0
        assert!(parse_points(&json!({"points": [{"lng": 8.0}]})).is_err());
        assert!(parse_points(&json!({"points": [{"lat": 47.0}]})).is_err());
        // 字符串 / null 不是数字
        assert!(parse_points(&json!({"points": [{"lat": "47.0", "lng": 8.0}]})).is_err());
        assert!(parse_points(&json!({"points": [{"lat": 47.0, "lng": "8.0"}]})).is_err());
        assert!(parse_points(&json!({"points": [{"lat": null, "lng": 8.0}]})).is_err());
        // 越界
        assert!(parse_points(&json!({"points": [{"lat": 0.0, "lng": 180.1}]})).is_err());
        assert!(parse_points(&json!({"points": [{"lat": -90.1, "lng": 0.0}]})).is_err());
    }

    #[test]
    fn rejects_invalid_flags_without_truncation() {
        // 257 不能截断成 1
        assert!(
            parse_points(&json!({"points": [{"lat": 0.0, "lng": 0.0, "flags": 257}]})).is_err()
        );
        // 小数 / 负数 / 字符串 / null
        assert!(
            parse_points(&json!({"points": [{"lat": 0.0, "lng": 0.0, "flags": 1.5}]})).is_err()
        );
        assert!(parse_points(&json!({"points": [{"lat": 0.0, "lng": 0.0, "flags": -1}]})).is_err());
        assert!(
            parse_points(&json!({"points": [{"lat": 0.0, "lng": 0.0, "flags": "1"}]})).is_err()
        );
        assert!(
            parse_points(&json!({"points": [{"lat": 0.0, "lng": 0.0, "flags": null}]})).is_err()
        );
    }

    #[test]
    fn flags_default_and_valid_values() {
        let pts = parse_points(&json!({"points": [{"lat": 47.0, "lng": 8.0}]})).unwrap();
        assert_eq!(pts[0].flags, 1, "flags default to 1");
        for (raw, want) in [(1, 1u8), (2, 2), (4, 4)] {
            let pts = parse_points(&json!({"points": [{"lat": 47.0, "lng": 8.0, "flags": raw}]}))
                .unwrap();
            assert_eq!(pts[0].flags, want);
        }
    }

    #[test]
    fn points_json_roundtrips() {
        let pts = parse_points(
            &json!({"points": [{"lat": 47.1, "lng": 8.2, "alt": 80, "break_alt": 40, "land_dir": 9000, "flags": 2}]}),
        )
        .unwrap();
        let out = points_json(&pts);
        assert_eq!(out[0]["break_alt"], 40);
        assert_eq!(out[0]["land_dir"], 9000);
        assert_eq!(out[0]["flags"], 2);
    }
}
