//! 任务统计与几何变换（纯计算，无 IO）。
//!
//! 为什么在 Rust 侧做，而不是前端 JS：
//!   - 这些是**确定性数值计算**，结果与平台无关，放一处即可；
//!   - 前端只负责把航点发过来、把结果画出来（与 `log.analysis` 同型）；
//!   - 旋转/缩放要用大圆计算，和地图投影是两回事，放这里不会和 GCJ-02 管线纠缠。
//!
//! 常数与前端 `lib/geo.ts` 保持一致：地球半径 6371008.8 m，1° 纬度 110574 m，
//! 1° 经度（赤道）111320 m。改这里必须同时改单测里的对拍值。

use crate::Waypoint;

/// IUGG 平均地球半径（米）—— 与前端 `geo.ts::distanceMeters` 相同。
const EARTH_R: f64 = 6_371_008.8;
pub(crate) const M_PER_DEG_LAT: f64 = 110_574.0;
pub(crate) const M_PER_DEG_LON_EQ: f64 = 111_320.0;

/// 一个动作是否带**可导航的经纬度**。
///
/// 与前端 `missionFeed.ts::coordsUsed(command)` 的“是否参与航线几何”口径一致：
/// RTL(20)/LAND(21)/JUMP(177)、DO_SET_ROI(201) 和 DO_ 系（93/112/178/181/183/200/206）
/// 都不是可导航航点，TAKEOFF(22) 用当前位置。把这些点算进距离/爬升/变换，
/// 会得到"飞到大西洋"的荒谬结果；ROI 只是兴趣点坐标，不参与航线几何与统计。
pub fn has_position(command: u16) -> bool {
    !matches!(
        command,
        20 | 21 | 177 | 201 | 93 | 112 | 178 | 181 | 183 | 200 | 206 | 22
    )
}

pub(crate) fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let d_lat = (lat2 - lat1).to_radians();
    let d_lon = (lon2 - lon1).to_radians();
    let la1 = lat1.to_radians();
    let la2 = lat2.to_radians();
    let h = (d_lat / 2.0).sin().powi(2) + la1.cos() * la2.cos() * (d_lon / 2.0).sin().powi(2);
    2.0 * EARTH_R * h.sqrt().min(1.0).asin()
}

/// 方位角（度，正北 0 顺时针）—— 与前端 `geo.ts::bearingDeg` 同式。
fn bearing_deg(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let la1 = lat1.to_radians();
    let la2 = lat2.to_radians();
    let d_lon = (lon2 - lon1).to_radians();
    let y = d_lon.sin() * la2.cos();
    let x = la1.cos() * la2.sin() - la1.sin() * la2.cos() * d_lon.cos();
    (y.atan2(x).to_degrees() + 360.0) % 360.0
}

/// 把经度归一化到 `[-180, 180)`。
fn wrap_lon_deg(lon: f64) -> f64 {
    let w = (lon + 180.0).rem_euclid(360.0) - 180.0;
    // 浮点舍入可能让结果恰好落在 180.0，归一到 -180.0。
    if w >= 180.0 { w - 360.0 } else { w }
}

/// 校验一个经纬度点：必须有限且在合法范围内。
fn check_coord(lat: f64, lon: f64, what: &str) -> Result<(), String> {
    if !lat.is_finite()
        || !lon.is_finite()
        || !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lon)
    {
        return Err(i18n::tr!(
            "be.mission_misc.stats.coord_out_of_range",
            "what" => what,
            "lat" => lat,
            "lon" => lon
        ));
    }
    Ok(())
}

/// 大圆目标点：从 (lat,lon) 沿 bearing 走 distance 米。旋转/缩放都靠它。
///
/// asin 的参数先 clamp 到 [-1,1]（浮点误差可能让它略超出），再校验输出。
pub(crate) fn destination(
    lat: f64,
    lon: f64,
    bearing: f64,
    distance_m: f64,
) -> Result<(f64, f64), String> {
    let la1 = lat.to_radians();
    let lo1 = lon.to_radians();
    let br = bearing.to_radians();
    let d = distance_m / EARTH_R;
    let sin_la2 = (la1.sin() * d.cos() + la1.cos() * d.sin() * br.cos()).clamp(-1.0, 1.0);
    let la2 = sin_la2.asin();
    let lo2 = lo1 + (br.sin() * d.sin() * la1.cos()).atan2(d.cos() - la1.sin() * la2.sin());
    let out_lat = la2.to_degrees();
    let out_lon = wrap_lon_deg(lo2.to_degrees());
    check_coord(
        out_lat,
        out_lon,
        &i18n::tr!("be.mission_misc.stats.what_target_point"),
    )?;
    Ok((out_lat, out_lon))
}

/// 局部平面平移（米 → 度）。任务尺度（几公里）下误差远小于接受半径，够用。
/// 纬度越界或结果非有限时返回 None；经度 wrap 到 [-180,180)。
pub(crate) fn offset_m(lat: f64, lon: f64, north_m: f64, east_m: f64) -> Option<(f64, f64)> {
    let d_lat = north_m / M_PER_DEG_LAT;
    let cos_lat = (lat.to_radians()).cos().max(1e-6);
    let d_lon = east_m / (M_PER_DEG_LON_EQ * cos_lat);
    let new_lat = lat + d_lat;
    let new_lon = lon + d_lon;
    if !new_lat.is_finite() || !(-90.0..=90.0).contains(&new_lat) || !new_lon.is_finite() {
        return None;
    }
    let wrapped = wrap_lon_deg(new_lon);
    if !wrapped.is_finite() {
        return None;
    }
    Some((new_lat, wrapped))
}

// ---------------------------------------------------------------------------
// 统计
// ---------------------------------------------------------------------------

/// 统计请求参数。速度/电量由调用方（前端从飞控参数读）给出，缺省 0 表示"未知"。
#[derive(Debug, Clone, Copy)]
pub struct StatsInput {
    /// 巡航速度 m/s。0 = 未知 → 时间用默认 12 m/s 并在 note 里说明
    pub cruise_mps: f64,
    /// 爬升速度 m/s，0 → 默认 5
    pub climb_mps: f64,
    /// 下降速度 m/s，0 → 默认 3
    pub descend_mps: f64,
    /// 电池容量 mAh，0 = 未知
    pub capacity_mah: f64,
    /// 平均巡航电流 A，0 = 未知
    pub cruise_a: f64,
}

impl Default for StatsInput {
    fn default() -> Self {
        Self {
            cruise_mps: 0.0,
            climb_mps: 0.0,
            descend_mps: 0.0,
            capacity_mah: 0.0,
            cruise_a: 0.0,
        }
    }
}

/// 任务统计结果。所有"未知"用 `Option::None`，前端据此显示"—"并给出原因，
/// 不拿默认值冒充飞控真值（项目纪律：不知道的不写）。
#[derive(Debug, Clone, PartialEq)]
pub struct MissionStats {
    pub waypoints: usize,
    /// 水平总距离（米），从 home（若有）依次连到最后一个带坐标的航点
    pub distance_m: f64,
    /// 各航点离 home 的最远距离（米）—— 遥测链路的最坏情况
    pub max_home_m: Option<f64>,
    /// 累计爬升 / 下降（米）
    pub climb_m: f64,
    pub descend_m: f64,
    /// 预计飞行时间（秒），含盘旋停留与爬升下降
    pub time_s: Option<f64>,
    /// 估算耗电（mAh）与需要几块电池；缺容量/电流时为 None
    pub energy_mah: Option<f64>,
    pub batteries: Option<f64>,
    /// 说明用了什么假设（默认速度、缺电量参数…），前端原样展示
    pub note: String,
}

/// 停留秒数：只有明确"按时间"的动作才计入。
/// 16/82 的 param1 是停留秒数，19 的 param1 是盘旋秒数，93/112 是延时。
fn hold_seconds(w: &Waypoint) -> f64 {
    match w.command {
        16 | 19 | 82 | 93 | 112 => w.param1.max(0.0) as f64,
        _ => 0.0,
    }
}

pub fn mission_stats(
    items: &[Waypoint],
    home: Option<(f64, f64)>,
    input: StatsInput,
) -> MissionStats {
    let pos: Vec<&Waypoint> = items.iter().filter(|w| has_position(w.command)).collect();
    let mut out = MissionStats {
        waypoints: pos.len(),
        distance_m: 0.0,
        max_home_m: None,
        climb_m: 0.0,
        descend_m: 0.0,
        time_s: None,
        energy_mah: None,
        batteries: None,
        note: String::new(),
    };
    if pos.is_empty() {
        out.note = i18n::tr!("be.mission_misc.stats.note_no_positions");
        return out;
    }

    // 起点：有 home 就从 home 算第一段（这符合 QGC：距离从起飞点算起）。
    // 高度基准取第一个航点的高度（home 在任务里没有独立高度字段：契约 home 就是 items[0]）。
    let (start_lat, start_lon) = home.unwrap_or((pos[0].lat, pos[0].lon));
    let mut prev_lat = start_lat;
    let mut prev_lon = start_lon;
    let mut prev_alt = pos[0].alt;
    let mut prev_frame = pos[0].frame;
    let mut frame_mismatch = false;
    for w in &pos {
        out.distance_m += haversine_m(prev_lat, prev_lon, w.lat, w.lon);
        // 只有相邻两点的高度基准（frame）相同，高度差才有意义；
        // 不同基准直接相减会把「相对高度 100」和「海拔 120」混算。
        if w.frame == prev_frame {
            let dh = w.alt - prev_alt;
            if dh > 0.0 {
                out.climb_m += dh;
            } else {
                out.descend_m -= dh;
            }
        } else {
            frame_mismatch = true;
        }
        prev_lat = w.lat;
        prev_lon = w.lon;
        prev_alt = w.alt;
        prev_frame = w.frame;
    }

    if let Some((hlat, hlon)) = home {
        let mut m: f64 = 0.0;
        for w in &pos {
            m = m.max(haversine_m(hlat, hlon, w.lat, w.lon));
        }
        out.max_home_m = Some(m);
    }

    let mut notes: Vec<String> = Vec::new();
    if frame_mismatch {
        notes.push(i18n::tr!("be.mission_misc.stats.note_frame_mismatch"));
    }
    let cruise = if input.cruise_mps > 0.0 {
        input.cruise_mps
    } else {
        notes.push(i18n::tr!("be.mission_misc.stats.note_unknown_cruise"));
        12.0
    };
    let climb = if input.climb_mps > 0.0 {
        input.climb_mps
    } else {
        5.0
    };
    let descend = if input.descend_mps > 0.0 {
        input.descend_mps
    } else {
        3.0
    };
    let hold: f64 = items.iter().map(hold_seconds).sum();
    let t = out.distance_m / cruise + out.climb_m / climb + out.descend_m / descend + hold;
    out.time_s = Some(t);

    if input.capacity_mah > 0.0 && input.cruise_a > 0.0 {
        let mah = t / 3600.0 * input.cruise_a * 1000.0;
        out.energy_mah = Some(mah);
        out.batteries = Some(mah / input.capacity_mah);
    } else {
        notes.push(i18n::tr!("be.mission_misc.stats.note_missing_energy"));
    }
    out.note = notes.join(&i18n::tr!("be.mission_misc.stats.note_separator"));
    out
}

// ---------------------------------------------------------------------------
// 变换
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AltMode {
    Set,
    Offset,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TransformOp {
    Translate { north_m: f64, east_m: f64 },
    Rotate { deg: f64 },
    Scale { factor: f64 },
    Altitude { mode: AltMode, value: f64 },
}

/// 变换中心：显式给出，否则用 home，再否则用带坐标航点的球面向量平均。
///
/// 经度不能直接算术平均：跨 ±180° 的任务（如 179.9° 与 -179.9°）
/// 算术平均会落到 0°，把中心拉到地球另一侧。改用单位球面向量求和再转回经纬度；
/// 点太少/正反抵消导致向量长度 < 1e-6 时视为退化，返回 None。
fn center_of(
    items: &[Waypoint],
    explicit: Option<(f64, f64)>,
    home: Option<(f64, f64)>,
) -> Option<(f64, f64)> {
    if let Some(c) = explicit {
        return Some(c);
    }
    if let Some(h) = home {
        return Some(h);
    }
    let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
    for w in items.iter().filter(|w| has_position(w.command)) {
        let lat = w.lat.to_radians();
        let lon = w.lon.to_radians();
        let cos_lat = lat.cos();
        x += cos_lat * lon.cos();
        y += cos_lat * lon.sin();
        z += lat.sin();
    }
    let len = (x * x + y * y + z * z).sqrt();
    if !len.is_finite() || len < 1e-6 {
        return None;
    }
    let lat = z.atan2((x * x + y * y).sqrt()).to_degrees();
    let lon = y.atan2(x).to_degrees();
    Some((lat, lon))
}

/// 对整条任务做几何变换。返回新 Vec，不修改入参。
/// 无坐标的动作（DO_ 系/RTL/LAND/JUMP）不参与坐标变换（它们在飞控里本来就是 0）；
/// 高度变换对全部条目生效，但同样校验结果必须是有限数。
///
/// 平移：纬度越界/非有限 → Err（经度由 offset_m wrap 到 [-180,180)）。
/// 旋转/缩放：需要中心；没有显式中心/home 且带坐标点的球面平均退化 → Err。
/// 任何被修改的带坐标点都必须落在合法经纬度范围内，否则整体 Err。
pub fn transform(
    items: &[Waypoint],
    op: TransformOp,
    center: Option<(f64, f64)>,
    home: Option<(f64, f64)>,
) -> Result<Vec<Waypoint>, String> {
    let needs_center = matches!(op, TransformOp::Rotate { .. } | TransformOp::Scale { .. });
    let c = if needs_center {
        match center_of(items, center, home) {
            Some(c) => Some(c),
            None => {
                return Err(i18n::tr!("be.mission_misc.stats.center_required"));
            }
        }
    } else {
        None
    };
    if let TransformOp::Altitude { value, .. } = op {
        if !value.is_finite() {
            return Err(i18n::tr!(
                "be.mission_misc.stats.alt_value_not_finite",
                "value" => value
            ));
        }
    }

    let mut out: Vec<Waypoint> = Vec::with_capacity(items.len());
    for (i, w) in items.iter().enumerate() {
        let mut n = w.clone();
        match op {
            TransformOp::Translate { north_m, east_m } => {
                if has_position(w.command) {
                    let (la, lo) = offset_m(w.lat, w.lon, north_m, east_m).ok_or_else(|| {
                        i18n::tr!(
                            "be.mission_misc.stats.translate_out_of_range",
                            "i" => i,
                            "lat" => w.lat,
                            "lon" => w.lon,
                            "north" => north_m,
                            "east" => east_m
                        )
                    })?;
                    check_coord(
                        la,
                        lo,
                        &i18n::tr!("be.mission_misc.stats.what_translated", "i" => i),
                    )?;
                    n.lat = la;
                    n.lon = lo;
                }
            }
            TransformOp::Rotate { deg } => {
                if let (Some((clat, clon)), true) = (c, has_position(w.command)) {
                    let b = bearing_deg(clat, clon, w.lat, w.lon);
                    let d = haversine_m(clat, clon, w.lat, w.lon);
                    let (la, lo) = destination(clat, clon, b + deg, d).map_err(|e| {
                        i18n::tr!(
                            "be.mission_misc.stats.rotate_failed",
                            "i" => i,
                            "err" => e
                        )
                    })?;
                    check_coord(
                        la,
                        lo,
                        &i18n::tr!("be.mission_misc.stats.what_rotated", "i" => i),
                    )?;
                    n.lat = la;
                    n.lon = lo;
                }
            }
            TransformOp::Scale { factor } => {
                if let (Some((clat, clon)), true) = (c, has_position(w.command)) {
                    let b = bearing_deg(clat, clon, w.lat, w.lon);
                    let d = haversine_m(clat, clon, w.lat, w.lon);
                    let (la, lo) = destination(clat, clon, b, d * factor).map_err(|e| {
                        i18n::tr!(
                            "be.mission_misc.stats.scale_failed",
                            "i" => i,
                            "err" => e
                        )
                    })?;
                    check_coord(
                        la,
                        lo,
                        &i18n::tr!("be.mission_misc.stats.what_scaled", "i" => i),
                    )?;
                    n.lat = la;
                    n.lon = lo;
                }
            }
            TransformOp::Altitude { mode, value } => {
                let alt = match mode {
                    AltMode::Set => value,
                    AltMode::Offset => w.alt + value,
                };
                if !alt.is_finite() {
                    return Err(i18n::tr!(
                        "be.mission_misc.stats.alt_out_of_range",
                        "i" => i,
                        "alt" => alt
                    ));
                }
                n.alt = alt;
            }
        }
        out.push(n);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Waypoint;

    fn wp(seq: u16, command: u16, lat: f64, lon: f64, alt: f64) -> Waypoint {
        Waypoint {
            seq,
            command,
            frame: 6,
            lat,
            lon,
            alt,
            param1: 0.0,
            param2: 0.0,
            param3: 0.0,
            param4: 0.0,
            current: false,
            autocontinue: true,
        }
    }

    #[test]
    fn haversine_matches_known_beijing_offset() {
        // 前端 geo.test.mjs 的实测点：北京到武汉约 1050 km
        let d = haversine_m(39.9087, 116.3975, 30.5928, 114.3055);
        assert!((d - 1_052_000.0).abs() < 6_000.0, "Beijing -> Wuhan {d} m");
    }

    #[test]
    fn distance_skips_non_position_commands() {
        let items = vec![
            wp(0, 16, 47.0, 8.0, 50.0),
            wp(1, 93, 0.0, 0.0, 0.0), // 延时，不读坐标 —— 不能把它算进距离
            wp(2, 16, 47.001, 8.0, 60.0),
        ];
        let st = mission_stats(&items, None, StatsInput::default());
        assert_eq!(st.waypoints, 2, "delay actions are not navigable waypoints");
        // 47.0→47.001 约 111 m
        assert!(
            (st.distance_m - 110.6).abs() < 1.0,
            "distance {} m",
            st.distance_m
        );
    }

    #[test]
    fn roi_is_not_a_navigable_waypoint() {
        // DO_SET_ROI(201) 带坐标但只是兴趣点：不计入航点数/距离/爬升，也不被几何变换挪动。
        assert!(!has_position(201));
        let items = vec![
            wp(0, 16, 47.0, 8.0, 50.0),
            wp(1, 201, 0.0, 0.0, 0.0), // 故意给非法坐标：若被当成航点会暴露
            wp(2, 16, 47.001, 8.0, 60.0),
        ];
        let st = mission_stats(&items, None, StatsInput::default());
        assert_eq!(st.waypoints, 2, "ROI is not a navigable waypoint");
        assert!((st.distance_m - 110.6).abs() < 1.0);
        let moved = transform(
            &items,
            TransformOp::Translate {
                north_m: 100.0,
                east_m: 100.0,
            },
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            moved[1].lat, 0.0,
            "ROI does not participate in coordinate translation"
        );
        assert_eq!(moved[1].lon, 0.0);
        assert_ne!(moved[0].lat, items[0].lat);
    }

    #[test]
    fn distance_starts_from_home_when_given() {
        let items = vec![wp(0, 16, 47.0, 8.0, 50.0)];
        let st = mission_stats(&items, Some((47.0, 8.001)), StatsInput::default());
        assert!(
            st.max_home_m.is_some(),
            "report the farthest distance when home is given"
        );
        // 8.001° 在 47° 纬度约 75.9 m
        assert!((st.max_home_m.unwrap() - 75.9).abs() < 1.5);
    }

    #[test]
    fn time_includes_hold_and_climb() {
        let mut a = wp(0, 16, 47.0, 8.0, 50.0);
        a.param1 = 10.0; // 停留 10 秒
        let items = vec![a, wp(1, 16, 47.0, 8.0, 100.0)];
        let input = StatsInput {
            cruise_mps: 10.0,
            climb_mps: 5.0,
            descend_mps: 3.0,
            capacity_mah: 0.0,
            cruise_a: 0.0,
        };
        let st = mission_stats(&items, None, input);
        assert!((st.climb_m - 50.0).abs() < 1e-6);
        // 0 水平距离 + 50/5 爬升 + 10 秒停留 = 20 秒
        assert!(
            (st.time_s.unwrap() - 20.0).abs() < 1e-6,
            "time {}",
            st.time_s.unwrap()
        );
        assert!(
            st.energy_mah.is_none(),
            "do not estimate energy when battery parameters are missing"
        );
    }

    #[test]
    fn energy_needs_capacity_and_current() {
        let items = vec![wp(0, 16, 47.0, 8.0, 50.0)];
        let input = StatsInput {
            cruise_mps: 10.0,
            climb_mps: 5.0,
            descend_mps: 3.0,
            capacity_mah: 5000.0,
            cruise_a: 10.0,
        };
        let st = mission_stats(&items, None, input);
        assert!(st.batteries.is_some() && st.energy_mah.is_some());
    }

    #[test]
    fn translate_moves_all_position_waypoints() {
        let items = vec![wp(0, 16, 47.0, 8.0, 50.0), wp(1, 93, 0.0, 0.0, 0.0)];
        let out = transform(
            &items,
            TransformOp::Translate {
                north_m: 110.574,
                east_m: 0.0,
            },
            None,
            None,
        )
        .unwrap();
        assert!((out[0].lat - 47.001).abs() < 1e-9, "lat {}", out[0].lat);
        assert!(
            (out[1].lat - 0.0).abs() < 1e-9,
            "actions without coordinates do not move"
        );
    }

    #[test]
    fn rotate_keeps_distance_to_center() {
        let items = vec![wp(0, 16, 47.01, 8.0, 50.0)];
        let center = (47.0, 8.0);
        let before = haversine_m(center.0, center.1, items[0].lat, items[0].lon);
        let out = transform(
            &items,
            TransformOp::Rotate { deg: 90.0 },
            Some(center),
            None,
        )
        .unwrap();
        let after = haversine_m(center.0, center.1, out[0].lat, out[0].lon);
        assert!(
            (before - after).abs() < 0.01,
            "rotation must not change the distance {before} vs {after}"
        );
        // 正北的点顺时针转 90° → 正东：经度增加、纬度回到中心附近
        assert!(out[0].lon > center.1, "lon {} > {}", out[0].lon, center.1);
        assert!((out[0].lat - center.0).abs() < 1e-6, "lat {}", out[0].lat);
    }

    #[test]
    fn scale_multiplies_distance_to_center() {
        let items = vec![wp(0, 16, 47.01, 8.0, 50.0)];
        let center = (47.0, 8.0);
        let before = haversine_m(center.0, center.1, items[0].lat, items[0].lon);
        let out = transform(
            &items,
            TransformOp::Scale { factor: 2.0 },
            Some(center),
            None,
        )
        .unwrap();
        let after = haversine_m(center.0, center.1, out[0].lat, out[0].lon);
        assert!(
            (after - before * 2.0).abs() < 0.01,
            "scale 2x: {before} -> {after}"
        );
    }

    #[test]
    fn altitude_set_and_offset() {
        let items = vec![wp(0, 16, 47.0, 8.0, 50.0), wp(1, 21, 47.0, 8.0, 0.0)];
        let set = transform(
            &items,
            TransformOp::Altitude {
                mode: AltMode::Set,
                value: 80.0,
            },
            None,
            None,
        )
        .unwrap();
        assert_eq!(set[0].alt, 80.0);
        assert_eq!(
            set[1].alt, 80.0,
            "setting the altitude uniformly also applies to the landing point"
        );
        let off = transform(
            &items,
            TransformOp::Altitude {
                mode: AltMode::Offset,
                value: -10.0,
            },
            None,
            None,
        )
        .unwrap();
        assert_eq!(off[0].alt, 40.0);
    }

    #[test]
    fn offset_m_validates_latitude_and_wraps_longitude() {
        // 89.995° 向北 1000 m 会超过 90° → None
        assert!(offset_m(89.995, 0.0, 1000.0, 0.0).is_none());
        assert!(offset_m(0.0, 0.0, f64::NAN, 0.0).is_none());
        assert!(offset_m(0.0, 0.0, 0.0, f64::INFINITY).is_none());
        // (10,179.995) 向东 1000 m 跨过 180°，wrap 回 -179.9959 附近
        let (lat, lon) =
            offset_m(10.0, 179.995, 0.0, 1000.0).expect("valid translation should succeed");
        assert!((lat - 10.0).abs() < 1e-12, "lat {lat}");
        assert!((-180.0..180.0).contains(&lon), "lon {lon}");
        assert!((lon - (-179.995878)).abs() < 1e-4, "lon {lon}");
        // 恰好 180° 归一到 -180°（半开区间）
        let (_, lon) = offset_m(0.0, 180.0, 0.0, 0.0).unwrap();
        assert_eq!(lon, -180.0);
        // 从 -179.995 向西 1000 m 也 wrap 到 +179.9959 附近
        let (_, lon) = offset_m(10.0, -179.995, 0.0, -1000.0).unwrap();
        assert!((-180.0..180.0).contains(&lon), "lon {lon}");
        assert!((lon - 179.995878).abs() < 1e-4, "lon {lon}");
    }

    #[test]
    fn translate_rejects_out_of_range_latitude() {
        let items = vec![wp(0, 16, 89.995, 0.0, 50.0)];
        let err = i18n::with_locale(i18n::Locale::En, || {
            transform(
                &items,
                TransformOp::Translate {
                    north_m: 1000.0,
                    east_m: 1000.0,
                },
                None,
                None,
            )
        })
        .expect_err("latitude 90.004 after translation must be an error");
        assert!(err.contains("out of range"), "{err}");
        assert!(err.contains("items[0]"), "{err}");
    }

    #[test]
    fn translate_wraps_longitude_into_half_open_range() {
        let items = vec![wp(0, 16, 10.0, 179.995, 50.0)];
        let out = transform(
            &items,
            TransformOp::Translate {
                north_m: 0.0,
                east_m: 1000.0,
            },
            None,
            None,
        )
        .unwrap();
        let lon = out[0].lon;
        assert!((-180.0..180.0).contains(&lon), "lon {lon}");
        assert!((lon - (-179.995878)).abs() < 1e-4, "lon {lon}");
    }

    #[test]
    fn rotate_uses_spherical_center_across_antimeridian() {
        // 两点在日期线两侧，球面中心应为 (0, 180)，而非经度算术平均的 (0, 0)。
        let items = vec![wp(0, 16, 0.0, 179.9, 50.0), wp(1, 16, 0.0, -179.9, 50.0)];
        let out = transform(&items, TransformOp::Rotate { deg: 90.0 }, None, None).unwrap();
        // 绕 (0,180) 顺时针 90°：原来的西侧点转到北侧，东侧点转到南侧。
        assert!(out[0].lat > 0.0, "lat {}", out[0].lat);
        assert!(out[1].lat < 0.0, "lat {}", out[1].lat);
        assert!(
            (out[0].lat + out[1].lat).abs() < 1e-9,
            "should be symmetric about the equator north/south: {} vs {}",
            out[0].lat,
            out[1].lat
        );
        assert!((out[0].lat.abs() - 0.1).abs() < 0.005, "lat {}", out[0].lat);
        for w in &out {
            assert!((-180.0..=180.0).contains(&w.lon), "lon {}", w.lon);
            assert!(
                (w.lon.abs() - 180.0).abs() < 1e-6,
                "should be near +/-180: {}",
                w.lon
            );
        }
    }

    #[test]
    fn scale_uses_spherical_center_across_antimeridian() {
        let items = vec![wp(0, 16, 0.0, 179.9, 50.0), wp(1, 16, 0.0, -179.9, 50.0)];
        let out = transform(&items, TransformOp::Scale { factor: 2.0 }, None, None).unwrap();
        // 中心 (0,180)：西侧 0.1° 放大到西侧 0.2°（lon≈179.8），
        // 东侧 0.1° 放大到东侧 0.2°（lon≈-179.8），两侧关于 ±180 对称。
        let west_gap = 180.0 - out[0].lon;
        let east_gap = out[1].lon + 180.0;
        assert!(out[0].lon > 0.0 && out[0].lon < 180.0, "lon {}", out[0].lon);
        assert!(
            out[1].lon < 0.0 && out[1].lon >= -180.0,
            "lon {}",
            out[1].lon
        );
        assert!(
            (west_gap - east_gap).abs() < 1e-6,
            "both sides should be symmetric: {west_gap} vs {east_gap}"
        );
        assert!((west_gap - 0.2).abs() < 0.005, "west_gap {west_gap}");
        assert!(
            (out[0].lat - out[1].lat).abs() < 1e-9,
            "both equatorial points remain on the equator"
        );
    }

    #[test]
    fn rotate_scale_require_non_degenerate_center() {
        // 只有无坐标动作：算不出中心 → 要求显式提供中心。
        let do_only = vec![wp(0, 93, 0.0, 0.0, 0.0)];
        for op in [
            TransformOp::Rotate { deg: 90.0 },
            TransformOp::Scale { factor: 2.0 },
        ] {
            let err = i18n::with_locale(i18n::Locale::En, || transform(&do_only, op, None, None))
                .expect_err("a missing center must be an error");
            assert!(err.contains("provide the center explicitly"), "{err}");
            // 显式中心优先，可用。
            assert!(transform(&do_only, op, Some((47.0, 8.0)), None).is_ok());
        }
        // 对跖点：球面向量之和为 0，退化 → Err。
        let antipodal = vec![wp(0, 16, 0.0, 0.0, 10.0), wp(1, 16, 0.0, 180.0, 10.0)];
        let err = i18n::with_locale(i18n::Locale::En, || {
            transform(&antipodal, TransformOp::Scale { factor: 2.0 }, None, None)
        })
        .expect_err("a degenerate center must be an error");
        assert!(err.contains("provide the center explicitly"), "{err}");
        // 平移 / 高度不依赖中心，没有中心也能算。
        assert!(
            transform(
                &do_only,
                TransformOp::Translate {
                    north_m: 10.0,
                    east_m: 10.0,
                },
                None,
                None,
            )
            .is_ok()
        );
        assert!(
            transform(
                &do_only,
                TransformOp::Altitude {
                    mode: AltMode::Set,
                    value: 80.0,
                },
                None,
                None,
            )
            .is_ok()
        );
        // 正常区域不显式给中心也应可算。
        let normal = vec![wp(0, 16, 47.0, 8.0, 10.0), wp(1, 16, 47.02, 8.0, 10.0)];
        assert!(transform(&normal, TransformOp::Rotate { deg: 90.0 }, None, None).is_ok());
    }

    #[test]
    fn altitude_rejects_non_finite_values_and_results() {
        let items = vec![wp(0, 16, 47.0, 8.0, 50.0)];
        let err = i18n::with_locale(i18n::Locale::En, || {
            transform(
                &items,
                TransformOp::Altitude {
                    mode: AltMode::Set,
                    value: f64::NAN,
                },
                None,
                None,
            )
        })
        .expect_err("a non-finite Set value must be an error");
        assert!(err.contains("not finite"), "{err}");
        let err = i18n::with_locale(i18n::Locale::En, || {
            transform(
                &items,
                TransformOp::Altitude {
                    mode: AltMode::Offset,
                    value: f64::INFINITY,
                },
                None,
                None,
            )
        })
        .expect_err("a non-finite Offset value must be an error");
        assert!(err.contains("not finite"), "{err}");
        let huge = vec![wp(0, 16, 47.0, 8.0, f64::MAX)];
        assert!(
            transform(
                &huge,
                TransformOp::Altitude {
                    mode: AltMode::Offset,
                    value: f64::MAX,
                },
                None,
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn altitude_still_applies_to_do_items_but_checks_finite() {
        let items = vec![wp(0, 93, 0.0, 0.0, 50.0)];
        let off = transform(
            &items,
            TransformOp::Altitude {
                mode: AltMode::Offset,
                value: 10.0,
            },
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            off[0].alt, 60.0,
            "the altitude of DO items without coordinates still changes with Offset"
        );
        let huge = vec![wp(0, 93, 0.0, 0.0, f64::MAX)];
        let err = i18n::with_locale(i18n::Locale::En, || {
            transform(
                &huge,
                TransformOp::Altitude {
                    mode: AltMode::Offset,
                    value: f64::MAX,
                },
                None,
                None,
            )
        })
        .expect_err("DO altitude overflowing to inf must be an error");
        assert!(err.contains("not finite"), "{err}");
    }

    #[test]
    fn stats_skip_altitude_diff_when_frames_differ() {
        let mut hi = vec![wp(0, 16, 47.0, 8.0, 100.0), wp(0, 16, 47.001, 8.0, 120.0)];
        hi[0].frame = 6;
        hi[1].frame = 0;
        let input = StatsInput {
            cruise_mps: 10.0,
            climb_mps: 5.0,
            descend_mps: 3.0,
            capacity_mah: 5000.0,
            cruise_a: 10.0,
        };
        let st = mission_stats(&hi, None, input);
        assert_eq!(
            st.climb_m, 0.0,
            "altitude differences between different frames must not count as climb"
        );
        assert_eq!(st.descend_m, 0.0);
        assert!(
            st.note
                .contains(i18n::tr!("be.mission_misc.stats.note_frame_mismatch").as_str()),
            "{}",
            st.note
        );
        // 距离不受影响，时间/耗电只按修正后的爬升下降估算。
        assert!((st.distance_m - 110.6).abs() < 1.0, "{}", st.distance_m);
        let expect_t = st.distance_m / 10.0;
        assert!(
            (st.time_s.unwrap() - expect_t).abs() < 1e-9,
            "{} vs {expect_t}",
            st.time_s.unwrap()
        );
        let expect_mah = expect_t / 3600.0 * 10.0 * 1000.0;
        assert!((st.energy_mah.unwrap() - expect_mah).abs() < 1e-9);
    }

    #[test]
    fn stats_climb_descend_with_same_frame_still_work() {
        let mut items = vec![
            wp(0, 16, 47.0, 8.0, 100.0),
            wp(0, 16, 47.001, 8.0, 120.0),
            wp(0, 16, 47.002, 8.0, 90.0),
        ];
        for w in items.iter_mut() {
            w.frame = 0;
        }
        let st = mission_stats(&items, None, StatsInput::default());
        assert_eq!(st.climb_m, 20.0);
        assert_eq!(st.descend_m, 30.0);
        assert!(
            !st.note
                .contains(i18n::tr!("be.mission_misc.stats.note_frame_mismatch").as_str()),
            "{}",
            st.note
        );
    }

    #[test]
    fn stats_mixed_frames_only_skip_mismatched_segments() {
        let mut items = vec![
            wp(0, 16, 47.0, 8.0, 100.0),
            wp(0, 16, 47.001, 8.0, 130.0),
            wp(0, 16, 47.002, 8.0, 120.0),
            wp(0, 16, 47.003, 8.0, 100.0),
            wp(0, 16, 47.004, 8.0, 90.0),
        ];
        for (w, f) in items.iter_mut().zip([6u8, 6, 0, 0, 3]) {
            w.frame = f;
        }
        let st = mission_stats(&items, None, StatsInput::default());
        // 6→6: 100→130 爬升 30；6→0 跳过；0→0: 120→100 下降 20；0→3 跳过。
        assert!((st.climb_m - 30.0).abs() < 1e-9, "climb {}", st.climb_m);
        assert!(
            (st.descend_m - 20.0).abs() < 1e-9,
            "descend {}",
            st.descend_m
        );
        assert!(
            st.note
                .contains(i18n::tr!("be.mission_misc.stats.note_frame_mismatch").as_str()),
            "{}",
            st.note
        );
        let expect_dist: f64 = items
            .windows(2)
            .map(|p| haversine_m(p[0].lat, p[0].lon, p[1].lat, p[1].lon))
            .sum();
        assert!(
            (st.distance_m - expect_dist).abs() < 1e-9,
            "distance should still accumulate normally"
        );
        assert!(st.distance_m > 400.0, "distance {}", st.distance_m);
    }
}

#[derive(serde::Deserialize, Clone, Copy)]
pub struct ProfilePoint {
    pub command: u16,
    pub frame: u8,
    pub lat: f64,
    pub lon: f64,
    pub alt: f64,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug)]
pub struct Sample {
    pub lat: f64,
    pub lon: f64,
    pub distance: f64,
    pub altitude: Option<f64>,
    pub waypoint: Option<usize>,
}

/// Only connect ordinary waypoints. Do not invent geometry across jumps or returns.
pub fn terrain_samples(items: &[ProfilePoint], home: Option<f64>) -> Result<Vec<Sample>, String> {
    let mut points = Vec::new();
    for (i, p) in items.iter().enumerate() {
        match p.command {
            16 => {}
            22 if i == 0 => continue,
            20 | 21 if i + 1 == items.len() => continue,
            93 | 112 | 178 | 181 | 183 | 200 | 201 | 206 => continue,
            _ => {
                return Err(i18n::tr!(
                    "be.mission_misc.stats.terrain_unsupported_command",
                    "index" => i + 1
                ));
            }
        }
        check_coord(
            p.lat,
            p.lon,
            &i18n::tr!("be.mission_misc.stats.what_waypoint"),
        )?;
        let altitude = match p.frame {
            0 | 5 => Some(p.alt),
            3 | 6 => home.map(|h| h + p.alt),
            _ => {
                return Err(i18n::tr!(
                    "be.mission_misc.stats.terrain_unsupported_frame",
                    "index" => i + 1
                ));
            }
        };
        points.push((p, altitude, i + 1));
    }
    if points.len() < 2 {
        return Err(i18n::tr!("be.mission_misc.stats.terrain_need_two"));
    }
    let (first, altitude, first_index) = points[0];
    let mut out = vec![Sample {
        lat: first.lat,
        lon: first.lon,
        distance: 0.,
        altitude,
        waypoint: Some(first_index),
    }];
    let mut distance = 0.;
    for pair in points.windows(2) {
        let (a, from, _) = pair[0];
        let (b, to, target) = pair[1];
        let length = haversine_m(a.lat, a.lon, b.lat, b.lon);
        let n = (length / 90.).ceil().max(1.) as usize;
        if out.len() + n > 500 {
            return Err(i18n::tr!("be.mission_misc.stats.terrain_too_many_samples"));
        }
        let bearing = bearing_deg(a.lat, a.lon, b.lat, b.lon);
        for j in 1..n {
            let t = j as f64 / n as f64;
            let (lat, lon) = destination(a.lat, a.lon, bearing, length * t)?;
            out.push(Sample {
                lat,
                lon,
                distance: distance + length * t,
                altitude: from.zip(to).map(|(x, y)| x + (y - x) * t),
                waypoint: None,
            });
        }
        distance += length;
        out.push(Sample {
            lat: b.lat,
            lon: b.lon,
            distance,
            altitude: to,
            waypoint: Some(target),
        });
    }
    if distance < 0.01 {
        return Err(i18n::tr!("be.mission_misc.stats.terrain_coincident"));
    }
    Ok(out)
}

/// 地形跟随重算的结果。
#[derive(Debug, Clone, serde::Serialize)]
pub struct FollowTerrainResult {
    /// 重算后的航点（未变化的原样保留）。
    pub items: Vec<crate::Waypoint>,
    /// 实际被抬高/改基准的航点数。
    pub changed: usize,
    /// 缺少地面高程、无法安全重算的航点数（这些航点保持原高度）。
    pub missing: usize,
    /// 说明：模式、改了几条、缺几条。
    pub note: String,
}

/// 地形跟随模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowMode {
    /// 改成地形高度基准（frame 10/11）：alt 直接填 AGL，飞控实时跟随地形。
    /// 优点：地形起伏照跟；缺点：需飞控有地形数据、且不是所有固件/机型都支持。
    TerrainFrame,
    /// 保持原 frame，把航点海拔抬到「地面高程 + AGL + 余量」。
    /// 优点：任何固件都能飞；缺点：只保证采样点处离地，段间凸起不保证。
    Baked,
}

impl FollowMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "terrain_frame" => Ok(Self::TerrainFrame),
            "baked" => Ok(Self::Baked),
            other => Err(i18n::tr!(
                "be.mission_misc.stats.terrain_unknown_mode",
                "other" => other
            )),
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TerrainFrame => "terrain_frame",
            Self::Baked => "baked",
        }
    }
}

/// 按地形高程重算航点高度（地形跟随规划）。
///
/// 输入 `samples` / `ground` 来自 `terrain_samples` + 高程查询（`Profile.samples` / `Profile.ground`），
/// 二者必须等长——`ground[i]` 是 `samples[i]` 处的地面海拔（MSL 米）。
/// 只处理**普通航点**（`Sample.waypoint = Some(n)`，n 是 1 基航点序号，对应 `items[n-1]`），
/// 且只处理 command=16 的航点；起飞/降落/动作项不参与，保持原高度。
///
/// ## 两种模式的高度换算
///
/// - `Baked`：目标是「地面海拔 + AGL + 余量」这个 **MSL 海拔**。
///   - frame 0/5（绝对 MSL）：`alt = 目标海拔`；
///   - frame 3/6（相对 home）：`alt = 目标海拔 - home`（home 必须给，否则拒绝）；
///   - 其它 frame：跳过（不猜高度语义）。
/// - `TerrainFrame`：把 frame 改成 10（`GLOBAL_TERRAIN_ALT`，INT 输入用 11），
///   `alt = AGL + 余量`（离地高度，米）。与 home 无关。
///
/// 地面高程缺失的采样点：**保留原高度**并计入 `missing`，绝不估算——
/// 宁可用户看到「这条没改」也不要按猜测高度飞。
///
/// ## 为什么只保证采样点处
///
/// 地形采样间隔约 90 m（`terrain_samples` 的 90 m 步长），段间凸起可能更高。
/// `note` 会明确这一点；`Baked` 模式不能替代飞控的实时地形跟随。
pub fn follow_terrain(
    items: &[crate::Waypoint],
    samples: &[Sample],
    ground: &[Option<f64>],
    home: Option<f64>,
    agl_m: f64,
    margin_m: f64,
    mode: FollowMode,
) -> Result<FollowTerrainResult, String> {
    if agl_m < 1.0 || agl_m > 500.0 || !agl_m.is_finite() {
        return Err(i18n::tr!(
            "be.mission_misc.stats.terrain_agl_range",
            "value" => agl_m
        ));
    }
    if margin_m < 0.0 || margin_m > 200.0 || !margin_m.is_finite() {
        return Err(i18n::tr!(
            "be.mission_misc.stats.terrain_margin_range",
            "value" => margin_m
        ));
    }
    if samples.len() != ground.len() {
        return Err(i18n::tr!(
            "be.mission_misc.stats.terrain_samples_mismatch",
            "samples" => samples.len(),
            "ground" => ground.len()
        ));
    }
    if samples.is_empty() {
        return Err(i18n::tr!("be.mission_misc.stats.terrain_no_samples"));
    }
    let target = agl_m + margin_m;
    let mut out = items.to_vec();
    let mut changed = 0usize;
    let mut missing = 0usize;
    for (s, g) in samples.iter().zip(ground) {
        let Some(n) = s.waypoint else { continue };
        // waypoint 是 1 基序号；防御性核对（剖面来自另一份草稿时序号可能对不上）。
        if n == 0 || n > out.len() {
            continue;
        }
        let idx = n - 1;
        if out[idx].command != 16 {
            continue;
        }
        let g = match g {
            Some(v) if v.is_finite() => *v,
            _ => {
                missing += 1;
                continue;
            }
        };
        let (frame, alt) = match mode {
            FollowMode::TerrainFrame => {
                // INT 输入用 11，非 INT 用 10——与 frames_equivalent 的等价组一致。
                let f = if matches!(out[idx].frame, 5 | 6 | 11) {
                    11
                } else {
                    10
                };
                (f, target)
            }
            FollowMode::Baked => {
                let msl = g + target;
                let alt = match out[idx].frame {
                    0 | 5 => msl,
                    3 | 6 => {
                        let home = home.ok_or_else(|| {
                            i18n::tr!("be.mission_misc.stats.terrain_home_required")
                        })?;
                        msl - home
                    }
                    _ => continue, // 地形基准/未知 frame 不猜，保持原样
                };
                (out[idx].frame, alt)
            }
        };
        out[idx].frame = frame;
        out[idx].alt = alt;
        changed += 1;
    }
    let suffix = if mode == FollowMode::Baked {
        i18n::tr!("be.mission_misc.stats.terrain_suffix_baked")
    } else {
        i18n::tr!("be.mission_misc.stats.terrain_suffix_terrain_frame")
    };
    let note = i18n::tr!(
        "be.mission_misc.stats.terrain_note",
        "mode" => mode.as_str(),
        "changed" => changed,
        "missing" => missing,
        "target" => format!("{target:.1}"),
        "agl" => format!("{agl_m:.1}"),
        "margin" => format!("{margin_m:.1}"),
        "suffix" => suffix
    );
    Ok(FollowTerrainResult {
        items: out,
        changed,
        missing,
        note,
    })
}

#[test]
fn terrain_distances_and_frames() {
    let a = ProfilePoint {
        command: 16,
        frame: 6,
        lat: 0.,
        lon: 179.999,
        alt: 20.,
    };
    let b = ProfilePoint {
        frame: 5,
        lon: -179.999,
        alt: 150.,
        ..a
    };
    let s = terrain_samples(&[a, b], Some(100.)).unwrap();
    assert_eq!(s.len(), 4);
    assert!((s[3].distance - 222.39).abs() < 0.1);
    assert_eq!(s[1].altitude, Some(130.));
    assert_eq!(terrain_samples(&[a, b], None).unwrap()[1].altitude, None);
    for invalid in [
        a,
        ProfilePoint { command: 177, ..b },
        ProfilePoint { frame: 10, ..b },
        ProfilePoint { lat: 91., ..b },
        ProfilePoint { lon: 0., ..b },
    ] {
        assert!(terrain_samples(&[a, invalid], None).is_err());
    }
}

#[cfg(test)]
mod follow_terrain_tests {
    use super::*;
    use crate::Waypoint;

    fn wp(seq: u16, command: u16, frame: u8, alt: f64) -> Waypoint {
        Waypoint {
            seq,
            command,
            frame,
            lat: 47.0 + seq as f64 * 0.001,
            lon: 8.0,
            alt,
            param1: 0.0,
            param2: 0.0,
            param3: 0.0,
            param4: 0.0,
            current: false,
            autocontinue: true,
        }
    }

    fn sample(waypoint: Option<usize>) -> Sample {
        Sample {
            lat: 47.0,
            lon: 8.0,
            distance: 0.0,
            altitude: Some(100.0),
            waypoint,
        }
    }

    /// 相对高度基准：alt = 地面 + AGL + 余量 - home。
    #[test]
    fn baked_relative_altitude_uses_home_offset() {
        let items = vec![wp(0, 16, 6, 50.0), wp(1, 16, 6, 50.0)];
        let samples = vec![sample(Some(1)), sample(Some(2))];
        let ground = vec![Some(100.0), Some(120.0)];
        let r = follow_terrain(
            &items,
            &samples,
            &ground,
            Some(90.0),
            30.0,
            5.0,
            FollowMode::Baked,
        )
        .unwrap();
        assert_eq!(r.changed, 2);
        assert_eq!(r.missing, 0);
        // 第 1 条：100 + 35 - 90 = 45
        assert!((r.items[0].alt - 45.0).abs() < 1e-9, "{}", r.items[0].alt);
        // 第 2 条：120 + 35 - 90 = 65
        assert!((r.items[1].alt - 65.0).abs() < 1e-9, "{}", r.items[1].alt);
        assert_eq!(r.items[0].frame, 6, "frame stays unchanged");
    }

    /// 绝对 MSL 基准：alt = 地面 + AGL + 余量，不需要 home。
    #[test]
    fn baked_absolute_altitude_needs_no_home() {
        let items = vec![wp(0, 16, 0, 50.0)];
        let samples = vec![sample(Some(1))];
        let ground = vec![Some(100.0)];
        let r = follow_terrain(
            &items,
            &samples,
            &ground,
            None,
            30.0,
            5.0,
            FollowMode::Baked,
        )
        .unwrap();
        assert!((r.items[0].alt - 135.0).abs() < 1e-9);
    }

    /// 缺高程的航点保持原高度，并计入 missing。
    #[test]
    fn missing_ground_keeps_original_altitude() {
        let items = vec![wp(0, 16, 6, 50.0), wp(1, 16, 6, 60.0)];
        let samples = vec![sample(Some(1)), sample(Some(2))];
        let ground = vec![Some(100.0), None];
        let r = follow_terrain(
            &items,
            &samples,
            &ground,
            Some(90.0),
            30.0,
            5.0,
            FollowMode::Baked,
        )
        .unwrap();
        assert_eq!(r.changed, 1);
        assert_eq!(r.missing, 1);
        assert!(
            (r.items[1].alt - 60.0).abs() < 1e-9,
            "missing ground elevation must not change the altitude"
        );
    }

    /// 地形高度基准：frame 改 10/11，alt = AGL + 余量。
    #[test]
    fn terrain_frame_mode_sets_agl_directly() {
        let items = vec![wp(0, 16, 6, 50.0), wp(1, 16, 0, 50.0)];
        let samples = vec![sample(Some(1)), sample(Some(2))];
        let ground = vec![Some(100.0), Some(120.0)];
        let r = follow_terrain(
            &items,
            &samples,
            &ground,
            None,
            30.0,
            5.0,
            FollowMode::TerrainFrame,
        )
        .unwrap();
        assert_eq!(r.items[0].frame, 11, "INT input (6) becomes 11");
        assert_eq!(r.items[1].frame, 10, "non-INT input (0) becomes 10");
        assert!((r.items[0].alt - 35.0).abs() < 1e-9);
        assert!((r.items[1].alt - 35.0).abs() < 1e-9);
    }

    /// 动作项（command != 16）不参与重算。
    #[test]
    fn actions_are_not_touched() {
        let items = vec![wp(0, 16, 6, 50.0), wp(1, 201, 6, 50.0)]; // 201 = DO_SET_ROI
        let samples = vec![sample(Some(1)), sample(Some(2))];
        let ground = vec![Some(100.0), Some(120.0)];
        let r = follow_terrain(
            &items,
            &samples,
            &ground,
            Some(90.0),
            30.0,
            5.0,
            FollowMode::Baked,
        )
        .unwrap();
        assert_eq!(r.changed, 1);
        assert!(
            (r.items[1].alt - 50.0).abs() < 1e-9,
            "ROI altitude must not be changed"
        );
    }

    #[test]
    fn rejects_bad_inputs() {
        let items = vec![wp(0, 16, 6, 50.0)];
        let samples = vec![sample(Some(1))];
        let ground = vec![Some(100.0)];
        // AGL 越界
        assert!(
            follow_terrain(
                &items,
                &samples,
                &ground,
                Some(90.0),
                0.0,
                5.0,
                FollowMode::Baked
            )
            .is_err()
        );
        assert!(
            follow_terrain(
                &items,
                &samples,
                &ground,
                Some(90.0),
                501.0,
                5.0,
                FollowMode::Baked
            )
            .is_err()
        );
        // 余量越界
        assert!(
            follow_terrain(
                &items,
                &samples,
                &ground,
                Some(90.0),
                30.0,
                201.0,
                FollowMode::Baked
            )
            .is_err()
        );
        // 数量不一致
        assert!(
            follow_terrain(
                &items,
                &samples,
                &[],
                Some(90.0),
                30.0,
                5.0,
                FollowMode::Baked
            )
            .is_err()
        );
        // 相对基准缺 home
        assert!(
            follow_terrain(
                &items,
                &samples,
                &ground,
                None,
                30.0,
                5.0,
                FollowMode::Baked
            )
            .is_err()
        );
        // 未知模式
        assert!(FollowMode::parse("bogus").is_err());
    }
}
