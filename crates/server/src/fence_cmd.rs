//! 多边形围栏命令通道：类型定义与 JSON ⇄ 结构转换。协议在 `gcsd`（`fence_link.rs`）。

use serde_json::{Value, json};
use tokio::sync::mpsc;

use mission::fence::{FencePoint, PolyFence};

#[derive(Debug, Clone)]
pub enum FenceCmd {
    /// 读回飞控里的多边形围栏
    Download,
    /// 写入（先写 FENCE_TOTAL 再推点）
    Set(PolyFence),
    /// 清空（FENCE_TOTAL = 0）
    Clear,
}

pub type FenceTx = mpsc::Sender<FenceCmd>;

fn point(v: &Value, what: &str) -> Result<FencePoint, String> {
    let lat = v
        .get("lat")
        .and_then(|x| x.as_f64())
        .ok_or_else(|| i18n::tr!("be.srv_http.fence.missing_lat", "what" => what))?;
    let lon = v
        .get("lon")
        .or_else(|| v.get("lng"))
        .and_then(|x| x.as_f64())
        .ok_or_else(|| i18n::tr!("be.srv_http.fence.missing_lon", "what" => what))?;
    if !lat.is_finite()
        || !lon.is_finite()
        || !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lon)
    {
        return Err(i18n::tr!(
            "be.srv_http.fence.latlon_out_of_range",
            "what" => what,
            "lat" => lat,
            "lon" => lon
        ));
    }
    Ok(FencePoint {
        lat: lat as f32,
        lng: lon as f32,
    })
}

/// 解析 `fence.polygon.set`。return_point 省略时取顶点质心（飞控要求它在围栏内）。
pub fn parse_polygon(v: &Value) -> Result<PolyFence, String> {
    let arr = v
        .get("vertices")
        .and_then(|x| x.as_array())
        .ok_or(i18n::tr!("be.srv_http.fence.missing_vertices"))?;
    let mut vertices = Vec::with_capacity(arr.len());
    for (i, it) in arr.iter().enumerate() {
        vertices.push(point(it, &format!("vertices[{i}]"))?);
    }
    let return_point = match v.get("return_point") {
        Some(rp) if rp.is_object() => point(rp, "return_point")?,
        _ => {
            if vertices.is_empty() {
                return Err(i18n::tr!("be.srv_http.fence.no_vertices"));
            }
            let n = vertices.len() as f64;
            FencePoint {
                lat: (vertices.iter().map(|p| f64::from(p.lat)).sum::<f64>() / n) as f32,
                lng: (vertices.iter().map(|p| f64::from(p.lng)).sum::<f64>() / n) as f32,
            }
        }
    };
    let fence = PolyFence {
        return_point,
        vertices,
    };
    fence.validate()?;
    Ok(fence)
}

pub fn polygon_json(fence: &PolyFence) -> Value {
    let pt = |p: &FencePoint| json!({"lat": p.lat, "lon": p.lng});
    json!({
        "return_point": pt(&fence.return_point),
        "vertices": fence.vertices.iter().map(pt).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_polygon_and_defaults_return_point_to_centroid() {
        let f = parse_polygon(&json!({"vertices": [
            {"lat": 47.0, "lon": 8.0},
            {"lat": 47.0, "lon": 8.003},
            {"lat": 47.003, "lon": 8.003},
            {"lat": 47.003, "lon": 8.0}
        ]}))
        .unwrap();
        assert_eq!(f.vertices.len(), 4);
        assert!((f.return_point.lat - 47.0015).abs() < 1e-5);
        assert!((f.return_point.lng - 8.0015).abs() < 1e-5);
        assert_eq!(f.total(), 6);
    }

    #[test]
    fn rejects_short_or_bad_polygon() {
        assert!(
            parse_polygon(&json!({"vertices": [{"lat": 0, "lon": 0}, {"lat": 0, "lon": 1}]}))
                .is_err()
        );
        assert!(parse_polygon(&json!({"vertices": []})).is_err());
        assert!(parse_polygon(&json!({})).is_err());
        assert!(parse_polygon(&json!({"vertices": [{"lat": 91, "lon": 0}]})).is_err());
    }

    #[test]
    fn explicit_return_point_is_kept() {
        let f = parse_polygon(&json!({
            "return_point": {"lat": 47.001, "lon": 8.001},
            "vertices": [
                {"lat": 47.0, "lon": 8.0}, {"lat": 47.0, "lon": 8.002}, {"lat": 47.002, "lon": 8.002}
            ]
        }))
        .unwrap();
        assert_eq!(f.return_point.lat, 47.001);
    }

    #[test]
    fn polygon_json_uses_lon() {
        let f = PolyFence {
            return_point: FencePoint { lat: 1.0, lng: 2.0 },
            vertices: vec![FencePoint { lat: 1.0, lng: 2.0 }; 3],
        };
        let j = polygon_json(&f);
        assert_eq!(j["return_point"]["lon"], 2.0);
        assert_eq!(j["vertices"].as_array().unwrap().len(), 3);
    }
}
