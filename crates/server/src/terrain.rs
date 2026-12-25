use axum::{Json, extract::State, http::StatusCode};
use mission::stats::{ProfilePoint, Sample, terrain_samples};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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
    legs: Vec<Leg>,
    cached: usize,
    saved: usize,
    warning: Option<String>,
}

#[derive(serde::Serialize)]
struct Leg {
    from: usize,
    to: usize,
    start: usize,
    end: usize,
    covered: usize,
    minimum: Option<f64>,
}

fn minimum_clearance(samples: &[Sample], ground: &[Option<f64>]) -> Option<f64> {
    samples
        .iter()
        .zip(ground)
        .try_fold(f64::INFINITY, |m, (s, g)| Some(m.min(s.altitude? - (*g)?)))
}

fn online(keys: &[(String, String)]) -> Result<Vec<Option<f64>>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(25)))
        .build()
        .into();
    let url = format!(
        "https://api.open-meteo.com/v1/elevation?latitude={}&longitude={}",
        keys.iter()
            .map(|k| k.0.as_str())
            .collect::<Vec<_>>()
            .join(","),
        keys.iter()
            .map(|k| k.1.as_str())
            .collect::<Vec<_>>()
            .join(",")
    );
    let mut response = agent.get(&url).call().map_err(|e| match e {
        ureq::Error::Timeout(_) => i18n::tr!("be.srv_http.terrain.timeout"),
        ureq::Error::StatusCode(429) => i18n::tr!("be.srv_http.terrain.rate_limited"),
        _ => i18n::tr!("be.srv_http.terrain.request_failed"),
    })?;
    let body = response
        .body_mut()
        .with_config()
        .limit(65536)
        .read_to_string()
        .map_err(|_| i18n::tr!("be.srv_http.terrain.read_response_failed"))?;
    let data: Elevation = serde_json::from_str(&body)
        .map_err(|_| i18n::tr!("be.srv_http.terrain.response_format_invalid"))?;
    if data.elevation.len() != keys.len() {
        return Err(i18n::tr!("be.srv_http.terrain.sample_count_mismatch"));
    }
    Ok(data.elevation)
}

fn cache_path(root: &Path, key: &(String, String)) -> PathBuf {
    root.join("open-meteo-90m").join(&key.0).join(&key.1)
}

fn save(path: &Path, value: f64) -> std::io::Result<()> {
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().expect("cache sample has a directory");
    std::fs::create_dir_all(dir)?;
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(".{}-{id}.tmp", std::process::id()));
    let result =
        std::fs::write(&temp, value.to_string()).and_then(|_| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

fn load(
    samples: Vec<Sample>,
    root: &Path,
    offline: bool,
    fetch: impl Fn(&[(String, String)]) -> Result<Vec<Option<f64>>, String>,
) -> Profile {
    let keys: Vec<_> = samples
        .iter()
        .map(|s| (format!("{:.6}", s.lat), format!("{:.6}", s.lon)))
        .collect();
    let mut ground: Vec<Option<f64>> = keys
        .iter()
        .map(|key| {
            std::fs::read_to_string(cache_path(root, key))
                .ok()?
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
        })
        .collect();
    let missing: Vec<_> = ground
        .iter()
        .enumerate()
        .filter_map(|(i, v)| v.is_none().then_some(i))
        .collect();
    let cached = samples.len() - missing.len();
    let mut saved = 0;
    let mut warning = None;
    if !offline {
        for indices in missing.chunks(100) {
            let batch: Vec<_> = indices.iter().map(|&i| keys[i].clone()).collect();
            let values = match fetch(&batch) {
                Ok(values) => values,
                Err(error) => {
                    warning = Some(error);
                    break;
                }
            };
            for ((&i, key), value) in indices.iter().zip(&batch).zip(values) {
                if let Some(value) = value.filter(|v| v.is_finite()) {
                    ground[i] = Some(value);
                    if save(&cache_path(root, key), value).is_ok() {
                        saved += 1;
                    } else {
                        warning = Some(i18n::tr!("be.srv_http.terrain.partial_cache_failed"));
                    }
                }
            }
        }
    }
    let minimum = minimum_clearance(&samples, &ground);
    let stops: Vec<_> = samples
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.waypoint.map(|w| (i, w)))
        .collect();
    let legs = stops
        .windows(2)
        .map(|pair| {
            let [(start, from), (end, to)] = [pair[0], pair[1]];
            let heights = &ground[start..=end];
            Leg {
                from,
                to,
                start,
                end,
                covered: heights.iter().flatten().count(),
                minimum: minimum_clearance(&samples[start..=end], heights),
            }
        })
        .collect();
    Profile {
        samples,
        ground,
        minimum,
        legs,
        cached,
        saved,
        warning,
    }
}

pub(crate) async fn profile(
    State(st): State<super::AppState>,
    Json(req): Json<Request>,
) -> Result<Json<Profile>, (StatusCode, String)> {
    query(st.terrain_cache, req, false).await
}

pub(crate) async fn cached_profile(
    State(st): State<super::AppState>,
    Json(req): Json<Request>,
) -> Result<Json<Profile>, (StatusCode, String)> {
    query(st.terrain_cache, req, true).await
}

async fn query(
    root: PathBuf,
    req: Request,
    offline: bool,
) -> Result<Json<Profile>, (StatusCode, String)> {
    let samples =
        terrain_samples(&req.items, req.home).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    i18n::blocking(move || load(samples, &root, offline, online))
        .await
        .map(Json)
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                i18n::tr!("be.srv_http.terrain.query_interrupted"),
            )
        })
}

#[test]
fn cached_profile_uses_disk_and_preserves_partial_coverage() {
    let root = std::env::temp_dir().join(format!(
        "rgcs-terrain-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let a = ProfilePoint {
        command: 16,
        frame: 0,
        lat: 1.0,
        lon: 2.0,
        alt: 100.0,
    };
    let b = ProfilePoint { lon: 2.0005, ..a };
    let samples = || terrain_samples(&[a, b], None).unwrap();
    let no_network = |_: &[(String, String)]| panic!("cache check accessed upstream");
    let empty = load(samples(), &root, true, no_network);
    assert_eq!(empty.ground, [None, None]);
    let partial = load(samples(), &root, false, |keys| {
        assert_eq!(keys.len(), 2);
        Ok(vec![Some(25.0), None])
    });
    assert_eq!(partial.saved, 1);
    let offline = load(samples(), &root, true, no_network);
    assert_eq!(offline.ground, [Some(25.0), None]);
    assert_eq!(offline.cached, 1);
    assert_eq!(offline.minimum, None);
    let failed = load(samples(), &root, false, |_| Err("offline".into()));
    assert_eq!(failed.ground, offline.ground);
    assert_eq!(failed.warning.as_deref(), Some("offline"));
    let completed = load(samples(), &root, false, |keys| {
        assert_eq!(keys, &[("1.000000".into(), "2.000500".into())]);
        Ok(vec![Some(45.0)])
    });
    assert_eq!(completed.minimum, Some(55.0));
    let offline = load(samples(), &root, true, no_network);
    assert_eq!(offline.cached, 2);
    assert_eq!(offline.minimum, Some(55.0));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn segment_coverage_keeps_shared_waypoint_and_mission_numbers() {
    let root = std::env::temp_dir().join(format!("rgcs-terrain-segments-{}", std::process::id()));
    let point = ProfilePoint {
        command: 16,
        frame: 0,
        lat: 1.0,
        lon: 2.0,
        alt: 100.0,
    };
    let samples = terrain_samples(
        &[
            point,
            ProfilePoint {
                command: 93,
                ..point
            },
            ProfilePoint {
                lon: 2.0005,
                ..point
            },
            ProfilePoint {
                lon: 2.001,
                ..point
            },
        ],
        None,
    )
    .unwrap();
    let profile = load(samples, &root, false, |_| {
        Ok(vec![Some(25.0), Some(45.0), None])
    });
    assert_eq!(profile.legs.len(), 2);
    let first = &profile.legs[0];
    let second = &profile.legs[1];
    assert_eq!(
        (first.from, first.to, first.covered, first.minimum),
        (1, 3, 2, Some(55.0))
    );
    assert_eq!(
        (second.from, second.to, second.covered, second.minimum),
        (3, 4, 1, None)
    );
    assert_eq!(first.end, second.start);
    assert!(profile.minimum.is_none());
    std::fs::remove_dir_all(root).unwrap();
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
    let samples = terrain_samples(&[start, end], Some(584.0)).unwrap();
    let values = online(
        &samples
            .iter()
            .map(|s| (s.lat.to_string(), s.lon.to_string()))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert_eq!(values.len(), 2);
    assert!(values.iter().all(Option::is_some));
}
