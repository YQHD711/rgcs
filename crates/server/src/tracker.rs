//! 天线跟踪器指向解算（对标 Mission Planner Antenna Tracker）。
//!
//! 给定**跟踪器自身的固定位置**（地面站天线坐标）与**飞行器的实时位置**（来自遥测快照），
//! 计算指向飞行器所需的方位角（真北 0..360°）、俯仰角（-90..90°）、地面距离与斜距，
//! 经 `tracker.state` 控制帧广播给前端罗盘/俯仰面板。
//!
//! ## 数据口径
//!
//! * 飞行器位置来自 `telemetry::Aggregator`：优先 GPS_RAW_INT 的 `gps_lat/gps_lon/gps_alt`，
//!   回落 GLOBAL_POSITION_INT 的 `lat/lon/alt_msl`（与 `nmea::fix_from_aggregator` 一致）。
//! * 跟踪器位置由用户配置（天线实际安装点的经纬度与海拔 MSL）。
//! * 方位角用球面初始方位角公式，地面距离用 Haversine；俯仰角扣除地球曲率下坠
//!   `d²/(2R)`，使"同高度的水平目标"读数为 ~0° 而不是随距离虚高。
//!
//! ## 纪律
//!
//! * 纯函数只做几何，不含 I/O / 定时器；后台任务读聚合器并广播，能在无飞控时单测。
//! * 坐标无效（非定位、0,0、超范围）时不产出指向，宁可不发也不发假数据。
//! * 不直接驱动任何舵机：本模块只给出**目标角度**，实际跟踪器由外部硬件/固件执行。

use std::sync::{Arc, Mutex};

/// WGS84 平均地球半径（米）。
pub const EARTH_RADIUS_M: f64 = 6_371_008.8;
const DEG2RAD: f64 = std::f64::consts::PI / 180.0;
const RAD2DEG: f64 = 180.0 / std::f64::consts::PI;

/// 一次指向解算结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pointing {
    /// 真北方位角，0..360（0=北，90=东）。
    pub azimuth_deg: f64,
    /// 俯仰角，-90..90（正=向上）。
    pub elevation_deg: f64,
    /// 地面水平距离（米，沿球面大圆）。
    pub ground_m: f64,
    /// 斜距（米，跟踪器到飞行器的直线距离）。
    pub slant_m: f64,
}

/// 坐标是否有效（拒绝 0,0 与超范围、NaN）。
pub fn valid_latlon(lat: f64, lon: f64) -> bool {
    lat.is_finite()
        && lon.is_finite()
        && lat.abs() <= 90.0
        && lon.abs() <= 180.0
        && (lat.abs() > 1e-6 || lon.abs() > 1e-6)
}

/// 计算从跟踪器 `(t_lat,t_lon,t_alt)` 指向目标 `(v_lat,v_lon,v_alt)` 的角度。
///
/// 经纬度单位度，高度单位米（MSL）。任一坐标无效返回 None。
pub fn solve(
    t_lat: f64,
    t_lon: f64,
    t_alt: f64,
    v_lat: f64,
    v_lon: f64,
    v_alt: f64,
) -> Option<Pointing> {
    if !valid_latlon(t_lat, t_lon) || !valid_latlon(v_lat, v_lon) {
        return None;
    }
    if !t_alt.is_finite() || !v_alt.is_finite() {
        return None;
    }
    let p1 = t_lat * DEG2RAD;
    let p2 = v_lat * DEG2RAD;
    let dphi = (v_lat - t_lat) * DEG2RAD;
    let dlambda = (v_lon - t_lon) * DEG2RAD;

    // Haversine 大圆距离
    let a = (dphi / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dlambda / 2.0).sin().powi(2);
    let c = 2.0 * a.sqrt().asin();
    let ground = EARTH_RADIUS_M * c;

    // 球面初始方位角（真北）
    let y = dlambda.sin() * p2.cos();
    let x = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dlambda.cos();
    let mut azimuth = y.atan2(x) * RAD2DEG;
    if azimuth < 0.0 {
        azimuth += 360.0;
    }

    // 俯仰：高度差扣除地球曲率下坠，近距离退化为 atan2(Δalt, d)。
    let curvature = ground * ground / (2.0 * EARTH_RADIUS_M);
    let rise = v_alt - t_alt - curvature;
    let elevation = rise.atan2(ground) * RAD2DEG;
    let slant = ground.hypot(rise);

    Some(Pointing {
        azimuth_deg: azimuth,
        elevation_deg: elevation,
        ground_m: ground,
        slant_m: slant,
    })
}

/// 跟踪器运行期状态（配置 + 最近一次解算）。
#[derive(Debug, Clone)]
pub struct TrackerState {
    /// 是否启用解算与广播。
    pub enabled: bool,
    /// 跟踪器（天线）纬度，度。
    pub lat: f64,
    /// 跟踪器经度，度。
    pub lon: f64,
    /// 跟踪器海拔 MSL，米。
    pub alt: f64,
    /// 最近一次解算（有飞行器有效位置时才更新）。
    pub pointing: Option<Pointing>,
    /// 最近一次解算成功的时间戳（Unix 秒）。
    pub solved_at: Option<i64>,
    /// 最近的错误说明（配置阶段），例如坐标非法。
    pub last_error: Option<String>,
}

impl Default for TrackerState {
    fn default() -> Self {
        Self {
            enabled: false,
            lat: 0.0,
            lon: 0.0,
            alt: 0.0,
            pointing: None,
            solved_at: None,
            last_error: None,
        }
    }
}

impl TrackerState {
    /// 对外状态帧（不含任何敏感信息）。
    pub fn status_json(&self) -> serde_json::Value {
        let p = self.pointing;
        serde_json::json!({
            "enabled": self.enabled,
            "configured": valid_latlon(self.lat, self.lon),
            "lat": self.lat,
            "lon": self.lon,
            "alt": self.alt,
            "available": p.is_some(),
            "azimuthDeg": p.map(|x| x.azimuth_deg),
            "elevationDeg": p.map(|x| x.elevation_deg),
            "groundM": p.map(|x| x.ground_m),
            "slantM": p.map(|x| x.slant_m),
            "solvedAt": self.solved_at,
            "lastError": self.last_error,
        })
    }
}

/// 从聚合器读飞行器位置（与 nmea 口径一致：GPS_RAW_INT 优先）。
fn vehicle_fix(ag: &telemetry::Aggregator) -> Option<(f64, f64, f64)> {
    let pick = |primary: u16, fallback: u16| -> f64 {
        if ag.is_valid(primary) {
            f64::from(ag.value(primary))
        } else if ag.is_valid(fallback) {
            f64::from(ag.value(fallback))
        } else {
            f64::NAN
        }
    };
    let lat = pick(31, 7);
    let lon = pick(32, 8);
    let alt = pick(33, 9);
    valid_latlon(lat, lon).then_some((lat, lon, alt))
}

/// 启动后台指向任务：每 100ms 检查一次，启用且配置有效时按 5 Hz 解算并广播 `tracker.state`。
pub fn spawn_tracker_task(hub: std::sync::Arc<crate::hub::Hub>, state: Arc<Mutex<TrackerState>>) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_millis(100));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;
        let mut last_solve = std::time::Instant::now();
        loop {
            ticker.tick().await;
            if last_solve.elapsed() < std::time::Duration::from_millis(200) {
                continue;
            }
            let (enabled, tlat, tlon, talt) = {
                let g = state.lock().unwrap_or_else(|e| e.into_inner());
                (g.enabled, g.lat, g.lon, g.alt)
            };
            if !enabled || !valid_latlon(tlat, tlon) {
                continue;
            }
            let vehicle = hub.with_aggregator(vehicle_fix).await;
            let Some((vlat, vlon, valt)) = vehicle else {
                continue;
            };
            let Some(p) = solve(tlat, tlon, talt, vlat, vlon, valt) else {
                continue;
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                g.pointing = Some(p);
                g.solved_at = Some(now);
            }
            hub.broadcast_control(
                serde_json::json!({
                    "type": "tracker.state",
                    "data": state.lock().unwrap_or_else(|e| e.into_inner()).status_json(),
                })
                .to_string(),
            );
            last_solve = std::time::Instant::now();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn due_north_east_south_west() {
        // 正北：同经度、纬度更大 → 方位 0
        let n = solve(30.0, 110.0, 100.0, 31.0, 110.0, 100.0).unwrap();
        assert!((n.azimuth_deg - 0.0).abs() < 0.5, "az={}", n.azimuth_deg);
        // 正东：同纬度、经度更大 → 方位 90
        let e = solve(30.0, 110.0, 100.0, 30.0, 111.0, 100.0).unwrap();
        assert!((e.azimuth_deg - 90.0).abs() < 0.5, "az={}", e.azimuth_deg);
        // 正西 → 270
        let w = solve(30.0, 110.0, 100.0, 30.0, 109.0, 100.0).unwrap();
        assert!((w.azimuth_deg - 270.0).abs() < 0.5, "az={}", w.azimuth_deg);
        // 正南 → 180
        let s = solve(30.0, 110.0, 100.0, 29.0, 110.0, 100.0).unwrap();
        assert!((s.azimuth_deg - 180.0).abs() < 0.5, "az={}", s.azimuth_deg);
    }

    #[test]
    fn slant_and_ground_distance_reasonable() {
        // 1 度纬度 ≈ 111.2 km（沿球面）；避开 (0,0) 这个"未定位"哨兵
        let p = solve(0.00001, 0.00001, 0.0, 1.00001, 0.00001, 0.0).unwrap();
        assert!(
            (p.ground_m - 111_195.0).abs() < 200.0,
            "ground={}",
            p.ground_m
        );
        // 同高度、扣除曲率后俯仰略为负（目标在水平切线下方）
        assert!(
            p.elevation_deg < 0.0 && p.elevation_deg > -1.0,
            "el={}",
            p.elevation_deg
        );
        assert!((p.slant_m - p.ground_m).abs() < 10.0);
    }

    #[test]
    fn elevation_for_altitude_difference() {
        // 正上方 1000m 高度差、很近的水平距离 → 高仰角
        let up = solve(30.0, 110.0, 0.0, 30.00001, 110.0, 1000.0).unwrap();
        assert!(up.elevation_deg > 80.0, "el={}", up.elevation_deg);
        let down = solve(30.0, 110.0, 1000.0, 30.00001, 110.0, 0.0).unwrap();
        assert!(down.elevation_deg < -80.0, "el={}", down.elevation_deg);
    }

    #[test]
    fn rejects_invalid_coordinates() {
        assert!(!valid_latlon(0.0, 0.0));
        assert!(!valid_latlon(f64::NAN, 10.0));
        assert!(!valid_latlon(91.0, 10.0));
        assert_eq!(solve(0.0, 0.0, 0.0, 0.0, 0.0, 0.0), None);
        assert_eq!(solve(30.0, 110.0, f64::NAN, 31.0, 110.0, 100.0), None);
        assert!(valid_latlon(-33.87, 151.21));
    }

    #[test]
    fn status_json_shape() {
        let mut s = TrackerState::default();
        let v: serde_json::Value = s.status_json();
        assert_eq!(v["enabled"], false);
        assert_eq!(v["configured"], false);
        assert_eq!(v["available"], false);
        assert!(v["azimuthDeg"].is_null());
        s.enabled = true;
        s.lat = 30.0;
        s.lon = 110.0;
        s.alt = 50.0;
        s.pointing = solve(30.0, 110.0, 50.0, 31.0, 110.0, 500.0);
        let v: serde_json::Value = s.status_json();
        assert_eq!(v["configured"], true);
        assert_eq!(v["available"], true);
        assert!(v["azimuthDeg"].as_f64().unwrap() >= 0.0);
    }
}
