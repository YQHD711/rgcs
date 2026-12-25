//! 任务命令通道（阶段 3）：**类型定义与转发**，协议在 `gcsd`。

use serde_json::{Value, json};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum MissionCmd {
    /// 从飞控下载当前任务
    Download,
    /// 上传一条任务（空列表 = 清空）
    Upload(Vec<mission::Waypoint>),
    /// 查询服务端缓存的任务
    Current,
}

pub type MissionTx = mpsc::Sender<MissionCmd>;

/// 把 `mission.upload` 的 items 解析成航点。
///
/// **lat/lon 是浮点度**（契约 proto/mission.md §6）：前端不做 ×1e7，
/// 换算只在 `mission::deg_to_int32` 做一次。两处换算必然有一处错。
pub fn parse_items(v: &Value) -> Result<Vec<mission::Waypoint>, String> {
    let arr = v
        .get("items")
        .and_then(|x| x.as_array())
        .ok_or(i18n::tr!("be.srv_http.mission.missing_items"))?;
    // 与 mission::io 的任务文件上限保持一致：没有上限时 seq 的 u16 会回绕，
    // 也会让一次统计/变换把服务端内存拖垮。
    if arr.len() > mission::io::MAX_ITEMS {
        return Err(i18n::tr!(
            "be.srv_http.mission.too_many_items",
            "count" => arr.len(),
            "max" => mission::io::MAX_ITEMS
        ));
    }
    let mut out = Vec::with_capacity(arr.len());
    for (i, it) in arr.iter().enumerate() {
        // as_f64 对缺失/字符串/布尔返回 None（按缺省处理）；给的是数字但不是有限值时报错，
        // 不能把 NaN/Inf 悄悄当默认值传给后续几何计算。
        let n = |k: &str| -> Result<Option<f64>, String> {
            match it.get(k).and_then(|x| x.as_f64()) {
                Some(x) if !x.is_finite() => Err(i18n::tr!(
                    "be.srv_http.mission.not_finite",
                    "index" => i,
                    "field" => k,
                    "value" => x
                )),
                other => Ok(other),
            }
        };
        let lat =
            n("lat")?.ok_or_else(|| i18n::tr!("be.srv_http.mission.missing_lat", "index" => i))?;
        let lon =
            n("lon")?.ok_or_else(|| i18n::tr!("be.srv_http.mission.missing_lon", "index" => i))?;
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            return Err(i18n::tr!(
                "be.srv_http.mission.latlon_out_of_range",
                "index" => i,
                "lat" => lat,
                "lon" => lon
            ));
        }
        // command/frame 缺失时才用默认值；给了就必须落在 u16/u8 内，不静默截断。
        let opt_u64 = |k: &str| -> Result<Option<u64>, String> {
            match it.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(x) => x.as_u64().map(Some).ok_or_else(|| {
                    i18n::tr!(
                        "be.srv_http.mission.non_negative_integer",
                        "index" => i,
                        "field" => k
                    )
                }),
            }
        };
        let command = match opt_u64("command")? {
            Some(x) => u16::try_from(x).map_err(|_| {
                i18n::tr!(
                    "be.srv_http.mission.command_out_of_range",
                    "index" => i,
                    "value" => x
                )
            })?,
            None => 16,
        };
        let frame = match opt_u64("frame")? {
            Some(x) => u8::try_from(x).map_err(|_| {
                i18n::tr!(
                    "be.srv_http.mission.frame_out_of_range",
                    "index" => i,
                    "value" => x
                )
            })?,
            None => 6,
        };
        // f32 参数：有限 f64 但超出 f32 范围会变成 Inf，同样要拒绝。
        let param = |k: &str| -> Result<f32, String> {
            let Some(x) = n(k)? else {
                return Ok(0.0);
            };
            let f = x as f32;
            if !f.is_finite() {
                return Err(i18n::tr!(
                    "be.srv_http.mission.param_f32_out_of_range",
                    "index" => i,
                    "field" => k,
                    "value" => x
                ));
            }
            Ok(f)
        };
        let alt = n("alt")?.unwrap_or(0.0);
        if !(alt as f32).is_finite() {
            return Err(i18n::tr!(
                "be.srv_http.mission.alt_out_of_range",
                "index" => i,
                "alt" => alt
            ));
        }
        out.push(mission::Waypoint {
            // 上限已卡在 MAX_ITEMS(10000) < u16::MAX，i as u16 不会回绕。
            seq: i as u16,
            command,
            frame,
            lat,
            lon,
            alt,
            param1: param("param1")?,
            param2: param("param2")?,
            param3: param("param3")?,
            param4: param("param4")?,
            current: it.get("current").and_then(|x| x.as_bool()).unwrap_or(false),
            autocontinue: it
                .get("autocontinue")
                .and_then(|x| x.as_bool())
                .unwrap_or(true),
        });
    }
    Ok(out)
}

/// `mission.stats` 的参数：速度/电量由前端从飞控参数读出后传进来。
/// 缺省 0 = 未知，mission crate 会用自己的默认值并在 note 里说明。
pub fn stats_input(v: &Value) -> mission::stats::StatsInput {
    let n = |k: &str| -> f64 {
        v.get(k)
            .and_then(|x| x.as_f64())
            .filter(|x| x.is_finite())
            .unwrap_or(0.0)
            .max(0.0)
    };
    mission::stats::StatsInput {
        cruise_mps: n("cruise_mps"),
        climb_mps: n("climb_mps"),
        descend_mps: n("descend_mps"),
        capacity_mah: n("capacity_mah"),
        cruise_a: n("cruise_a"),
    }
}

/// `mission.transform` 的操作参数。未知 kind 返回 Err，让调用方回 bad_request —— 静默忽略
/// 会让用户点了按钮却没反应（同类 bug 在 mission_link 上踩过：未知命令被兜底成航点）。
pub fn parse_transform(
    v: &Value,
) -> Result<(mission::stats::TransformOp, Option<(f64, f64)>), String> {
    let op = v
        .get("op")
        .ok_or(i18n::tr!("be.srv_http.mission.missing_op"))?;
    let kind = op.get("kind").and_then(|x| x.as_str()).unwrap_or("");
    let num = |o: &Value, k: &str| -> f64 {
        o.get(k)
            .and_then(|x| x.as_f64())
            .filter(|x| x.is_finite())
            .unwrap_or(0.0)
    };
    let center = {
        let c = v.get("center");
        match c {
            Some(c) if c.is_object() => {
                let lat = num(c, "lat");
                let lon = num(c, "lon");
                if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
                    Some((lat, lon))
                } else {
                    None
                }
            }
            _ => None,
        }
    };
    let parsed = match kind {
        "translate" => mission::stats::TransformOp::Translate {
            north_m: num(op, "north_m"),
            east_m: num(op, "east_m"),
        },
        "rotate" => mission::stats::TransformOp::Rotate {
            deg: num(op, "deg"),
        },
        "scale" => {
            let f = num(op, "factor");
            if !(0.01..=100.0).contains(&f) {
                return Err(i18n::tr!("be.srv_http.mission.scale_factor_range"));
            }
            mission::stats::TransformOp::Scale { factor: f }
        }
        "altitude" => {
            let mode = match op.get("mode").and_then(|x| x.as_str()).unwrap_or("") {
                "set" => mission::stats::AltMode::Set,
                "offset" => mission::stats::AltMode::Offset,
                _ => return Err(i18n::tr!("be.srv_http.mission.altitude_mode_invalid")),
            };
            mission::stats::TransformOp::Altitude {
                mode,
                value: num(op, "value"),
            }
        }
        _ => {
            return Err(i18n::tr!(
                "be.srv_http.mission.unknown_transform_kind",
                "kind" => kind
            ));
        }
    };
    Ok((parsed, center))
}

/// 解析 `mission.stats` / `mission.transform` 的 items。与 upload 共用一份解析，
/// 保证三处对 items 的字段口径一致（少一处就会出现"上传能读、统计读不到"）。
pub fn parse_items_field(v: &Value) -> Result<Vec<mission::Waypoint>, String> {
    parse_items(v)
}

/// `mission.export` / `mission.import` 的格式：
///   * `kml`          —— 只表达几何，DO_ 动作会被跳过
///   * `json`         —— 原生任务文件，逐字段无损
///   * `qgc_plan`     —— QGroundControl `.plan`（SimpleItem，7 参数）
///   * `mp_waypoints` —— Mission Planner `.waypoints`（QGC WPL 110，12 列）
pub fn parse_io_format(v: &Value) -> Result<&'static str, String> {
    match v.get("format").and_then(|x| x.as_str()).unwrap_or("") {
        "kml" => Ok("kml"),
        "json" => Ok("json"),
        "qgc_plan" => Ok("qgc_plan"),
        "mp_waypoints" => Ok("mp_waypoints"),
        other => Err(i18n::tr!(
            "be.srv_http.mission.unknown_export_format",
            "other" => other
        )),
    }
}

/// `mission.export` 的可选 `home`（QGC `.plan` 的 plannedHomePosition / MP 的 index 0 行）：
/// `{ lat, lon, alt }`；alt 可省（默认 0）。缺省或 null 返回 None，由 mission::io 用占位 home。
pub fn parse_home(v: &Value) -> Result<Option<(f64, f64, f64)>, String> {
    let Some(raw) = v.get("home") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let o = raw
        .as_object()
        .ok_or(i18n::tr!("be.srv_http.mission.home_must_be_object"))?;
    let lat = o
        .get("lat")
        .and_then(|x| x.as_f64())
        .filter(|x| x.is_finite())
        .ok_or(i18n::tr!("be.srv_http.mission.home_lat_invalid"))?;
    let lon = o
        .get("lon")
        .and_then(|x| x.as_f64())
        .filter(|x| x.is_finite())
        .ok_or(i18n::tr!("be.srv_http.mission.home_lon_invalid"))?;
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err(i18n::tr!(
            "be.srv_http.mission.home_latlon_out_of_range",
            "lat" => lat,
            "lon" => lon
        ));
    }
    let alt = match o.get("alt") {
        None | Some(Value::Null) => 0.0,
        Some(x) => x
            .as_f64()
            .filter(|a| a.is_finite())
            .ok_or(i18n::tr!("be.srv_http.mission.home_alt_invalid"))?,
    };
    Ok(Some((lat, lon, alt)))
}

/// Waypoint → 前端契约里的 items 元素。统计/变换/导入导出共用一份字段口径。
pub fn items_json(items: &[mission::Waypoint]) -> Vec<Value> {
    items
        .iter()
        .map(|w| {
            json!({
                "seq": w.seq, "command": w.command, "frame": w.frame,
                "lat": w.lat, "lon": w.lon, "alt": w.alt,
                "param1": w.param1, "param2": w.param2,
                "param3": w.param3, "param4": w.param4,
                "current": w.current, "autocontinue": w.autocontinue,
            })
        })
        .collect()
}

/// `mission.follow_terrain` 的解析结果：采样点 + 高程 + Home 海拔 + AGL + 余量 + 模式。
pub type FollowTerrainParams = (
    Vec<mission::stats::Sample>,
    Vec<Option<f64>>,
    Option<f64>,
    f64,
    f64,
    mission::stats::FollowMode,
);

/// `mission.follow_terrain` 的参数：地形采样点 + 高程 + 目标 AGL + 余量 + 模式。
///
/// `samples` / `ground` 由前端从地形剖面答复原样回传（`Profile.samples` / `Profile.ground`），
/// 服务端**不重查地形**——保证「看到的剖面」和「重算用的高程」是同一份数据。
pub fn parse_follow_terrain(v: &Value) -> Result<FollowTerrainParams, String> {
    let samples: Vec<mission::stats::Sample> = serde_json::from_value(
        v.get("samples")
            .cloned()
            .ok_or(i18n::tr!("be.srv_http.mission.missing_samples"))?,
    )
    .map_err(|e| i18n::tr!("be.srv_http.mission.samples_invalid", "error" => e))?;
    let raw_ground = v
        .get("ground")
        .and_then(|x| x.as_array())
        .ok_or(i18n::tr!("be.srv_http.mission.missing_ground"))?;
    let ground: Vec<Option<f64>> = raw_ground
        .iter()
        .map(|x| {
            if x.is_null() {
                Ok(None)
            } else {
                x.as_f64()
                    .filter(|n| n.is_finite())
                    .map(Some)
                    .ok_or_else(|| i18n::tr!("be.srv_http.mission.ground_not_finite"))
            }
        })
        .collect::<Result<_, _>>()?;
    let num = |k: &str| -> Result<f64, String> {
        v.get(k)
            .and_then(|x| x.as_f64())
            .filter(|x| x.is_finite())
            .ok_or_else(|| i18n::tr!("be.srv_http.mission.missing_or_invalid_number", "field" => k))
    };
    // home_alt：相对高度基准必需，地形基准可省（null 视为 None）。
    let home_alt = v
        .get("home_alt")
        .and_then(|x| x.as_f64())
        .filter(|x| x.is_finite());
    let agl = num("agl")?;
    let margin = num("margin")?;
    let mode =
        mission::stats::FollowMode::parse(v.get("mode").and_then(|x| x.as_str()).unwrap_or(""))?;
    Ok((samples, ground, home_alt, agl, margin, mode))
}

/// `mission.templates` / `mission.template.apply` 的机型字段。
///
/// 缺省或空串 = 不按机型筛选（只用于「列出模板」）；apply 时调用方要求必须给。
pub fn parse_vehicle(v: &Value) -> Result<Option<mission::template::VehicleKind>, String> {
    match v.get("vehicle").and_then(|x| x.as_str()) {
        None => Ok(None),
        Some(s) if s.trim().is_empty() || s == "all" => Ok(None),
        Some(s) => mission::template::VehicleKind::parse(s).map(Some),
    }
}

/// `mission.template.apply` 的 `values`：参数名 → 数字。缺省是空表（全用默认值）。
pub fn parse_template_values(v: &Value) -> Result<std::collections::BTreeMap<String, f64>, String> {
    let mut out = std::collections::BTreeMap::new();
    let Some(raw) = v.get("values") else {
        return Ok(out);
    };
    let Some(obj) = raw.as_object() else {
        return Err(i18n::tr!("be.srv_http.mission.values_must_be_object"));
    };
    for (k, val) in obj {
        let Some(n) = val.as_f64() else {
            return Err(i18n::tr!("be.srv_http.mission.param_not_number", "name" => k));
        };
        out.insert(k.clone(), n);
    }
    Ok(out)
}

/// `mission.template.apply` 的参考点：`center: { lat, lon }`，必须给且不越界。
pub fn parse_center(v: &Value) -> Result<(f64, f64), String> {
    let c = v
        .get("center")
        .ok_or(i18n::tr!("be.srv_http.mission.missing_center"))?;
    let lat = c
        .get("lat")
        .and_then(|x| x.as_f64())
        .ok_or(i18n::tr!("be.srv_http.mission.center_missing_lat"))?;
    let lon = c
        .get("lon")
        .and_then(|x| x.as_f64())
        .ok_or(i18n::tr!("be.srv_http.mission.center_missing_lon"))?;
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err(i18n::tr!(
            "be.srv_http.mission.center_latlon_out_of_range",
            "lat" => lat,
            "lon" => lon
        ));
    }
    Ok((lat, lon))
}

/// 仅计算预览，不操作任务传输或飞控。
pub(crate) async fn survey(
    axum::Json(input): axum::Json<mission::survey::Survey>,
) -> Result<axum::Json<mission::survey::Coverage>, (axum::http::StatusCode, String)> {
    mission::survey::generate(input)
        .map(axum::Json)
        .map_err(|e| (axum::http::StatusCode::BAD_REQUEST, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_minimal_items() {
        let v = json!({"items": [
            {"lat": 47.3977419, "lon": 8.5455939, "alt": 50.0},
            {"lat": 47.4, "lon": 8.5, "alt": 60.0, "command": 22, "frame": 6}
        ]});
        let items = parse_items(&v).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].seq, 0);
        assert_eq!(items[0].command, 16, "default is NAV_WAYPOINT");
        assert_eq!(items[1].command, 22);
        assert!((items[0].lat - 47.3977419).abs() < 1e-9);
    }

    #[test]
    fn rejects_out_of_range_latlon() {
        let v = json!({"items": [{"lat": 91.0, "lon": 0.0}]});
        assert!(parse_items(&v).is_err());
        let v = json!({"items": [{"lat": 0.0, "lon": 181.0}]});
        assert!(parse_items(&v).is_err());
    }

    #[test]
    fn rejects_missing_items() {
        assert!(parse_items(&json!({})).is_err());
    }

    #[test]
    fn rejects_more_than_max_items() {
        let items: Vec<Value> = (0..=mission::io::MAX_ITEMS)
            .map(|_| json!({"lat": 47.0, "lon": 8.0, "alt": 50.0}))
            .collect();
        let err = parse_items(&json!({"items": items})).unwrap_err();
        assert!(err.contains(&mission::io::MAX_ITEMS.to_string()), "{err}");
        assert!(
            err.contains(&(mission::io::MAX_ITEMS + 1).to_string()),
            "{err}"
        );
    }

    #[test]
    fn accepts_exactly_max_items_and_renumbers_seq() {
        let items: Vec<Value> = (0..mission::io::MAX_ITEMS)
            .map(|_| json!({"lat": 47.0, "lon": 8.0, "alt": 50.0}))
            .collect();
        let out = parse_items(&json!({"items": items})).unwrap();
        assert_eq!(out.len(), mission::io::MAX_ITEMS);
        assert_eq!(out.first().map(|w| w.seq), Some(0));
        assert_eq!(
            out.last().map(|w| w.seq),
            Some((mission::io::MAX_ITEMS - 1) as u16)
        );
    }

    #[test]
    fn parses_follow_terrain_payload() {
        let v = json!({
            "samples": [
                {"lat": 47.0, "lon": 8.0, "distance": 0.0, "altitude": 100.0, "waypoint": 1}
            ],
            "ground": [95.5],
            "home_alt": 90.0,
            "agl": 30.0,
            "margin": 5.0,
            "mode": "baked"
        });
        let (samples, ground, home, agl, margin, mode) = parse_follow_terrain(&v).unwrap();
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].waypoint, Some(1));
        assert_eq!(ground, vec![Some(95.5)]);
        assert_eq!(home, Some(90.0));
        assert_eq!((agl, margin), (30.0, 5.0));
        assert_eq!(mode, mission::stats::FollowMode::Baked);

        // null 高程保留为 None
        let mut v2 = v.clone();
        v2["ground"] = json!([null]);
        let (_, g2, _, _, _, _) = parse_follow_terrain(&v2).unwrap();
        assert_eq!(g2, vec![None]);

        // 缺字段 / 非法模式 / 非有限高程都拒绝
        assert!(parse_follow_terrain(&json!({"ground": []})).is_err());
        let mut v3 = v.clone();
        v3["mode"] = json!("bogus");
        assert!(parse_follow_terrain(&v3).is_err());
        let mut v4 = v.clone();
        v4["ground"] = json!(["NaN"]);
        assert!(parse_follow_terrain(&v4).is_err());
    }

    #[test]
    fn renumbers_seq_by_position() {
        let v = json!({"items": [
            {"seq": 99, "lat": 47.0, "lon": 8.0},
            {"seq": 5, "lat": 47.1, "lon": 8.1},
            {"lat": 47.2, "lon": 8.2}
        ]});
        let out = parse_items(&v).unwrap();
        let seqs: Vec<u16> = out.iter().map(|w| w.seq).collect();
        assert_eq!(seqs, vec![0, 1, 2]);
    }

    #[test]
    fn rejects_out_of_range_command_frame_and_altitude() {
        let base = |extra: Value| {
            let mut w = json!({"lat": 47.0, "lon": 8.0});
            if let (Some(obj), Some(extra)) = (w.as_object_mut(), extra.as_object()) {
                for (k, val) in extra {
                    obj.insert(k.clone(), val.clone());
                }
            }
            json!({"items": [w]})
        };
        // command 超过 u16
        assert!(parse_items(&base(json!({"command": 65536}))).is_err());
        // command 在上限内可通过（不截断）
        assert_eq!(
            parse_items(&base(json!({"command": 65535}))).unwrap()[0].command,
            65535
        );
        // frame 超过 u8
        assert!(parse_items(&base(json!({"frame": 256}))).is_err());
        assert_eq!(
            parse_items(&base(json!({"frame": 255}))).unwrap()[0].frame,
            255
        );
        // command/frame 给了非整数要报错，而不是悄悄换成默认值
        assert!(parse_items(&base(json!({"command": -1}))).is_err());
        assert!(parse_items(&base(json!({"frame": 1.5}))).is_err());
        // alt 超出 f32 可表示范围
        assert!(parse_items(&base(json!({"alt": 1e300}))).is_err());
        // param 同样不允许溢出成 Inf
        assert!(parse_items(&base(json!({"param1": -1e300}))).is_err());
        assert!(parse_items(&base(json!({"param2": 1e300}))).is_err());
    }

    #[test]
    fn parses_stats_input_with_defaults() {
        let s = stats_input(&json!({"cruise_mps": 12.0, "capacity_mah": 5000.0}));
        assert_eq!(s.cruise_mps, 12.0);
        assert_eq!(s.capacity_mah, 5000.0);
        assert_eq!(
            s.climb_mps, 0.0,
            "a missing field means unknown, not an arbitrary value"
        );
        // 负数要夹到 0，不能变成"默认速度"
        let s2 = stats_input(&json!({"cruise_mps": -5.0}));
        assert_eq!(s2.cruise_mps, 0.0);
    }

    #[test]
    fn parses_all_transform_kinds() {
        let (op, _) =
            parse_transform(&json!({"op": {"kind": "translate", "north_m": 10, "east_m": 20}}))
                .unwrap();
        assert_eq!(
            op,
            mission::stats::TransformOp::Translate {
                north_m: 10.0,
                east_m: 20.0
            }
        );

        let (op, c) = parse_transform(&json!({
            "op": {"kind": "rotate", "deg": 90},
            "center": {"lat": 47.0, "lon": 8.0}
        }))
        .unwrap();
        assert_eq!(op, mission::stats::TransformOp::Rotate { deg: 90.0 });
        assert_eq!(c, Some((47.0, 8.0)));

        let (op, _) = parse_transform(&json!({"op": {"kind": "scale", "factor": 1.5}})).unwrap();
        assert_eq!(op, mission::stats::TransformOp::Scale { factor: 1.5 });

        let (op, _) =
            parse_transform(&json!({"op": {"kind": "altitude", "mode": "set", "value": 80}}))
                .unwrap();
        assert_eq!(
            op,
            mission::stats::TransformOp::Altitude {
                mode: mission::stats::AltMode::Set,
                value: 80.0
            }
        );
    }

    #[test]
    fn rejects_bad_transform_ops() {
        assert!(parse_transform(&json!({"op": {"kind": "warp"}})).is_err());
        assert!(parse_transform(&json!({"op": {"kind": "scale", "factor": 0}})).is_err());
        assert!(parse_transform(&json!({"op": {"kind": "altitude", "mode": "double"}})).is_err());
        assert!(parse_transform(&json!({})).is_err());
    }

    #[test]
    fn io_format_is_explicit_and_rejects_unknown() {
        assert_eq!(parse_io_format(&json!({"format": "kml"})).unwrap(), "kml");
        assert_eq!(parse_io_format(&json!({"format": "json"})).unwrap(), "json");
        assert_eq!(
            parse_io_format(&json!({"format": "qgc_plan"})).unwrap(),
            "qgc_plan"
        );
        assert_eq!(
            parse_io_format(&json!({"format": "mp_waypoints"})).unwrap(),
            "mp_waypoints"
        );
        assert!(parse_io_format(&json!({"format": "gpx"})).is_err());
        assert!(
            parse_io_format(&json!({})).is_err(),
            "a missing format must not silently default to json"
        );
    }

    #[test]
    fn parses_optional_home_for_export() {
        assert_eq!(parse_home(&json!({})).unwrap(), None);
        assert_eq!(parse_home(&json!({"home": null})).unwrap(), None);
        assert_eq!(
            parse_home(&json!({"home": {"lat": 47.39, "lon": 8.54, "alt": 488.0}})).unwrap(),
            Some((47.39, 8.54, 488.0))
        );
        assert_eq!(
            parse_home(&json!({"home": {"lat": 47.39, "lon": 8.54}})).unwrap(),
            Some((47.39, 8.54, 0.0)),
            "alt is optional and defaults to 0"
        );
        assert!(parse_home(&json!({"home": "bad"})).is_err());
        assert!(parse_home(&json!({"home": {"lat": 91.0, "lon": 8.54}})).is_err());
        assert!(parse_home(&json!({"home": {"lat": 47.0, "lon": 8.0, "alt": null}})).is_ok());
        assert!(parse_home(&json!({"home": {"lat": 47.0, "lon": 8.0, "alt": "x"}})).is_err());
    }

    #[test]
    fn items_json_keeps_actions_without_position() {
        let items = parse_items(&json!({"items": [
            {"lat": 47.0, "lon": 8.0, "alt": 50},
            {"lat": 0, "lon": 0, "alt": 0, "command": 93}
        ]}))
        .unwrap();
        let out = items_json(&items);
        assert_eq!(out.len(), 2);
        assert_eq!(
            out[1]["command"], 93,
            "a DO_ action must not be exported as a waypoint or dropped"
        );
        assert_eq!(out[1]["lat"], 0.0);
    }
}
