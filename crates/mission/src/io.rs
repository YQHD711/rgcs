//! 任务文件与 KML 的导入导出（**纯数据转换，不碰飞控**）。
//!
//! 两种格式的职责不同，不要混：
//!
//!   * **任务文件（JSON）**：完整保存每条 mission item，包括 DO_ 系动作与
//!     param1..param4。用于「存盘 / 再打开」，必须逐字段无损。
//!   * **KML**：只表达**几何**。DO_ 系动作没有坐标，导出时会被跳过；
//!     导入时也只能得到 NAV_WAYPOINT（命令 16）。这是 KML 格式本身的边界，
//!     不是实现偷懒——把延时动作塞进 KML 只会让别的软件看不懂。
//!
//! 坐标一律是**浮点度**，与 `proto/mission.md` 一致；不做 ×1e7 换算。

use quick_xml::events::Event;
use quick_xml::reader::Reader;
use serde::{Deserialize, Serialize};

use crate::Waypoint;
use crate::stats::has_position;

/// 原生任务文件的标识。读文件时先看这个，避免把别的 JSON 当航点。
pub const MISSION_FORMAT: &str = "rgcs-mission";
pub const MISSION_VERSION: u32 = 1;

/// 单次导入的硬上限。任务文件是用户给的，不能因为一个 500 MB JSON 把进程拖死。
pub const MAX_ITEMS: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MissionFile {
    pub format: String,
    pub version: u32,
    #[serde(default)]
    pub items: Vec<Waypoint>,
}

/// KML 导入结果：除了航点，还要告诉用户「跳过了多少坏坐标」。
#[derive(Debug, Clone, PartialEq)]
pub struct KmlImport {
    pub items: Vec<Waypoint>,
    pub skipped: usize,
    pub note: String,
}

/// 校验并重编号。服务端所有入口（文件、KML、后续模板）共用这一份，
/// 避免出现「任务文件能打开、模板打不开」这种口径不一致。
fn normalize(mut items: Vec<Waypoint>) -> Result<Vec<Waypoint>, String> {
    if items.len() > MAX_ITEMS {
        return Err(i18n::tr!(
            "be.mission_misc.io.too_many_waypoints",
            "count" => items.len(),
            "max" => MAX_ITEMS
        ));
    }
    for (i, w) in items.iter_mut().enumerate() {
        if !w.lat.is_finite() || !(-90.0..=90.0).contains(&w.lat) {
            return Err(i18n::tr!(
                "be.mission_misc.io.lat_out_of_range",
                "i" => i,
                "lat" => w.lat
            ));
        }
        if !w.lon.is_finite() || !(-180.0..=180.0).contains(&w.lon) {
            return Err(i18n::tr!(
                "be.mission_misc.io.lon_out_of_range",
                "i" => i,
                "lon" => w.lon
            ));
        }
        if !w.alt.is_finite() {
            return Err(i18n::tr!("be.mission_misc.io.alt_not_finite", "i" => i));
        }
        for (name, v) in [
            ("param1", w.param1),
            ("param2", w.param2),
            ("param3", w.param3),
            ("param4", w.param4),
        ] {
            if !v.is_finite() {
                return Err(i18n::tr!(
                    "be.mission_misc.io.param_not_finite",
                    "i" => i,
                    "name" => name
                ));
            }
        }
        // seq 由服务端统一重编：文件里的 seq 只作参考，不能信。
        w.seq = i as u16;
    }
    Ok(items)
}

/// 生成原生任务文件（完整字段，含 DO_ 动作）。
pub fn export_json(items: &[Waypoint]) -> Result<String, String> {
    let file = MissionFile {
        format: MISSION_FORMAT.to_string(),
        version: MISSION_VERSION,
        items: items.to_vec(),
    };
    serde_json::to_string_pretty(&file)
        .map_err(|e| i18n::tr!("be.mission_misc.io.json_serialize_failed", "err" => e))
}

/// 读取原生任务文件。拒绝别的 JSON、拒绝越界坐标、拒绝超量。
pub fn import_json(text: &str) -> Result<Vec<Waypoint>, String> {
    let file: MissionFile = serde_json::from_str(text)
        .map_err(|e| i18n::tr!("be.mission_misc.io.json_parse_failed", "err" => e))?;
    if file.format != MISSION_FORMAT {
        return Err(i18n::tr!(
            "be.mission_misc.io.not_rgcs_file",
            "format" => file.format,
            "expected" => MISSION_FORMAT
        ));
    }
    if file.version != MISSION_VERSION {
        return Err(i18n::tr!(
            "be.mission_misc.io.unsupported_version",
            "version" => file.version,
            "supported" => MISSION_VERSION
        ));
    }
    normalize(file.items)
}

/// 生成 KML。只导出带坐标的航点；一个都没有时明确报错，而不是给一个空文件。
pub fn export_kml(items: &[Waypoint]) -> Result<String, String> {
    let pts: Vec<&Waypoint> = items
        .iter()
        .filter(|w| has_position(w.command))
        .filter(|w| w.lat.is_finite() && w.lon.is_finite() && w.alt.is_finite())
        .collect();

    if pts.is_empty() {
        return Err(i18n::tr!("be.mission_misc.io.kml_no_position_waypoints"));
    }

    let mut out = String::with_capacity(256 + pts.len() * 160);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<kml xmlns=\"http://www.opengis.net/kml/2.2\">\n");
    out.push_str("  <Document>\n");
    out.push_str("    <name>RGCS Mission</name>\n");
    out.push_str(
        "    <description>Exported by RGCS. Altitude is stored as-is (frame-dependent).</description>\n",
    );

    // 每个航点一个 Placemark：导入时优先读这些点，顺序就是任务顺序。
    for (i, w) in pts.iter().enumerate() {
        out.push_str("    <Placemark>\n");
        out.push_str(&format!("      <name>WP {}</name>\n", i + 1));
        out.push_str("      <Point>\n");
        out.push_str(&format!(
            "        <coordinates>{:.7},{:.7},{:.1}</coordinates>\n",
            w.lon, w.lat, w.alt
        ));
        out.push_str("      </Point>\n");
        out.push_str("    </Placemark>\n");
    }

    // 再画一条航线。导入时如果已经读到 Placemark，就忽略这条 LineString，
    // 否则同一次导出会被导入成「每点两份」。
    out.push_str("    <Placemark>\n");
    out.push_str("      <name>Route</name>\n");
    out.push_str("      <LineString>\n");
    out.push_str("        <tessellate>1</tessellate>\n");
    out.push_str("        <coordinates>");
    for (i, w) in pts.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(&format!("{:.7},{:.7},{:.1}", w.lon, w.lat, w.alt));
    }
    out.push_str("</coordinates>\n");
    out.push_str("      </LineString>\n");
    out.push_str("    </Placemark>\n");
    out.push_str("  </Document>\n");
    out.push_str("</kml>\n");
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum CoordKind {
    None,
    /// `<coordinates>lon,lat[,alt] ...</coordinates>`
    Comma,
    /// `<gx:coord>lon lat alt</gx:coord>`
    Space,
}

fn parse_float(s: &str) -> Option<f64> {
    let v = s.trim().parse::<f64>().ok()?;
    v.is_finite().then_some(v)
}

/// 推入一个已解析的坐标；在推入前检查上限，超限立即报错而不是先分配上百万个航点。
fn push_coord(out: &mut Vec<(f64, f64, f64)>, p: (f64, f64, f64)) -> Result<(), String> {
    if out.len() >= MAX_ITEMS {
        return Err(i18n::tr!(
            "be.mission_misc.io.kml_too_many",
            "max" => MAX_ITEMS,
            "index" => out.len() + 1
        ));
    }
    out.push(p);
    Ok(())
}

/// 解析一段坐标文本，返回合法元组。坏元组只计数，不整体失败——
/// 真实 KML 里经常混着 `0,0,0` 或空行，整份拒掉会让用户没法用。
/// 有效坐标超过 MAX_ITEMS 时立即返回 Err。
fn parse_coords(
    text: &str,
    kind: CoordKind,
    out: &mut Vec<(f64, f64, f64)>,
    skipped: &mut usize,
) -> Result<(), String> {
    match kind {
        CoordKind::None => {}
        CoordKind::Space => {
            let parts: Vec<&str> = text.split_whitespace().collect();
            if parts.len() < 2 {
                *skipped += 1;
                return Ok(());
            }
            let lon = parse_float(parts[0]);
            let lat = parse_float(parts[1]);
            let alt = parts.get(2).and_then(|s| parse_float(s)).unwrap_or(0.0);
            match (lon, lat) {
                (Some(lon), Some(lat))
                    if (-180.0..=180.0).contains(&lon) && (-90.0..=90.0).contains(&lat) =>
                {
                    push_coord(out, (lon, lat, alt))?;
                }
                _ => *skipped += 1,
            }
        }
        CoordKind::Comma => {
            for tuple in text.split_whitespace() {
                let parts: Vec<&str> = tuple.split(',').collect();
                if parts.len() < 2 {
                    *skipped += 1;
                    continue;
                }
                let lon = parse_float(parts[0]);
                let lat = parse_float(parts[1]);
                let alt = parts.get(2).and_then(|s| parse_float(s)).unwrap_or(0.0);
                match (lon, lat) {
                    (Some(lon), Some(lat))
                        if (-180.0..=180.0).contains(&lon) && (-90.0..=90.0).contains(&lat) =>
                    {
                        push_coord(out, (lon, lat, alt))?;
                    }
                    _ => *skipped += 1,
                }
            }
        }
    }
    Ok(())
}

/// 坐标读取目标：由最近的已知容器决定；Polygon/LinearRing/未知容器里不设目标。
#[derive(Debug, Clone, Copy, PartialEq)]
enum CoordTarget {
    Points,
    Line,
    Track,
}

/// 会决定坐标语义的 KML 容器；其它元素统一压成 Other。
/// 用栈维护嵌套上下文，结束标签出栈后自动回到外层，不会串台。
#[derive(Debug, Clone, Copy, PartialEq)]
enum CoordScope {
    Point,
    LineString,
    Track,
    Other,
}

/// 解析 KML。支持：
///   * 普通 `<Placemark><Point><coordinates>lon,lat,alt</coordinates>`
///   * 没有 Placemark、只有 `<LineString><coordinates>...` 的航线文件
///   * `<gx:Track><gx:coord>lon lat alt</gx:coord>`（Google Earth 轨迹）
///
/// 只接受 Point 内的 coordinates（点）、LineString 内的 coordinates（航线）、
/// Track 内的 coord（gx:Track）；Polygon / LinearRing / 其它未知容器里的坐标忽略。
///
/// 优先级：Placemark 点 > LineString > gx:Track。这样读自己导出的文件时
/// 不会把「点 + 航线」读成两份。
pub fn import_kml(text: &str) -> Result<KmlImport, String> {
    let mut reader = Reader::from_str(text);
    // **不要 trim_text**：坐标文本可能被拆成多个 Text 事件，
    // 去掉片段两端的空格会把两个元组粘成一个。
    reader.config_mut().trim_text(false);
    reader.config_mut().expand_empty_elements = false;

    let mut stack: Vec<CoordScope> = Vec::new();
    let mut reading = CoordKind::None;
    let mut target: Option<CoordTarget> = None;
    let mut buf = String::new();

    let mut points: Vec<(f64, f64, f64)> = Vec::new();
    let mut line: Vec<(f64, f64, f64)> = Vec::new();
    let mut track: Vec<(f64, f64, f64)> = Vec::new();
    let mut skipped = 0usize;

    loop {
        match reader.read_event() {
            Ok(Event::Eof) => break,
            Ok(Event::Start(e)) => {
                let name = e.local_name();
                match name.as_ref() {
                    "Point" => stack.push(CoordScope::Point),
                    "LineString" => stack.push(CoordScope::LineString),
                    "Track" => stack.push(CoordScope::Track),
                    "coordinates" => {
                        reading = CoordKind::None;
                        target = None;
                        match stack.last() {
                            Some(CoordScope::Point) => {
                                reading = CoordKind::Comma;
                                target = Some(CoordTarget::Points);
                                buf.clear();
                            }
                            Some(CoordScope::LineString) => {
                                reading = CoordKind::Comma;
                                target = Some(CoordTarget::Line);
                                buf.clear();
                            }
                            _ => {
                                // Polygon / LinearRing / Track 内以及没有上下文的
                                // <coordinates> 都不属于点或航线，直接忽略。
                                skipped += 1;
                            }
                        }
                    }
                    "coord" => {
                        reading = CoordKind::None;
                        target = None;
                        if stack.last() == Some(&CoordScope::Track) {
                            reading = CoordKind::Space;
                            target = Some(CoordTarget::Track);
                            buf.clear();
                        } else {
                            // 只接受 gx:Track 内的 <gx:coord>。
                            skipped += 1;
                        }
                    }
                    _ => stack.push(CoordScope::Other),
                }
            }
            Ok(Event::End(e)) => {
                let name = e.local_name();
                match name.as_ref() {
                    "coordinates" | "coord" => {
                        if reading != CoordKind::None {
                            if let Some(t) = target {
                                let dst = match t {
                                    CoordTarget::Points => &mut points,
                                    CoordTarget::Line => &mut line,
                                    CoordTarget::Track => &mut track,
                                };
                                parse_coords(&buf, reading, dst, &mut skipped)?;
                            }
                        }
                        reading = CoordKind::None;
                        target = None;
                        buf.clear();
                    }
                    _ => {
                        // coordinates / coord 入栈时不压栈，因此这里只弹出真正的容器。
                        stack.pop();
                    }
                }
            }
            Ok(Event::Text(t)) => {
                if reading != CoordKind::None {
                    let raw = t.into_inner();
                    match quick_xml::escape::unescape(&raw) {
                        Ok(s) => buf.push_str(&s),
                        Err(_) => {
                            // 实体坏了就跳过这一段，不让整份 KML 失败。
                            skipped += 1;
                        }
                    }
                }
            }
            Ok(Event::CData(t)) => {
                if reading != CoordKind::None {
                    buf.push_str(&t.into_inner());
                }
            }
            Ok(_) => {}
            Err(e) => return Err(i18n::tr!("be.mission_misc.io.kml_parse_failed", "err" => e)),
        }
    }

    let line_present = !line.is_empty();
    let (coords, source) = if !points.is_empty() {
        (points, "Placemark")
    } else if line_present {
        (line, "LineString")
    } else if !track.is_empty() {
        (track, "gx:Track")
    } else {
        return Err(i18n::tr!("be.mission_misc.io.kml_no_coordinates"));
    };

    let items: Vec<Waypoint> = coords
        .into_iter()
        .map(|(lon, lat, alt)| Waypoint {
            // seq 先占位，下面 normalize 统一校验并重编号（0..n-1）。
            seq: 0,
            command: 16,
            // 相对 home 高度，与本项目上传默认一致；KML 没有 frame 概念。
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
        })
        .collect();
    // 与 import_json 同一口径：校验有限性/经纬度范围，seq 连续重编不回绕。
    let items = normalize(items)?;

    let mut note = i18n::tr!(
        "be.mission_misc.io.kml_note_import",
        "source" => source,
        "count" => items.len()
    );
    if skipped > 0 {
        note.push_str(&i18n::tr!("be.mission_misc.io.kml_note_skipped", "skipped" => skipped));
    }
    if source == "Placemark" && line_present {
        note.push_str(&i18n::tr!("be.mission_misc.io.kml_note_linestring_ignored"));
    }

    Ok(KmlImport {
        items,
        skipped,
        note,
    })
}

/// 非原生格式（QGC .plan / Mission Planner .waypoints）的导入结果。
/// items 与 JSON/KML 导入一致：seq 已重编成 0..N-1，不含 home 行；
/// QGC 工程附件单独保存，上传航点时不会使用。
#[derive(Debug, Clone, PartialEq)]
pub struct MissionImport {
    pub items: Vec<Waypoint>,
    pub note: String,
    pub qgc: Option<QgcAttachments>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QgcAttachments {
    pub planned_home_position: Option<[f64; 3]>,
    pub geo_fence: Option<serde_json::Value>,
    pub rally_points: Option<serde_json::Value>,
}

impl QgcAttachments {
    fn validate(&self) -> Result<(), String> {
        if let Some([lat, lon, alt]) = self.planned_home_position {
            check_home((lat, lon, alt))?;
        }
        for (name, value, lists) in [
            ("geoFence", &self.geo_fence, &["circles", "polygons"][..]),
            ("rallyPoints", &self.rally_points, &["points"][..]),
        ] {
            if let Some(value) = value
                && (value.get("version").and_then(|v| v.as_u64()).is_none()
                    || lists
                        .iter()
                        .any(|key| !value.get(*key).is_some_and(|v| v.is_array())))
            {
                return Err(i18n::tr!(
                    "be.mission_misc.io.qgc_attachments_invalid",
                    "name" => name
                ));
            }
        }
        Ok(())
    }
}
// ---------------------------------------------------------------------------
// QGC .plan / Mission Planner .waypoints
//
// 两种格式保存的都是任务项，不含 RGCS 的本地草稿上下文（home 占位、机型）。
// 坐标帧在文件里用「非 INT」的 MAV_FRAME（0/3/10），而 RGCS 上传走
// MISSION_ITEM_INT、内部默认用 INT 组（5/6/11）。两个方向都在这里换算，
// 否则 QGC 会按默认 Relative 解释 frame=5 的绝对高度项。
// ---------------------------------------------------------------------------

/// 文件格式里的普通坐标帧（0/3/10）→ RGCS 内部 INT 组（5/6/11）。
fn file_frame_to_rgcs(frame: u8) -> u8 {
    match frame {
        0 | 5 => 5,    // GLOBAL / GLOBAL_INT
        3 | 6 => 6,    // GLOBAL_RELATIVE_ALT / _INT
        10 | 11 => 11, // GLOBAL_TERRAIN_ALT / _INT
        other => other,
    }
}

/// RGCS 内部帧 → QGC / Mission Planner 文件里的普通坐标帧。
fn rgcs_frame_to_file(frame: u8) -> u8 {
    match frame {
        0 | 5 => 0,
        3 | 6 => 3,
        10 | 11 => 10,
        other => other,
    }
}

fn check_home(home: (f64, f64, f64)) -> Result<(f64, f64, f64), String> {
    let (lat, lon, alt) = home;
    if !lat.is_finite() || !(-90.0..=90.0).contains(&lat) {
        return Err(i18n::tr!("be.mission_misc.io.home_lat_out", "lat" => lat));
    }
    if !lon.is_finite() || !(-180.0..=180.0).contains(&lon) {
        return Err(i18n::tr!("be.mission_misc.io.home_lon_out", "lon" => lon));
    }
    if !alt.is_finite() {
        return Err(i18n::tr!("be.mission_misc.io.home_alt_not_finite"));
    }
    Ok(home)
}

/// 文件格式需要 home（QGC 的 plannedHomePosition / MP 的 index 0 行）。
/// 已知 home 优先；未知时用首个带非零坐标的任务项位置占位、高度写 0
/// （不把相对高度误当 AMSL）。前端会显式提示这是占位。
fn home_for_file(
    items: &[Waypoint],
    home: Option<(f64, f64, f64)>,
) -> Result<(f64, f64, f64), String> {
    if let Some(h) = home {
        return check_home(h);
    }
    let w = items
        .iter()
        .find(|w| w.lat != 0.0 || w.lon != 0.0)
        .or_else(|| items.first())
        .ok_or_else(|| i18n::tr!("be.mission_misc.io.empty_mission"))?;
    check_home((w.lat, w.lon, 0.0))
}

fn checked_items_for_export(items: &[Waypoint], what: &str) -> Result<Vec<Waypoint>, String> {
    let items = normalize(items.to_vec())?;
    if items.is_empty() {
        return Err(i18n::tr!(
            "be.mission_misc.io.empty_mission_export",
            "what" => what
        ));
    }
    Ok(items)
}

fn json_int(v: Option<&serde_json::Value>, max: u64, what: &str) -> Result<u64, String> {
    let n = v.and_then(|x| x.as_u64()).ok_or_else(|| {
        i18n::tr!(
            "be.mission_misc.io.int_must_be_range",
            "what" => what,
            "max" => max
        )
    })?;
    if n > max {
        return Err(i18n::tr!(
            "be.mission_misc.io.int_exceeds_max",
            "what" => what,
            "value" => n,
            "max" => max
        ));
    }
    Ok(n)
}

fn parse_planned_home(v: &serde_json::Value) -> Result<[f64; 3], String> {
    let arr = v
        .as_array()
        .ok_or_else(|| i18n::tr!("be.mission_misc.io.planned_home_must_be_array"))?;
    if arr.len() < 3 {
        return Err(i18n::tr!("be.mission_misc.io.planned_home_too_short"));
    }
    let lat = arr[0]
        .as_f64()
        .ok_or_else(|| i18n::tr!("be.mission_misc.io.planned_home_not_number", "i" => 0))?;
    let lon = arr[1]
        .as_f64()
        .ok_or_else(|| i18n::tr!("be.mission_misc.io.planned_home_not_number", "i" => 1))?;
    let alt = arr[2]
        .as_f64()
        .ok_or_else(|| i18n::tr!("be.mission_misc.io.planned_home_not_number", "i" => 2))?;
    check_home((lat, lon, alt)).map(|_| [lat, lon, alt])
}

/// 导出 QGC .plan（fileType=Plan、version=1、mission.version=2）。
///
/// 每条任务项写成 SimpleItem：params 固定 7 项（p1..p4、lat、lon、alt），
/// doJumpId 从 1 连续编号；坐标帧换算成 QGC 认的 0/3/10。
/// QGC 的 ComplexItem（Survey / CorridorScan / StructureScan 等）不在此导出。
/// home 未知时 plannedHomePosition 用首个非零坐标任务项占位（alt=0）。
pub fn export_qgc_plan(
    items: &[Waypoint],
    home: Option<(f64, f64, f64)>,
) -> Result<String, String> {
    export_qgc_project(items, home, None)
}

pub fn export_qgc_project(
    items: &[Waypoint],
    home: Option<(f64, f64, f64)>,
    attachments: Option<&QgcAttachments>,
) -> Result<String, String> {
    let items = checked_items_for_export(items, "QGC .plan")?;
    if let Some(attachments) = attachments {
        attachments.validate()?;
    }
    let home = attachments
        .and_then(|a| a.planned_home_position)
        .map(|[lat, lon, alt]| (lat, lon, alt))
        .or(home);
    let (hlat, hlon, halt) = home_for_file(&items, home)?;
    let mut out_items = Vec::with_capacity(items.len());
    for (i, w) in items.iter().enumerate() {
        out_items.push(serde_json::json!({
            "type": "SimpleItem",
            "frame": rgcs_frame_to_file(w.frame),
            "command": w.command,
            "autoContinue": w.autocontinue,
            "doJumpId": i + 1,
            "params": [w.param1, w.param2, w.param3, w.param4, w.lat, w.lon, w.alt],
        }));
    }
    let root = serde_json::json!({
        "fileType": "Plan",
        "version": 1,
        "groundStation": "RGCS",
        "mission": {
            "version": 2,
            // 导出格式不依赖连接：写 GENERIC，由 QGC 打开后按载具适配命令面板。
            "firmwareType": 0,
            "vehicleType": 0,
            "cruiseSpeed": 15,
            "hoverSpeed": 5,
            "globalPlanAltitudeMode": 1,
            "plannedHomePosition": [hlat, hlon, halt],
            "items": out_items,
        },
        "geoFence": attachments.and_then(|a| a.geo_fence.clone())
            .unwrap_or_else(|| serde_json::json!({ "circles": [], "polygons": [], "version": 2 })),
        "rallyPoints": attachments.and_then(|a| a.rally_points.clone())
            .unwrap_or_else(|| serde_json::json!({ "points": [], "version": 2 })),
    });
    serde_json::to_string_pretty(&root)
        .map_err(|e| i18n::tr!("be.mission_misc.io.qgc_serialize_failed", "err" => e))
}

/// 解析 QGC .plan（fileType=Plan / version=1 / mission.version=2）中的 SimpleItem。
///
/// * params 必须 7 项；null 对 p1..p4 按 0（QGC 用 null 表示未设置的 NaN）。
/// * 带坐标/高度的命令（16/17/18/19/22/82/201）不允许 p5..p7 为 null。
/// * doJumpId（缺省为位置序号 1..N）会被映射成 RGCS 本地草稿 seq（1..N），
///   所以 DO_JUMP 的 param1 指向仍正确。
/// * 测绘与走廊仅展开已保存指令；围栏、集结点和规划 Home 随工程附件返回。
pub fn import_qgc_plan(text: &str) -> Result<MissionImport, String> {
    let root: serde_json::Value = serde_json::from_str(text)
        .map_err(|e| i18n::tr!("be.mission_misc.io.qgc_parse_failed", "err" => e))?;
    let obj = root
        .as_object()
        .ok_or_else(|| i18n::tr!("be.mission_misc.io.qgc_top_level_not_object"))?;
    let file_type = obj
        .get("fileType")
        .and_then(|x| x.as_str())
        .ok_or_else(|| i18n::tr!("be.mission_misc.io.qgc_missing_file_type"))?;
    if file_type != "Plan" {
        return Err(i18n::tr!(
            "be.mission_misc.io.qgc_not_plan",
            "file_type" => file_type
        ));
    }
    let version = obj
        .get("version")
        .and_then(|x| x.as_u64())
        .ok_or_else(|| i18n::tr!("be.mission_misc.io.qgc_missing_version"))?;
    if version != 1 {
        return Err(i18n::tr!(
            "be.mission_misc.io.qgc_unsupported_version",
            "version" => version
        ));
    }
    let mission = obj
        .get("mission")
        .and_then(|x| x.as_object())
        .ok_or_else(|| i18n::tr!("be.mission_misc.io.qgc_missing_mission"))?;
    let mver = mission
        .get("version")
        .and_then(|x| x.as_u64())
        .ok_or_else(|| i18n::tr!("be.mission_misc.io.qgc_missing_mission_version"))?;
    if mver != 2 {
        return Err(i18n::tr!(
            "be.mission_misc.io.qgc_unsupported_mission_version",
            "version" => mver
        ));
    }
    let attachments = QgcAttachments {
        planned_home_position: mission
            .get("plannedHomePosition")
            .map(parse_planned_home)
            .transpose()?,
        geo_fence: obj.get("geoFence").cloned(),
        rally_points: obj.get("rallyPoints").cloned(),
    };
    attachments.validate()?;
    let raw_items = mission
        .get("items")
        .and_then(|x| x.as_array())
        .ok_or_else(|| i18n::tr!("be.mission_misc.io.qgc_missing_items"))?;
    if raw_items.is_empty() {
        return Err(i18n::tr!("be.mission_misc.io.qgc_no_items"));
    }
    if raw_items.len() > MAX_ITEMS {
        return Err(i18n::tr!(
            "be.mission_misc.io.qgc_too_many_items",
            "count" => raw_items.len(),
            "max" => MAX_ITEMS
        ));
    }

    // QGC 已生成的指令才是执行顺序。VisualTransectPoints 只描述可视路径，不能代替指令。
    let mut flat = Vec::with_capacity(raw_items.len());
    let mut expanded = 0;
    for (idx, raw) in raw_items.iter().enumerate() {
        if raw["type"] == "ComplexItem" {
            let kind = raw["complexItemType"].as_str().unwrap_or("");
            if !matches!(kind, "survey" | "CorridorScan") {
                return Err(i18n::tr!(
                    "be.mission_misc.io.qgc_unsupported_complex_item",
                    "idx" => idx,
                    "kind" => kind
                ));
            }
            let saved = raw["TransectStyleComplexItem"]["Items"]
                .as_array()
                .filter(|items| !items.is_empty())
                .ok_or_else(|| {
                    i18n::tr!(
                        "be.mission_misc.io.qgc_complex_missing_commands",
                        "idx" => idx
                    )
                })?;
            if saved.len() > MAX_ITEMS - flat.len() {
                return Err(i18n::tr!(
                    "be.mission_misc.io.qgc_expanded_too_many",
                    "max" => MAX_ITEMS
                ));
            }
            flat.extend(saved);
            expanded += 1;
        } else {
            if flat.len() == MAX_ITEMS {
                return Err(i18n::tr!(
                    "be.mission_misc.io.qgc_expanded_too_many",
                    "max" => MAX_ITEMS
                ));
            }
            flat.push(raw);
        }
    }

    let mut items: Vec<Waypoint> = Vec::with_capacity(flat.len());
    // QGC 的 doJumpId（1 基自定义编号）→ RGCS 本地草稿 seq（1 基，等于数组位置 + 1）
    let mut id_to_seq: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
    for (idx, raw) in flat.into_iter().enumerate() {
        let o = raw
            .as_object()
            .ok_or_else(|| i18n::tr!("be.mission_misc.io.qgc_item_not_object", "idx" => idx))?;
        if raw["type"] != "SimpleItem" {
            return Err(i18n::tr!(
                "be.mission_misc.io.qgc_expanded_not_simple",
                "index" => idx + 1
            ));
        }
        let command = json_int(
            o.get("command"),
            u64::from(u16::MAX),
            &format!("mission.items[{idx}].command"),
        )? as u16;
        let frame = json_int(
            o.get("frame"),
            u64::from(u8::MAX),
            &format!("mission.items[{idx}].frame"),
        )? as u8;
        let auto_continue = o
            .get("autoContinue")
            .and_then(|x| x.as_bool())
            .ok_or_else(|| {
                i18n::tr!(
                    "be.mission_misc.io.qgc_auto_continue_not_bool",
                    "idx" => idx
                )
            })?;
        let do_id = match o.get("doJumpId") {
            None => (idx + 1) as u32,
            Some(v) => {
                let n = v
                    .as_u64()
                    .filter(|n| *n >= 1 && *n <= u64::from(u32::MAX))
                    .ok_or_else(|| {
                        i18n::tr!(
                            "be.mission_misc.io.qgc_do_jump_id_invalid",
                            "idx" => idx
                        )
                    })?;
                n as u32
            }
        };
        if id_to_seq.insert(do_id, (idx + 1) as u32).is_some() {
            return Err(i18n::tr!(
                "be.mission_misc.io.qgc_do_jump_id_duplicate",
                "idx" => idx,
                "do_id" => do_id
            ));
        }
        let params = o
            .get("params")
            .and_then(|x| x.as_array())
            .ok_or_else(|| i18n::tr!("be.mission_misc.io.qgc_params_not_array", "idx" => idx))?;
        if params.len() != 7 {
            return Err(i18n::tr!(
                "be.mission_misc.io.qgc_params_count",
                "idx" => idx,
                "count" => params.len()
            ));
        }
        let mut vals = [0.0f64; 7];
        for (j, raw_p) in params.iter().enumerate() {
            if raw_p.is_null() {
                continue;
            }
            let n = raw_p.as_f64().filter(|n| n.is_finite()).ok_or_else(|| {
                i18n::tr!(
                    "be.mission_misc.io.qgc_param_not_finite",
                    "idx" => idx,
                    "j" => j
                )
            })?;
            vals[j] = n;
        }
        // QGC 用 null 表示未设置的 NaN。对需要坐标/高度的命令，缺失就是坏任务项，
        // 不能悄悄当 0 写出一个 (0,0) 航点。
        let needs_coords = matches!(command, 16 | 17 | 18 | 19 | 22 | 82 | 201);
        if needs_coords && (params[4].is_null() || params[5].is_null() || params[6].is_null()) {
            return Err(i18n::tr!(
                "be.mission_misc.io.qgc_coord_param_null",
                "idx" => idx,
                "command" => command
            ));
        }
        if params[4].is_null() != params[5].is_null() {
            return Err(i18n::tr!(
                "be.mission_misc.io.qgc_latlon_half_missing",
                "idx" => idx
            ));
        }
        let wp = Waypoint {
            seq: idx as u16,
            command,
            frame: file_frame_to_rgcs(frame),
            lat: vals[4],
            lon: vals[5],
            alt: vals[6],
            param1: vals[0] as f32,
            param2: vals[1] as f32,
            param3: vals[2] as f32,
            param4: vals[3] as f32,
            current: false,
            autocontinue: auto_continue,
        };
        items.push(wp);
    }

    // DO_JUMP 的 param1 在 QGC 里指向 doJumpId；RGCS 本地草稿 seq 从 1 开始。
    for w in items.iter_mut() {
        if w.command == 177 {
            let t = w.param1;
            if !t.is_finite() || t.fract() != 0.0 || t < 1.0 {
                return Err(i18n::tr!(
                    "be.mission_misc.io.qgc_do_jump_target_invalid",
                    "seq" => w.seq,
                    "target" => t
                ));
            }
            let target_id = t as u32;
            match id_to_seq.get(&target_id) {
                Some(&new_seq) => w.param1 = new_seq as f32,
                None => {
                    return Err(i18n::tr!(
                        "be.mission_misc.io.qgc_do_jump_target_missing",
                        "seq" => w.seq,
                        "target" => target_id
                    ));
                }
            }
        }
    }

    let items = normalize(items)?;
    let mut note = i18n::tr!("be.mission_misc.io.qgc_note_import", "count" => items.len());
    if expanded > 0 {
        note.push_str(&i18n::tr!(
            "be.mission_misc.io.qgc_note_expanded",
            "expanded" => expanded
        ));
    }
    if mission.contains_key("plannedHomePosition") {
        note.push_str(&i18n::tr!("be.mission_misc.io.qgc_note_home_preserved"));
    }
    if let Some(gf) = obj.get("geoFence").and_then(|x| x.as_object()) {
        let count = ["circles", "polygons"]
            .iter()
            .map(|k| gf.get(*k).and_then(|x| x.as_array()).map_or(0, Vec::len))
            .sum::<usize>();
        if count > 0 {
            note.push_str(&i18n::tr!(
                "be.mission_misc.io.qgc_note_fences_preserved",
                "count" => count
            ));
        }
    }
    if let Some(rp) = obj.get("rallyPoints").and_then(|x| x.as_object()) {
        let count = rp
            .get("points")
            .and_then(|x| x.as_array())
            .map_or(0, Vec::len);
        if count > 0 {
            note.push_str(&i18n::tr!(
                "be.mission_misc.io.qgc_note_rally_preserved",
                "count" => count
            ));
        }
    }
    Ok(MissionImport {
        items,
        note,
        qgc: Some(attachments),
    })
}

/// 导出 Mission Planner .waypoints（QGC WPL 110）。
///
/// 第一行是 index 0 的 home（current=1、frame=0、command=16），随后是任务项
/// index 1..N；坐标帧写成 MP/QGC 识别的 0/3/10。home 未知时用首个非零坐标
/// 任务项的位置占位（高度 0），由前端提示。
pub fn export_mp_waypoints(
    items: &[Waypoint],
    home: Option<(f64, f64, f64)>,
) -> Result<String, String> {
    let items = checked_items_for_export(items, "Mission Planner .waypoints")?;
    let (hlat, hlon, halt) = home_for_file(&items, home)?;
    let mut out = String::with_capacity(64 + items.len() * 96);
    out.push_str("QGC WPL 110\n");
    out.push_str(&format!(
        "0\t1\t0\t16\t0\t0\t0\t0\t{hlat}\t{hlon}\t{halt}\t1\n"
    ));
    for (i, w) in items.iter().enumerate() {
        out.push_str(&format!(
            "{}\t0\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            i + 1,
            rgcs_frame_to_file(w.frame),
            w.command,
            w.param1,
            w.param2,
            w.param3,
            w.param4,
            w.lat,
            w.lon,
            w.alt,
            if w.autocontinue { 1 } else { 0 }
        ));
    }
    Ok(out)
}

/// 解析 Mission Planner .waypoints（QGC WPL 110）。
///
/// 第一行必须是 index=0/current=1/command=16 的 home，会跳过不进入草稿；
/// 任务项按 index 连续校验并重编为 0..N-1。12 列依次是：
/// index current frame command p1 p2 p3 p4 lat lon alt autocontinue。
pub fn import_mp_waypoints(text: &str) -> Result<MissionImport, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rows: Vec<(usize, &str)> = text
        .lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let t = line.trim();
            (!t.is_empty() && !t.starts_with('#')).then_some((i + 1, t))
        })
        .collect();
    let Some((_header_line, header)) = rows.first().copied() else {
        return Err(i18n::tr!("be.mission_misc.io.mp_file_empty"));
    };
    if header != "QGC WPL 110" {
        return Err(i18n::tr!(
            "be.mission_misc.io.mp_unsupported_header",
            "header" => header
        ));
    }
    if rows.len() - 1 > MAX_ITEMS + 1 {
        return Err(i18n::tr!(
            "be.mission_misc.io.mp_too_many",
            "max" => MAX_ITEMS
        ));
    }
    let mut items: Vec<Waypoint> = Vec::new();
    let mut expected_index: u64 = 0;
    for &(line_no, line) in rows.iter().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() != 12 {
            return Err(i18n::tr!(
                "be.mission_misc.io.mp_row_columns",
                "line" => line_no,
                "count" => cols.len()
            ));
        }
        let bad = |what: &str, val: &str| {
            i18n::tr!(
                "be.mission_misc.io.mp_field_invalid",
                "line" => line_no,
                "field" => what,
                "value" => val
            )
        };
        let index: u64 = cols[0].parse().map_err(|_| bad("index", cols[0]))?;
        if expected_index != 0 && index != expected_index {
            return Err(i18n::tr!(
                "be.mission_misc.io.mp_index_expected",
                "line" => line_no,
                "expected" => expected_index,
                "index" => index
            ));
        }
        let current = match cols[1] {
            "0" => false,
            "1" => true,
            other => {
                return Err(bad(
                    &i18n::tr!("be.mission_misc.io.mp_field_current_invalid"),
                    other,
                ));
            }
        };
        let frame: u8 = cols[2].parse().map_err(|_| bad("frame", cols[2]))?;
        let command: u16 = cols[3].parse().map_err(|_| bad("command", cols[3]))?;
        let mut p = [0f32; 4];
        for (j, raw) in cols[4..8].iter().enumerate() {
            let v: f64 = raw.parse().map_err(|_| bad("param", raw))?;
            let v = v as f32;
            if !v.is_finite() {
                return Err(bad(
                    &i18n::tr!("be.mission_misc.io.mp_field_param_not_finite"),
                    raw,
                ));
            }
            p[j] = v;
        }
        let lat: f64 = cols[8].parse().map_err(|_| bad("lat", cols[8]))?;
        let lon: f64 = cols[9].parse().map_err(|_| bad("lon", cols[9]))?;
        let alt: f64 = cols[10].parse().map_err(|_| bad("alt", cols[10]))?;
        let auto_continue = match cols[11] {
            "0" => false,
            "1" => true,
            other => {
                return Err(bad(
                    &i18n::tr!("be.mission_misc.io.mp_field_autocontinue_invalid"),
                    other,
                ));
            }
        };
        if !lat.is_finite() || !(-90.0..=90.0).contains(&lat) {
            return Err(bad(
                &i18n::tr!("be.mission_misc.io.mp_field_lat_range"),
                cols[8],
            ));
        }
        if !lon.is_finite() || !(-180.0..=180.0).contains(&lon) {
            return Err(bad(
                &i18n::tr!("be.mission_misc.io.mp_field_lon_range"),
                cols[9],
            ));
        }
        if !alt.is_finite() {
            return Err(bad(
                &i18n::tr!("be.mission_misc.io.mp_field_alt_finite"),
                cols[10],
            ));
        }
        if expected_index == 0 {
            if index != 0 || !current || command != 16 {
                return Err(i18n::tr!(
                    "be.mission_misc.io.mp_missing_home_row",
                    "line" => line_no
                ));
            }
            expected_index += 1;
            continue;
        }
        items.push(Waypoint {
            seq: (expected_index - 1) as u16,
            command,
            frame: file_frame_to_rgcs(frame),
            lat,
            lon,
            alt,
            param1: p[0],
            param2: p[1],
            param3: p[2],
            param4: p[3],
            current,
            autocontinue: auto_continue,
        });
        expected_index += 1;
    }
    if items.is_empty() {
        return Err(i18n::tr!("be.mission_misc.io.mp_no_items"));
    }
    // MP 的 index 与 RGCS 本地草稿 seq 一样从 1 开始对应第一条任务项；
    // 检查回跳目标，避免导入一个指向 home/越界的任务。
    let n = items.len() as f32;
    for w in &items {
        if w.command == 177 {
            let t = w.param1;
            if !t.is_finite() || t.fract() != 0.0 || t < 1.0 || t > n {
                return Err(i18n::tr!(
                    "be.mission_misc.io.mp_do_jump_invalid",
                    "index" => w.seq + 1,
                    "target" => t,
                    "max" => items.len()
                ));
            }
        }
    }
    let items = normalize(items)?;
    Ok(MissionImport {
        items,
        note: i18n::tr!("be.mission_misc.io.mp_note_import"),
        qgc: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn json_roundtrip_keeps_actions_and_params() {
        let mut a = wp(0, 16, 47.0, 8.0, 50.0);
        a.param1 = 3.0;
        a.param2 = 2.0;
        let b = wp(1, 93, 0.0, 0.0, 0.0); // 延时动作，没有坐标
        let text = export_json(&[a.clone(), b.clone()]).unwrap();
        let back = import_json(&text).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].command, 16);
        assert_eq!(back[0].param1, 3.0);
        assert_eq!(back[1].command, 93);
        assert_eq!(back[1].seq, 1);
    }

    #[test]
    fn json_rejects_wrong_format_and_version() {
        let bad = r#"{"format":"other","version":1,"items":[]}"#;
        assert!(import_json(bad).is_err());
        let bad = r#"{"format":"rgcs-mission","version":99,"items":[]}"#;
        assert!(import_json(bad).is_err());
    }

    #[test]
    fn json_rejects_out_of_range_and_non_finite() {
        let text = r#"{"format":"rgcs-mission","version":1,"items":[
            {"seq":0,"command":16,"frame":6,"lat":91,"lon":0,"alt":0,
             "param1":0,"param2":0,"param3":0,"param4":0,
             "current":false,"autocontinue":true}
        ]}"#;
        assert!(import_json(text).is_err());
    }

    #[test]
    fn kml_export_skips_actions_without_position() {
        let text = export_kml(&[wp(0, 16, 47.0, 8.0, 50.0), wp(1, 93, 0.0, 0.0, 0.0)]).unwrap();
        assert_eq!(
            text.matches("<Placemark>").count(),
            2,
            "one waypoint + one route"
        );
        assert_eq!(text.matches("<Point>").count(), 1);
        assert!(text.contains("8.0000000,47.0000000,50.0"));
        assert!(!text.contains("0.0000000,0.0000000,0.0</coordinates>"));
    }

    #[test]
    fn kml_export_without_positions_is_an_error_not_empty_file() {
        assert!(export_kml(&[wp(0, 93, 0.0, 0.0, 0.0)]).is_err());
    }

    #[test]
    fn kml_import_uses_placemarks_and_ignores_linestring() {
        let text = r#"<?xml version="1.0"?>
        <kml xmlns="http://www.opengis.net/kml/2.2"><Document>
          <Placemark><Point><coordinates>8.0,47.0,50</coordinates></Point></Placemark>
          <Placemark><Point><coordinates>8.001,47.001,60</coordinates></Point></Placemark>
          <Placemark><LineString><coordinates>8.0,47.0,50 8.001,47.001,60</coordinates></LineString></Placemark>
        </Document></kml>"#;
        let out = import_kml(text).unwrap();
        assert_eq!(
            out.items.len(),
            2,
            "points take precedence; LineString must not be counted again"
        );
        assert!((out.items[1].lat - 47.001).abs() < 1e-9);
        assert_eq!(out.items[0].seq, 0);
        assert_eq!(out.items[0].command, 16);
        assert!(
            out.note
                .contains(&i18n::tr!("be.mission_misc.io.kml_note_linestring_ignored"))
        );
    }

    #[test]
    fn kml_import_falls_back_to_linestring() {
        let text = r#"<kml><Document><Placemark><LineString>
          <coordinates>
            8.0,47.0,50
            8.001,47.001,60
          </coordinates>
        </LineString></Placemark></Document></kml>"#;
        let out = import_kml(text).unwrap();
        assert_eq!(out.items.len(), 2);
        assert_eq!(out.items[1].alt, 60.0);
    }

    #[test]
    fn kml_import_handles_namespace_prefix_and_bad_tuples() {
        let text = r#"<kml:Document><kml:Placemark><kml:Point>
          <kml:coordinates>8.0,47.0,50 999,0,0 bad 8.1,47.1</kml:coordinates>
        </kml:Point></kml:Placemark></kml:Document>"#;
        let out = import_kml(text).unwrap();
        assert_eq!(
            out.items.len(),
            2,
            "one out-of-range tuple and one malformed tuple are skipped"
        );
        assert_eq!(out.skipped, 2);
        assert_eq!(out.items[1].alt, 0.0, "missing altitude defaults to 0");
    }

    #[test]
    fn kml_import_rejects_empty() {
        assert!(import_kml("<kml><Document></Document></kml>").is_err());
    }

    #[test]
    fn normalize_rejects_too_many_items() {
        let items: Vec<Waypoint> = (0..=MAX_ITEMS)
            .map(|i| wp(i as u16, 16, 47.0, 8.0, 50.0))
            .collect();
        assert!(normalize(items).is_err());
    }

    #[test]
    fn kml_import_accepts_exactly_max_items_with_contiguous_seq() {
        let mut text = String::from("<kml><Document>");
        for i in 0..MAX_ITEMS {
            let lon = 8.0 + (i % 1000) as f64 * 1e-5;
            let lat = 47.0 + (i / 1000) as f64 * 1e-5;
            text.push_str(&format!(
                "<Placemark><Point><coordinates>{lon:.7},{lat:.7},50</coordinates></Point></Placemark>"
            ));
        }
        text.push_str("</Document></kml>");
        let out = import_kml(&text).expect("exactly MAX_ITEMS points should succeed");
        assert_eq!(out.items.len(), MAX_ITEMS);
        for (i, w) in out.items.iter().enumerate() {
            assert_eq!(
                w.seq, i as u16,
                "seq should be numbered contiguously from 0 without wrapping"
            );
            assert_eq!(w.command, 16);
            assert!(w.lat.is_finite() && (-90.0..=90.0).contains(&w.lat));
            assert!(w.lon.is_finite() && (-180.0..=180.0).contains(&w.lon));
        }
        assert_eq!(out.items[0].seq, 0);
        assert_eq!(out.items[MAX_ITEMS - 1].seq, (MAX_ITEMS - 1) as u16);
    }

    #[test]
    fn kml_import_rejects_more_than_max_items() {
        let mut text = String::from("<kml><Document>");
        for _ in 0..=MAX_ITEMS {
            text.push_str(
                "<Placemark><Point><coordinates>8.0,47.0,50</coordinates></Point></Placemark>",
            );
        }
        text.push_str("</Document></kml>");
        let err = import_kml(&text).expect_err("exceeding the limit must fail");
        assert!(err.contains(&MAX_ITEMS.to_string()), "{err}");
        assert!(err.contains(&(MAX_ITEMS + 1).to_string()), "{err}");
    }

    #[test]
    fn kml_export_import_roundtrip_at_max_items() {
        // 自己导出的文件包含「点 + 一条重复的 LineString」，各列表分别计上限，
        // 恰好 10000 个航点仍应能读回，且只取 Placemark 点。
        let items: Vec<Waypoint> = (0..MAX_ITEMS)
            .map(|i| {
                let lon = 8.0 + (i % 1000) as f64 * 1e-5;
                let lat = 47.0 + (i / 1000) as f64 * 1e-5;
                wp(i as u16, 16, lat, lon, 50.0)
            })
            .collect();
        let kml = export_kml(&items).unwrap();
        let out =
            import_kml(&kml).expect("export then import of MAX_ITEMS waypoints should succeed");
        assert_eq!(out.items.len(), MAX_ITEMS);
        for (i, w) in out.items.iter().enumerate() {
            assert_eq!(w.seq, i as u16, "seq is contiguous and does not wrap");
        }
        assert!(
            out.note
                .contains(&i18n::tr!("be.mission_misc.io.kml_note_linestring_ignored")),
            "{}",
            out.note
        );
    }

    #[test]
    fn kml_import_ignores_polygon_linearring_and_unknown_containers() {
        let polygon_only = r#"<kml><Document><Placemark><Polygon>
          <outerBoundaryIs><LinearRing>
            <coordinates>8.0,47.0,0 8.1,47.0,0 8.1,47.1,0 8.0,47.0,0</coordinates>
          </LinearRing></outerBoundaryIs>
        </Polygon></Placemark></Document></kml>"#;
        assert!(
            import_kml(polygon_only).is_err(),
            "Polygon must not be imported as waypoints"
        );

        let unknown_only = r#"<kml><Document><Placemark><Unknown>
          <coordinates>8.0,47.0,0</coordinates>
        </Unknown></Placemark></Document></kml>"#;
        assert!(
            import_kml(unknown_only).is_err(),
            "coordinates inside an unknown container must not be imported as waypoints"
        );

        // 同一次导入里有合法 LineString 时，Polygon / LinearRing / 未知容器
        // 里的坐标既不能进 points，也不能混进 line。
        let mixed = r#"<kml><Document>
          <Placemark><Polygon><outerBoundaryIs><LinearRing>
            <coordinates>1.0,1.0,0 2.0,2.0,0</coordinates>
          </LinearRing></outerBoundaryIs></Polygon></Placemark>
          <Placemark><Unknown><coordinates>3.0,3.0,0</coordinates></Unknown></Placemark>
          <Placemark><LinearRing><coordinates>4.0,4.0,0</coordinates></LinearRing></Placemark>
          <Placemark><LineString><coordinates>10.0,49.0,10 10.1,49.1,20</coordinates></LineString></Placemark>
        </Document></kml>"#;
        let out = import_kml(mixed).unwrap();
        assert_eq!(
            out.items.len(),
            2,
            "only the two LineString points should be read"
        );
        assert!((out.items[0].lon - 10.0).abs() < 1e-9);
        assert!((out.items[0].lat - 49.0).abs() < 1e-9);
        assert!((out.items[1].lon - 10.1).abs() < 1e-9);
        assert!((out.items[1].lat - 49.1).abs() < 1e-9);
        assert_eq!(out.items[1].alt, 20.0);
        assert!(out.note.contains("LineString"), "{}", out.note);

        // 同一个 Placemark 里 Point 后面的 Polygon 不能因为「曾经在 Point 内」被误收。
        let point_then_polygon = r#"<kml><Document><Placemark>
          <Point><coordinates>9.0,48.0,100</coordinates></Point>
          <Polygon><outerBoundaryIs><LinearRing>
            <coordinates>1.0,1.0,0 2.0,2.0,0</coordinates>
          </LinearRing></outerBoundaryIs></Polygon>
        </Placemark></Document></kml>"#;
        let out = import_kml(point_then_polygon).unwrap();
        assert_eq!(
            out.items.len(),
            1,
            "Polygon must not be mixed into Placemark points"
        );
        assert!((out.items[0].lon - 9.0).abs() < 1e-9);
        assert!((out.items[0].lat - 48.0).abs() < 1e-9);
        assert_eq!(out.items[0].alt, 100.0);
    }

    #[test]
    fn kml_import_still_supports_gx_track() {
        let text = r#"<kml xmlns:gx="http://www.google.com/kml/ext/2.2"><Document><Placemark>
          <gx:Track>
            <when>2024-01-01T00:00:00Z</when>
            <gx:coord>8.0 47.0 50</gx:coord>
            <gx:coord>8.001 47.001 60</gx:coord>
          </gx:Track>
        </Placemark></Document></kml>"#;
        let out = import_kml(text).unwrap();
        assert_eq!(out.items.len(), 2);
        assert!((out.items[0].lon - 8.0).abs() < 1e-9);
        assert!((out.items[0].lat - 47.0).abs() < 1e-9);
        assert_eq!(out.items[0].alt, 50.0);
        assert!((out.items[1].lon - 8.001).abs() < 1e-9);
        assert!((out.items[1].lat - 47.001).abs() < 1e-9);
        assert_eq!(out.items[1].alt, 60.0);
        assert_eq!(out.items[1].seq, 1);
        assert!(out.note.contains("gx:Track"), "{}", out.note);
    }

    // -----------------------------------------------------------------------
    // QGC .plan / Mission Planner .waypoints
    // -----------------------------------------------------------------------

    fn qgc_plan(items: Vec<serde_json::Value>) -> String {
        serde_json::json!({
            "fileType": "Plan",
            "version": 1,
            "groundStation": "QGroundControl",
            "mission": {
                "version": 2,
                "firmwareType": 12,
                "vehicleType": 2,
                "cruiseSpeed": 15,
                "hoverSpeed": 5,
                "globalPlanAltitudeMode": 1,
                "plannedHomePosition": [47.39, 8.54, 488.0],
                "items": items,
            },
            "geoFence": { "circles": [], "polygons": [], "version": 2 },
            "rallyPoints": { "points": [], "version": 2 },
        })
        .to_string()
    }

    #[test]
    fn qgc_export_uses_simple_items_seven_params_and_plain_frames() {
        let mut a = wp(0, 16, 47.3977419, 8.5455939, 50.0);
        a.param1 = 3.5;
        a.param2 = 2.0;
        let mut b = wp(1, 178, 0.0, 0.0, 0.0);
        b.frame = 2;
        b.param1 = 1.0;
        b.param2 = 12.5;
        b.autocontinue = false;
        let text = export_qgc_plan(&[a, b], Some((47.39, 8.54, 488.0))).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["fileType"], "Plan");
        assert_eq!(v["version"], 1);
        assert_eq!(v["mission"]["version"], 2);
        assert_eq!(v["mission"]["plannedHomePosition"][2], 488.0);
        let items = v["mission"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["type"], "SimpleItem");
        assert_eq!(items[0]["frame"], 3, "frame 6 must map to 3 as QGC expects");
        assert_eq!(items[0]["command"], 16);
        assert_eq!(items[0]["doJumpId"], 1);
        let p = items[0]["params"].as_array().unwrap();
        assert_eq!(p.len(), 7);
        assert_eq!(p[0], 3.5);
        assert_eq!(p[4], 47.3977419);
        assert_eq!(p[5], 8.5455939);
        assert_eq!(p[6], 50.0);
        assert_eq!(items[1]["autoContinue"], false);
        assert_eq!(
            items[1]["frame"], 2,
            "MISSION frame for a coordinate-less action stays 2"
        );
        assert_eq!(items[1]["params"][1], 12.5);
        assert_eq!(items[1]["params"][4], 0.0);
    }

    #[test]
    fn qgc_roundtrip_preserves_actions_params_and_frames() {
        let mut takeoff = wp(0, 22, 47.0, 8.0, 30.0);
        takeoff.param1 = 15.0;
        let mut hop = wp(1, 16, 47.1, 8.1, 50.25);
        hop.param1 = 2.5;
        hop.param2 = 3.0;
        let mut delay = wp(2, 93, 0.0, 0.0, 0.0);
        delay.frame = 2;
        delay.param1 = 5.5;
        let mut jump = wp(3, 177, 0.0, 0.0, 0.0);
        jump.frame = 2;
        jump.param1 = 2.0;
        jump.param2 = 3.0;
        let text = export_qgc_plan(&[takeoff, hop, delay, jump], None).unwrap();
        let back = import_qgc_plan(&text).unwrap();
        assert_eq!(back.items.len(), 4);
        for (i, w) in back.items.iter().enumerate() {
            assert_eq!(w.seq, i as u16);
        }
        assert_eq!(back.items[0].command, 22);
        assert_eq!(back.items[0].frame, 6);
        assert_eq!(back.items[1].command, 16);
        assert_eq!(back.items[1].frame, 6);
        assert_eq!(back.items[1].param1, 2.5);
        assert_eq!(back.items[1].param2, 3.0);
        assert_eq!(back.items[1].lat, 47.1);
        assert_eq!(back.items[1].alt, 50.25);
        assert_eq!(back.items[2].command, 93);
        assert_eq!(back.items[2].frame, 2);
        assert_eq!(back.items[2].param1, 5.5);
        assert_eq!(back.items[3].command, 177);
        assert_eq!(back.items[3].param1, 2.0);
        assert_eq!(back.items[3].param2, 3.0);
        assert!(
            back.note
                .contains(&i18n::tr!("be.mission_misc.io.qgc_note_import", "count" => 4)),
            "{}",
            back.note
        );
    }

    #[test]
    fn qgc_import_accepts_reference_sample_with_altitude_metadata() {
        // 结构与 QGC master SimpleMissionItem::save / MissionItem::save 一致：
        // params 固定 7 项，坐标在 params[4..7]，Altitude* 是可选 UI 元数据。
        let text = r#"{
          "fileType":"Plan","version":1,"groundStation":"QGroundControl",
          "mission":{
            "version":2,"firmwareType":12,"vehicleType":20,
            "cruiseSpeed":15,"hoverSpeed":5,"globalPlanAltitudeMode":1,
            "plannedHomePosition":[47.3977508,8.5456074,488.145],
            "items":[
              {"AMSLAltAboveTerrain":null,"Altitude":30,"AltitudeMode":1,
               "autoContinue":true,"command":84,"doJumpId":1,"frame":3,
               "params":[0,0,0,null,47.39712597967924,8.545720879548579,30],"type":"SimpleItem"},
              {"type":"SimpleItem","frame":3,"command":16,"autoContinue":true,"doJumpId":2,
               "params":[5.0,null,0,null,47.392,8.54578066404548,30]}
            ]
          },
          "geoFence":{"circles":[],"polygons":[],"version":2},
          "rallyPoints":{"points":[],"version":2}
        }"#;
        let out = import_qgc_plan(text).unwrap();
        assert_eq!(out.items.len(), 2);
        assert_eq!(out.items[0].command, 84);
        assert_eq!(out.items[0].frame, 6);
        assert_eq!(out.items[0].param4, 0.0, "null parameters default to 0");
        assert!((out.items[0].lat - 47.39712597967924).abs() < 1e-12);
        assert!((out.items[0].lon - 8.545720879548579).abs() < 1e-12);
        assert_eq!(out.items[0].alt, 30.0);
        assert_eq!(out.items[1].command, 16);
        assert_eq!(out.items[1].param1, 5.0);
        assert_eq!(out.items[1].lat, 47.392);
        assert_eq!(out.items[1].seq, 1);
        assert_eq!(
            out.qgc.unwrap().planned_home_position,
            Some([47.3977508, 8.5456074, 488.145])
        );
    }

    #[test]
    fn qgc_import_maps_custom_do_jump_ids_to_local_seq() {
        let text = qgc_plan(vec![
            serde_json::json!({"type":"SimpleItem","doJumpId":10,"command":177,"frame":2,
                "autoContinue":true,"params":[20,3,0,0,0,0,0]}),
            serde_json::json!({"type":"SimpleItem","doJumpId":20,"command":16,"frame":3,
                "autoContinue":true,"params":[0,0,0,0,47.0,8.0,50.0]}),
        ]);
        let out = import_qgc_plan(&text).unwrap();
        assert_eq!(out.items.len(), 2);
        assert_eq!(out.items[0].command, 177);
        assert_eq!(
            out.items[0].param1, 2.0,
            "doJumpId 20 -> local seq 2 of the second task"
        );
        assert_eq!(out.items[1].seq, 1);
    }

    #[test]
    fn qgc_roundtrip_keeps_planned_home_fences_and_rallies() {
        let mut v: serde_json::Value = serde_json::from_str(&qgc_plan(vec![
            serde_json::json!({"type":"SimpleItem","command":16,"frame":3,"autoContinue":true,
                "params":[0,0,0,0,47.0,8.0,50.0]}),
        ]))
        .unwrap();
        v["geoFence"]["circles"] = serde_json::json!([{"version":2,"circle":{"center":[47.0,8.0],"radius":100},"inclusion":false}]);
        v["geoFence"]["polygons"] = serde_json::json!([{"version":2,"polygon":[[47.0,8.0],[47.1,8.0],[47.0,8.1]],"inclusion":true}]);
        v["rallyPoints"]["points"] = serde_json::json!([
            {"coordinate":[47.0,8.0,48.5],"frame":3},
            {"coordinate":[47.1,8.1,512.25],"frame":0}
        ]);
        let out = import_qgc_plan(&v.to_string()).unwrap();
        assert!(
            out.note.contains(&i18n::tr!(
                "be.mission_misc.io.qgc_note_fences_preserved",
                "count" => 2
            )),
            "{}",
            out.note
        );
        assert!(
            out.note.contains(&i18n::tr!(
                "be.mission_misc.io.qgc_note_rally_preserved",
                "count" => 2
            )),
            "{}",
            out.note
        );
        let text = export_qgc_project(&out.items, Some((1.0, 2.0, 3.0)), out.qgc.as_ref()).unwrap();
        let exported: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            exported["mission"]["plannedHomePosition"],
            v["mission"]["plannedHomePosition"]
        );
        assert_eq!(exported["geoFence"], v["geoFence"]);
        assert_eq!(exported["rallyPoints"], v["rallyPoints"]);
        assert_eq!(import_qgc_plan(&text).unwrap().qgc, out.qgc);
    }

    #[test]
    fn qgc_expands_saved_survey_and_corridor_commands() {
        use serde_json::json;
        let wp = json!({"type":"SimpleItem","doJumpId":10,"command":16,"frame":3,
            "autoContinue":true,"params":[0,0,0,null,47,8,50]});
        let trigger = json!({"type":"SimpleItem","doJumpId":11,"command":206,"frame":2,
            "autoContinue":true,"params":[20,0,1,0,0,0,0]});
        let jump = json!({"type":"SimpleItem","doJumpId":12,"command":177,"frame":2,
            "autoContinue":true,"params":[10,2,0,0,0,0,0]});
        for (kind, version) in [("survey", 5), ("CorridorScan", 2)] {
            let mut group = json!({"type":"ComplexItem","complexItemType":kind,"version":version,
                "TransectStyleComplexItem":{"version":1,"Items":[wp,trigger]}});
            let plan = qgc_plan(vec![group.clone(), jump.clone()]);
            let result = import_qgc_plan(&plan).unwrap();
            assert_eq!(result.items.len(), 3);
            assert_eq!(result.items[1].command, 206);
            assert_eq!(result.items[1].param1, 20.);
            assert_eq!(result.items[2].param1, 1.);
            assert!(result.note.contains(&i18n::tr!(
                "be.mission_misc.io.qgc_note_expanded",
                "expanded" => 1
            )));
            for bad in [
                json!([]),
                json!([wp, wp]),
                json!([{"type":"ComplexItem"}]),
                json!([null]),
            ] {
                group["TransectStyleComplexItem"]["Items"] = bad;
                assert!(import_qgc_plan(&qgc_plan(vec![group.clone()])).is_err());
            }
        }
    }

    #[test]
    fn qgc_import_rejects_complex_and_bad_schemas() {
        let complex = qgc_plan(vec![serde_json::json!({
            "type":"ComplexItem","complexItemType":"survey","version":3
        })]);
        let err = import_qgc_plan(&complex).unwrap_err();
        assert!(err.contains("ComplexItem"), "{err}");

        let mut wrong_type: serde_json::Value = serde_json::from_str(&qgc_plan(vec![])).unwrap();
        wrong_type["fileType"] = serde_json::json!("Waypoints");
        assert!(import_qgc_plan(&wrong_type.to_string()).is_err());

        let mut wrong_ver: serde_json::Value = serde_json::from_str(&qgc_plan(vec![])).unwrap();
        wrong_ver["mission"]["version"] = serde_json::json!(3);
        assert!(import_qgc_plan(&wrong_ver.to_string()).is_err());

        let short_params = qgc_plan(vec![serde_json::json!({
            "type":"SimpleItem","command":16,"frame":3,"autoContinue":true,
            "params":[0,0,0,0,47.0,8.0]
        })]);
        assert!(
            import_qgc_plan(&short_params)
                .unwrap_err()
                .contains(&i18n::tr!(
                    "be.mission_misc.io.qgc_params_count",
                    "idx" => 0,
                    "count" => 6
                ))
        );

        let null_coord = qgc_plan(vec![serde_json::json!({
            "type":"SimpleItem","command":16,"frame":3,"autoContinue":true,
            "params":[0,0,0,0,null,8.0,50.0]
        })]);
        let err = import_qgc_plan(&null_coord).unwrap_err();
        assert!(err.contains("null"), "{err}");

        let bad_jump = qgc_plan(vec![serde_json::json!({
            "type":"SimpleItem","command":177,"frame":2,"autoContinue":true,
            "params":[9,0,0,0,0,0,0]
        })]);
        assert!(import_qgc_plan(&bad_jump).unwrap_err().contains(&i18n::tr!(
            "be.mission_misc.io.qgc_do_jump_target_missing",
            "seq" => 0,
            "target" => 9
        )));

        let empty = qgc_plan(vec![]);
        assert!(import_qgc_plan(&empty).is_err());
    }

    #[test]
    fn mp_export_writes_home_header_and_plain_frame_rows() {
        let mut a = wp(0, 16, 47.3977419, 8.5455939, 50.0);
        a.param1 = 3.5;
        a.autocontinue = false;
        let mut b = wp(1, 178, 0.0, 0.0, 0.0);
        b.frame = 2;
        b.param1 = 1.0;
        b.param2 = 12.5;
        let out = export_mp_waypoints(&[a, b], Some((47.39, 8.54, 488.0))).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 4, "header + home + 2 mission items");
        assert_eq!(lines[0], "QGC WPL 110");
        let home: Vec<&str> = lines[1].split('\t').collect();
        assert_eq!(home.len(), 12);
        assert_eq!(&home[..5], ["0", "1", "0", "16", "0"]);
        assert_eq!(&home[8..], ["47.39", "8.54", "488", "1"]);
        let row: Vec<&str> = lines[2].split('\t').collect();
        assert_eq!(row.len(), 12);
        assert_eq!(&row[..4], ["1", "0", "3", "16"]);
        assert_eq!(row[4], "3.5");
        assert_eq!(row[8], "47.3977419");
        assert_eq!(row[9], "8.5455939");
        assert_eq!(row[10], "50");
        assert_eq!(row[11], "0");
        let action: Vec<&str> = lines[3].split('\t').collect();
        assert_eq!(&action[..4], ["2", "0", "2", "178"]);
        assert_eq!(action[2], "2", "MISSION frame stays 2");
        assert_eq!(action[5], "12.5");
    }

    #[test]
    fn mp_roundtrip_preserves_items_and_skips_home_row() {
        let takeoff = wp(0, 22, 47.0, 8.0, 30.0);
        let mut hop = wp(1, 16, 47.1, 8.1, 50.25);
        hop.param1 = 2.5;
        hop.param2 = 3.0;
        let mut jump = wp(2, 177, 0.0, 0.0, 0.0);
        jump.frame = 2;
        jump.param1 = 1.0;
        jump.param2 = 3.0;
        let mut speed = wp(3, 178, 0.0, 0.0, 0.0);
        speed.frame = 2;
        speed.param1 = 1.0;
        speed.param2 = 12.5;
        speed.autocontinue = false;
        let out =
            export_mp_waypoints(&[takeoff, hop, jump, speed], Some((47.39, 8.54, 488.0))).unwrap();
        let back = import_mp_waypoints(&out).unwrap();
        assert_eq!(back.items.len(), 4, "the home row does not enter the draft");
        for (i, w) in back.items.iter().enumerate() {
            assert_eq!(w.seq, i as u16);
        }
        assert_eq!(back.items[0].command, 22);
        assert_eq!(back.items[0].frame, 6);
        assert_eq!(back.items[1].command, 16);
        assert_eq!(back.items[1].frame, 6);
        assert_eq!(back.items[1].param1, 2.5);
        assert_eq!(back.items[1].param2, 3.0);
        assert_eq!(back.items[1].lat, 47.1);
        assert_eq!(back.items[1].alt, 50.25);
        assert_eq!(back.items[2].command, 177);
        assert_eq!(back.items[2].param1, 1.0);
        assert_eq!(back.items[2].param2, 3.0);
        assert_eq!(back.items[3].command, 178);
        assert_eq!(back.items[3].frame, 2);
        assert_eq!(back.items[3].param2, 12.5);
        assert!(!back.items[3].autocontinue);
        assert!(
            back.note
                .contains(&i18n::tr!("be.mission_misc.io.mp_note_import")),
            "{}",
            back.note
        );
    }

    #[test]
    fn mp_export_without_home_uses_first_nonzero_item_at_zero_alt() {
        let out = export_mp_waypoints(&[wp(0, 16, 47.0, 8.0, 50.0)], None).unwrap();
        let home: Vec<&str> = out.lines().nth(1).unwrap().split('\t').collect();
        assert_eq!(home[8], "47");
        assert_eq!(home[9], "8");
        assert_eq!(
            home[10], "0",
            "relative altitude must not masquerade as AMSL; write 0 as the placeholder"
        );
    }

    #[test]
    fn mp_import_rejects_malformed_files() {
        let ok_home = "QGC WPL 110\n0\t1\t0\t16\t0\t0\t0\t0\t47.0\t8.0\t488.0\t1\n";
        assert!(
            import_mp_waypoints("QGC WPL 120\n")
                .unwrap_err()
                .contains("QGC WPL 110")
        );
        assert!(
            import_mp_waypoints(ok_home)
                .unwrap_err()
                .contains(&i18n::tr!("be.mission_misc.io.mp_no_items"))
        );
        let short = format!("{ok_home}1\t0\t3\t16\t0\t0\t0\t0\t47.1\t8.1\t50\t\n");
        assert!(
            import_mp_waypoints(&short)
                .unwrap_err()
                .contains(&i18n::tr!(
                    "be.mission_misc.io.mp_row_columns",
                    "line" => 3,
                    "count" => 11
                ))
        );
        let no_home = "QGC WPL 110\n1\t0\t3\t16\t0\t0\t0\t0\t47.1\t8.1\t50.0\t1\n";
        assert!(
            import_mp_waypoints(no_home)
                .unwrap_err()
                .contains(&i18n::tr!(
                    "be.mission_misc.io.mp_missing_home_row",
                    "line" => 2
                ))
        );
        let gap = format!("{ok_home}2\t0\t3\t16\t0\t0\t0\t0\t47.1\t8.1\t50.0\t1\n");
        assert!(import_mp_waypoints(&gap).unwrap_err().contains("index"));
        let bad_lat = format!("{ok_home}1\t0\t3\t16\t0\t0\t0\t0\t91.0\t8.1\t50.0\t1\n");
        assert!(import_mp_waypoints(&bad_lat).unwrap_err().contains("lat"));
        let nan = format!("{ok_home}1\t0\t3\t16\tNaN\t0\t0\t0\t47.1\t8.1\t50.0\t1\n");
        assert!(import_mp_waypoints(&nan).unwrap_err().contains("param"));
        let jump_zero = format!(
            "{ok_home}1\t0\t2\t177\t0\t0\t0\t0\t0\t0\t0\t1\n2\t0\t3\t16\t0\t0\t0\t0\t47.1\t8.1\t50.0\t1\n"
        );
        let err = import_mp_waypoints(&jump_zero).unwrap_err();
        assert!(err.contains("DO_JUMP"), "{err}");
        let jump_far = format!(
            "{ok_home}1\t0\t2\t177\t9\t0\t0\t0\t0\t0\t0\t1\n2\t0\t3\t16\t0\t0\t0\t0\t47.1\t8.1\t50.0\t1\n"
        );
        assert!(
            import_mp_waypoints(&jump_far)
                .unwrap_err()
                .contains("DO_JUMP")
        );
    }

    #[test]
    fn external_exports_reject_empty_and_invalid_items() {
        assert!(export_qgc_plan(&[], None).is_err());
        assert!(export_mp_waypoints(&[], None).is_err());
        let bad = wp(0, 16, 91.0, 0.0, 50.0);
        assert!(export_qgc_plan(std::slice::from_ref(&bad), None).is_err());
        assert!(export_mp_waypoints(&[bad], None).is_err());
        let normal = wp(0, 16, 47.0, 8.0, 50.0);
        assert!(export_qgc_plan(std::slice::from_ref(&normal), Some((91.0, 8.0, 0.0))).is_err());
        assert!(export_mp_waypoints(&[normal], Some((47.0, 8.0, f64::NAN))).is_err());
    }
}
