//! 任务模板（GAP 3.7）：按机型筛选的航线模板 + 参数化生成。
//!
//! ## 为什么放在 Rust 而不是前端
//!
//! 生成航点要算大圆目标点、按行距排蛇形、按机型决定「要不要起飞/返航」——
//! 这些与 `mission::stats` 的变换用的是**同一套几何**（`destination` / `offset_m`），
//! 放一份在这里就不会出现「前端算的坐标和后端统计算的距离对不上」。
//! 前端只负责：列出模板、收参数、把生成结果塞进本地草稿。
//!
//! ## 约定
//!
//! * `center` 是模板的参考点（通常取 home 或地图中心），单位度；
//! * 高度一律是**相对 home 的高度（米）**，`frame = 6`（`GLOBAL_RELATIVE_ALT_INT`）——
//!   与前端新建航点、上传任务用的是同一个坐标系，换 frame 会让飞控飞错高度；
//! * 输出条目 `seq` 从 0 连续编号（与 `mission.transform` / `mission.import` 一致，
//!   前端落地时 +1 变成本地草稿的 1..N）；
//! * 多旋翼/固定翼模板以 `TAKEOFF(22)` 开头、`RTL(20)` 收尾；地面车只给航点。
//!
//! ## 参数校验
//!
//! **越界与未知参数一律报错，不静默夹紧**：用户填了 `radius_m = 5` 却悄悄飞成 10 米，
//! 比直接说「半径至少 10 米」危险得多。

use std::collections::BTreeMap;

use serde::{Serialize, Serializer};

use crate::Waypoint;
use crate::stats::{destination, offset_m};

/// 单次生成的最大条目数。与前端列表/上传的体量匹配，防止 `count=100000` 把内存打满。
pub const MAX_ITEMS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VehicleKind {
    Copter,
    Plane,
    Rover,
    Sub,
}

impl VehicleKind {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "copter" | "multirotor" | "quadrotor" => Ok(Self::Copter),
            "plane" | "fixedwing" | "fixed_wing" | "vtol" => Ok(Self::Plane),
            "rover" | "ground" | "boat" => Ok(Self::Rover),
            "sub" | "submarine" => Ok(Self::Sub),
            other => Err(i18n::tr!(
                "be.mission_misc.template.unknown_vehicle",
                "other" => other
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Copter => "copter",
            Self::Plane => "plane",
            Self::Rover => "rover",
            Self::Sub => "sub",
        }
    }

    pub fn label(self) -> String {
        localized(match self {
            Self::Copter => "多旋翼",
            Self::Plane => "固定翼",
            Self::Rover => "地面车",
            Self::Sub => "水下",
        })
    }
}

/// 一个模板参数。`label`/`unit` 是给人看的（直接上界面），`key` 是契约字段。
#[derive(Debug, Clone, Serialize)]
pub struct TemplateParam {
    pub key: &'static str,
    #[serde(serialize_with = "serialize_localized")]
    pub label: &'static str,
    #[serde(serialize_with = "serialize_localized")]
    pub unit: &'static str,
    pub default: f64,
    pub min: f64,
    pub max: f64,
    /// 必须是整数（个数 / 行数 / 角度等）
    pub integer: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TemplateDef {
    pub id: &'static str,
    #[serde(serialize_with = "serialize_localized")]
    pub name: &'static str,
    #[serde(serialize_with = "serialize_localized")]
    pub summary: &'static str,
    pub vehicles: &'static [VehicleKind],
    pub params: &'static [TemplateParam],
}

fn serialize_localized<S>(text: &&'static str, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_str(&localized(text))
}

/// 模板目录是 `'static` 常量，字段保留中文原文（测试与静态契约不变）；
/// 输出给人看时再按原文查词条、按当前界面语言渲染。
fn localized(text: &'static str) -> String {
    match text {
        "多旋翼" => i18n::tr!("be.mission_misc.template.vehicle_copter"),
        "固定翼" => i18n::tr!("be.mission_misc.template.vehicle_plane"),
        "地面车" => i18n::tr!("be.mission_misc.template.vehicle_rover"),
        "水下" => i18n::tr!("be.mission_misc.template.vehicle_sub"),
        "高度" => i18n::tr!("be.mission_misc.template.label_altitude"),
        "半径" => i18n::tr!("be.mission_misc.template.label_radius"),
        "航点数" => i18n::tr!("be.mission_misc.template.label_waypoints"),
        "航线长度" => i18n::tr!("be.mission_misc.template.label_route_length"),
        "行距" => i18n::tr!("be.mission_misc.template.label_spacing"),
        "行数" => i18n::tr!("be.mission_misc.template.label_lines"),
        "扫描方向" => i18n::tr!("be.mission_misc.template.label_scan_direction"),
        "长（东西）" => i18n::tr!("be.mission_misc.template.label_length_ew"),
        "宽（南北）" => i18n::tr!("be.mission_misc.template.label_width_ns"),
        "航向" => i18n::tr!("be.mission_misc.template.label_heading"),
        "单程距离" => i18n::tr!("be.mission_misc.template.label_one_way_distance"),
        "走廊长度" => i18n::tr!("be.mission_misc.template.label_corridor_length"),
        "走廊宽度" => i18n::tr!("be.mission_misc.template.label_corridor_width"),
        "走廊走向" => i18n::tr!("be.mission_misc.template.label_corridor_bearing"),
        "起始高度" => i18n::tr!("be.mission_misc.template.label_start_altitude"),
        "环绕半径" => i18n::tr!("be.mission_misc.template.label_orbit_radius"),
        "层数" => i18n::tr!("be.mission_misc.template.label_layers"),
        "每层航点数" => i18n::tr!("be.mission_misc.template.label_waypoints_per_layer"),
        "层间升高" => i18n::tr!("be.mission_misc.template.label_layer_rise"),
        "个" => i18n::tr!("be.mission_misc.template.unit_items"),
        "行" => i18n::tr!("be.mission_misc.template.unit_lines"),
        "层" => i18n::tr!("be.mission_misc.template.unit_layers"),
        "环绕巡检" => i18n::tr!("be.mission_misc.template.name_copter_loop"),
        "以参考点为圆心飞一圈：起飞 → 均分圆周航点 → 返航" => {
            i18n::tr!("be.mission_misc.template.summary_copter_loop")
        }
        "区域测绘航线" => i18n::tr!("be.mission_misc.template.name_copter_grid"),
        "沿指定扫描方向往返蛇形航线：起飞 → 逐行扫描 → 返航" => {
            i18n::tr!("be.mission_misc.template.summary_copter_grid")
        }
        "双网格测绘" => i18n::tr!("be.mission_misc.template.name_copter_double_grid"),
        "同一区域沿两个垂直方向往返扫描，第二组自动调整间距覆盖边界" =>
        {
            i18n::tr!("be.mission_misc.template.summary_copter_double_grid")
        }
        "走廊扫描" => i18n::tr!("be.mission_misc.template.name_copter_corridor"),
        "沿走廊中心线方向对指定宽度做平行往返扫描：起飞 → 逐行扫描 → 返航" =>
        {
            i18n::tr!("be.mission_misc.template.summary_copter_corridor")
        }
        "结构扫描/立面环绕" => i18n::tr!("be.mission_misc.template.name_copter_structure"),
        "围绕中心建筑按高度层逐圈扫描：起飞 → 每层若干航点绕一圈并逐层升高 → 返航" =>
        {
            i18n::tr!("be.mission_misc.template.summary_copter_structure")
        }
        "固定翼矩形航线" => i18n::tr!("be.mission_misc.template.name_plane_rect"),
        "绕参考点飞一个矩形：起飞 → 四角 → 返航" => {
            i18n::tr!("be.mission_misc.template.summary_plane_rect")
        }
        "固定翼转场往返" => i18n::tr!("be.mission_misc.template.name_plane_leg"),
        "沿指定航向飞出去再飞回来：起飞 → 远端 → 参考点 → 返航" => {
            i18n::tr!("be.mission_misc.template.summary_plane_leg")
        }
        "地面往返巡逻" => i18n::tr!("be.mission_misc.template.name_rover_loop"),
        "沿指定航向开到远端再回到起点（两个航点）" => {
            i18n::tr!("be.mission_misc.template.summary_rover_loop")
        }
        _ => text.to_string(),
    }
}

const ALT: TemplateParam = TemplateParam {
    key: "alt_m",
    label: "高度",
    unit: "m",
    default: 30.0,
    min: 5.0,
    max: 500.0,
    integer: false,
};

const RADIUS: TemplateParam = TemplateParam {
    key: "radius_m",
    label: "半径",
    unit: "m",
    default: 80.0,
    min: 10.0,
    max: 2000.0,
    integer: false,
};

const COUNT: TemplateParam = TemplateParam {
    key: "count",
    label: "航点数",
    unit: "个",
    default: 6.0,
    min: 3.0,
    max: 36.0,
    integer: true,
};

const COPTER_LOOP_PARAMS: &[TemplateParam] = &[ALT, RADIUS, COUNT];

const GRID_PARAMS: &[TemplateParam] = &[
    TemplateParam {
        key: "alt_m",
        label: "高度",
        unit: "m",
        default: 40.0,
        min: 5.0,
        max: 500.0,
        integer: false,
    },
    TemplateParam {
        key: "length_m",
        label: "航线长度",
        unit: "m",
        default: 80.0,
        min: 10.0,
        max: 5000.0,
        integer: false,
    },
    TemplateParam {
        key: "spacing_m",
        label: "行距",
        unit: "m",
        default: 20.0,
        min: 2.0,
        max: 1000.0,
        integer: false,
    },
    TemplateParam {
        key: "lines",
        label: "行数",
        unit: "行",
        default: 5.0,
        min: 2.0,
        max: 50.0,
        integer: true,
    },
    TemplateParam {
        key: "angle_deg",
        label: "扫描方向",
        unit: "°",
        default: 0.0,
        min: 0.0,
        max: 360.0,
        integer: false,
    },
];

const PLANE_RECT_PARAMS: &[TemplateParam] = &[
    TemplateParam {
        key: "alt_m",
        label: "高度",
        unit: "m",
        default: 80.0,
        min: 10.0,
        max: 3000.0,
        integer: false,
    },
    TemplateParam {
        key: "length_m",
        label: "长（东西）",
        unit: "m",
        default: 300.0,
        min: 50.0,
        max: 20000.0,
        integer: false,
    },
    TemplateParam {
        key: "width_m",
        label: "宽（南北）",
        unit: "m",
        default: 200.0,
        min: 50.0,
        max: 20000.0,
        integer: false,
    },
];

const PLANE_LEG_PARAMS: &[TemplateParam] = &[
    TemplateParam {
        key: "alt_m",
        label: "高度",
        unit: "m",
        default: 120.0,
        min: 10.0,
        max: 3000.0,
        integer: false,
    },
    TemplateParam {
        key: "bearing_deg",
        label: "航向",
        unit: "°",
        default: 90.0,
        min: 0.0,
        max: 360.0,
        integer: false,
    },
    TemplateParam {
        key: "distance_m",
        label: "单程距离",
        unit: "m",
        default: 1000.0,
        min: 100.0,
        max: 50000.0,
        integer: false,
    },
];

const ROVER_PARAMS: &[TemplateParam] = &[
    TemplateParam {
        key: "bearing_deg",
        label: "航向",
        unit: "°",
        default: 0.0,
        min: 0.0,
        max: 360.0,
        integer: false,
    },
    TemplateParam {
        key: "distance_m",
        label: "单程距离",
        unit: "m",
        default: 100.0,
        min: 5.0,
        max: 5000.0,
        integer: false,
    },
];

/// 走廊扫描：沿中心线方向对指定宽度做平行往返扫描。
/// `length_m` 是单程长度（沿中心线），`width_m` 是横向总宽，`spacing_m` 是相邻扫描线间距。
const CORRIDOR_PARAMS: &[TemplateParam] = &[
    ALT,
    TemplateParam {
        key: "length_m",
        label: "走廊长度",
        unit: "m",
        default: 200.0,
        min: 20.0,
        max: 20000.0,
        integer: false,
    },
    TemplateParam {
        key: "width_m",
        label: "走廊宽度",
        unit: "m",
        default: 60.0,
        min: 5.0,
        max: 5000.0,
        integer: false,
    },
    TemplateParam {
        key: "spacing_m",
        label: "行距",
        unit: "m",
        default: 20.0,
        min: 1.0,
        max: 1000.0,
        integer: false,
    },
    TemplateParam {
        key: "bearing_deg",
        label: "走廊走向",
        unit: "°",
        default: 0.0,
        min: 0.0,
        max: 360.0,
        integer: false,
    },
];

/// 结构立面扫描：围绕中心建筑按高度层逐圈环绕，每层升高 `layer_gap_m`。
const STRUCTURE_PARAMS: &[TemplateParam] = &[
    TemplateParam {
        key: "alt_m",
        label: "起始高度",
        unit: "m",
        default: 20.0,
        min: 5.0,
        max: 500.0,
        integer: false,
    },
    TemplateParam {
        key: "radius_m",
        label: "环绕半径",
        unit: "m",
        default: 30.0,
        min: 5.0,
        max: 2000.0,
        integer: false,
    },
    TemplateParam {
        key: "layers",
        label: "层数",
        unit: "层",
        default: 3.0,
        min: 1.0,
        max: 20.0,
        integer: true,
    },
    TemplateParam {
        key: "per_layer",
        label: "每层航点数",
        unit: "个",
        default: 8.0,
        min: 3.0,
        max: 36.0,
        integer: true,
    },
    TemplateParam {
        key: "layer_gap_m",
        label: "层间升高",
        unit: "m",
        default: 10.0,
        min: 1.0,
        max: 200.0,
        integer: false,
    },
];

/// 内置模板目录。新增模板只改这里（加上 `instantiate` 里的一条分支 + 单测）。
pub static CATALOG: &[TemplateDef] = &[
    TemplateDef {
        id: "copter_loop",
        name: "环绕巡检",
        summary: "以参考点为圆心飞一圈：起飞 → 均分圆周航点 → 返航",
        vehicles: &[VehicleKind::Copter],
        params: COPTER_LOOP_PARAMS,
    },
    TemplateDef {
        id: "copter_grid",
        name: "区域测绘航线",
        summary: "沿指定扫描方向往返蛇形航线：起飞 → 逐行扫描 → 返航",
        vehicles: &[VehicleKind::Copter],
        params: GRID_PARAMS,
    },
    TemplateDef {
        id: "copter_double_grid",
        name: "双网格测绘",
        summary: "同一区域沿两个垂直方向往返扫描，第二组自动调整间距覆盖边界",
        vehicles: &[VehicleKind::Copter],
        params: GRID_PARAMS,
    },
    TemplateDef {
        id: "copter_corridor",
        name: "走廊扫描",
        summary: "沿走廊中心线方向对指定宽度做平行往返扫描：起飞 → 逐行扫描 → 返航",
        vehicles: &[VehicleKind::Copter],
        params: CORRIDOR_PARAMS,
    },
    TemplateDef {
        id: "copter_structure",
        name: "结构扫描/立面环绕",
        summary: "围绕中心建筑按高度层逐圈扫描：起飞 → 每层若干航点绕一圈并逐层升高 → 返航",
        vehicles: &[VehicleKind::Copter],
        params: STRUCTURE_PARAMS,
    },
    TemplateDef {
        id: "plane_rect",
        name: "固定翼矩形航线",
        summary: "绕参考点飞一个矩形：起飞 → 四角 → 返航",
        vehicles: &[VehicleKind::Plane],
        params: PLANE_RECT_PARAMS,
    },
    TemplateDef {
        id: "plane_leg",
        name: "固定翼转场往返",
        summary: "沿指定航向飞出去再飞回来：起飞 → 远端 → 参考点 → 返航",
        vehicles: &[VehicleKind::Plane],
        params: PLANE_LEG_PARAMS,
    },
    TemplateDef {
        id: "rover_loop",
        name: "地面往返巡逻",
        summary: "沿指定航向开到远端再回到起点（两个航点）",
        vehicles: &[VehicleKind::Rover],
        params: ROVER_PARAMS,
    },
];

/// 按模板 id 取定义。
pub fn get(id: &str) -> Option<&'static TemplateDef> {
    CATALOG.iter().find(|t| t.id == id)
}

/// 列出模板；给了 `vehicle` 就只留适用于该机型的（QGC 的「按机型筛选」）。
pub fn list(vehicle: Option<VehicleKind>) -> Vec<&'static TemplateDef> {
    CATALOG
        .iter()
        .filter(|t| vehicle.is_none_or(|v| t.vehicles.contains(&v)))
        .collect()
}

fn param_of(def: &TemplateDef, values: &BTreeMap<String, f64>, key: &str) -> Result<f64, String> {
    let Some(p) = def.params.iter().find(|p| p.key == key) else {
        return Err(i18n::tr!(
            "be.mission_misc.template.param_missing_def",
            "id" => def.id,
            "key" => key
        ));
    };
    let v = values.get(key).copied().unwrap_or(p.default);
    if !v.is_finite() {
        return Err(i18n::tr!(
            "be.mission_misc.template.param_not_number",
            "label" => localized(p.label)
        ));
    }
    if p.integer && v.fract() != 0.0 {
        return Err(i18n::tr!(
            "be.mission_misc.template.param_not_integer",
            "label" => localized(p.label),
            "value" => v
        ));
    }
    if v < p.min || v > p.max {
        return Err(i18n::tr!(
            "be.mission_misc.template.param_out_of_range",
            "label" => localized(p.label),
            "min" => p.min,
            "max" => p.max,
            "unit" => localized(p.unit),
            "value" => v
        ));
    }
    Ok(v)
}

pub(crate) fn wp(seq: u16, command: u16, lat: f64, lon: f64, alt: f64) -> Waypoint {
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

/// 校验模板生成的带坐标航点：必须有限且在合法经纬度范围内。
///
/// `offset_m` / `destination` 会把跨过 ±180° 的经度 wrap 到另一侧；模板的语义是
/// 「越界就报错」，不能让一条测绘航线悄无声息地换到日期线另一边。因此相对参考点
/// 发生经度回绕（`|lon - clon| > 180°`）也按经度越界处理。
fn check_generated(what: &str, clon: f64, lat: f64, lon: f64) -> Result<(), String> {
    if !lat.is_finite() || !lon.is_finite() {
        return Err(i18n::tr!(
            "be.mission_misc.template.gen_not_finite",
            "what" => what,
            "lat" => lat,
            "lon" => lon
        ));
    }
    if !(-90.0..=90.0).contains(&lat) {
        return Err(i18n::tr!(
            "be.mission_misc.template.gen_lat_out_of_range",
            "what" => what,
            "lat" => lat
        ));
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err(i18n::tr!(
            "be.mission_misc.template.gen_lon_out_of_range",
            "what" => what,
            "lon" => lon
        ));
    }
    if (lon - clon).abs() > 180.0 {
        return Err(i18n::tr!(
            "be.mission_misc.template.gen_lon_wrap",
            "what" => what,
            "lon" => lon,
            "clon" => clon
        ));
    }
    Ok(())
}

/// 按模板生成一条任务。
///
/// `center` 是参考点（度）；`values` 是界面上填的参数（缺省用模板默认值）。
/// 按扫描方向布置一条往返扫描线，返回起点/终点两个 NAV_WAYPOINT（seq 留待统一编号）。
///
/// `bearing_rad` 是扫描方向（航线长边/行进方向相对正北顺时针，弧度）：
/// 沿航线方向单位向量 (east=sin a, north=cos a)，右向单位向量 (east=cos a, north=-sin a)。
/// `along` 是这一行两个端点沿航线方向的偏移（米），`lateral` 是该行相对中心线的右向偏移（米）：
///   north = along*cos a - lateral*sin a
///   east  = along*sin a + lateral*cos a
/// a=0 时退化为「行沿正南北、行距沿正东西」，与旧的南北向蛇形输出逐位一致。
/// 两个端点都经 `offset_m` 定位，再经 `check_generated` 拒绝越界或跨 ±180° 回绕。
fn scan_line(
    what: &str,
    row: usize,
    center: (f64, f64),
    alt: f64,
    bearing_rad: f64,
    along: (f64, f64),
    lateral: f64,
) -> Result<(Waypoint, Waypoint), String> {
    let (clat, clon) = center;
    let (sin_a, cos_a) = bearing_rad.sin_cos();
    let north0 = along.0 * cos_a - lateral * sin_a;
    let north1 = along.1 * cos_a - lateral * sin_a;
    let east0 = along.0 * sin_a + lateral * cos_a;
    let east1 = along.1 * sin_a + lateral * cos_a;
    let (la0, lo0) = offset_m(clat, clon, north0, east0).ok_or_else(|| {
        i18n::tr!(
            "be.mission_misc.template.gen_row_start_out",
            "row" => row + 1,
            "clat" => clat,
            "clon" => clon,
            "north" => north0,
            "east" => east0
        )
    })?;
    let (la1, lo1) = offset_m(clat, clon, north1, east1).ok_or_else(|| {
        i18n::tr!(
            "be.mission_misc.template.gen_row_end_out",
            "row" => row + 1,
            "clat" => clat,
            "clon" => clon,
            "north" => north1,
            "east" => east1
        )
    })?;
    check_generated(what, clon, la0, lo0)?;
    check_generated(what, clon, la1, lo1)?;
    Ok((wp(0, 16, la0, lo0, alt), wp(0, 16, la1, lo1, alt)))
}

pub fn instantiate(
    id: &str,
    vehicle: VehicleKind,
    center: (f64, f64),
    values: &BTreeMap<String, f64>,
) -> Result<Vec<Waypoint>, String> {
    let Some(def) = get(id) else {
        return Err(i18n::tr!("be.mission_misc.template.unknown_template", "id" => id));
    };
    let (clat, clon) = center;
    if !clat.is_finite()
        || !clon.is_finite()
        || !(-90.0..=90.0).contains(&clat)
        || !(-180.0..=180.0).contains(&clon)
    {
        return Err(i18n::tr!(
            "be.mission_misc.template.center_out_of_range",
            "clat" => clat,
            "clon" => clon
        ));
    }
    if !def.vehicles.contains(&vehicle) {
        let ok: Vec<String> = def.vehicles.iter().map(|v| v.label()).collect();
        let sep = i18n::tr!("be.mission_misc.template.list_separator");
        return Err(i18n::tr!(
            "be.mission_misc.template.vehicle_mismatch",
            "name" => localized(def.name),
            "vehicle" => vehicle.label(),
            "applies" => ok.join(&sep)
        ));
    }
    for k in values.keys() {
        if !def.params.iter().any(|p| p.key == k) {
            return Err(i18n::tr!(
                "be.mission_misc.template.param_unknown",
                "name" => localized(def.name),
                "key" => k
            ));
        }
    }

    let mut items: Vec<Waypoint> = Vec::new();
    match id {
        "copter_loop" => {
            let alt = param_of(def, values, "alt_m")?;
            let radius = param_of(def, values, "radius_m")?;
            let count = param_of(def, values, "count")? as usize;
            items.push(wp(0, 22, clat, clon, alt));
            for i in 0..count {
                // 正北为 0°、顺时针均分（与地图方位角同一套）
                let brg = 360.0 * i as f64 / count as f64;
                let (la, lo) = destination(clat, clon, brg, radius)?;
                check_generated(
                    &i18n::tr!("be.mission_misc.template.what_loop_waypoints"),
                    clon,
                    la,
                    lo,
                )?;
                items.push(wp(0, 16, la, lo, alt));
            }
            items.push(wp(0, 20, clat, clon, alt));
        }
        "copter_grid" | "copter_double_grid" => {
            let alt = param_of(def, values, "alt_m")?;
            let length = param_of(def, values, "length_m")?;
            let spacing = param_of(def, values, "spacing_m")?;
            let lines = param_of(def, values, "lines")? as usize;
            let angle = param_of(def, values, "angle_deg")?;
            let bearing = angle.to_radians();
            items.push(wp(0, 22, clat, clon, alt));
            // 整张网格按扫描方向旋转：行沿「航向」（angle=0 即南北向），
            // 行与行沿其右向排开、整体以参考点为中心。
            // 偶数行沿 -length/2 → +length/2、奇数行反向：每行终点就是下一行起点，不来回跳。
            let half = (lines as f64 - 1.0) / 2.0;
            for j in 0..lines {
                let lateral = (j as f64 - half) * spacing;
                let along = if j % 2 == 0 {
                    (-length / 2.0, length / 2.0)
                } else {
                    (length / 2.0, -length / 2.0)
                };
                let (w0, w1) = scan_line(
                    &i18n::tr!("be.mission_misc.template.what_grid_waypoints"),
                    j,
                    center,
                    alt,
                    bearing,
                    along,
                    lateral,
                )?;
                items.push(w0);
                items.push(w1);
            }
            if id == "copter_double_grid" {
                // 第一组终点同时是第二组起点。横向行距均分，保证不超过用户输入值。
                let gaps = (length / spacing).ceil() as usize;
                if items.len() + 2 * (gaps + 1) > MAX_ITEMS {
                    return Err(i18n::tr!(
                        "be.mission_misc.template.gen_double_grid_too_many",
                        "max" => MAX_ITEMS
                    ));
                }
                let cross = bearing + std::f64::consts::FRAC_PI_2;
                let side = if lines % 2 == 0 { 1. } else { -1. };
                for k in 0..=gaps {
                    let lateral = side * length * (0.5 - k as f64 / gaps as f64);
                    let start = if k % 2 == 0 {
                        half * spacing
                    } else {
                        -half * spacing
                    };
                    let (a, b) = scan_line(
                        &i18n::tr!("be.mission_misc.template.what_cross_grid_waypoints"),
                        k,
                        center,
                        alt,
                        cross,
                        (start, -start),
                        lateral,
                    )?;
                    if k > 0 {
                        items.push(a);
                    }
                    items.push(b);
                }
            }
            items.push(wp(0, 20, clat, clon, alt));
        }
        "copter_corridor" => {
            let alt = param_of(def, values, "alt_m")?;
            let length = param_of(def, values, "length_m")?;
            let width = param_of(def, values, "width_m")?;
            let spacing = param_of(def, values, "spacing_m")?;
            let bearing = param_of(def, values, "bearing_deg")?.to_radians();
            items.push(wp(0, 22, clat, clon, alt));
            // 行数 = floor(width / spacing) + 1（至少 1），第 k 行横向偏移 -width/2 + k*spacing：
            // 首行贴左边界，最后一行偏移 <= width/2，绝不超出走廊总宽；相邻行距恒为 spacing。
            // width 不是 spacing 的整数倍时右侧留一段不足一个行距的余量（覆盖略小于总宽），
            // 这是「行距不超过 spacing」的近似，而不是把最后一行推出边界。
            let lines = ((width / spacing).floor() as usize + 1).max(1);
            for k in 0..lines {
                let lateral = -width / 2.0 + k as f64 * spacing;
                let along = if k % 2 == 0 {
                    (-length / 2.0, length / 2.0)
                } else {
                    (length / 2.0, -length / 2.0)
                };
                let (w0, w1) = scan_line(
                    &i18n::tr!("be.mission_misc.template.what_corridor_waypoints"),
                    k,
                    center,
                    alt,
                    bearing,
                    along,
                    lateral,
                )?;
                items.push(w0);
                items.push(w1);
            }
            items.push(wp(0, 20, clat, clon, alt));
        }
        "copter_structure" => {
            let base_alt = param_of(def, values, "alt_m")?;
            let radius = param_of(def, values, "radius_m")?;
            let layers = param_of(def, values, "layers")? as usize;
            let per_layer = param_of(def, values, "per_layer")? as usize;
            let gap = param_of(def, values, "layer_gap_m")?;
            let layer_alt = |k: usize| base_alt + k as f64 * gap;
            // 起始高度 / 层间升高 / 层数都已有界且有限，这里再确认每一层高度有限，
            // 不把 NaN/Inf 写进航点（也从源头保证 RTL 高度有限）。
            for k in 0..layers {
                let altitude = layer_alt(k);
                if !altitude.is_finite() {
                    return Err(i18n::tr!(
                        "be.mission_misc.template.gen_layer_alt_not_finite",
                        "layer" => k + 1,
                        "altitude" => altitude
                    ));
                }
            }
            items.push(wp(0, 22, clat, clon, base_alt));
            for k in 0..layers {
                let altitude = layer_alt(k);
                for i in 0..per_layer {
                    // 偶数层方位角升序（正北 0° 起顺时针均分），奇数层降序：
                    // 相邻层首尾落在同一方位角上（只差一层高度），减少层间空驶。
                    let idx = if k % 2 == 0 { i } else { per_layer - 1 - i };
                    let brg = 360.0 * idx as f64 / per_layer as f64;
                    let (la, lo) = destination(clat, clon, brg, radius)?;
                    check_generated(
                        &i18n::tr!("be.mission_misc.template.what_structure_waypoints"),
                        clon,
                        la,
                        lo,
                    )?;
                    items.push(wp(0, 16, la, lo, altitude));
                }
            }
            items.push(wp(0, 20, clat, clon, layer_alt(layers - 1)));
        }
        "plane_rect" => {
            let alt = param_of(def, values, "alt_m")?;
            let length = param_of(def, values, "length_m")?;
            let width = param_of(def, values, "width_m")?;
            items.push(wp(0, 22, clat, clon, alt));
            // 四角按顺时针（东北 → 西北 → 西南 → 东南），以参考点为中心
            let (hx, hy) = (length / 2.0, width / 2.0);
            for (east, north) in [(hx, hy), (-hx, hy), (-hx, -hy), (hx, -hy)] {
                let (la, lo) = offset_m(clat, clon, north, east).ok_or_else(|| {
                    i18n::tr!(
                        "be.mission_misc.template.gen_rect_corner_out",
                        "clat" => clat,
                        "clon" => clon,
                        "north" => north,
                        "east" => east
                    )
                })?;
                check_generated(
                    &i18n::tr!("be.mission_misc.template.what_rect_corners"),
                    clon,
                    la,
                    lo,
                )?;
                items.push(wp(0, 16, la, lo, alt));
            }
            items.push(wp(0, 20, clat, clon, alt));
        }
        "plane_leg" => {
            let alt = param_of(def, values, "alt_m")?;
            let brg = param_of(def, values, "bearing_deg")?;
            let dist = param_of(def, values, "distance_m")?;
            let (la, lo) = destination(clat, clon, brg, dist)?;
            check_generated(
                &i18n::tr!("be.mission_misc.template.what_transit_waypoints"),
                clon,
                la,
                lo,
            )?;
            items.push(wp(0, 22, clat, clon, alt));
            items.push(wp(0, 16, la, lo, alt));
            items.push(wp(0, 16, clat, clon, alt));
            items.push(wp(0, 20, clat, clon, alt));
        }
        "rover_loop" => {
            let brg = param_of(def, values, "bearing_deg")?;
            let dist = param_of(def, values, "distance_m")?;
            let (la, lo) = destination(clat, clon, brg, dist)?;
            check_generated(
                &i18n::tr!("be.mission_misc.template.what_patrol_waypoints"),
                clon,
                la,
                lo,
            )?;
            items.push(wp(0, 16, la, lo, 0.0));
            items.push(wp(0, 16, clat, clon, 0.0));
        }
        other => {
            return Err(i18n::tr!(
                "be.mission_misc.template.not_implemented",
                "id" => other
            ));
        }
    }

    if items.len() > MAX_ITEMS {
        return Err(i18n::tr!(
            "be.mission_misc.template.too_many_items",
            "count" => items.len(),
            "max" => MAX_ITEMS
        ));
    }
    for (i, w) in items.iter_mut().enumerate() {
        w.seq = i as u16;
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::haversine_m;

    /// 相对参考点的局部平面 (east, north) 偏移（米）。
    /// 与 stats::offset_m 使用同一组换算常量，从这里反推能还原传入的 north/east。
    fn en_offset(center: (f64, f64), w: &Waypoint) -> (f64, f64) {
        const M_PER_DEG_LAT: f64 = 110_574.0;
        const M_PER_DEG_LON_EQ: f64 = 111_320.0;
        let (clat, clon) = center;
        let north = (w.lat - clat) * M_PER_DEG_LAT;
        let east = (w.lon - clon) * M_PER_DEG_LON_EQ * clat.to_radians().cos();
        (east, north)
    }

    /// 参考点到航点的初始方位角（度，[0,360)）：正北 0°、顺时针。
    fn bearing_from(center: (f64, f64), w: &Waypoint) -> f64 {
        let lat1 = center.0.to_radians();
        let lat2 = w.lat.to_radians();
        let dlon = (w.lon - center.1).to_radians();
        let y = dlon.sin() * lat2.cos();
        let x = lat1.cos() * lat2.sin() - lat1.sin() * lat2.cos() * dlon.cos();
        y.atan2(x).to_degrees().rem_euclid(360.0)
    }

    fn nav_points(items: &[Waypoint]) -> Vec<&Waypoint> {
        items.iter().filter(|w| w.command == 16).collect()
    }

    fn none() -> BTreeMap<String, f64> {
        BTreeMap::new()
    }

    fn one(key: &str, v: f64) -> BTreeMap<String, f64> {
        let mut m = BTreeMap::new();
        m.insert(key.to_string(), v);
        m
    }

    #[test]
    fn catalog_ids_are_unique_and_params_are_well_formed() {
        let mut ids: Vec<&str> = CATALOG.iter().map(|t| t.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), CATALOG.len());
        for t in CATALOG {
            assert!(!t.vehicles.is_empty(), "{} 没说适用机型", t.id);
            assert!(!t.params.is_empty(), "{} 没有参数", t.id);
            for p in t.params {
                assert!(p.min < p.max, "{}.{} 范围反了", t.id, p.key);
                assert!(
                    p.default >= p.min && p.default <= p.max,
                    "{}.{} 默认值越界",
                    t.id,
                    p.key
                );
                if p.integer {
                    assert_eq!(p.default.fract(), 0.0);
                }
            }
        }
    }

    #[test]
    fn list_filters_by_vehicle() {
        let copter: Vec<&str> = list(Some(VehicleKind::Copter))
            .iter()
            .map(|t| t.id)
            .collect();
        assert!(copter.contains(&"copter_loop"));
        assert!(!copter.contains(&"plane_rect"));
        let all = list(None);
        assert_eq!(all.len(), CATALOG.len());
        assert!(list(Some(VehicleKind::Sub)).is_empty(), "还没有水下模板");
    }

    #[test]
    fn copter_loop_has_takeoff_ring_and_rtl() {
        let items = instantiate("copter_loop", VehicleKind::Copter, (47.0, 8.0), &none())
            .expect("默认参数应能生成");
        // TAKEOFF + 6 个圆周点 + RTL
        assert_eq!(items.len(), 8);
        assert_eq!(items[0].command, 22);
        assert_eq!(items[7].command, 20);
        for (i, w) in items.iter().enumerate() {
            assert_eq!(w.seq as usize, i);
            assert_eq!(w.frame, 6);
        }
        for w in &items[1..7] {
            assert_eq!(w.command, 16);
            // 每个点到圆心的距离 ≈ 半径（默认 80 m）
            let d = haversine_m(47.0, 8.0, w.lat, w.lon);
            assert!((d - 80.0).abs() < 1.0, "点偏离圆 {d} m");
            assert_eq!(w.alt, 30.0);
        }
    }

    #[test]
    fn double_grid_covers_same_rectangle_without_repeating_corner() {
        let center = (47., 8.);
        for lines in [4, 5] {
            let mut values = one("length_m", 87.);
            values.insert("lines".into(), lines as f64);
            let result =
                instantiate("copter_double_grid", VehicleKind::Copter, center, &values).unwrap();
            let points = nav_points(&result);
            assert_eq!(points.len(), 2 * lines + 11);
            let second = &points[2 * lines - 1..];
            let width = (lines - 1) as f64 * 20.;
            for pair in second.chunks_exact(2) {
                let (e0, n0) = en_offset(center, pair[0]);
                let (e1, n1) = en_offset(center, pair[1]);
                assert!(((e0 - e1).abs() - width).abs() < 1e-5);
                assert!((n0 - n1).abs() < 1e-5);
            }
            assert!(
                second
                    .windows(2)
                    .all(|p| p[0].lat != p[1].lat || p[0].lon != p[1].lon)
            );
            assert_eq!(result.first().unwrap().command, 22);
            assert_eq!(result.last().unwrap().command, 20);
        }
        let mut large = one("length_m", 5000.);
        large.insert("spacing_m".into(), 2.);
        assert!(instantiate("copter_double_grid", VehicleKind::Copter, center, &large).is_err());
    }

    #[test]
    fn grid_lines_are_spaced_by_spacing_and_alternate_direction() {
        let mut vals = BTreeMap::new();
        vals.insert("length_m".to_string(), 80.0);
        vals.insert("spacing_m".to_string(), 20.0);
        vals.insert("lines".to_string(), 3.0);
        let items =
            instantiate("copter_grid", VehicleKind::Copter, (47.0, 8.0), &vals).expect("应能生成");
        // TAKEOFF + 3 行 × 2 点 + RTL
        assert_eq!(items.len(), 8);
        let wps: Vec<&Waypoint> = items.iter().filter(|w| w.command == 16).collect();
        assert_eq!(wps.len(), 6);
        // 同一行两点在同一经线上（南北向），长度 ≈ length_m
        assert!((wps[0].lon - wps[1].lon).abs() < 1e-9, "行内应沿正南北");
        let row_len = haversine_m(wps[0].lat, wps[0].lon, wps[1].lat, wps[1].lon);
        assert!(
            (row_len - 80.0).abs() < 0.5,
            "行长应约 80 m，实际 {row_len}"
        );
        // 相邻行的东西向间距 ≈ 20 m（同一纬度上比经度差）
        let between = haversine_m(wps[0].lat, wps[0].lon, wps[0].lat, wps[2].lon);
        assert!(
            (between - 20.0).abs() < 1.0,
            "行距应约 20 m，实际 {between}"
        );
        // 偶数行南→北、奇数行北→南
        assert!(wps[1].lat > wps[0].lat);
        assert!(wps[3].lat < wps[2].lat);
    }

    #[test]
    fn plane_leg_goes_out_and_comes_back() {
        let mut vals = BTreeMap::new();
        vals.insert("bearing_deg".to_string(), 0.0);
        vals.insert("distance_m".to_string(), 1000.0);
        let items =
            instantiate("plane_leg", VehicleKind::Plane, (47.0, 8.0), &vals).expect("应能生成");
        let cmds: Vec<u16> = items.iter().map(|w| w.command).collect();
        assert_eq!(cmds, vec![22, 16, 16, 20]);
        // bearing 0 = 正北：远端在正北 1000 m 处
        let d = haversine_m(47.0, 8.0, items[1].lat, items[1].lon);
        assert!((d - 1000.0).abs() < 2.0, "实际距离 {d}");
        assert!(items[1].lat > 47.0);
        assert!((items[1].lon - 8.0).abs() < 1e-6);
        // 回到参考点
        assert!((items[2].lat - 47.0).abs() < 1e-9 && (items[2].lon - 8.0).abs() < 1e-9);
    }

    #[test]
    fn rover_loop_is_two_waypoints_no_takeoff() {
        let items =
            instantiate("rover_loop", VehicleKind::Rover, (47.0, 8.0), &none()).expect("应能生成");
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|w| w.command == 16));
        assert_eq!(items[1].lat, 47.0);
    }

    #[test]
    fn out_of_range_param_names_the_field() {
        let err = instantiate(
            "copter_loop",
            VehicleKind::Copter,
            (47.0, 8.0),
            &one("radius_m", 5.0),
        )
        .expect_err("半径 5 米必须被拒绝");
        assert!(err.contains("半径"), "错误里要点名参数：{err}");
        assert!(err.contains("10"), "错误里要给范围：{err}");
    }

    #[test]
    fn integer_param_rejects_fraction() {
        let err = instantiate(
            "copter_loop",
            VehicleKind::Copter,
            (47.0, 8.0),
            &one("count", 4.5),
        )
        .expect_err("航点数 4.5 必须被拒绝");
        assert!(err.contains("整数"), "{err}");
    }

    #[test]
    fn unknown_param_is_rejected_not_ignored() {
        let err = instantiate(
            "copter_loop",
            VehicleKind::Copter,
            (47.0, 8.0),
            &one("radius_km", 1.0),
        )
        .expect_err("拼错的参数名不能悄悄忽略");
        assert!(err.contains("radius_km"), "{err}");
    }

    #[test]
    fn wrong_vehicle_is_rejected() {
        let err = instantiate("copter_loop", VehicleKind::Plane, (47.0, 8.0), &none())
            .expect_err("固定翼不能用多旋翼模板");
        assert!(err.contains("不适用"), "{err}");
        let err = instantiate("nope", VehicleKind::Copter, (47.0, 8.0), &none())
            .expect_err("不存在的模板要报错");
        assert!(err.contains("nope"), "{err}");
    }

    #[test]
    fn invalid_center_is_rejected() {
        let err = instantiate("copter_loop", VehicleKind::Copter, (91.0, 8.0), &none())
            .expect_err("纬度 91 必须被拒绝");
        assert!(err.contains("参考点"), "{err}");
    }

    /// 目录里每个模板在默认参数下、对每种适用机型都能生成合法航线。
    #[test]
    fn every_template_instantiates_for_each_supported_vehicle() {
        for t in CATALOG {
            for v in t.vehicles {
                let items = instantiate(t.id, *v, (35.0, 117.0), &none())
                    .unwrap_or_else(|e| panic!("{}/{}: {e}", t.id, v.as_str()));
                assert!(items.len() >= 2, "{} 生成得太少", t.id);
                assert!(items.len() <= MAX_ITEMS);
                for (i, w) in items.iter().enumerate() {
                    assert_eq!(w.seq as usize, i);
                    assert!((-90.0..=90.0).contains(&w.lat));
                    assert!((-180.0..=180.0).contains(&w.lon));
                    assert!(w.alt.is_finite());
                }
            }
        }
    }

    #[test]
    fn grid_rejects_crossing_antimeridian() {
        let mut vals = BTreeMap::new();
        vals.insert("spacing_m".to_string(), 1000.0);
        vals.insert("lines".to_string(), 3.0);
        let err = instantiate("copter_grid", VehicleKind::Copter, (10.0, 179.995), &vals)
            .expect_err("经度越过 180° 必须报错");
        assert!(err.contains("越界"), "{err}");
    }

    #[test]
    fn grid_still_works_in_normal_region() {
        let mut vals = BTreeMap::new();
        vals.insert("spacing_m".to_string(), 1000.0);
        vals.insert("lines".to_string(), 3.0);
        let items = instantiate("copter_grid", VehicleKind::Copter, (10.0, 120.0), &vals)
            .expect("正常区域应能生成");
        assert_eq!(items.len(), 8);
        for (i, w) in items.iter().enumerate() {
            assert_eq!(w.seq as usize, i);
            assert!(w.lat.is_finite() && (-90.0..=90.0).contains(&w.lat));
            assert!(w.lon.is_finite() && (-180.0..=180.0).contains(&w.lon));
            assert!(w.alt.is_finite());
        }
        let wps: Vec<&Waypoint> = items.iter().filter(|w| w.command == 16).collect();
        assert_eq!(wps.len(), 6);
        // 最西一行到最东一行相差 2×spacing。
        let span = haversine_m(wps[0].lat, wps[0].lon, wps[4].lat, wps[4].lon);
        assert!(
            (span - 2000.0).abs() < 4.0,
            "最外侧两行间距应约 2000 m，实际 {span}"
        );
        assert!(wps[0].lon < 120.0 && wps[4].lon > 120.0);
    }

    #[test]
    fn catalog_has_eight_templates_including_new_copter_survey_modes() {
        let ids: Vec<&str> = CATALOG.iter().map(|t| t.id).collect();
        assert_eq!(
            ids,
            vec![
                "copter_loop",
                "copter_grid",
                "copter_double_grid",
                "copter_corridor",
                "copter_structure",
                "plane_rect",
                "plane_leg",
                "rover_loop",
            ]
        );
        let copter: Vec<&str> = list(Some(VehicleKind::Copter))
            .iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(
            copter,
            vec![
                "copter_loop",
                "copter_grid",
                "copter_double_grid",
                "copter_corridor",
                "copter_structure"
            ]
        );
        for id in ["copter_double_grid", "copter_corridor", "copter_structure"] {
            let def = get(id).unwrap_or_else(|| panic!("缺少模板 {id}"));
            assert_eq!(def.vehicles.len(), 1, "{id} 应只适用多旋翼");
            assert_eq!(def.vehicles[0], VehicleKind::Copter);
            assert!(!def.name.is_empty() && !def.summary.is_empty());
            // 新模板不能误用于固定翼 / 地面车。
            for v in [VehicleKind::Plane, VehicleKind::Rover] {
                let err = instantiate(id, v, (47.0, 8.0), &none())
                    .expect_err("多旋翼模板不能用于其他机型");
                assert!(err.contains("不适用"), "{err}");
            }
        }
    }

    /// 锁定前端会动态展示的参数元数据（key/label/unit/default/min/max/integer）。
    #[test]
    fn survey_template_params_are_exposed_with_expected_specs() {
        type Spec = (&'static str, f64, f64, f64, bool);
        let check = |id: &str, expected: &[Spec]| {
            let def = get(id).unwrap_or_else(|| panic!("缺少模板 {id}"));
            assert_eq!(def.params.len(), expected.len(), "{id} 参数数量");
            for (key, default, min, max, integer) in expected {
                let p = def
                    .params
                    .iter()
                    .find(|p| p.key == *key)
                    .unwrap_or_else(|| panic!("{id} 缺参数 {key}"));
                assert_eq!(
                    (p.default, p.min, p.max, p.integer),
                    (*default, *min, *max, *integer),
                    "{id}.{key} 的默认值/范围/整数规则"
                );
                assert!(!p.label.is_empty(), "{id}.{key} 缺界面标签");
            }
        };
        check(
            "copter_grid",
            &[
                ("alt_m", 40.0, 5.0, 500.0, false),
                ("length_m", 80.0, 10.0, 5000.0, false),
                ("spacing_m", 20.0, 2.0, 1000.0, false),
                ("lines", 5.0, 2.0, 50.0, true),
                ("angle_deg", 0.0, 0.0, 360.0, false),
            ],
        );
        check(
            "copter_corridor",
            &[
                ("alt_m", 30.0, 5.0, 500.0, false),
                ("length_m", 200.0, 20.0, 20000.0, false),
                ("width_m", 60.0, 5.0, 5000.0, false),
                ("spacing_m", 20.0, 1.0, 1000.0, false),
                ("bearing_deg", 0.0, 0.0, 360.0, false),
            ],
        );
        check(
            "copter_structure",
            &[
                ("alt_m", 20.0, 5.0, 500.0, false),
                ("radius_m", 30.0, 5.0, 2000.0, false),
                ("layers", 3.0, 1.0, 20.0, true),
                ("per_layer", 8.0, 3.0, 36.0, true),
                ("layer_gap_m", 10.0, 1.0, 200.0, false),
            ],
        );
        let angle = get("copter_grid")
            .unwrap()
            .params
            .iter()
            .find(|p| p.key == "angle_deg")
            .unwrap();
        assert_eq!((angle.label, angle.unit), ("扫描方向", "°"));
        let corridor_names: Vec<(&str, &str)> = get("copter_corridor")
            .unwrap()
            .params
            .iter()
            .map(|p| (p.key, p.label))
            .collect();
        assert_eq!(
            corridor_names,
            vec![
                ("alt_m", "高度"),
                ("length_m", "走廊长度"),
                ("width_m", "走廊宽度"),
                ("spacing_m", "行距"),
                ("bearing_deg", "走廊走向"),
            ]
        );
        let structure_names: Vec<(&str, &str)> = get("copter_structure")
            .unwrap()
            .params
            .iter()
            .map(|p| (p.key, p.label))
            .collect();
        assert_eq!(
            structure_names,
            vec![
                ("alt_m", "起始高度"),
                ("radius_m", "环绕半径"),
                ("layers", "层数"),
                ("per_layer", "每层航点数"),
                ("layer_gap_m", "层间升高"),
            ]
        );
    }

    #[test]
    fn grid_angle_zero_matches_legacy_output_exactly() {
        // 期望值取自加入 angle_deg 之前的实现（默认参数、中心 47.0/8.0）的真实输出，
        // 逐位 assert_eq：0° 必须和旧的南北向蛇形完全一致，而不是「差不多」。
        let expected: [(u16, f64, f64, f64); 12] = [
            (22, 47.0, 8.0, 40.0),
            (16, 46.99963825130682, 7.9994731300087665, 40.0),
            (16, 47.00036174869318, 7.9994731300087665, 40.0),
            (16, 47.00036174869318, 7.999736565004383, 40.0),
            (16, 46.99963825130682, 7.999736565004383, 40.0),
            (16, 46.99963825130682, 8.0, 40.0),
            (16, 47.00036174869318, 8.0, 40.0),
            (16, 47.00036174869318, 8.000263434995617, 40.0),
            (16, 46.99963825130682, 8.000263434995617, 40.0),
            (16, 46.99963825130682, 8.000526869991234, 40.0),
            (16, 47.00036174869318, 8.000526869991234, 40.0),
            (20, 47.0, 8.0, 40.0),
        ];
        let implicit =
            instantiate("copter_grid", VehicleKind::Copter, (47.0, 8.0), &none()).unwrap();
        let explicit = instantiate(
            "copter_grid",
            VehicleKind::Copter,
            (47.0, 8.0),
            &one("angle_deg", 0.0),
        )
        .unwrap();
        for items in [&implicit, &explicit] {
            let got: Vec<(u16, f64, f64, f64)> = items
                .iter()
                .map(|w| (w.command, w.lat, w.lon, w.alt))
                .collect();
            assert_eq!(got, expected, "angle=0 必须与改前的网格坐标逐位一致");
        }
    }

    #[test]
    fn grid_angle_90_rotates_rows_east_west_and_spacing_north_south() {
        let center = (47.0, 8.0);
        let mut base = BTreeMap::new();
        base.insert("length_m".to_string(), 80.0);
        base.insert("spacing_m".to_string(), 20.0);
        base.insert("lines".to_string(), 3.0);
        let mut rotated = base.clone();
        rotated.insert("angle_deg".to_string(), 90.0);
        let north_south = instantiate("copter_grid", VehicleKind::Copter, center, &base).unwrap();
        let east_west = instantiate("copter_grid", VehicleKind::Copter, center, &rotated).unwrap();
        assert_eq!(north_south.len(), 8);
        assert_eq!(east_west.len(), 8);
        // 对应航点的局部 (east, north) 偏移满足顺时针旋转 90°：(e, n) -> (n, -e)。
        for (a, b) in north_south.iter().zip(east_west.iter()) {
            assert_eq!(a.command, b.command);
            assert_eq!(a.seq, b.seq);
            let (ea, na) = en_offset(center, a);
            let (eb, nb) = en_offset(center, b);
            assert!(
                (eb - na).abs() < 0.01,
                "旋转后的东向偏移应为原北向偏移：{eb} vs {na}"
            );
            assert!(
                (nb + ea).abs() < 0.01,
                "旋转后的北向偏移应为原东向的相反数：{nb} vs {ea}"
            );
        }
        let wps = nav_points(&east_west);
        assert_eq!(wps.len(), 6);
        for (j, row) in wps.chunks(2).enumerate() {
            let (e0, n0) = en_offset(center, row[0]);
            let (e1, n1) = en_offset(center, row[1]);
            // 行沿东西：同纬度（同北向偏移），东向偏移相差整条长度。
            assert!(
                (row[0].lat - row[1].lat).abs() < 1e-12,
                "第 {} 行应沿东西（同纬），lat 差 {}",
                j + 1,
                row[0].lat - row[1].lat
            );
            assert!((n1 - n0).abs() < 0.01);
            let e_span = e1 - e0;
            assert!(
                (e_span.abs() - 80.0).abs() < 0.01,
                "第 {} 行东向跨度应约 80 m，实际 {e_span}",
                j + 1
            );
            if j % 2 == 0 {
                assert!(e_span > 0.0, "偶数行应由西向东（east 偏移递增）");
                assert!(row[0].lon < row[1].lon, "偶数行应由西向东");
            } else {
                assert!(e_span < 0.0, "奇数行应由东向西（east 偏移递减）");
                assert!(row[0].lon > row[1].lon, "奇数行应由东向西");
            }
            // 行的横向位置：north = -(j - half)*spacing = +20 / 0 / -20（行距沿南北）。
            let want_north = (1.0 - j as f64) * 20.0;
            assert!(
                (n0 - want_north).abs() < 0.01,
                "第 {} 行北向偏移应为 {want_north} m，实际 {n0}",
                j + 1
            );
        }
        // 上一行终点与下一行起点在同一 along 位置，两者只差一个行距（沿南北 20 m，同经度）。
        for j in 0..2 {
            let a = wps[2 * j + 1];
            let b = wps[2 * (j + 1)];
            let (_, na) = en_offset(center, a);
            let (_, nb) = en_offset(center, b);
            let row_gap = na - nb;
            assert!(
                (row_gap - 20.0).abs() < 0.01,
                "第 {}→{} 行南北向间距应约 spacing=20 m，实际 {row_gap}",
                j + 1,
                j + 2
            );
            assert!(
                b.lat < a.lat,
                "行间距应沿南北，第 {} 行应比下一行靠北",
                j + 1
            );
            assert!(
                (a.lon - b.lon).abs() < 1e-9,
                "同一 along 位置上下相邻行应同经度（行距沿南北）"
            );
        }
        // 第 2 行（奇数行）反向：由东向西。
        assert!(wps[2].lon > wps[3].lon, "奇数行应反向");
    }

    #[test]
    fn grid_angle_out_of_range_is_rejected() {
        for bad in [-0.1, 360.1, f64::NAN, f64::INFINITY] {
            let err = instantiate(
                "copter_grid",
                VehicleKind::Copter,
                (47.0, 8.0),
                &one("angle_deg", bad),
            )
            .expect_err("非法扫描方向必须报错");
            assert!(err.contains("扫描方向"), "{bad}: {err}");
        }
    }

    #[test]
    fn rotated_grid_still_rejects_antimeridian_and_polar_overflow() {
        // 90° 朝向、足够长的行沿东西跨过 ±180° 经线：必须报错，不能悄悄 wrap 到日期线另一边。
        let mut vals = BTreeMap::new();
        vals.insert("length_m".to_string(), 4000.0);
        vals.insert("spacing_m".to_string(), 20.0);
        vals.insert("lines".to_string(), 3.0);
        vals.insert("angle_deg".to_string(), 90.0);
        let err = instantiate("copter_grid", VehicleKind::Copter, (10.0, 179.995), &vals)
            .expect_err("旋转后的网格跨过日期线必须报错");
        assert!(err.contains("越界"), "{err}");
        // 90° 朝向贴近北极：行距沿南北，north = -(j-half)*spacing 把北侧行推出 90°N。
        let mut vals = BTreeMap::new();
        vals.insert("length_m".to_string(), 80.0);
        vals.insert("spacing_m".to_string(), 20.0);
        vals.insert("lines".to_string(), 3.0);
        vals.insert("angle_deg".to_string(), 90.0);
        let err = instantiate("copter_grid", VehicleKind::Copter, (89.9999, 0.0), &vals)
            .expect_err("极区内旋转后的网格越界必须报错");
        assert!(err.contains("越界"), "{err}");
    }

    #[test]
    fn polar_overflow_is_an_error() {
        let mut vals = BTreeMap::new();
        vals.insert("length_m".to_string(), 80.0);
        vals.insert("spacing_m".to_string(), 20.0);
        vals.insert("lines".to_string(), 3.0);
        let err = instantiate("copter_grid", VehicleKind::Copter, (89.9999, 0.0), &vals)
            .expect_err("越过北极的航线必须报错");
        assert!(err.contains("越界"), "{err}");
    }

    #[test]
    fn corridor_default_builds_symmetric_alternating_scan_lines() {
        let center = (47.0, 8.0);
        let items = instantiate("copter_corridor", VehicleKind::Copter, center, &none())
            .expect("默认参数应能生成");
        // TAKEOFF(1) + 4 行 × 2 点 + RTL(1) = 10 条；
        // lines = floor(width/spacing)+1 = floor(60/20)+1 = 4。
        assert_eq!(items.len(), 1 + 2 * 4 + 1);
        assert_eq!(items.first().unwrap().command, 22);
        assert_eq!(items.last().unwrap().command, 20);
        assert_eq!(
            (items[0].lat, items[0].lon, items[0].alt),
            (center.0, center.1, 30.0)
        );
        let rtl = items.last().unwrap();
        assert_eq!(
            (rtl.lat, rtl.lon, rtl.alt),
            (center.0, center.1, 30.0),
            "RTL 在中心、默认高度 30 m"
        );
        for (i, w) in items.iter().enumerate() {
            assert_eq!(w.seq as usize, i);
            assert_eq!(w.frame, 6);
            assert_eq!(w.alt, 30.0, "默认 alt_m=30，全程同高");
            assert!(matches!(w.command, 16 | 20 | 22));
        }
        let wps = nav_points(&items);
        assert_eq!(wps.len(), 8);
        // 每行：沿正南北 200 m，行内两点同横向偏移。
        // bearing=0 时偶数行由南向北、奇数行由北向南；横向偏移 = -width/2 + k*spacing。
        let mut lateral_offsets = Vec::new();
        for (k, row) in wps.chunks(2).enumerate() {
            let (e0, n0) = en_offset(center, row[0]);
            let (e1, n1) = en_offset(center, row[1]);
            let want_lateral = -30.0 + k as f64 * 20.0;
            assert!(
                (e0 - want_lateral).abs() < 0.01 && (e1 - want_lateral).abs() < 0.01,
                "第 {} 行横向偏移应为 {want_lateral} m，实际 {e0} / {e1}",
                k + 1
            );
            assert!(
                (row[0].lon - row[1].lon).abs() < 1e-12,
                "第 {} 行应沿正南北（同经线）",
                k + 1
            );
            let along_span = (n1 - n0).abs();
            assert!(
                (along_span - 200.0).abs() < 0.01,
                "第 {} 行沿线跨度应约 length=200 m，实际 {along_span}",
                k + 1
            );
            assert!(
                (n0.abs() - 100.0).abs() < 0.05 && (n1.abs() - 100.0).abs() < 0.05,
                "第 {} 行端点应沿中心线方向对称 ±length/2，实际 {n0} / {n1}",
                k + 1
            );
            if k % 2 == 0 {
                assert!(n1 > n0 && row[1].lat > row[0].lat, "偶数行应由南向北");
            } else {
                assert!(n0 > n1 && row[0].lat > row[1].lat, "奇数行应由北向南");
            }
            lateral_offsets.push(e0);
        }
        // 首末行横向位置关于中心线对称，且都不超过 width/2 = 30 m。
        let first = lateral_offsets[0];
        let last = lateral_offsets[3];
        assert!(
            (first + last).abs() < 0.01,
            "首末行应关于中心线对称：{first} / {last}"
        );
        assert!((first + 30.0).abs() < 0.01 && (last - 30.0).abs() < 0.01);
        for e in &lateral_offsets {
            assert!(e.abs() <= 30.0 + 0.01, "行横向偏移不得超出 ±width/2：{e}");
        }
        // 相邻行横向间距 ≈ spacing = 20 m。
        for w in lateral_offsets.windows(2) {
            assert!((w[1] - w[0] - 20.0).abs() < 0.01, "行距应约 20 m：{w:?}");
        }
        // 相邻行方向交替。
        for k in 0..3 {
            let a = wps[2 * k];
            let b = wps[2 * k + 1];
            let c = wps[2 * (k + 1)];
            let d = wps[2 * (k + 1) + 1];
            assert_ne!(
                b.lat > a.lat,
                d.lat > c.lat,
                "第 {} 与第 {} 行方向应交替",
                k + 1,
                k + 2
            );
        }
    }

    #[test]
    fn corridor_bearing_90_runs_east_west_with_rows_spaced_north_south() {
        let center = (47.0, 8.0);
        let items = instantiate(
            "copter_corridor",
            VehicleKind::Copter,
            center,
            &one("bearing_deg", 90.0),
        )
        .expect("应能生成");
        // TAKEOFF + 4 行 × 2 点 + RTL = 10 条，朝向不改变条目数。
        assert_eq!(items.len(), 1 + 2 * 4 + 1);
        let wps = nav_points(&items);
        assert_eq!(wps.len(), 8);
        let mut north_offsets = Vec::new();
        for (k, row) in wps.chunks(2).enumerate() {
            let (e0, n0) = en_offset(center, row[0]);
            let (e1, n1) = en_offset(center, row[1]);
            // 行沿东西：同纬度（同北向偏移），东向偏移相差整条长度 200 m。
            assert!(
                (row[0].lat - row[1].lat).abs() < 1e-12,
                "bearing=90 第 {} 行应沿东西（同纬度）",
                k + 1
            );
            assert!((n1 - n0).abs() < 0.01);
            let e_span = e1 - e0;
            assert!(
                (e_span.abs() - 200.0).abs() < 0.01,
                "第 {} 行东向跨度应约 length=200 m，实际 {e_span}",
                k + 1
            );
            if k % 2 == 0 {
                assert!(row[0].lon < row[1].lon, "偶数行应由西向东");
                assert!(
                    (e0 + 100.0).abs() < 0.05,
                    "偶数行起点在西端 -length/2：{e0}"
                );
            } else {
                assert!(row[0].lon > row[1].lon, "奇数行应由东向西");
                assert!(
                    (e0 - 100.0).abs() < 0.05,
                    "奇数行起点在东端 +length/2：{e0}"
                );
            }
            // 横向右向 (east=cos b=0, north=-sin b=-1)：north = -lateral = 30 - k*20，
            // 行从北往南排开，相邻行距沿南北。
            let want_north = 30.0 - k as f64 * 20.0;
            assert!(
                (n0 - want_north).abs() < 0.01,
                "第 {} 行北向偏移应为 {want_north} m，实际 {n0}",
                k + 1
            );
            north_offsets.push(n0);
        }
        assert!((north_offsets[0] - 30.0).abs() < 0.01);
        assert!((north_offsets[3] + 30.0).abs() < 0.01);
        for w in north_offsets.windows(2) {
            assert!(
                (w[0] - w[1] - 20.0).abs() < 0.01,
                "相邻行应沿南北相距约 spacing=20 m：{w:?}"
            );
        }
        // 第 0 行终点与第 1 行起点 same along=+length/2：只差一个行距（正南 20 m，同经度）。
        let (_, n_end0) = en_offset(center, wps[1]);
        let (_, n_start1) = en_offset(center, wps[2]);
        assert!(n_end0 > n_start1, "行间距应沿南北方向");
        assert!(
            (n_end0 - n_start1 - 20.0).abs() < 0.01,
            "北向行距应约 spacing=20 m，实际 {}",
            n_end0 - n_start1
        );
        assert!(
            (wps[1].lon - wps[2].lon).abs() < 1e-9,
            "同一 along 端点应同经度"
        );
    }

    #[test]
    fn corridor_non_multiple_width_uses_floor_lines_and_keeps_last_row_inside() {
        let center = (47.0, 8.0);
        let mut vals = BTreeMap::new();
        vals.insert("width_m".to_string(), 60.0);
        vals.insert("spacing_m".to_string(), 25.0);
        let items =
            instantiate("copter_corridor", VehicleKind::Copter, center, &vals).expect("应能生成");
        // 锁定的取舍：lines = floor(width/spacing)+1 = floor(2.4)+1 = 3，
        // 偏移为 -30 / -5 / +20；最后一行不超过 +30（右侧余量 10 m，覆盖略小于总宽），
        // 不把最后一行推出去；相邻行距恒为 spacing。
        assert_eq!(items.len(), 1 + 2 * 3 + 1);
        let wps = nav_points(&items);
        assert_eq!(wps.len(), 6);
        let offsets: Vec<f64> = wps
            .chunks(2)
            .map(|row| en_offset(center, row[0]).0)
            .collect();
        for (got, want) in offsets.iter().zip([-30.0, -5.0, 20.0]) {
            assert!((got - want).abs() < 0.01, "横向偏移应为 {want}，实际 {got}");
        }
        assert!(offsets.iter().all(|e| e.abs() <= 30.0 + 0.01));
        for w in offsets.windows(2) {
            assert!((w[1] - w[0] - 25.0).abs() < 0.01, "行距应保持 spacing=25 m");
        }
        // 另一个非整除组合：60 / 25 = 2.4 → 3 行；若错误地用 ceil+1 会变成 4 行并越界。
        assert_eq!(offsets.len(), 3);
    }

    #[test]
    fn corridor_rejects_out_of_range_and_non_finite_params() {
        let cases: [(&str, f64, &str); 12] = [
            ("length_m", 19.9, "走廊长度"),
            ("length_m", 20000.1, "走廊长度"),
            ("width_m", 4.9, "走廊宽度"),
            ("width_m", 5000.1, "走廊宽度"),
            ("spacing_m", 0.0, "行距"),
            ("spacing_m", -1.0, "行距"),
            ("spacing_m", 0.9, "行距"),
            ("spacing_m", 1000.1, "行距"),
            ("bearing_deg", -0.1, "走廊走向"),
            ("bearing_deg", 360.1, "走廊走向"),
            ("alt_m", 4.9, "高度"),
            ("alt_m", 500.1, "高度"),
        ];
        for (key, bad, label) in cases {
            let err = instantiate(
                "copter_corridor",
                VehicleKind::Copter,
                (47.0, 8.0),
                &one(key, bad),
            )
            .expect_err("越界参数必须报错");
            assert!(
                err.contains(label),
                "{key}={bad} 的错误应点名「{label}」：{err}"
            );
            assert!(err.contains("超出范围"), "{key}={bad} 应为范围错误：{err}");
        }
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let err = instantiate(
                "copter_corridor",
                VehicleKind::Copter,
                (47.0, 8.0),
                &one("length_m", bad),
            )
            .expect_err("非有限参数必须报错");
            assert!(err.contains("不是有效数字"), "{bad}: {err}");
        }
        // 走廊没有 integer=true 的参数：规格里所有参数都是连续量，小数应合法。
        let mut vals = BTreeMap::new();
        vals.insert("length_m".to_string(), 200.5);
        vals.insert("width_m".to_string(), 60.5);
        vals.insert("spacing_m".to_string(), 10.5);
        let items = instantiate("copter_corridor", VehicleKind::Copter, (47.0, 8.0), &vals)
            .expect("连续参数允许小数");
        assert!(!items.is_empty());
        // 未知参数名照样拒绝（走廊用 bearing_deg，angle_deg 是 grid 的参数）。
        let err = instantiate(
            "copter_corridor",
            VehicleKind::Copter,
            (47.0, 8.0),
            &one("angle_deg", 10.0),
        )
        .expect_err("走廊没有 angle_deg 参数");
        assert!(err.contains("angle_deg"), "{err}");
    }

    #[test]
    fn corridor_rejects_antimeridian_and_polar_overflow() {
        // 日期线：宽 5000 m 的最右行越过 180° → offset_m 会 wrap 到另一侧，check_generated 必须拒绝。
        let mut vals = BTreeMap::new();
        vals.insert("width_m".to_string(), 5000.0);
        vals.insert("spacing_m".to_string(), 1000.0);
        let err = instantiate(
            "copter_corridor",
            VehicleKind::Copter,
            (10.0, 179.995),
            &vals,
        )
        .expect_err("走廊跨过日期线必须报错");
        assert!(err.contains("越界"), "{err}");
        // 极区：默认 bearing=0（沿南北）长 200 m，终点在中心以北 100 m；
        // 中心距北极约 11 m → 纬度越过 90°N，offset_m 返回 None。
        let err = instantiate(
            "copter_corridor",
            VehicleKind::Copter,
            (89.9999, 0.0),
            &none(),
        )
        .expect_err("极区内走廊越过 90°N 必须报错");
        assert!(err.contains("越界"), "{err}");
    }

    #[test]
    fn structure_default_builds_ascending_layers_with_alternating_directions() {
        let center = (47.0, 8.0);
        let items = instantiate("copter_structure", VehicleKind::Copter, center, &none())
            .expect("默认参数应能生成");
        let layers = 3usize;
        let per_layer = 8usize;
        // TAKEOFF + 3 层 × 8 点 + RTL。
        assert_eq!(items.len(), 1 + layers * per_layer + 1);
        assert_eq!(items.first().unwrap().command, 22);
        assert_eq!(items.last().unwrap().command, 20);
        for (i, w) in items.iter().enumerate() {
            assert_eq!(w.seq as usize, i);
            assert_eq!(w.frame, 6);
            assert!(w.alt.is_finite());
            assert!(matches!(w.command, 16 | 20 | 22));
        }
        // 起飞在中心、起始高度 20；返航在中心、最后一层高度 20 + (3-1)*10 = 40。
        assert_eq!(
            (items[0].lat, items[0].lon, items[0].alt),
            (center.0, center.1, 20.0)
        );
        let rtl = items.last().unwrap();
        assert_eq!(
            (rtl.lat, rtl.lon, rtl.alt),
            (center.0, center.1, 40.0),
            "RTL 高度应为最后一层高度"
        );
        let mut prev_layer_alt = items[0].alt;
        let mut layer_bearings: Vec<Vec<f64>> = Vec::new();
        for k in 0..layers {
            let layer = &items[1 + k * per_layer..1 + (k + 1) * per_layer];
            let want_alt = 20.0 + k as f64 * 10.0;
            if k > 0 {
                assert!(
                    (want_alt - prev_layer_alt - 10.0).abs() < 1e-9,
                    "第 {} 层应比上一层升高 10 m",
                    k + 1
                );
            }
            prev_layer_alt = want_alt;
            let mut bearings = Vec::new();
            for (i, w) in layer.iter().enumerate() {
                assert_eq!(w.command, 16);
                assert_eq!(w.alt, want_alt, "第 {} 层第 {} 点高度", k + 1, i + 1);
                // 同层每个点到中心的距离 ≈ radius（默认 30 m，haversine 容差 0.05 m）。
                let d = haversine_m(center.0, center.1, w.lat, w.lon);
                assert!(
                    (d - 30.0).abs() < 0.05,
                    "第 {} 层第 {} 点距中心 {d} m，应约 30 m",
                    k + 1,
                    i + 1
                );
                // 方位角：偶数层升序 0,45,...,315；奇数层降序 315,270,...,0。
                let idx = if k % 2 == 0 { i } else { per_layer - 1 - i };
                let want_brg = 360.0 * idx as f64 / per_layer as f64;
                let got_brg = bearing_from(center, w);
                let diff = (got_brg - want_brg)
                    .abs()
                    .min(360.0 - (got_brg - want_brg).abs());
                assert!(
                    diff < 1e-6,
                    "第 {} 层第 {} 点方位角 {got_brg}°，应约 {want_brg}°",
                    k + 1,
                    i + 1
                );
                bearings.push(got_brg);
            }
            layer_bearings.push(bearings);
        }
        // 层间高度逐层增加 layer_gap_m = 10。
        for k in 1..layers {
            let h_prev = items[1 + (k - 1) * per_layer].alt;
            let h_now = items[1 + k * per_layer].alt;
            assert!((h_now - h_prev - 10.0).abs() < 1e-9, "层高差应为 10 m");
        }
        // 奇数层方向反转：第 0/2 层方位角升序，第 1 层降序。
        let ascending = |bs: &[f64]| bs.windows(2).all(|w| w[1] > w[0]);
        let descending = |bs: &[f64]| bs.windows(2).all(|w| w[1] < w[0]);
        assert!(
            ascending(&layer_bearings[0]),
            "第 0 层应升序：{:?}",
            layer_bearings[0]
        );
        assert!(
            descending(&layer_bearings[1]),
            "第 1 层应降序：{:?}",
            layer_bearings[1]
        );
        assert!(
            ascending(&layer_bearings[2]),
            "第 2 层应升序：{:?}",
            layer_bearings[2]
        );
        // 相邻层首尾同方位角：第 0 层末 = 第 1 层首 = 315°；第 1 层末 = 第 2 层首 = 0°。
        for k in 0..layers - 1 {
            let tail = *layer_bearings[k].last().unwrap();
            let head = layer_bearings[k + 1][0];
            let diff = (tail - head).abs().min(360.0 - (tail - head).abs());
            assert!(diff < 1e-6, "相邻层首尾方位角应衔接：{tail}° vs {head}°");
        }
        assert!(
            (layer_bearings[1][0] - 315.0).abs() < 1e-6,
            "第 1 层应从 315° 起降序：{}",
            layer_bearings[1][0]
        );
        assert!(
            layer_bearings[2][0].abs() < 1e-6 || (360.0 - layer_bearings[2][0]).abs() < 1e-6,
            "第 2 层应从正北 0° 起升序：{}",
            layer_bearings[2][0]
        );
    }

    #[test]
    fn structure_single_layer_is_valid_and_rtl_uses_that_layer_altitude() {
        let center = (47.0, 8.0);
        let layers = 1usize;
        let per_layer = 3usize;
        let mut vals = BTreeMap::new();
        vals.insert("layers".to_string(), layers as f64);
        vals.insert("per_layer".to_string(), per_layer as f64);
        let items = instantiate("copter_structure", VehicleKind::Copter, center, &vals)
            .expect("单层应合法");
        assert_eq!(items.len(), 1 + layers * per_layer + 1);
        for w in &items[1..4] {
            assert_eq!(w.command, 16);
            assert_eq!(w.alt, 20.0, "单层只有起始高度，不升高");
            let d = haversine_m(center.0, center.1, w.lat, w.lon);
            assert!(
                (d - 30.0).abs() < 0.05,
                "点应距中心约 radius=30 m，实际 {d}"
            );
        }
        let rtl = items.last().unwrap();
        assert_eq!(rtl.command, 20);
        assert_eq!((rtl.lat, rtl.lon), (center.0, center.1));
        assert_eq!(rtl.alt, 20.0, "单层 RTL 高度 = alt_m + (1-1)*gap = alt_m");
    }

    #[test]
    fn structure_rejects_invalid_params() {
        let cases: [(&str, f64, &str, &str); 13] = [
            ("layers", 0.0, "层数", "超出范围"),
            ("layers", 21.0, "层数", "超出范围"),
            ("layers", 2.5, "层数", "整数"),
            ("per_layer", 2.0, "每层航点数", "超出范围"),
            ("per_layer", 37.0, "每层航点数", "超出范围"),
            ("per_layer", 8.5, "每层航点数", "整数"),
            ("radius_m", 4.9, "环绕半径", "超出范围"),
            ("radius_m", 2000.1, "环绕半径", "超出范围"),
            ("alt_m", 4.9, "起始高度", "超出范围"),
            ("alt_m", 500.1, "起始高度", "超出范围"),
            ("layer_gap_m", 0.9, "层间升高", "超出范围"),
            ("layer_gap_m", 200.1, "层间升高", "超出范围"),
            ("layers", f64::NAN, "层数", "不是有效数字"),
        ];
        for (key, bad, label, hint) in cases {
            let err = instantiate(
                "copter_structure",
                VehicleKind::Copter,
                (47.0, 8.0),
                &one(key, bad),
            )
            .expect_err("非法参数必须报错");
            assert!(
                err.contains(label),
                "{key}={bad} 的错误应点名「{label}」：{err}"
            );
            assert!(
                err.contains(hint),
                "{key}={bad} 的错误应包含「{hint}」：{err}"
            );
        }
        // 未知参数名拒绝，不静默忽略。
        let err = instantiate(
            "copter_structure",
            VehicleKind::Copter,
            (47.0, 8.0),
            &one("bogus", 1.0),
        )
        .expect_err("未知参数必须报错");
        assert!(err.contains("bogus"), "{err}");
    }

    #[test]
    fn structure_polar_overflow_is_rejected() {
        // 中心距北极约 11 m，半径 30 m 的环绕越过极点；destination 会把经度绕到日期线另一边，
        // 生成后的检查必须拒绝这种「悄悄换到另一边」的点（中心经度取 100° 使回绕相对中心 > 180°）。
        let err = instantiate(
            "copter_structure",
            VehicleKind::Copter,
            (89.9999, 100.0),
            &none(),
        )
        .expect_err("极区环绕越界必须报错");
        assert!(err.contains("越界"), "{err}");
        // 正常高纬但未越界的环绕仍然合法。
        let items = instantiate(
            "copter_structure",
            VehicleKind::Copter,
            (60.0, 8.0),
            &none(),
        )
        .expect("正常区域应能生成");
        assert_eq!(items.len(), 26);
    }
}
