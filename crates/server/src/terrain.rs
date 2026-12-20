use axum::{Json, http::StatusCode};
use mission::stats::{ProfilePoint, Sample, terrain_samples};
use std::time::Duration;

#[derive(serde::Deserialize)]
pub(crate) struct Request {
    items: Vec<ProfilePoint>,
    home: Option<f64>,
}

#[derive(serde::Deserialize)]
struct Elevation {
    elevation: Vec<Option<f64>>,
}

#[derive(serde::Serialize)]
pub(crate) struct Profile {
    samples: Vec<Sample>,
    ground: Vec<Option<f64>>,
    minimum: Option<f64>,
}

fn load(samples: Vec<Sample>) -> Result<Profile, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(25)))
        .build()
        .into();
    let mut ground = Vec::new();
    for chunk in samples.chunks(100) {
        let coords = |f: fn(&Sample) -> f64| {
            chunk
                .iter()
                .map(|s| format!("{:.6}", f(s)))
                .collect::<Vec<_>>()
                .join(",")
        };
        let url = format!(
            "https://api.open-meteo.com/v1/elevation?latitude={}&longitude={}",
            coords(|s| s.lat),
            coords(|s| s.lon)
        );
        let mut response = agent
            .get(&url)
            .call()
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "Open-Meteo 请求超时，请稍后重试",
                ureq::Error::StatusCode(429) => "Open-Meteo 查询过于频繁，请稍后重试",
                _ => "Open-Meteo 请求失败，请检查网络或稍后重试",
            })?;
        let body = response
            .body_mut()
            .with_config()
            .limit(65536)
            .read_to_string()
            .map_err(|_| "高程响应读取失败")?;
        let data: Elevation = serde_json::from_str(&body).map_err(|_| "高程响应格式错误")?;
        if data.elevation.len() != chunk.len() {
            return Err("高程样本数量不匹配".into());
        }
        ground.extend(data.elevation);
    }
    if ground.iter().all(Option::is_none) {
        return Err("该区域缺少地形数据".into());
    }
    let minimum = samples
        .iter()
        .zip(&ground)
        .try_fold(f64::INFINITY, |m, (s, g)| Some(m.min(s.altitude? - (*g)?)));
    Ok(Profile {
        samples,
        ground,
        minimum,
    })
}

pub(crate) async fn profile(
    Json(req): Json<Request>,
) -> Result<Json<Profile>, (StatusCode, String)> {
    let samples =
        terrain_samples(&req.items, req.home).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    tokio::task::spawn_blocking(move || load(samples))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "地形查询中断".into()))?
        .map(Json)
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))
}

#[test]
#[ignore = "explicit online check with public SITL coordinates"]
fn sitl_online_profile() {
    let start = ProfilePoint {
        command: 16,
        frame: 6,
        lat: -35.363262,
        lon: 149.165237,
        alt: 50.0,
    };
    let end = ProfilePoint {
        lon: 149.166,
        alt: 70.0,
        ..start
    };
    let profile = load(terrain_samples(&[start, end], Some(584.0)).unwrap()).unwrap();
    assert_eq!(profile.ground.len(), 2);
    assert!(profile.minimum.is_some());
}
