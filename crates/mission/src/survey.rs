//! 在局部米制平面上切分平行航段。边界只是规划几何，不保证实际转弯沿边界飞行。
use crate::{
    Waypoint,
    stats::{M_PER_DEG_LAT, M_PER_DEG_LON_EQ, offset_m},
    template::{MAX_ITEMS, wp},
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
pub struct Survey {
    pub polygon: Vec<[f64; 2]>,
    pub altitude: f64,
    pub angle: f64,
    pub focal_mm: f64,
    pub sensor_width_mm: f64,
    pub sensor_height_mm: f64,
    pub front_overlap: f64,
    pub side_overlap: f64,
    pub trigger: bool,
}

#[derive(Serialize)]
pub struct Coverage {
    pub items: Vec<Waypoint>,
    pub spacing: f64,
    pub interval: f64,
    pub area: f64,
    pub photos: usize,
    pub passes: usize,
    pub distance: f64,
}

#[derive(Clone, Copy, Debug)]
struct Point {
    x: f64,
    y: f64,
}

impl Point {
    fn distance(self, p: Self) -> f64 {
        (self.x - p.x).hypot(self.y - p.y)
    }
    fn side(self, a: Self, b: Self) -> f64 {
        (b.x - a.x) * (self.y - a.y) - (b.y - a.y) * (self.x - a.x)
    }
}

fn validate(poly: &[Point]) -> Result<f64, String> {
    let n = poly.len();
    let mut twice_area = 0.;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        if a.distance(b) < 0.1 {
            return Err(i18n::tr!(
                "be.mission_misc.survey.boundary_vertices_too_close"
            ));
        }
        twice_area += a.x * b.y - b.x * a.y;
        for j in i + 2..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            let c = poly[j];
            let d = poly[(j + 1) % n];
            if a.x.min(b.x) > c.x.max(d.x)
                || c.x.min(d.x) > a.x.max(b.x)
                || a.y.min(b.y) > c.y.max(d.y)
                || c.y.min(d.y) > a.y.max(b.y)
            {
                continue;
            }
            if a.side(c, d) * b.side(c, d) <= 0. && c.side(a, b) * d.side(a, b) <= 0. {
                return Err(i18n::tr!("be.mission_misc.survey.boundary_self_intersects"));
            }
        }
    }
    if twice_area.abs() < 2. {
        return Err(i18n::tr!("be.mission_misc.survey.area_too_small"));
    }
    Ok(twice_area.abs() / 2.)
}

#[derive(Clone, Copy)]
struct Hit {
    pos: Point,
    edge: usize,
}

// 两个交点可能隔着凹口。沿边界较短的一侧转场，避免直线跨过缺口。
fn connect(poly: &[Point], a: Hit, b: Hit) -> Vec<Point> {
    if a.edge == b.edge {
        return Vec::new();
    }
    let n = poly.len();
    let mut paths = [Vec::new(), Vec::new()];
    let mut lengths = [0.; 2];
    for (i, (from, to)) in [(a, b), (b, a)].into_iter().enumerate() {
        let mut j = from.edge;
        let mut prev = from.pos;
        while j != to.edge {
            j = (j + 1) % n;
            let p = poly[j];
            lengths[i] += prev.distance(p);
            if p.distance(from.pos) > 1e-6 && p.distance(to.pos) > 1e-6 {
                paths[i].push(p)
            }
            prev = p;
        }
        lengths[i] += prev.distance(to.pos);
    }
    let [first, mut second] = paths;
    if lengths[0] <= lengths[1] {
        first
    } else {
        second.reverse();
        second
    }
}

pub fn generate(input: Survey) -> Result<Coverage, String> {
    let Survey {
        polygon,
        altitude,
        angle,
        focal_mm,
        sensor_width_mm,
        sensor_height_mm,
        front_overlap,
        side_overlap,
        trigger,
    } = input;
    if !(3..=128).contains(&polygon.len()) {
        return Err(i18n::tr!("be.mission_misc.survey.vertex_count"));
    }
    if !(5.0..=500.).contains(&altitude)
        || !(0.0..=360.).contains(&angle)
        || ![sensor_width_mm, sensor_height_mm, focal_mm]
            .iter()
            .all(|v| (0.1..=1000.).contains(v))
        || ![front_overlap, side_overlap]
            .iter()
            .all(|v| (0.0..=95.).contains(v))
    {
        return Err(i18n::tr!("be.mission_misc.survey.invalid_params"));
    }
    let max_gap = altitude * sensor_width_mm / focal_mm * (1. - side_overlap / 100.);
    let interval = altitude * sensor_height_mm / focal_mm * (1. - front_overlap / 100.);
    if max_gap < 0.1 || interval < 0.1 {
        return Err(i18n::tr!("be.mission_misc.survey.spacing_too_small"));
    }
    let [lat, lon] = polygon[0];
    let (sin, cos) = angle.to_radians().sin_cos();
    let mut poly = Vec::new();
    for [la, lo] in polygon {
        let north = (la - lat) * M_PER_DEG_LAT;
        let east = (lo - lon) * M_PER_DEG_LON_EQ * lat.to_radians().cos();
        if !(-85.0..=85.).contains(&la)
            || !(-180.0..=180.).contains(&lo)
            || north.hypot(east) > 20000.
        {
            return Err(i18n::tr!("be.mission_misc.survey.invalid_region"));
        }
        poly.push(Point {
            x: east * cos - north * sin,
            y: north * cos + east * sin,
        });
    }
    let area = validate(&poly)?;
    let min = poly.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
    let max = poly.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
    let count = ((max - min) / max_gap).ceil().max(1.) as usize;
    let limit = i18n::tr!("be.mission_misc.survey.too_many_items");
    if count > MAX_ITEMS / 2 {
        return Err(limit);
    }
    let spacing = (max - min) / count as f64;
    let nav = |p: Point| -> Result<Waypoint, String> {
        let (la, lo) = offset_m(lat, lon, p.y * cos - p.x * sin, p.y * sin + p.x * cos)
            .ok_or_else(|| i18n::tr!("be.mission_misc.survey.waypoint_out_of_range"))?;
        Ok(wp(0, 16, la, lo, altitude))
    };
    let camera = |meters: f64| {
        let mut action = wp(0, 206, 0., 0., 0.);
        action.frame = 2;
        action.param1 = meters as f32;
        action.param3 = if meters > 0. { 1. } else { 0. };
        action
    };
    let mut items = Vec::new();
    let mut perimeter = vec![0.];
    for (i, p) in poly.iter().enumerate() {
        perimeter.push(perimeter[i] + p.distance(poly[(i + 1) % poly.len()]));
    }
    let arc = |hit: Hit| perimeter[hit.edge] + poly[hit.edge].distance(hit.pos);
    let mut legs = Vec::new();
    let mut photos = 0;

    for k in 0..count {
        let x = min + (k as f64 + 0.5) * spacing;
        let mut hits = Vec::new();
        for (i, &a) in poly.iter().enumerate() {
            let b = poly[(i + 1) % poly.len()];
            if (a.x <= x) == (b.x <= x) {
                continue;
            }
            let y = a.y + (b.y - a.y) * (x - a.x) / (b.x - a.x);
            hits.push(Hit {
                pos: Point { x, y },
                edge: i,
            });
        }
        hits.sort_by(|a, b| a.pos.y.total_cmp(&b.pos.y));
        if k % 2 != 0 {
            hits.reverse()
        }
        if hits.len() % 2 != 0 {
            return Err(i18n::tr!("be.mission_misc.survey.odd_intersections"));
        }
        for pair in hits.chunks_exact(2) {
            let (start, end) = (pair[0], pair[1]);
            let length = start.pos.distance(end.pos);
            if length < 1e-6 {
                continue;
            }
            legs.push([start, end]);
            if legs.len() * if trigger { 4 } else { 2 } > MAX_ITEMS {
                return Err(limit);
            }
            photos += 1 + (length / interval).floor() as usize;
        }
    }

    // 凹区的一条扫描线可能分成多段。沿周长选择下一段，避免每一行都绕行同一凹口。
    let passes = legs.len();
    let mut prev = None;
    while !legs.is_empty() {
        let [start, end] = if let Some(last) = prev {
            let from = arc(last);
            let cost = |hit: Hit| {
                let d = (from - arc(hit)).abs();
                d.min(perimeter[poly.len()] - d)
            };
            let (mut index, mut reverse, mut best) = (0, false, f64::INFINITY);
            for (i, leg) in legs.iter().enumerate() {
                for (j, &hit) in leg.iter().enumerate() {
                    let distance = cost(hit);
                    if distance < best {
                        (index, reverse, best) = (i, j == 1, distance);
                    }
                }
            }
            let mut leg = legs.remove(index);
            if reverse {
                leg.reverse();
            }
            for vertex in connect(&poly, last, leg[0]) {
                items.push(nav(vertex)?);
            }
            leg
        } else {
            legs.remove(0)
        };
        items.push(nav(start.pos)?);
        if trigger {
            items.push(camera(interval));
        }
        items.push(nav(end.pos)?);
        if trigger {
            items.push(camera(0.));
        }
        if items.len() > MAX_ITEMS {
            return Err(limit);
        }
        prev = Some(end);
    }
    if items.is_empty() {
        return Err(i18n::tr!("be.mission_misc.survey.no_scan_lines"));
    }
    for (i, item) in items.iter_mut().enumerate() {
        item.seq = i as u16;
    }
    let distance = items
        .iter()
        .filter(|w| w.command == 16)
        .collect::<Vec<_>>()
        .windows(2)
        .map(|p| crate::stats::haversine_m(p[0].lat, p[0].lon, p[1].lat, p[1].lon))
        .sum();
    Ok(Coverage {
        distance,
        items,
        spacing,
        interval,
        area,
        photos,
        passes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn example() -> Survey {
        Survey {
            polygon: vec![[47., 8.], [47., 8.001], [47.001, 8.001], [47.001, 8.]],
            altitude: 50.,
            angle: 0.,
            focal_mm: 10.,
            sensor_width_mm: 12.,
            sensor_height_mm: 8.,
            front_overlap: 75.,
            side_overlap: 50.,
            trigger: false,
        }
    }
    #[test]
    fn spacing_and_camera_actions() {
        let plain = generate(example()).unwrap();
        assert_eq!(plain.passes, 3);
        assert!(plain.spacing <= 30.);
        assert_eq!(plain.interval, 10.);
        assert_eq!(plain.photos, 36);
        assert!(plain.items.iter().all(|w| w.command == 16));
        let with_cam = generate(Survey {
            trigger: true,
            ..example()
        })
        .unwrap();
        assert_eq!(with_cam.items.len(), 12);
        for line in with_cam.items.chunks_exact(4) {
            assert_eq!(
                line.iter().map(|w| w.command).collect::<Vec<_>>(),
                [16, 206, 16, 206]
            );
            assert_eq!(
                (line[1].param1, line[1].param3, line[1].frame),
                (10., 1., 2)
            );
            assert_eq!((line[3].param1, line[3].param3), (0., 0.));
        }
    }

    #[test]
    fn concave_connectors_stay_out_of_notch() {
        // C 形测区的缺口在东侧，验证每个航段内的采样点，含转场。
        for angle in [0., 33., 90., 180.] {
            let mut s = example();
            s.polygon = vec![
                [47., 8.],
                [47., 8.001],
                [47.0003, 8.001],
                [47.0003, 8.00035],
                [47.0007, 8.00035],
                [47.0007, 8.001],
                [47.001, 8.001],
                [47.001, 8.],
            ];
            s.angle = angle;
            let plan = generate(s).unwrap();
            assert!(plan.passes >= 3);
            if angle == 0. {
                let dense = generate(Survey {
                    polygon: vec![
                        [47., 8.],
                        [47., 8.001],
                        [47.0003, 8.001],
                        [47.0003, 8.00035],
                        [47.0007, 8.00035],
                        [47.0007, 8.001],
                        [47.001, 8.001],
                        [47.001, 8.],
                    ],
                    side_overlap: 90.,
                    ..example()
                })
                .unwrap();
                assert!(dense.distance < 1600., "{} m", dense.distance);
            }
            for pair in plan.items.windows(2) {
                for k in 0..=20 {
                    let f = k as f64 / 20.;
                    let x = pair[0].lon + (pair[1].lon - pair[0].lon) * f;
                    let y = pair[0].lat + (pair[1].lat - pair[0].lat) * f;
                    assert!(x <= 8.00035001 || !(47.00030001..47.00069999).contains(&y));
                }
            }
        }
    }

    #[test]
    fn rejects_invalid_areas_and_camera_inputs() {
        let mut crossed = example();
        crossed.polygon.swap(1, 2);
        assert!(generate(crossed).is_err());
        assert!(
            generate(Survey {
                polygon: vec![[0., 0.]; 3],
                ..example()
            })
            .is_err()
        );
        assert!(
            generate(Survey {
                front_overlap: 100.,
                ..example()
            })
            .is_err()
        );
        assert!(
            generate(Survey {
                focal_mm: 0.,
                ..example()
            })
            .is_err()
        );
        assert!(
            generate(Survey {
                sensor_width_mm: 0.1,
                ..example()
            })
            .is_err()
        );
    }
}
