//! geofence_generator — 地理围栏生成器（ArduPilot WebTools GeofenceGenerator 的原生 Rust 重写 + RGCS 围栏导出）。
//!
//! ## 来源与许可
//!
//! - 上游：GPL-3.0-only，https://github.com/ArduPilot/WebTools ，commit
//!   6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49。
//! - 参考文件：GeofenceGenerator/GeofenceGenerator.js（sha256
//!   6646E63481EDC89685C54E0DDFFF7F8435F7C6FF7ED13326CEAF5C7A89D56965）、
//!   GeofenceGenerator/index.html、GeofenceGenerator/Readme.md、Libraries/Array_Math.js（sha256
//!   60859FF3C1117234A0AB1BAD05E2A5608309E306AB9EDCF9D3E34727B1FEF7D8）。
//! - 本文件是 **Rust 重写**：只移植数学/算法与输出格式（坐标投影、Visvalingam–Whyatt 简化、
//!   圆形替换、QGC WPL 110 围栏项写出），不复制上游页面、Leaflet/Overpass/OSM 瓦片/JS 资源，
//!   不访问网络。本 crate 许可 GPL-3.0-or-later，与上游 GPL-3.0 兼容。
//! - 修改说明（相对上游）：
//!   1. 不实现在线地图/Overpass 检索/裁剪（upstream request()/add_crop()/turf.intersect）：
//!      RGCS 由地图 UI 提供坐标，Rust 只做几何校验、简化与导出；不依赖 Leaflet/OSM/unpkg。
//!   2. 修正上游自交检测：polygon_intersects_sweep() 里 lines[i] = ((x[i],y[i]), (x[j],y[j]))
//!      受 JS 逗号运算符影响，lines[i] 实际是数字 y[j]；随后 line_intersects() 读 new_line[0] /
//!      active[i][1] 抛 TypeError（参考运行 7/7 用例均抛 “Cannot read properties of undefined”）。
//!      该函数在上游也从未被调用（死代码），所以上游会对自交多边形照常生成围栏。
//!      RGCS 用正确的线段相交判定做校验：自交/折返/洞越界 → valid=false、errors 说明、
//!      不生成任何导出（正确性优先）；结果里保留输入面积/质心/包围盒与自交位置供 UI 标注。
//!   3. 上游只输出简化后的 .waypoints；RGCS 额外返回输入/简化后的面积、质心、包围盒、
//!      顶点数、自交信息，并生成可直接送入 RGCS 的围栏定义（见下）。
//!   4. 上游 generate_fence() 在简化前把每个环循环左移 228 个点（循环执行 228 次 push(shift())）。
//!      为与上游 .waypoints 逐字节一致，RGCS 的 .waypoints_text 也按该顺序输出；但
//!      simplified 字段与 rgcs_polygon 的顶点按“原输入顶点顺序”（仅保留幸存点）返回，
//!      避免用户在地图上看到顶点起点莫名变化。legacy_rotation=false 可关闭 228 旋转
//!      （此时 .waypoints 顺序从原始首点开始，不再与上游逐字节一致）。
//!   5. 上游圆形替换判据是 |π·r_mean² − polygon_area| < area_threshold（默认 100 m²），
//!      r_mean = 到“算术平均中心”的平均距离；RGCS 逐式复刻（含节点总数 <= min_nodes 时
//!      提前返回、不做圆形替换；舍入顺序也保持一致以便对上真实参考）。被识别成圆的环
//!      在 .waypoints 中写 5003/5004（param1 = 半径，无顶点展开）。
//!   6. 上游把 GeoJSON MultiPolygon 拆成多个独立 feature 各自简化；RGCS 把一次请求里的
//!      所有环（各多边形外环+洞、按输入顺序）放进同一个简化节点预算（min_nodes/max_nodes
//!      按全部环的总节点数计），与上游单个 feature 内多环（外环+洞）语义一致，且保证
//!      输出的多边形顶点总数 <= max_nodes。每个多边形可带 holes（洞）。
//!   7. 直接输入圆（center + radius_m）是 RGCS 扩展：上游只能从地图多边形识别圆形。
//!      圆不参与简化；.waypoints 直接写 5003/5004；RGCS 的 fence.polygon.set 只收多边形，
//!      故另用 circle_polygon_segments（默认 36）生成正多边形近似作为 rgcs_polygon。
//!   8. 可选日志输入（RGCS 扩展）：log_track=true 时从当前 DataFlash 日志的 GPS 轨迹
//!      （Status>=2 的有效定位）求凸包作为包含型多边形；圆 center 可写 "log"/"home"/"auto"
//!      或省略，此时取日志里最后一个有效 HOME → GPS → POS 定位点（记录来源）。上游无日志输入。
//!   9. 上游 .waypoints 序号从 1 开始（无 home 行）；RGCS 逐字节保持这一输出格式。
//!      上游 .waypoints 的 lat/lon 用 toFixed(6)，圆形半径用 JS 数字默认字符串化；RGCS 用
//!      {:.6} 与 Rust f64 Display（最短往返）复刻。实测：5 个合法多边形参考用例逐字节一致；
//!      圆形用例半径 RGCS=59.999848680050086 vs 上游 59.99984868008783（差 3.8e-11 m，相对
//!      6.3e-13，来自 libm/JS 三角与幂运算的末位舍入），按 1e-9 m 容差通过（文本非逐字节）。
//!  10. 未移植：Leaflet 地图/选区/裁剪（turf.intersect）、Overpass 查询、OSM 名称/多语言弹窗、
//!      FileSaver 下载、题注/提示 UI、restoreview。这些由 RGCS 前端地图视图承担。
//!  11. 修正上游 wrap_180 对经差 < -180° 的处理（JS 的 % 对负数返回负余数，-190° 会原样返回 -190°）；
//!      RGCS 用 rem_euclid 归一到 [-180, 180)，使跨 ±180° 经线的围栏投影正确。常规经差范围内
//!      与上游逐位一致（黄金用例均不跨经线）。
//!  12. 行号/引用均基于上游 commit 6a1e594；黄金参考见 tests/fixtures/geofence_generator/。
//!
//! ## 算法要点
//!
//! - 坐标投影（上游 convertToCartesian / convertFromCartesian）：以首个输入点为原点，
//!   x = (lat−lat0)·LATLON_TO_M（北向），y = wrap180(lon−lon0)·LATLON_TO_M·longitude_scale(平均纬度)（东向）；
//!   LATLON_TO_M = 6378100·π/180，longitude_scale(lat)=max(cos(lat·π/180), 0.01)。
//!   面积/周长/质心都在该局部等距圆柱投影平面内计算；小范围围栏误差可忽略，跨数十公里
//!   仍有约 0.1% 量级投影误差（与上游口径一致；非椭球/测地面积），已在文档说明。
//! - 面积：鞋带公式（开环，不重复首点）；质心：面积加权鞋带质心，洞按负权扣除。
//! - 简化：Visvalingam–Whyatt（三角面积阈值 area_threshold_m2=100，min_nodes=50，max_nodes=250），
//!   全局每次删除“最小三角面积”的非最小环顶点；删除前用上游同款 line_intersects 检查
//!   (prev→next) 是否与不相邻边相交，会相交则置 +inf 跳过；环到 3 点后不再删；
//!   节点总数 <= min_nodes 或（最小三角面积 > 阈值 且 节点总数 <= max_nodes）时停止。
//!   简化前可选（默认）按上游循环左移 228 个点。
//! - 圆形替换：见修改说明 5。被替换的环在输出中为 Circle（中心=算术平均，半径=r_mean）。
//! - 自交/有效性校验（RGCS 新增，正确性优先）：逐环 O(n²) 线段相交 + 折返尖刺检测；
//!   洞必须在外环内且与外环/其它洞不相交、不嵌套；面积<=0 无效；总顶点数上限 10000。
//!   无效几何 → valid=false + errors，不做简化/导出（导出字段为 null）。
//!
//! ## 输入参数（params JSON 对象；未知键忽略）
//!
//! 几何（至少一种；坐标对象为 {lat, lon}，也接受 {lat, lng}；数组形式为 [lat, lon]）：
//! - polygons: [ { vertices:[{lat,lon},...], holes?:[[{lat,lon},...],...], inclusion?:bool, name?:string }, ... ]
//!   首尾闭合点可重复给出（自动去掉）；连续重复点自动去重并写 warning；至少 3 个不同顶点。
//!   inclusion 默认取顶层 inclusion（默认 true）；排除型多边形不允许 holes。
//! - circles: [ { center:{lat,lon}|[lat,lon]|"log"|"home"|"auto", radius_m:number(>0,<=100000),
//!   inclusion?:bool, name?:string }, ... ]
//! - 单几何简写：vertices + 可选 holes（单个多边形）；或 radius_m + 可选 center（单个圆；
//!   center 省略 = 从日志取定位点）。与 polygons / circles 同时给出 → BadParams。
//! - log_track: bool，默认 false。true 时用当前日志 GPS 轨迹凸包追加一个包含型多边形
//!   （可再配合 polygons/circles）；需要 DataFlash 日志，否则 BadParams / NotDataFlash。
//! - track_start_s / track_end_s: 可选，秒（日志 TimeUS/1e6），限定轨迹时间窗；须 0<=start<end。
//!
//! 选项（顶层）：
//! - simplify: bool，默认 true（关闭时按原顺序原顶点数输出，不做 228 旋转/圆形替换；
//!   总顶点数须 <=2000，否则 BadParams；此时 .waypoints 不再与上游默认输出一致）。
//! - area_threshold_m2: 默认 100（>=0）；min_nodes: 默认 50（3..=253）；max_nodes: 默认 250（3..=253，>=min_nodes）。
//! - legacy_rotation: bool，默认 true（简化前左移 228 点，与上游一致）。
//! - circle_polygon_segments: 0 或 8..=253，默认 36；单个包含型圆（或简化成圆的单多边形）
//!   生成 rgcs_polygon 时用正 N 边形近似；0 = 不生成 rgcs_polygon。
//! - file_name / name: 导出文件基名（默认 "geofence"；/ 与 \ 替换为 _，去掉控制字符/首尾点）。
//!   name 也用作单几何简写的几何名。
//! - inclusion: bool，默认 true（简写几何/日志轨迹的默认包含/排除属性）。
//! - return_point: 可选 {lat,lon}/[lat,lon]；显式返航点。仅用于单包含几何；若不在围栏内则
//!   给出 warning 并自动改用内部点（见 return_point_source=params_outside_fallback）。
//!
//! 非法值（类型不符、越界、坐标非有限、顶点不足、未知字符串枚举等）→ ToolError::BadParams（中文原因）。
//! 日志缺失/非 DataFlash 且确实需要日志（log_track 或圆心取自日志）→ BadParams / NotDataFlash。
//!
//! ## 结果 JSON schema（schema=1, kind="geofence_generator"；长度 m、面积 m²、角度由经纬度表示）
//!
//! {
//!   "schema": 1, "kind": "geofence_generator",
//!   "valid": bool,                         // 输入几何与简化结果全部有效；false 时导出为 null
//!   "inputs": { simplify, area_threshold_m2, min_nodes, max_nodes, legacy_rotation,
//!               circle_polygon_segments, file_name, inclusion_default, return_point,
//!               log_used, log_kind, log_anchor:{lat,lon,source:"home"|"gps"|"pos"}|null,
//!               log_track:{point_count,message:"GPS",first_fix_s,last_fix_s,window_start_s,window_end_s}|null },
//!   "geometries": [ {
//!       "index": 0, "name": "...", "role": "inclusion"|"exclusion",
//!       "source": "polygon"|"circle"|"log_track",
//!       "valid": bool, "errors": ["..."], "warnings": ["..."],
//!       "input": {                        // 原始输入几何的度量（未简化）
//!          "type": "polygon"|"circle",
//!          "outer_vertex_count": n, "hole_count": h, "vertex_count": n+Σholes,
//!          "area_m2": 净面积(外环−洞；圆为 πr²), "perimeter_m": 外环+洞周长 / 2πr,
//!          "centroid": {lat,lon}|null, "bbox": {south,west,north,east},
//!          "self_intersection": bool, "self_intersection_location": {ring,ring_role,edge_a,edge_b}|null,
//!          "holes_inside_outer": bool|null,
//!          "center": {lat,lon}?, "radius_m": number?, "center_source": "params"|"home"|"gps"|"pos"?   // 仅圆
//!       },
//!       "simplified": null|{             // 仅全部输入有效时非 null
//!          "type": "polygon"|"circle",   // 外环类型（被识别成圆时为 circle）
//!          "vertex_count": n,             // 所有多边形环的顶点总数（圆环不计）
//!          "area_m2": 净面积, "perimeter_m": 净周长,
//!          "centroid": {lat,lon}|null, "bbox": {south,west,north,east},
//!          "self_intersection": bool,
//!          "circle": {center:{lat,lon}, radius_m}|null,       // 外环为圆时
//!          "vertices": [{lat,lon},...],                        // 外环多边形顶点（原始顺序，仅幸存点）；圆为 []
//!          "holes": [[{lat,lon},...],...],                     // 洞（多边形）；圆洞见 rings/hole_circles
//!          "hole_circles": [{center:{lat,lon},radius_m},...],
//!          "rings": [ {role:"outer"|"hole", index:0|1.., kind:"polygon"|"circle",
//!                      vertex_count, area_m2, centroid, self_intersection,
//!                      vertices?:[...], circle?:{center,radius_m}} ]
//!       }
//!     }, ... ],
//!   "summary": {
//!       "geometry_count", "inclusion_count", "exclusion_count",
//!       "polygon_count", "circle_count",                  // 输入几何计数
//!       "input_valid": bool, "simplified_valid": bool,
//!       "simplification_applied": bool, "circle_conversion_count": n,   // 简化时由多边形环变成圆的环数
//!       "input_vertex_count", "output_vertex_count", "output_polygon_ring_count",
//!       "output_circle_count", "waypoints_item_count",
//!       "input_inclusion_area_m2", "input_exclusion_area_m2", "input_net_area_m2",
//!       "output_inclusion_area_m2", "output_exclusion_area_m2", "output_net_area_m2",
//!       "centroid": {lat,lon}|null,          // 输入净面积加权质心（含排除区负权）
//!       "output_centroid": {lat,lon}|null,   // 简化后净面积加权质心
//!       "self_intersection": bool
//!     },
//!   "export": {
//!       "waypoints_file_name": "<base>.waypoints", "waypoints_item_count": n,
//!       "waypoints_text": "QGC WPL 110\n..."|null,       // 与上游 generate_fence 输出逐字节一致（默认选项下）
//!       "param_file_name": "<base>.param",
//!       "param_text": "FENCE_ENABLE,1\nFENCE_TYPE,4\n"|null,   // 仅伴随参数：启用 + 多边形围栏位
//!       "params": [{name,value}...]|[],                    // 同上结构化
//!       "fence_type_mask": 4|null,                          // ArduPilot FENCE_TYPE bit2=Polygon
//!       "param_notes": ["..."],                            // .param 的适用范围/未含项说明
//!       "rgcs_polygon": {type:"fence.polygon.set", return_point:{lat,lon}, vertices:[{lat,lon},...]}|null,
//!       "rgcs_polygon_source": "polygon"|"circle_approx"|null,
//!       "rgcs_polygon_notes": ["..."],                      // 为何无 rgcs_polygon / 圆近似说明
//!       "return_point": {lat,lon}|null, "return_point_source": "params"|"centroid"|"vertex_mean"|
//!             "interior_scan"|"params_outside_fallback"|"circle_center"|"outer_vertex_fallback"|null,
//!       "return_point_inside": bool|null
//!     },
//!   "warnings": ["..."]                    // 顶层（含各几何 warnings 的汇总）；无则 []
//! }
//!
//! 导出说明（RGCS 原生可用的三种形式）：
//! - rgcs_polygon：可直接作为 WS 帧 {"type":"fence.polygon.set", ...} 的内容（已带 type、
//!   return_point、vertices；vertices 3..=253 个 {lat,lon}）；由 crates/server/src/fence_cmd.rs
//!   的 parse_polygon 接收后经 FENCE_POINT 协议上传。仅当“恰好一个包含型多边形且无洞/无排除/
//!   无其它几何”时由简化后的外环生成；单个圆/被识别成圆的单多边形用 circle_polygon_segments
//!   边形近似（默认 36）；其余情况为 null 并在 rgcs_polygon_notes 说明。
//! - waypoints_text：QGC WPL 110（上游 generate_fence 格式，序号从 1 开始，frame=3）：
//!   5001 包含多边形 / 5002 排除多边形（每顶点一行，param1=该环顶点数，alt=顶点序号）、
//!   5003 包含圆 / 5004 排除圆（一行，param1=半径 m）。适用于 Mission Planner / QGC 围栏导入；
//!   RGCS 目前不直接上传 5001–5004 任务项（除 rgcs_polygon 外）。
//! - param_text：仅 FENCE_ENABLE=1 与 FENCE_TYPE=4（ArduPilot FENCE_TYPE bit2=Polygon，
//!   依据 data/apm.pdef.xml：bit0=Altitude、bit1=Circle、bit2=Polygon；注意 RGCS 的
//!   web/src/studio/panels/defs/fence.json 里 bit 说明与之不一致，以飞控固件 pdef 为准）。
//!   不写 FENCE_TOTAL（由 fence.polygon.set 上传协议先写再推点）、不写 FENCE_ACTION/
//!   FENCE_RADIUS/FENCE_MARGIN（保留用户现值）；多边形顶点/圆项不在 .param 内。
//!   FENCE_RADIUS 仅适用于以 Home 为圆心的圆围栏，本工具不生成（输入圆圆心是显式坐标）。
//!   写入飞控仍须走 RGCS 现有参数确认/上传流程，不自动写。
//!
//! ## 已知限制
//! - 面积/质心为局部等距圆柱投影平面量（与上游一致），不是椭球/测地面积；跨 ±180° 经线的
//!   围栏仅投影可用，bbox 不保证；环数/顶点数上限：几何数<=256、输入顶点总数<=10000。
//! - 自交校验为 O(n²)（额外做边包围盒预筛），10000 顶点最坏约 5000 万对，已在循环中检查取消。
//! - 圆形近似（circle_approx）的 rgcs_polygon 是逼近：面积略小于精确圆（36 边形约 99.76%），
//!   不能替代 .waypoints 的精确圆项；RGCS 的多边形围栏上传为单个包含多边形，不支持排除区。
//! - 不支持 home-centered 圆、ReturnPoint 独立任务项（5000）、FENCE_ALT_MAX/高度围栏、
//!   FENCE_ACTION 选择、多包含区合并、KML/GeoJSON 导出。
//! - 不实现 Overpass/OSM 数据获取与裁剪：输入坐标由 RGCS 地图或日志提供（不联网）。
//! - log_track 的凸包是保守外包（凸包不保留凹形轨迹）；简化可能再削掉少量角点（上游算法）。
//!
//! ## 黄金对照结果（真实 WebTools 6a1e594；tests/geofence_generator_golden.rs，4 tests）
//!
//! - 7 个上游参考用例（golden.json）：osm_canal（真实 OSM way 317656141，263 节点→50）、
//!   osm_zurichsee（真实 OSM relation 32362 outer 环，8091→250）、pentagon（5）、rect_hole（外 4+洞 4，
//!   5001/5002）、circle_60gon（60 边形→5003，上游半径 59.99984868008783）、wavy_120gon（120→55）、
//!   bowtie（自交）。5 个合法多边形用例 .waypoints_text 与上游 **逐字节一致**；circle_60gon 结构一致、
//!   半径差 3.8e-11 m（见修改说明 9，容差 1e-9 m）；bowtie 上游 polygon_intersects_sweep 抛
//!   TypeError 且 generate_fence 照常导出，RGCS 判自交（边 0 与边 2）、valid=false、不导出。
//! - 输入/输出面积、质心、bbox 与独立 JS 度量一致（容差见 golden.tolerances）。
//! - log_track（log_track.json）：真实 apm-copter.bin 的 605 个有效 GPS 点（Status>=2，全部）→
//!   17 顶点凸包 → 与上游对同一 hull 的输出逐字节一致（17<=min_nodes，仅做 228%17=7 旋转）；
//!   凸包覆盖全部轨迹点；center:"log" 取最后 GPS 定位 (30.2940464, 104.3784204, source=gps)。
//! - 未对标部分（上游无此功能/在线路径未运行）：直接圆输入、RGCS 多边形导出/返航点、
//!   log_track 凸包提取、Overpass/Leaflet/裁剪——由 Rust 单测、log_track 夹具与真实性说明覆盖。
//!
//! 黄金参考：tests/fixtures/geofence_generator/golden.json（真实上游 GeofenceGenerator.js 在
//! Edge headless 中运行所得：.waypoints 文本、简化点数、圆形半径；另有独立 JS 度量的面积/质心）。
//! 参考脚本在 .tmp/geofence-ref/（草稿，不进仓库）。

use std::f64::consts::PI;
use std::iter::once;

use logparse::{FileKind, LogFile};
use serde_json::{Value, json};

use crate::{Ctl, ToolError};

const SCHEMA: u32 = 1;
/// 上游 convertToCartesian 的经纬度→米系数（保持与 JS 相同的运算顺序：6378100 * (Math.PI / 180.0)）。
const LATLON_TO_M: f64 = 6378100.0 * (PI / 180.0);
const DEFAULT_AREA_THRESHOLD_M2: f64 = 100.0;
const DEFAULT_MIN_NODES: usize = 50;
const DEFAULT_MAX_NODES: usize = 250;
const RGCS_MAX_VERTICES: usize = 253;
const MAX_INPUT_VERTICES: usize = 10_000;
const MAX_GEOMETRIES: usize = 256;
const MAX_CIRCLE_RADIUS_M: f64 = 100_000.0;
const DEFAULT_CIRCLE_SEGMENTS: usize = 36;
const MIN_CIRCLE_SEGMENTS: usize = 8;
/// ArduPilot FENCE_TYPE bit2 = Polygon（见 data/apm.pdef.xml）。
const FENCE_TYPE_POLYGON: u32 = 4;

// ---------------------------------------------------------------------------
// 基础类型与 JSON 小工具
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
struct LatLon {
    lat: f64,
    lon: f64,
}

impl LatLon {
    fn to_json(self) -> Value {
        json!({ "lat": clean(self.lat), "lon": clean(self.lon) })
    }
}

/// 避免输出 -0.0。
fn clean(x: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x }
}

#[derive(Clone, Debug)]
struct Bbox {
    south: f64,
    west: f64,
    north: f64,
    east: f64,
}

impl Bbox {
    fn to_json(&self) -> Value {
        json!({
            "south": clean(self.south),
            "west": clean(self.west),
            "north": clean(self.north),
            "east": clean(self.east),
        })
    }
}

fn bbox_of_points(pts: &[LatLon]) -> Bbox {
    let mut b = Bbox {
        south: f64::INFINITY,
        west: f64::INFINITY,
        north: f64::NEG_INFINITY,
        east: f64::NEG_INFINITY,
    };
    for p in pts {
        b.south = b.south.min(p.lat);
        b.north = b.north.max(p.lat);
        b.west = b.west.min(p.lon);
        b.east = b.east.max(p.lon);
    }
    b
}

fn circle_bbox(c: LatLon, r: f64) -> Bbox {
    let dlat = r / LATLON_TO_M;
    let scale = longitude_scale(c.lat).max(0.01);
    let dlon = r / (LATLON_TO_M * scale);
    Bbox {
        south: (c.lat - dlat).max(-90.0),
        north: (c.lat + dlat).min(90.0),
        west: wrap_180(c.lon - dlon),
        east: wrap_180(c.lon + dlon),
    }
}

fn as_finite_f64(v: &Value, what: &str) -> Result<f64, ToolError> {
    match v.as_f64() {
        Some(x) if x.is_finite() => Ok(x),
        Some(_) => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.must_be_finite_number",
            "what" => what
        ))),
        None => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.must_be_number",
            "what" => what
        ))),
    }
}

fn opt_f64(p: &Value, key: &str) -> Result<Option<f64>, ToolError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => Ok(Some(as_finite_f64(v, key)?)),
    }
}

fn opt_bool(p: &Value, key: &str) -> Result<Option<bool>, ToolError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.must_be_bool",
            "key" => key
        ))),
    }
}

fn opt_str<'a>(p: &'a Value, key: &str) -> Result<Option<&'a str>, ToolError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.must_be_string",
            "key" => key
        ))),
    }
}

fn opt_usize(p: &Value, key: &str) -> Result<Option<usize>, ToolError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_u64() {
            Some(n) => Ok(Some(n as usize)),
            None => Err(ToolError::BadParams(i18n::tr!(
                "be.lt_geo.geofence.must_be_non_negative_integer",
                "key" => key
            ))),
        },
    }
}

fn sanitize_file_name(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '/' | '\\' => out.push('_'),
            c if c.is_control() => out.push('_'),
            c => out.push(c),
        }
    }
    let t = out.trim().trim_matches('.').trim();
    if t.is_empty() {
        "geofence".to_string()
    } else {
        t.to_string()
    }
}

// ---------------------------------------------------------------------------
// 选项解析
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Options {
    simplify: bool,
    area_threshold_m2: f64,
    min_nodes: usize,
    max_nodes: usize,
    legacy_rotation: bool,
    circle_segments: usize,
    file_name: String,
    inclusion_default: bool,
    return_point: Option<LatLon>,
    log_track: bool,
    track_start_s: Option<f64>,
    track_end_s: Option<f64>,
}

fn parse_options(params: &Value) -> Result<Options, ToolError> {
    let simplify = opt_bool(params, "simplify")?.unwrap_or(true);
    let area_threshold_m2 =
        opt_f64(params, "area_threshold_m2")?.unwrap_or(DEFAULT_AREA_THRESHOLD_M2);
    if area_threshold_m2 < 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.area_threshold_non_negative"
        )));
    }
    let min_nodes = opt_usize(params, "min_nodes")?.unwrap_or(DEFAULT_MIN_NODES);
    let max_nodes = opt_usize(params, "max_nodes")?.unwrap_or(DEFAULT_MAX_NODES);
    if !(3..=RGCS_MAX_VERTICES).contains(&min_nodes) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.nodes_out_of_range",
            "field" => "min_nodes",
            "max" => RGCS_MAX_VERTICES,
            "value" => min_nodes
        )));
    }
    if !(3..=RGCS_MAX_VERTICES).contains(&max_nodes) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.nodes_out_of_range",
            "field" => "max_nodes",
            "max" => RGCS_MAX_VERTICES,
            "value" => max_nodes
        )));
    }
    if max_nodes < min_nodes {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.max_nodes_below_min_nodes",
            "max_nodes" => max_nodes,
            "min_nodes" => min_nodes
        )));
    }
    let legacy_rotation = opt_bool(params, "legacy_rotation")?.unwrap_or(true);
    let circle_segments =
        opt_usize(params, "circle_polygon_segments")?.unwrap_or(DEFAULT_CIRCLE_SEGMENTS);
    if circle_segments != 0 && !(MIN_CIRCLE_SEGMENTS..=RGCS_MAX_VERTICES).contains(&circle_segments)
    {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.circle_segments_invalid",
            "min_segments" => MIN_CIRCLE_SEGMENTS,
            "max" => RGCS_MAX_VERTICES,
            "circle_segments" => circle_segments
        )));
    }
    let file_name_raw = opt_str(params, "file_name")?
        .or(opt_str(params, "name")?)
        .unwrap_or("geofence");
    let file_name = sanitize_file_name(file_name_raw);
    let inclusion_default = opt_bool(params, "inclusion")?.unwrap_or(true);
    let return_point = match params.get("return_point") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_point(v, "return_point")?),
    };
    let log_track = opt_bool(params, "log_track")?.unwrap_or(false);
    let track_start_s = opt_f64(params, "track_start_s")?;
    let track_end_s = opt_f64(params, "track_end_s")?;
    if let Some(s) = track_start_s {
        if s < 0.0 {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_geo.geofence.track_start_non_negative",
                "s" => s
            )));
        }
    }
    if let Some(e) = track_end_s {
        if e < 0.0 {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_geo.geofence.track_end_non_negative",
                "e" => e
            )));
        }
    }
    if let (Some(s), Some(e)) = (track_start_s, track_end_s) {
        if e <= s {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_geo.geofence.track_end_after_start",
                "e" => e,
                "s" => s
            )));
        }
    }
    Ok(Options {
        simplify,
        area_threshold_m2,
        min_nodes,
        max_nodes,
        legacy_rotation,
        circle_segments,
        file_name,
        inclusion_default,
        return_point,
        log_track,
        track_start_s,
        track_end_s,
    })
}

// ---------------------------------------------------------------------------
// 坐标投影（与上游 convertToCartesian / convertFromCartesian 逐式一致）
// ---------------------------------------------------------------------------

fn wrap_180(angle: f64) -> f64 {
    // 上游 JS 为 ((angle + 180) % 360) - 180；负余数使其对 angle < -180 错误（例如 -190 → -190）。
    // RGCS 用 rem_euclid 修正为 [-180, 180)，跨 ±180° 经线时几何才正确；常规输入与上游逐位一致。
    ((angle + 180.0).rem_euclid(360.0)) - 180.0
}

fn longitude_scale(lat: f64) -> f64 {
    let scale = (lat * (PI / 180.0)).cos();
    if scale > 0.01 { scale } else { 0.01 }
}

/// 经纬度 → 以 origin 为原点的局部平面（x 北向，y 东向，米）。
fn to_xy(p: LatLon, origin: LatLon) -> (f64, f64) {
    let x = (p.lat - origin.lat) * LATLON_TO_M;
    let y =
        wrap_180(p.lon - origin.lon) * LATLON_TO_M * longitude_scale((p.lat + origin.lat) * 0.5);
    (x, y)
}

/// 局部平面（x 北向，y 东向，米）→ 经纬度（上游 convertFromCartesian）。
fn from_xy(x: f64, y: f64, origin: LatLon) -> LatLon {
    let dlat = x / LATLON_TO_M;
    let lon = wrap_180(origin.lon + ((y / LATLON_TO_M) / longitude_scale(origin.lat + dlat / 2.0)));
    LatLon {
        lat: origin.lat + dlat,
        lon,
    }
}

// ---------------------------------------------------------------------------
// 平面几何辅助
// ---------------------------------------------------------------------------

/// 开环鞋带面积（x[i], y[i]，i=0..n-1，隐式闭合 n-1→0）；运算顺序与上游 polygon_area 一致。
fn ring_area(xs: &[f64], ys: &[f64]) -> f64 {
    let n = xs.len();
    if n < 3 {
        return 0.0;
    }
    let mut sum1 = xs[n - 1] * ys[0];
    let mut sum2 = xs[0] * ys[n - 1];
    for i in 0..n - 1 {
        sum1 += xs[i] * ys[i + 1];
        sum2 += ys[i] * xs[i + 1];
    }
    ((sum1 - sum2) * 0.5).abs()
}

fn ring_perimeter(xy: &[(f64, f64)]) -> f64 {
    let n = xy.len();
    if n < 2 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..n {
        let a = xy[i];
        let b = xy[(i + 1) % n];
        sum += ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
    }
    sum
}

/// 开环有向面积 + 面积加权质心（平面坐标）。
fn ring_signed_area_centroid(xy: &[(f64, f64)]) -> (f64, f64, f64) {
    let n = xy.len();
    let mut s = 0.0;
    let mut cx = 0.0;
    let mut cy = 0.0;
    for i in 0..n {
        let j = (i + 1) % n;
        let cr = xy[i].0 * xy[j].1 - xy[j].0 * xy[i].1;
        s += cr;
        cx += (xy[i].0 + xy[j].0) * cr;
        cy += (xy[i].1 + xy[j].1) * cr;
    }
    let signed = s * 0.5;
    if s.abs() < 1e-18 {
        return (signed, xy[0].0, xy[0].1);
    }
    (signed, cx / (3.0 * s), cy / (3.0 * s))
}

fn orient(a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> f64 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

fn on_segment_eps(a: (f64, f64), b: (f64, f64), p: (f64, f64)) -> bool {
    let eps = 1e-7;
    let len = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt().max(1.0);
    let cross = (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
    if cross.abs() > eps * len {
        return false;
    }
    p.0 >= a.0.min(b.0) - eps
        && p.0 <= a.0.max(b.0) + eps
        && p.1 >= a.1.min(b.1) - eps
        && p.1 <= a.1.max(b.1) + eps
}

/// 稳健线段相交（含端点接触/共线重叠）；用于 RGCS 的正确性校验。
fn segments_intersect(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> bool {
    let eps = 1e-7;
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    if ((o1 > eps && o2 < -eps) || (o1 < -eps && o2 > eps))
        && ((o3 > eps && o4 < -eps) || (o3 < -eps && o4 > eps))
    {
        return true;
    }
    if o1.abs() <= eps && on_segment_eps(a, b, c) {
        return true;
    }
    if o2.abs() <= eps && on_segment_eps(a, b, d) {
        return true;
    }
    if o3.abs() <= eps && on_segment_eps(c, d, a) {
        return true;
    }
    if o4.abs() <= eps && on_segment_eps(c, d, b) {
        return true;
    }
    false
}

/// 上游 simplify_poly 里的 line_intersects（交叉积 |r1×r2|<1e-9 视为平行/共线不相交；
/// t,u ∈ [0,1] 闭区间）。保留其口径以便删除顺序与上游一致。
fn line_intersects(
    seg1_start: (f64, f64),
    seg1_end: (f64, f64),
    seg2_start: (f64, f64),
    seg2_end: (f64, f64),
) -> bool {
    let min_y_1 = seg1_start.1.min(seg1_end.1);
    let max_y_2 = seg2_start.1.max(seg2_end.1);
    if min_y_1 > max_y_2 {
        return false;
    }
    let max_y_1 = seg1_start.1.max(seg1_end.1);
    let min_y_2 = seg2_start.1.min(seg2_end.1);
    if max_y_1 < min_y_2 {
        return false;
    }
    let min_x_1 = seg1_start.0.min(seg1_end.0);
    let max_x_2 = seg2_start.0.max(seg2_end.0);
    if min_x_1 > max_x_2 {
        return false;
    }
    let max_x_1 = seg1_start.0.max(seg1_end.0);
    let min_x_2 = seg2_start.0.min(seg2_end.0);
    if max_x_1 < min_x_2 {
        return false;
    }
    let r1 = (seg1_end.0 - seg1_start.0, seg1_end.1 - seg1_start.1);
    let r2 = (seg2_end.0 - seg2_start.0, seg2_end.1 - seg2_start.1);
    let r1xr2 = r1.0 * r2.1 - r1.1 * r2.0;
    if r1xr2.abs() < 1e-9 {
        return false;
    }
    let q = (seg2_start.0 - seg1_start.0, seg2_start.1 - seg1_start.1);
    let q_pxr = q.0 * r1.1 - q.1 * r1.0;
    let t = (q.0 * r2.1 - q.1 * r2.0) / r1xr2;
    let u = q_pxr / r1xr2;
    (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&t)
}

/// 环自交：返回第一对非相邻相交边的下标（边 i 为 i→i+1）。
fn ring_self_intersection(xy: &[(f64, f64)]) -> Option<(usize, usize)> {
    let n = xy.len();
    if n < 4 {
        return None;
    }
    let mut minx = vec![0.0f64; n];
    let mut maxx = vec![0.0f64; n];
    let mut miny = vec![0.0f64; n];
    let mut maxy = vec![0.0f64; n];
    for i in 0..n {
        let a = xy[i];
        let b = xy[(i + 1) % n];
        minx[i] = a.0.min(b.0);
        maxx[i] = a.0.max(b.0);
        miny[i] = a.1.min(b.1);
        maxy[i] = a.1.max(b.1);
    }
    for i in 0..n {
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            if minx[i] > maxx[j] || minx[j] > maxx[i] || miny[i] > maxy[j] || miny[j] > maxy[i] {
                continue;
            }
            if segments_intersect(xy[i], xy[(i + 1) % n], xy[j], xy[(j + 1) % n]) {
                return Some((i, j));
            }
        }
    }
    None
}

/// 折返尖刺：顶点 i 的前后顶点重合。
fn find_spike(xy: &[(f64, f64)]) -> Option<usize> {
    let n = xy.len();
    if n < 3 {
        return None;
    }
    for i in 0..n {
        let prev = xy[(i + n - 1) % n];
        let next = xy[(i + 1) % n];
        if (prev.0 - next.0).abs() < 1e-9 && (prev.1 - next.1).abs() < 1e-9 {
            return Some(i);
        }
    }
    None
}

/// 点在环内（边界算在内），奇偶射线法。
fn point_in_ring(p: (f64, f64), xy: &[(f64, f64)]) -> bool {
    let n = xy.len();
    if n < 3 {
        return false;
    }
    for i in 0..n {
        let a = xy[i];
        let b = xy[(i + 1) % n];
        if on_segment_eps(a, b, p) {
            return true;
        }
    }
    let mut inside = false;
    for i in 0..n {
        let a = xy[i];
        let b = xy[(i + 1) % n];
        if (a.1 > p.1) != (b.1 > p.1) {
            let xint = a.0 + (p.1 - a.1) * (b.0 - a.0) / (b.1 - a.1);
            if p.0 < xint {
                inside = !inside;
            }
        }
    }
    inside
}

/// 两环的边是否有任意相交/接触。
fn rings_edges_intersect(a: &[(f64, f64)], b: &[(f64, f64)]) -> bool {
    let na = a.len();
    let nb = b.len();
    if na < 2 || nb < 2 {
        return false;
    }
    for i in 0..na {
        let a0 = a[i];
        let a1 = a[(i + 1) % na];
        let aminx = a0.0.min(a1.0);
        let amaxx = a0.0.max(a1.0);
        let aminy = a0.1.min(a1.1);
        let amaxy = a0.1.max(a1.1);
        for j in 0..nb {
            let b0 = b[j];
            let b1 = b[(j + 1) % nb];
            if aminx > b0.0.max(b1.0)
                || amaxx < b0.0.min(b1.0)
                || aminy > b0.1.max(b1.1)
                || amaxy < b0.1.min(b1.1)
            {
                continue;
            }
            if segments_intersect(a0, a1, b0, b1) {
                return true;
            }
        }
    }
    false
}

/// 上游 triangle_area 的逐式复刻（调用顺序：j, prev, next）。
fn triangle_area(j: (f64, f64), prev: (f64, f64), next: (f64, f64)) -> f64 {
    let sum1 = next.0 * j.1 + j.0 * prev.1 + prev.0 * next.1;
    let sum2 = j.0 * next.1 + j.1 * prev.0 + prev.1 * next.0;
    ((sum1 - sum2) * 0.5).abs()
}

// ---------------------------------------------------------------------------
// 输入解析
// ---------------------------------------------------------------------------

fn parse_point(v: &Value, what: &str) -> Result<LatLon, ToolError> {
    let (lat, lon) = match v {
        Value::Object(o) => {
            let lat = match o.get("lat") {
                Some(x) => as_finite_f64(x, &format!("{what}.lat"))?,
                None => {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_geo.geofence.point_missing_lat",
                        "what" => what
                    )));
                }
            };
            let lon = match o.get("lon").or_else(|| o.get("lng")) {
                Some(x) => as_finite_f64(x, &format!("{what}.lon"))?,
                None => {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_geo.geofence.point_missing_lon",
                        "what" => what
                    )));
                }
            };
            (lat, lon)
        }
        Value::Array(a) if a.len() == 2 => {
            let lat = as_finite_f64(&a[0], &format!("{what}[0] (lat)"))?;
            let lon = as_finite_f64(&a[1], &format!("{what}[1] (lon)"))?;
            (lat, lon)
        }
        _ => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_geo.geofence.point_must_be_object_or_array",
                "what" => what
            )));
        }
    };
    if !(-90.0..=90.0).contains(&lat) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.point_lat_out_of_range",
            "what" => what,
            "lat" => lat
        )));
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.point_lon_out_of_range",
            "what" => what,
            "lon" => lon
        )));
    }
    Ok(LatLon { lat, lon })
}

/// 解析一个环：去掉与首点相同的尾部闭合点、去掉连续重复点；至少保留 3 个不同顶点。
fn parse_ring(v: &Value, what: &str, warnings: &mut Vec<String>) -> Result<Vec<LatLon>, ToolError> {
    let arr = v.as_array().ok_or_else(|| {
        ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.ring_must_be_array",
            "what" => what
        ))
    })?;
    if arr.is_empty() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.ring_empty",
            "what" => what
        )));
    }
    if arr.len() > MAX_INPUT_VERTICES {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.ring_vertex_limit",
            "what" => what,
            "count" => arr.len(),
            "max" => MAX_INPUT_VERTICES
        )));
    }
    let mut pts: Vec<LatLon> = Vec::with_capacity(arr.len());
    for (i, p) in arr.iter().enumerate() {
        pts.push(parse_point(p, &format!("{what}[{i}]"))?);
    }
    // 去掉尾部与首点相同的闭合点（可能重复给出多个）。
    let first = pts[0];
    while pts.len() > 1 && pts[pts.len() - 1] == first {
        pts.pop();
    }
    let before = pts.len();
    let mut dedup: Vec<LatLon> = Vec::with_capacity(pts.len());
    for p in pts {
        if dedup.last().is_none_or(|q| *q != p) {
            dedup.push(p);
        }
    }
    if dedup.len() < before {
        warnings.push(i18n::tr!(
            "be.lt_geo.geofence.ring_duplicate_vertices_ignored",
            "what" => what,
            "count" => before - dedup.len()
        ));
    }
    if dedup.len() < 3 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.ring_needs_three_vertices",
            "what" => what,
            "count" => dedup.len()
        )));
    }
    Ok(dedup)
}

#[derive(Clone, Debug)]
enum GeomKind {
    Polygon {
        outer: Vec<LatLon>,
        holes: Vec<Vec<LatLon>>,
    },
    Circle {
        center: LatLon,
        radius_m: f64,
        center_source: &'static str,
    },
}

#[derive(Clone, Debug)]
struct Geom {
    name: String,
    inclusion: bool,
    source: &'static str,
    kind: GeomKind,
    warnings: Vec<String>,
}

#[derive(Clone, Debug)]
struct TrackInfo {
    point_count: usize,
    window_start_s: f64,
    window_end_s: f64,
    first_fix_s: f64,
    last_fix_s: f64,
}

#[derive(Clone, Debug, Default)]
struct LogInfo {
    used: bool,
    kind: Option<String>,
    anchor: Option<(LatLon, &'static str)>,
    track: Option<TrackInfo>,
}

fn valid_position(lat: f64, lon: f64) -> bool {
    lat.is_finite()
        && lon.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lon)
        && !(lat.abs() < 1e-9 && lon.abs() < 1e-9)
}

fn msg_latlon(log: &LogFile, m: &logparse::Message) -> Option<LatLon> {
    let lat = log.field(m, "Lat").and_then(|v| v.as_f64())?;
    let lon = log.field(m, "Lng").and_then(|v| v.as_f64())?;
    if valid_position(lat, lon) {
        Some(LatLon { lat, lon })
    } else {
        None
    }
}

/// ArduPilot GPS.Status：0=no GPS、1=no fix、2=2D、3=3D。字段不存在时不筛。
fn gps_status_ok(log: &LogFile, m: &logparse::Message) -> bool {
    match log.field(m, "Status").and_then(|v| v.as_f64()) {
        Some(s) => s >= 2.0,
        None => true,
    }
}

/// 日志里最后一个有效定位：优先 HOME，其次 GPS（Status>=2），最后 POS。
fn resolve_log_anchor(log: &LogFile) -> Option<(LatLon, &'static str)> {
    for name in ["HOME", "GPS", "POS"] {
        let Some(fmt) = log.format_by_name(name) else {
            continue;
        };
        for m in log.messages.iter().rev() {
            if m.type_id != fmt.type_id {
                continue;
            }
            if name == "GPS" && !gps_status_ok(log, m) {
                continue;
            }
            if let Some(p) = msg_latlon(log, m) {
                let src = match name {
                    "HOME" => "home",
                    "GPS" => "gps",
                    _ => "pos",
                };
                return Some((p, src));
            }
        }
    }
    None
}

fn anchor_from_log(log: &LogFile, log_info: &mut LogInfo) -> Result<LatLon, ToolError> {
    if log.kind != FileKind::DataFlash {
        return Err(ToolError::NotDataFlash(log.kind.as_str().to_string()));
    }
    let Some((p, src)) = resolve_log_anchor(log) else {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.anchor_not_found"
        )));
    };
    log_info.used = true;
    log_info.kind = Some(log.kind.as_str().to_string());
    log_info.anchor = Some((p, src));
    Ok(p)
}

/// 凸包（Andrew monotone chain，按 x 再 y 字典序；去掉共线点；返回 CCW 顶点）。
fn convex_hull(sorted: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let n = sorted.len();
    if n < 3 {
        return Vec::new();
    }
    let cross = |a: (f64, f64), b: (f64, f64), c: (f64, f64)| -> f64 {
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    };
    let mut hull: Vec<(f64, f64)> = Vec::with_capacity(2 * n);
    for &p in sorted {
        while hull.len() >= 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
            hull.pop();
        }
        hull.push(p);
    }
    let lower = hull.len();
    for &p in sorted.iter().rev().skip(1) {
        while hull.len() > lower && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
            hull.pop();
        }
        hull.push(p);
    }
    hull.pop();
    hull
}

/// 从 DataFlash 日志的 GPS 轨迹（Status>=2、有效经纬度、时间窗内）求凸包。
fn resolve_track(
    log: &LogFile,
    opts: &Options,
    ctl: &mut Ctl<'_>,
) -> Result<(Vec<LatLon>, TrackInfo), ToolError> {
    if log.kind != FileKind::DataFlash {
        return Err(ToolError::NotDataFlash(log.kind.as_str().to_string()));
    }
    let Some(fmt) = log.format_by_name("GPS") else {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.track_missing_gps"
        )));
    };
    let tid = fmt.type_id;
    let mut pts: Vec<LatLon> = Vec::new();
    let mut first_t: Option<f64> = None;
    let mut last_t: Option<f64> = None;
    let mut n = 0u64;
    for m in &log.messages {
        if m.type_id != tid {
            continue;
        }
        n += 1;
        if n % 1024 == 0 {
            ctl.checkpoint()?;
        }
        let t = m.time_us as f64 / 1_000_000.0;
        if let Some(s) = opts.track_start_s {
            if t < s {
                continue;
            }
        }
        if let Some(e) = opts.track_end_s {
            if t > e {
                continue;
            }
        }
        if !gps_status_ok(log, m) {
            continue;
        }
        let Some(p) = msg_latlon(log, m) else {
            continue;
        };
        if first_t.is_none() {
            first_t = Some(t);
        }
        last_t = Some(t);
        pts.push(p);
    }
    if pts.len() < 3 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.track_too_few_fixes",
            "count" => pts.len()
        )));
    }
    let origin = pts[0];
    let mut xy: Vec<(f64, f64)> = pts.iter().map(|p| to_xy(*p, origin)).collect();
    xy.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    xy.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    let hull = convex_hull(&xy);
    if hull.len() < 3 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.track_collinear",
            "count" => pts.len()
        )));
    }
    let verts: Vec<LatLon> = hull.iter().map(|&(x, y)| from_xy(x, y, origin)).collect();
    let info = TrackInfo {
        point_count: pts.len(),
        window_start_s: opts.track_start_s.unwrap_or(first_t.unwrap_or(0.0)),
        window_end_s: opts.track_end_s.unwrap_or(last_t.unwrap_or(0.0)),
        first_fix_s: first_t.unwrap_or(0.0),
        last_fix_s: last_t.unwrap_or(0.0),
    };
    Ok((verts, info))
}

fn build_polygon_geom(
    name: String,
    inclusion: bool,
    vertices: &Value,
    holes: Option<&Value>,
    source: &'static str,
    what: &str,
    warnings: &mut Vec<String>,
) -> Result<(Geom, usize), ToolError> {
    let outer = parse_ring(vertices, &format!("{what}.vertices"), warnings)?;
    let mut hole_rings: Vec<Vec<LatLon>> = Vec::new();
    if let Some(hv) = holes {
        if !hv.is_null() {
            if !inclusion {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_geo.geofence.holes_not_supported_for_exclusion",
                    "what" => what
                )));
            }
            let harr = hv.as_array().ok_or_else(|| {
                ToolError::BadParams(i18n::tr!(
                    "be.lt_geo.geofence.holes_must_be_array",
                    "what" => what
                ))
            })?;
            for (k, h) in harr.iter().enumerate() {
                hole_rings.push(parse_ring(h, &format!("{what}.holes[{k}]"), warnings)?);
            }
        }
    }
    let count = outer.len() + hole_rings.iter().map(|h| h.len()).sum::<usize>();
    let geom = Geom {
        name,
        inclusion,
        source,
        kind: GeomKind::Polygon {
            outer,
            holes: hole_rings,
        },
        warnings: Vec::new(),
    };
    Ok((geom, count))
}

#[allow(clippy::too_many_arguments)]
fn make_circle_geom(
    name: String,
    inclusion: bool,
    center_v: Option<&Value>,
    radius_v: Option<&Value>,
    source: &'static str,
    what: &str,
    log: Option<&LogFile>,
    log_info: &mut LogInfo,
) -> Result<Geom, ToolError> {
    let rv = radius_v.ok_or_else(|| {
        ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.circle_missing_radius",
            "what" => what
        ))
    })?;
    let radius_m = as_finite_f64(rv, &format!("{what}.radius_m"))?;
    if radius_m <= 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.circle_radius_not_positive",
            "what" => what,
            "radius_m" => radius_m
        )));
    }
    if radius_m > MAX_CIRCLE_RADIUS_M {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.circle_radius_too_large",
            "what" => what,
            "radius_m" => radius_m,
            "max" => MAX_CIRCLE_RADIUS_M
        )));
    }
    let (center, center_source): (LatLon, &'static str) = match center_v {
        None | Some(Value::Null) => {
            let Some(lf) = log else {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_geo.geofence.circle_center_requires_log",
                    "what" => what
                )));
            };
            let p = anchor_from_log(lf, log_info)?;
            let src = log_info.anchor.map(|(_, s)| s).unwrap_or("log");
            (p, src)
        }
        Some(Value::String(s)) if matches!(s.as_str(), "log" | "home" | "auto") => {
            let Some(lf) = log else {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_geo.geofence.circle_center_string_requires_log",
                    "what" => what,
                    "s" => s
                )));
            };
            let p = anchor_from_log(lf, log_info)?;
            let src = log_info.anchor.map(|(_, s2)| s2).unwrap_or("log");
            (p, src)
        }
        Some(Value::String(other)) => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_geo.geofence.circle_center_invalid_string",
                "what" => what,
                "other" => format!("{other:?}")
            )));
        }
        Some(v) => (parse_point(v, &format!("{what}.center"))?, "params"),
    };
    Ok(Geom {
        name,
        inclusion,
        source,
        kind: GeomKind::Circle {
            center,
            radius_m,
            center_source,
        },
        warnings: Vec::new(),
    })
}

fn parse_geometries(
    params: &Value,
    opts: &Options,
    log: Option<&LogFile>,
    ctl: &mut Ctl<'_>,
) -> Result<(Vec<Geom>, LogInfo, usize), ToolError> {
    let mut geoms: Vec<Geom> = Vec::new();
    let mut log_info = LogInfo::default();
    let mut total_vertices: usize = 0;

    let present = |key: &str| -> bool { params.get(key).is_some_and(|v| !v.is_null()) };
    let has_polygons = present("polygons");
    let has_circles = present("circles");
    let has_vertices = present("vertices");
    let has_radius = present("radius_m");
    let has_center = present("center");

    if has_polygons && has_vertices {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.both_vertices_and_polygons"
        )));
    }
    if has_circles && (has_radius || has_center) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.both_circles_and_single_circle"
        )));
    }
    let top_name = opt_str(params, "name")?.map(|s| s.to_string());
    let top_inclusion = opts.inclusion_default;

    if has_polygons {
        let arr = params["polygons"].as_array().ok_or_else(|| {
            ToolError::BadParams(i18n::tr!("be.lt_geo.geofence.polygons_must_be_array"))
        })?;
        for (i, item) in arr.iter().enumerate() {
            let obj = item.as_object().ok_or_else(|| {
                ToolError::BadParams(i18n::tr!(
                    "be.lt_geo.geofence.polygon_item_must_be_object",
                    "i" => i
                ))
            })?;
            let what = format!("polygons[{i}]");
            let inclusion = match obj.get("inclusion") {
                None | Some(Value::Null) => top_inclusion,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_geo.geofence.inclusion_must_be_bool",
                        "what" => what
                    )));
                }
            };
            let name = match obj.get("name") {
                None | Some(Value::Null) => format!("polygon {}", i + 1),
                Some(Value::String(s)) => s.clone(),
                Some(_) => {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_geo.geofence.name_must_be_string",
                        "what" => what
                    )));
                }
            };
            let vertices = obj.get("vertices").ok_or_else(|| {
                ToolError::BadParams(i18n::tr!(
                    "be.lt_geo.geofence.missing_vertices",
                    "what" => what
                ))
            })?;
            let holes = obj.get("holes");
            let mut gw: Vec<String> = Vec::new();
            let (mut g, n) =
                build_polygon_geom(name, inclusion, vertices, holes, "polygon", &what, &mut gw)?;
            g.warnings = gw;
            total_vertices += n;
            if total_vertices > MAX_INPUT_VERTICES {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_geo.geofence.polygon_vertex_total_limit",
                    "max" => MAX_INPUT_VERTICES,
                    "total_vertices" => total_vertices
                )));
            }
            geoms.push(g);
        }
    } else if has_vertices {
        let name = top_name.clone().unwrap_or_else(|| "polygon".to_string());
        let mut gw: Vec<String> = Vec::new();
        let (mut g, n) = build_polygon_geom(
            name,
            top_inclusion,
            &params["vertices"],
            params.get("holes"),
            "polygon",
            "vertices",
            &mut gw,
        )?;
        g.warnings = gw;
        total_vertices += n;
        geoms.push(g);
    }

    if has_circles {
        let arr = params["circles"].as_array().ok_or_else(|| {
            ToolError::BadParams(i18n::tr!("be.lt_geo.geofence.circles_must_be_array"))
        })?;
        for (i, item) in arr.iter().enumerate() {
            let obj = item.as_object().ok_or_else(|| {
                ToolError::BadParams(i18n::tr!(
                    "be.lt_geo.geofence.circle_item_must_be_object",
                    "i" => i
                ))
            })?;
            let what = format!("circles[{i}]");
            let inclusion = match obj.get("inclusion") {
                None | Some(Value::Null) => top_inclusion,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_geo.geofence.inclusion_must_be_bool",
                        "what" => what
                    )));
                }
            };
            let name = match obj.get("name") {
                None | Some(Value::Null) => format!("circle {}", i + 1),
                Some(Value::String(s)) => s.clone(),
                Some(_) => {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_geo.geofence.name_must_be_string",
                        "what" => what
                    )));
                }
            };
            let g = make_circle_geom(
                name,
                inclusion,
                obj.get("center"),
                obj.get("radius_m"),
                "circle",
                &what,
                log,
                &mut log_info,
            )?;
            geoms.push(g);
        }
    } else if has_radius || has_center {
        let name = top_name.clone().unwrap_or_else(|| "circle".to_string());
        let g = make_circle_geom(
            name,
            top_inclusion,
            params.get("center"),
            params.get("radius_m"),
            "circle",
            "circle",
            log,
            &mut log_info,
        )?;
        geoms.push(g);
    }

    if opts.log_track {
        let Some(lf) = log else {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_geo.geofence.log_track_requires_log"
            )));
        };
        ctl.report(
            &i18n::tr!("be.lt_geo.geofence.progress_read_gps_track"),
            10.0,
        );
        let (verts, info) = resolve_track(lf, opts, ctl)?;
        total_vertices += verts.len();
        if total_vertices > MAX_INPUT_VERTICES {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_geo.geofence.track_vertex_limit",
                "max" => MAX_INPUT_VERTICES
            )));
        }
        log_info.used = true;
        log_info.kind = Some(lf.kind.as_str().to_string());
        log_info.track = Some(info);
        let name = top_name
            .clone()
            .unwrap_or_else(|| i18n::tr!("be.lt_geo.geofence.default_track_name"));
        geoms.push(Geom {
            name,
            inclusion: top_inclusion,
            source: "log_track",
            kind: GeomKind::Polygon {
                outer: verts,
                holes: Vec::new(),
            },
            warnings: Vec::new(),
        });
    }

    Ok((geoms, log_info, total_vertices))
}

// ---------------------------------------------------------------------------
// 输入校验与度量
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct InputMetrics {
    kind: &'static str,
    outer_vertex_count: usize,
    hole_count: usize,
    vertex_count: usize,
    area_m2: f64,
    perimeter_m: f64,
    centroid: Option<LatLon>,
    bbox: Bbox,
    self_intersection: bool,
    self_intersection_location: Option<Value>,
    holes_inside_outer: Option<bool>,
    center: Option<LatLon>,
    radius_m: Option<f64>,
    center_source: Option<&'static str>,
}

impl InputMetrics {
    fn to_json(&self) -> Value {
        let mut o = serde_json::Map::new();
        o.insert("type".into(), json!(self.kind));
        o.insert("outer_vertex_count".into(), json!(self.outer_vertex_count));
        o.insert("hole_count".into(), json!(self.hole_count));
        o.insert("vertex_count".into(), json!(self.vertex_count));
        o.insert("area_m2".into(), json!(clean(self.area_m2)));
        o.insert("perimeter_m".into(), json!(clean(self.perimeter_m)));
        o.insert(
            "centroid".into(),
            self.centroid.map_or(Value::Null, |c| c.to_json()),
        );
        o.insert("bbox".into(), self.bbox.to_json());
        o.insert("self_intersection".into(), json!(self.self_intersection));
        o.insert(
            "self_intersection_location".into(),
            self.self_intersection_location
                .clone()
                .unwrap_or(Value::Null),
        );
        o.insert(
            "holes_inside_outer".into(),
            self.holes_inside_outer.map_or(Value::Null, |b| json!(b)),
        );
        if let Some(c) = self.center {
            o.insert("center".into(), c.to_json());
        }
        if let Some(r) = self.radius_m {
            o.insert("radius_m".into(), json!(clean(r)));
        }
        if let Some(s) = self.center_source {
            o.insert("center_source".into(), json!(s));
        }
        Value::Object(o)
    }
}

fn circle_metrics(center: LatLon, radius_m: f64, center_source: &'static str) -> InputMetrics {
    InputMetrics {
        kind: "circle",
        outer_vertex_count: 0,
        hole_count: 0,
        vertex_count: 0,
        area_m2: PI * radius_m * radius_m,
        perimeter_m: 2.0 * PI * radius_m,
        centroid: Some(center),
        bbox: circle_bbox(center, radius_m),
        self_intersection: false,
        self_intersection_location: None,
        holes_inside_outer: None,
        center: Some(center),
        radius_m: Some(radius_m),
        center_source: Some(center_source),
    }
}

fn validate_polygon(outer: &[LatLon], holes: &[Vec<LatLon>]) -> (InputMetrics, Vec<String>) {
    let origin = outer[0];
    let mut errors: Vec<String> = Vec::new();
    let mut all_xy: Vec<Vec<(f64, f64)>> = Vec::with_capacity(1 + holes.len());
    all_xy.push(outer.iter().map(|p| to_xy(*p, origin)).collect());
    for h in holes {
        all_xy.push(h.iter().map(|p| to_xy(*p, origin)).collect());
    }
    let ring_count = all_xy.len();

    let mut self_int = false;
    let mut self_loc: Option<Value> = None;
    for (ri, xy) in all_xy.iter().enumerate() {
        let role = if ri == 0 {
            "outer".to_string()
        } else {
            format!("hole {}", ri - 1)
        };
        if let Some(k) = find_spike(xy) {
            errors.push(i18n::tr!(
                "be.lt_geo.geofence.err_spike",
                "role" => &role,
                "k" => k
            ));
            self_int = true;
        }
        if let Some((a, b)) = ring_self_intersection(xy) {
            errors.push(i18n::tr!(
                "be.lt_geo.geofence.err_self_intersection",
                "role" => &role,
                "a" => a,
                "b" => b
            ));
            self_int = true;
            if self_loc.is_none() {
                self_loc = Some(json!({
                    "ring": ri,
                    "ring_role": if ri == 0 { "outer" } else { "hole" },
                    "edge_a": a,
                    "edge_b": b,
                }));
            }
        }
    }

    let rings: Vec<(f64, f64, f64)> = all_xy
        .iter()
        .map(|xy| {
            let (s, cx, cy) = ring_signed_area_centroid(xy);
            (s.abs(), cx, cy)
        })
        .collect();
    let mut net_area = rings[0].0;
    let mut wsum = rings[0].0;
    let mut wx = rings[0].0 * rings[0].1;
    let mut wy = rings[0].0 * rings[0].2;
    let mut perimeter = ring_perimeter(&all_xy[0]);
    for k in 1..rings.len() {
        let a = rings[k].0;
        net_area -= a;
        let w = -a;
        wsum += w;
        wx += w * rings[k].1;
        wy += w * rings[k].2;
        perimeter += ring_perimeter(&all_xy[k]);
    }
    let centroid = if wsum > 1e-9 {
        Some(from_xy(wx / wsum, wy / wsum, origin))
    } else {
        None
    };

    let holes_inside = if holes.is_empty() {
        None
    } else {
        let mut ok = true;
        for hi in 1..ring_count {
            if all_xy[hi].iter().any(|p| !point_in_ring(*p, &all_xy[0])) {
                ok = false;
            }
        }
        Some(ok)
    };
    for hi in 1..ring_count {
        if all_xy[hi].iter().any(|p| !point_in_ring(*p, &all_xy[0])) {
            errors.push(i18n::tr!(
                "be.lt_geo.geofence.err_hole_outside_outer",
                "hole" => hi - 1
            ));
        }
        if rings_edges_intersect(&all_xy[hi], &all_xy[0]) {
            errors.push(i18n::tr!(
                "be.lt_geo.geofence.err_hole_touches_outer",
                "hole" => hi - 1
            ));
        }
        for hj in (hi + 1)..ring_count {
            if rings_edges_intersect(&all_xy[hi], &all_xy[hj]) {
                errors.push(i18n::tr!(
                    "be.lt_geo.geofence.err_holes_intersect",
                    "a" => hi - 1,
                    "b" => hj - 1
                ));
            }
            if point_in_ring(all_xy[hi][0], &all_xy[hj])
                || point_in_ring(all_xy[hj][0], &all_xy[hi])
            {
                errors.push(i18n::tr!(
                    "be.lt_geo.geofence.err_holes_nested",
                    "a" => hi - 1,
                    "b" => hj - 1
                ));
            }
        }
    }
    if net_area <= 1e-6 {
        errors.push(i18n::tr!("be.lt_geo.geofence.err_polygon_zero_area"));
        net_area = 0.0;
    }
    let area = if net_area.is_finite() {
        net_area.max(0.0)
    } else {
        0.0
    };
    let m = InputMetrics {
        kind: "polygon",
        outer_vertex_count: outer.len(),
        hole_count: holes.len(),
        vertex_count: outer.len() + holes.iter().map(|h| h.len()).sum::<usize>(),
        area_m2: area,
        perimeter_m: perimeter,
        centroid,
        bbox: bbox_of_points(outer),
        self_intersection: self_int,
        self_intersection_location: self_loc,
        holes_inside_outer: holes_inside,
        center: None,
        radius_m: None,
        center_source: None,
    };
    (m, errors)
}

// ---------------------------------------------------------------------------
// 简化（Visvalingam–Whyatt，逐式对齐上游 simplify_poly）
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct SimpRingOut {
    radius: Option<f64>,
    pts: Vec<(f64, f64, usize)>,
}

fn finish_simplify(
    work: Vec<Vec<(f64, f64, usize)>>,
    radius: Vec<Option<f64>>,
) -> Vec<SimpRingOut> {
    work.into_iter()
        .zip(radius)
        .map(|(pts, r)| SimpRingOut { radius: r, pts })
        .collect()
}

fn simplify_rings(
    rings: &[Vec<LatLon>],
    origin: LatLon,
    opts: &Options,
    ctl: &mut Ctl<'_>,
) -> Result<Vec<SimpRingOut>, ToolError> {
    let m = rings.len();
    let mut work: Vec<Vec<(f64, f64, usize)>> = Vec::with_capacity(m);
    for ring in rings {
        let n = ring.len();
        let rot = if opts.legacy_rotation { 228 % n } else { 0 };
        let mut pts = Vec::with_capacity(n);
        for j in 0..n {
            let orig = (j + rot) % n;
            let (x, y) = to_xy(ring[orig], origin);
            pts.push((x, y, orig));
        }
        work.push(pts);
    }
    let mut radius: Vec<Option<f64>> = vec![None; m];
    let mut poly_len: Vec<usize> = work.iter().map(|p| p.len()).collect();
    let mut minimum: Vec<bool> = poly_len.iter().map(|&l| l <= 3).collect();
    let sum_lens = |pl: &[usize]| -> usize { pl.iter().sum() };
    let all_min = |mn: &[bool]| -> bool { mn.iter().all(|&b| b) };

    if all_min(&minimum) || sum_lens(&poly_len) <= opts.min_nodes {
        return Ok(work
            .into_iter()
            .map(|pts| SimpRingOut { radius: None, pts })
            .collect());
    }

    // 圆形替换：上游对所有环都计算（包括 len<=3 的环；仅当总节点数 > min_nodes 时才会走到这里）。
    for i in 0..m {
        let len = work[i].len();
        let mut sum_x = 0.0;
        let mut sum_y = 0.0;
        for p in &work[i] {
            sum_x += p.0;
            sum_y += p.1;
        }
        let center_x = sum_x / len as f64;
        let center_y = sum_y / len as f64;
        let mut radius_sum = 0.0;
        for p in &work[i] {
            let dx = p.0 - center_x;
            let dy = p.1 - center_y;
            radius_sum += (dx * dx + dy * dy).sqrt();
        }
        let radius_mean = radius_sum / len as f64;
        let circle_area = PI * (radius_mean * radius_mean);
        let xs: Vec<f64> = work[i].iter().map(|p| p.0).collect();
        let ys: Vec<f64> = work[i].iter().map(|p| p.1).collect();
        let poly_area = ring_area(&xs, &ys);
        if (circle_area - poly_area).abs() < opts.area_threshold_m2 {
            work[i] = vec![(center_x, center_y, 0)];
            radius[i] = Some(radius_mean);
            minimum[i] = true;
            poly_len[i] = 1;
        }
    }

    if all_min(&minimum) || sum_lens(&poly_len) <= opts.min_nodes {
        return Ok(finish_simplify(work, radius));
    }

    // 初始三角面积
    let mut areas: Vec<Vec<f64>> = vec![Vec::new(); m];
    for i in 0..m {
        if minimum[i] {
            continue;
        }
        let len = poly_len[i];
        let mut a = vec![0.0f64; len];
        for j in 0..len {
            let prev = if j == 0 { len - 1 } else { j - 1 };
            let next = if j + 1 >= len { 0 } else { j + 1 };
            let pj = (work[i][j].0, work[i][j].1);
            let pp = (work[i][prev].0, work[i][prev].1);
            let pn = (work[i][next].0, work[i][next].1);
            a[j] = triangle_area(pj, pp, pn);
        }
        areas[i] = a;
    }

    loop {
        ctl.checkpoint()?;
        let mut min_poly_val = f64::INFINITY;
        let mut min_poly_index: Option<usize> = None;
        let mut index_min = 0usize;
        for i in 0..m {
            if minimum[i] {
                continue;
            }
            for (j, &a) in areas[i].iter().enumerate() {
                if a < min_poly_val {
                    min_poly_val = a;
                    min_poly_index = Some(i);
                    index_min = j;
                }
            }
        }
        if min_poly_val > opts.area_threshold_m2 && sum_lens(&poly_len) <= opts.max_nodes {
            break;
        }
        let Some(mi) = min_poly_index else {
            break;
        };
        let len = poly_len[mi];
        let prev = if index_min == 0 {
            len - 1
        } else {
            index_min - 1
        };
        let prev_prev = if prev == 0 { len - 1 } else { prev - 1 };
        let next = if index_min + 1 >= len {
            0
        } else {
            index_min + 1
        };
        let p_prev = (work[mi][prev].0, work[mi][prev].1);
        let p_next = (work[mi][next].0, work[mi][next].1);
        let mut new_intersect = false;
        for i in 0..len {
            if i == prev_prev || i == prev || i == index_min || i == next {
                continue;
            }
            let tn = if i + 1 >= len { 0 } else { i + 1 };
            let a = (work[mi][i].0, work[mi][i].1);
            let b = (work[mi][tn].0, work[mi][tn].1);
            if line_intersects(a, b, p_prev, p_next) {
                new_intersect = true;
                break;
            }
        }
        if new_intersect {
            areas[mi][index_min] = f64::INFINITY;
            continue;
        }
        work[mi].remove(index_min);
        areas[mi].remove(index_min);
        poly_len[mi] -= 1;
        if poly_len[mi] == 3 {
            minimum[mi] = true;
        }
        if all_min(&minimum) || sum_lens(&poly_len) <= opts.min_nodes {
            break;
        }
        // 重算相邻点（j = index_min-1, index_min；删除后数组长度已变）
        for dj in [-1isize, 0isize] {
            let l = poly_len[mi];
            let len_i = l as isize;
            let mut j = index_min as isize + dj;
            if j >= len_i {
                j = 0;
            } else if j < 0 {
                j = len_i - 1;
            }
            let j = j as usize;
            let prev = if j == 0 { l - 1 } else { j - 1 };
            let next = if j + 1 >= l { 0 } else { j + 1 };
            let pj = (work[mi][j].0, work[mi][j].1);
            let pp = (work[mi][prev].0, work[mi][prev].1);
            let pn = (work[mi][next].0, work[mi][next].1);
            areas[mi][j] = triangle_area(pj, pp, pn);
        }
        // 重算被置为 +inf 的项（上游行为：每次删除后对所有非有限项重算）
        let l = poly_len[mi];
        for j in 0..l {
            if areas[mi][j].is_finite() {
                continue;
            }
            let prev = if j == 0 { l - 1 } else { j - 1 };
            let next = if j + 1 >= l { 0 } else { j + 1 };
            let pj = (work[mi][j].0, work[mi][j].1);
            let pp = (work[mi][prev].0, work[mi][prev].1);
            let pn = (work[mi][next].0, work[mi][next].1);
            areas[mi][j] = triangle_area(pj, pp, pn);
        }
    }
    Ok(finish_simplify(work, radius))
}

// ---------------------------------------------------------------------------
// 简化后几何（输出）与校验
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum OutKind {
    Polygon(Vec<LatLon>),
    Circle { center: LatLon, radius_m: f64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PieceRole {
    Outer,
    Hole(usize),
}

#[derive(Clone, Debug)]
struct OutPiece {
    role: PieceRole,
    /// JSON 用：多边形为原始输入顶点顺序（仅幸存点）；圆无顶点。
    kind: OutKind,
    /// .waypoints 用：多边形为上游旋转后的幸存顺序（legacy_rotation=false 时同原始顺序）。
    waypoints: Vec<LatLon>,
}

#[derive(Clone, Debug)]
struct SimplifiedGeom {
    pieces: Vec<OutPiece>,
    piece_areas: Vec<f64>,
    piece_centroids: Vec<Option<LatLon>>,
    piece_self_intersection: Vec<bool>,
    area_m2: f64,
    perimeter_m: f64,
    centroid: Option<LatLon>,
    bbox: Bbox,
    self_intersection: bool,
    errors: Vec<String>,
    vertex_count: usize,
}

fn build_simplified_geom(pieces: Vec<OutPiece>, origin: LatLon) -> SimplifiedGeom {
    let mut errors: Vec<String> = Vec::new();
    let mut self_int = false;
    let mut xys: Vec<Option<Vec<(f64, f64)>>> = Vec::with_capacity(pieces.len());
    let mut areas: Vec<f64> = Vec::with_capacity(pieces.len());
    let mut centroids: Vec<Option<LatLon>> = Vec::with_capacity(pieces.len());
    let mut perims: Vec<f64> = Vec::with_capacity(pieces.len());
    let mut piece_self: Vec<bool> = Vec::with_capacity(pieces.len());
    let mut vertex_count = 0usize;

    for piece in &pieces {
        let role = match piece.role {
            PieceRole::Outer => "outer".to_string(),
            PieceRole::Hole(k) => format!("hole {k}"),
        };
        match &piece.kind {
            OutKind::Polygon(pts) => {
                vertex_count += pts.len();
                let xy: Vec<(f64, f64)> = pts.iter().map(|p| to_xy(*p, origin)).collect();
                let mut si = false;
                if let Some(k) = find_spike(&xy) {
                    errors.push(i18n::tr!(
                        "be.lt_geo.geofence.err_spike",
                        "role" => &role,
                        "k" => k
                    ));
                    si = true;
                }
                if let Some((a, b)) = ring_self_intersection(&xy) {
                    errors.push(i18n::tr!(
                        "be.lt_geo.geofence.err_self_intersection",
                        "role" => &role,
                        "a" => a,
                        "b" => b
                    ));
                    si = true;
                }
                if si {
                    self_int = true;
                }
                let (s, cx, cy) = ring_signed_area_centroid(&xy);
                let area = s.abs();
                areas.push(area);
                centroids.push(if area > 1e-9 {
                    Some(from_xy(cx, cy, origin))
                } else {
                    None
                });
                perims.push(ring_perimeter(&xy));
                piece_self.push(si);
                xys.push(Some(xy));
            }
            OutKind::Circle { center, radius_m } => {
                areas.push(PI * radius_m * radius_m);
                centroids.push(Some(*center));
                perims.push(2.0 * PI * radius_m);
                piece_self.push(false);
                xys.push(None);
            }
        }
    }

    if pieces.len() > 1 {
        match &pieces[0].kind {
            OutKind::Polygon(_) => {
                let outer_xy = xys[0].as_ref().expect("outer polygon xy");
                for hi in 1..pieces.len() {
                    let Some(hxy) = xys[hi].as_ref() else {
                        continue;
                    };
                    if hxy.iter().any(|p| !point_in_ring(*p, outer_xy)) {
                        errors.push(i18n::tr!(
                            "be.lt_geo.geofence.err_simplified_hole_outside_outer",
                            "hole" => hi - 1
                        ));
                    }
                    if rings_edges_intersect(hxy, outer_xy) {
                        errors.push(i18n::tr!(
                            "be.lt_geo.geofence.err_simplified_hole_touches_outer",
                            "hole" => hi - 1
                        ));
                    }
                    for (hj, h2) in xys.iter().enumerate().skip(hi + 1) {
                        let Some(h2) = h2.as_ref() else {
                            continue;
                        };
                        if rings_edges_intersect(hxy, h2) {
                            errors.push(i18n::tr!(
                                "be.lt_geo.geofence.err_simplified_holes_intersect",
                                "a" => hi - 1,
                                "b" => hj - 1
                            ));
                        }
                        if point_in_ring(hxy[0], h2) || point_in_ring(h2[0], hxy) {
                            errors.push(i18n::tr!(
                                "be.lt_geo.geofence.err_simplified_holes_nested",
                                "a" => hi - 1,
                                "b" => hj - 1
                            ));
                        }
                    }
                }
            }
            OutKind::Circle { center, radius_m } => {
                for (hi, piece) in pieces.iter().enumerate().skip(1) {
                    match &piece.kind {
                        OutKind::Polygon(pts) => {
                            for p in pts {
                                let (x, y) = to_xy(*p, *center);
                                if (x * x + y * y).sqrt() > *radius_m + 1e-6 {
                                    errors.push(i18n::tr!(
                                        "be.lt_geo.geofence.err_simplified_hole_outside_circle",
                                        "hole" => hi
                                    ));
                                    break;
                                }
                            }
                        }
                        OutKind::Circle {
                            center: hc,
                            radius_m: hr,
                        } => {
                            let (x, y) = to_xy(*hc, *center);
                            if (x * x + y * y).sqrt() + *hr > *radius_m + 1e-6 {
                                errors.push(i18n::tr!(
                                    "be.lt_geo.geofence.err_simplified_hole_outside_circle",
                                    "hole" => hi
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    let mut net = areas[0];
    let mut wsum = areas[0];
    let mut clat = 0.0;
    let mut clon = 0.0;
    if let Some(c) = centroids[0] {
        clat += areas[0] * c.lat;
        clon += areas[0] * c.lon;
    }
    for k in 1..areas.len() {
        net -= areas[k];
        let w = -areas[k];
        wsum += w;
        if let Some(c) = centroids[k] {
            clat += w * c.lat;
            clon += w * c.lon;
        }
    }
    let centroid = if wsum > 1e-9 {
        Some(LatLon {
            lat: clat / wsum,
            lon: clon / wsum,
        })
    } else {
        None
    };
    if net <= 1e-6 {
        if errors.is_empty() {
            errors.push(i18n::tr!("be.lt_geo.geofence.err_simplified_zero_area"));
        }
        net = 0.0;
    }
    let net = if net.is_finite() { net.max(0.0) } else { 0.0 };
    let perimeter: f64 = perims.iter().sum();
    let bbox = match &pieces[0].kind {
        OutKind::Polygon(pts) => bbox_of_points(pts),
        OutKind::Circle { center, radius_m } => circle_bbox(*center, *radius_m),
    };
    SimplifiedGeom {
        pieces,
        piece_areas: areas,
        piece_centroids: centroids,
        piece_self_intersection: piece_self,
        area_m2: net,
        perimeter_m: perimeter,
        centroid,
        bbox,
        self_intersection: self_int,
        errors,
        vertex_count,
    }
}

impl SimplifiedGeom {
    fn to_json(&self) -> Value {
        let outer_kind = match &self.pieces[0].kind {
            OutKind::Polygon(_) => "polygon",
            OutKind::Circle { .. } => "circle",
        };
        let mut vertices: Vec<Value> = Vec::new();
        let mut holes: Vec<Value> = Vec::new();
        let mut hole_circles: Vec<Value> = Vec::new();
        let mut rings: Vec<Value> = Vec::new();
        for (i, piece) in self.pieces.iter().enumerate() {
            let is_outer = matches!(piece.role, PieceRole::Outer);
            let role = if is_outer { "outer" } else { "hole" };
            let idx = if is_outer { 0 } else { i };
            let si = self.piece_self_intersection[i];
            match &piece.kind {
                OutKind::Polygon(pts) => {
                    let vs: Vec<Value> = pts.iter().map(|p| p.to_json()).collect();
                    rings.push(json!({
                        "role": role,
                        "index": idx,
                        "kind": "polygon",
                        "vertex_count": pts.len(),
                        "area_m2": clean(self.piece_areas[i]),
                        "centroid": self.piece_centroids[i].map_or(Value::Null, |c| c.to_json()),
                        "self_intersection": si,
                        "vertices": vs.clone(),
                    }));
                    if is_outer {
                        vertices = vs;
                    } else {
                        holes.push(Value::Array(vs));
                    }
                }
                OutKind::Circle { center, radius_m } => {
                    rings.push(json!({
                        "role": role,
                        "index": idx,
                        "kind": "circle",
                        "vertex_count": 0,
                        "area_m2": clean(self.piece_areas[i]),
                        "centroid": center.to_json(),
                        "self_intersection": false,
                        "circle": { "center": center.to_json(), "radius_m": clean(*radius_m) },
                    }));
                    if !is_outer {
                        hole_circles.push(json!({
                            "center": center.to_json(),
                            "radius_m": clean(*radius_m),
                        }));
                    }
                }
            }
        }
        let circle = match &self.pieces[0].kind {
            OutKind::Circle { center, radius_m } => json!({
                "center": center.to_json(),
                "radius_m": clean(*radius_m),
            }),
            OutKind::Polygon(_) => Value::Null,
        };
        json!({
            "type": outer_kind,
            "vertex_count": self.vertex_count,
            "area_m2": clean(self.area_m2),
            "perimeter_m": clean(self.perimeter_m),
            "centroid": self.centroid.map_or(Value::Null, |c| c.to_json()),
            "bbox": self.bbox.to_json(),
            "self_intersection": self.self_intersection,
            "errors": self.errors.clone(),
            "circle": circle,
            "vertices": vertices,
            "holes": holes,
            "hole_circles": hole_circles,
            "rings": rings,
        })
    }
}

// ---------------------------------------------------------------------------
// 返航点（return_point）选择
// ---------------------------------------------------------------------------

fn inner_scan(
    outer: &[(f64, f64)],
    holes: &[Vec<(f64, f64)>],
    hole_circles: &[(f64, f64, f64)],
    inside: &dyn Fn((f64, f64)) -> bool,
) -> Option<(f64, f64)> {
    let mut miny = f64::INFINITY;
    let mut maxy = f64::NEG_INFINITY;
    for p in outer {
        miny = miny.min(p.1);
        maxy = maxy.max(p.1);
    }
    if !(miny.is_finite() && maxy.is_finite()) || maxy - miny < 1e-9 {
        return None;
    }
    let mut best: Option<(f64, f64, f64)> = None;
    for frac in [0.5f64, 0.35, 0.65, 0.2, 0.8, 0.45, 0.55, 0.1, 0.9] {
        let y = miny + (maxy - miny) * frac;
        let mut xs: Vec<f64> = Vec::new();
        for ring in once(outer).chain(holes.iter().map(|h| h.as_slice())) {
            let n = ring.len();
            for i in 0..n {
                let a = ring[i];
                let b = ring[(i + 1) % n];
                if (a.1 > y) != (b.1 > y) {
                    xs.push(a.0 + (y - a.1) * (b.0 - a.0) / (b.1 - a.1));
                }
            }
        }
        for &(cx, cy, r) in hole_circles {
            if (y - cy).abs() < r {
                let dx = (r * r - (y - cy) * (y - cy)).max(0.0).sqrt();
                xs.push(cx - dx);
                xs.push(cx + dx);
            }
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        for pair in xs.chunks_exact(2) {
            let mid = 0.5 * (pair[0] + pair[1]);
            let p = (mid, y);
            if inside(p) {
                let w = pair[1] - pair[0];
                if best.is_none_or(|b| w > b.2) {
                    best = Some((mid, y, w));
                }
            }
        }
    }
    best.map(|(x, y, _)| (x, y))
}

fn auto_return_point(
    pts: &[LatLon],
    origin: LatLon,
    outer_xy: &[(f64, f64)],
    hole_polys: &[Vec<(f64, f64)>],
    hole_circles: &[(f64, f64, f64)],
    inside: &dyn Fn((f64, f64)) -> bool,
) -> (LatLon, &'static str) {
    let (s, cx, cy) = ring_signed_area_centroid(outer_xy);
    if s.abs() > 1e-9 && inside((cx, cy)) {
        return (from_xy(cx, cy, origin), "centroid");
    }
    let n = outer_xy.len() as f64;
    let mut mx = 0.0;
    let mut my = 0.0;
    for p in outer_xy {
        mx += p.0;
        my += p.1;
    }
    let mxy = (mx / n, my / n);
    if inside(mxy) {
        return (from_xy(mxy.0, mxy.1, origin), "vertex_mean");
    }
    if let Some(p) = inner_scan(outer_xy, hole_polys, hole_circles, inside) {
        return (from_xy(p.0, p.1, origin), "interior_scan");
    }
    (pts[0], "outer_vertex_fallback")
}

/// 单包含几何的返航点：显式点（须在围栏内）→ 质心 → 顶点均值 → 扫描线内点 → 首顶点。
/// 显式点在围栏外时给出 warning 并自动回退（source = params_outside_fallback）。
fn choose_return_point(
    explicit: Option<LatLon>,
    outer: &OutKind,
    holes: &[&OutKind],
    warnings: &mut Vec<String>,
) -> (LatLon, &'static str, bool) {
    match outer {
        OutKind::Circle { center, radius_m } => {
            let inside = |p: LatLon| -> bool {
                let (x, y) = to_xy(p, *center);
                (x * x + y * y).sqrt() <= *radius_m + 1e-6
            };
            if let Some(p) = explicit {
                if inside(p) {
                    return (p, "params", true);
                }
                warnings.push(i18n::tr!(
                    "be.lt_geo.geofence.warn_return_point_outside_circle"
                ));
                return (*center, "params_outside_fallback", inside(*center));
            }
            (*center, "circle_center", inside(*center))
        }
        OutKind::Polygon(pts) => {
            let origin = pts[0];
            let outer_xy: Vec<(f64, f64)> = pts.iter().map(|p| to_xy(*p, origin)).collect();
            let mut hole_polys: Vec<Vec<(f64, f64)>> = Vec::new();
            let mut hole_circles: Vec<(f64, f64, f64)> = Vec::new();
            for h in holes {
                match h {
                    OutKind::Polygon(hp) => {
                        hole_polys.push(hp.iter().map(|p| to_xy(*p, origin)).collect())
                    }
                    OutKind::Circle { center, radius_m } => {
                        let (x, y) = to_xy(*center, origin);
                        hole_circles.push((x, y, *radius_m));
                    }
                }
            }
            let inside_xy = |p: (f64, f64)| -> bool {
                if !point_in_ring(p, &outer_xy) {
                    return false;
                }
                if hole_polys.iter().any(|h| point_in_ring(p, h)) {
                    return false;
                }
                if hole_circles
                    .iter()
                    .any(|&(cx, cy, r)| ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt() <= r)
                {
                    return false;
                }
                true
            };
            let inside = |p: LatLon| -> bool { inside_xy(to_xy(p, origin)) };
            if let Some(p) = explicit {
                if inside(p) {
                    return (p, "params", true);
                }
                warnings.push(i18n::tr!(
                    "be.lt_geo.geofence.warn_return_point_outside_fence"
                ));
                let (q, _) = auto_return_point(
                    pts,
                    origin,
                    &outer_xy,
                    &hole_polys,
                    &hole_circles,
                    &inside_xy,
                );
                return (q, "params_outside_fallback", inside(q));
            }
            let (q, s) = auto_return_point(
                pts,
                origin,
                &outer_xy,
                &hole_polys,
                &hole_circles,
                &inside_xy,
            );
            (q, s, inside(q))
        }
    }
}

fn circle_polygon(center: LatLon, radius_m: f64, segments: usize) -> Vec<LatLon> {
    (0..segments)
        .map(|k| {
            let th = 2.0 * PI * (k as f64) / (segments as f64);
            let x = radius_m * th.cos();
            let y = radius_m * th.sin();
            from_xy(x, y, center)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 文本格式化（与上游 JS 输出对齐）
// ---------------------------------------------------------------------------

/// 上游用 Number.prototype.toFixed(6)。Rust {:.6} 在常规值上与之一致；-0.0 先归一为 0.0。
fn fmt6(v: f64) -> String {
    let v = if v == 0.0 { 0.0 } else { v };
    format!("{:.6}", v)
}

/// 上游模板字符串里的数字（JS Number 默认字符串化 = 最短往返表示）；Rust f64 Display 同为最短往返。
fn js_num(v: f64) -> String {
    let v = if v == 0.0 { 0.0 } else { v };
    format!("{}", v)
}

// ---------------------------------------------------------------------------
// 主入口
// ---------------------------------------------------------------------------

pub fn run(log: Option<&LogFile>, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    ctl.report(&i18n::tr!("be.lt_geo.common.progress_parse_params"), 2.0);
    let empty = json!({});
    let params = if params.is_null() { &empty } else { params };
    if !params.is_object() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.params_must_be_object"
        )));
    }
    ctl.checkpoint()?;
    let opts = parse_options(params)?;
    let mut warnings: Vec<String> = Vec::new();
    let (geoms, log_info, total_input_vertices) = parse_geometries(params, &opts, log, ctl)?;
    let geom_count = geoms.len();
    if geom_count == 0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.missing_geometry"
        )));
    }
    if geom_count > MAX_GEOMETRIES {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.too_many_geometries",
            "count" => geom_count,
            "max" => MAX_GEOMETRIES
        )));
    }
    let has_polygon = geoms
        .iter()
        .any(|g| matches!(&g.kind, GeomKind::Polygon { .. }));
    if !opts.simplify && total_input_vertices > 2000 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.geofence.simplify_false_vertex_limit",
            "count" => total_input_vertices
        )));
    }
    if !opts.simplify && has_polygon {
        warnings.push(i18n::tr!("be.lt_geo.geofence.warn_simplify_disabled"));
    }

    // ---- 输入校验 ----
    ctl.report(
        &i18n::tr!("be.lt_geo.geofence.progress_validate_geometry"),
        15.0,
    );
    let mut metrics: Vec<InputMetrics> = Vec::with_capacity(geom_count);
    let mut geom_errors: Vec<Vec<String>> = Vec::with_capacity(geom_count);
    let mut any_input_invalid = false;
    for (i, g) in geoms.iter().enumerate() {
        ctl.checkpoint()?;
        let (m, errs) = match &g.kind {
            GeomKind::Polygon { outer, holes } => validate_polygon(outer, holes),
            GeomKind::Circle {
                center,
                radius_m,
                center_source,
            } => (
                circle_metrics(*center, *radius_m, center_source),
                Vec::new(),
            ),
        };
        if !errs.is_empty() {
            any_input_invalid = true;
        }
        metrics.push(m);
        geom_errors.push(errs);
        ctl.report(
            &i18n::tr!("be.lt_geo.geofence.progress_validate_geometry"),
            15.0 + 25.0 * (i + 1) as f32 / geom_count as f32,
        );
    }
    if any_input_invalid {
        warnings.push(i18n::tr!("be.lt_geo.geofence.warn_invalid_geometry"));
    }

    // ---- 简化 ----
    let mut simplified: Vec<Option<SimplifiedGeom>> = vec![None; geom_count];
    let mut any_simplified_invalid = false;
    let mut circle_conversion_count = 0usize;
    if !any_input_invalid {
        ctl.report(
            &i18n::tr!("be.lt_geo.geofence.progress_simplify_fence"),
            45.0,
        );
        struct RingRef {
            geom: usize,
            hole: Option<usize>,
            pts: Vec<LatLon>,
        }
        let mut ring_refs: Vec<RingRef> = Vec::new();
        for (gi, g) in geoms.iter().enumerate() {
            if let GeomKind::Polygon { outer, holes } = &g.kind {
                ring_refs.push(RingRef {
                    geom: gi,
                    hole: None,
                    pts: outer.clone(),
                });
                for (hi, h) in holes.iter().enumerate() {
                    ring_refs.push(RingRef {
                        geom: gi,
                        hole: Some(hi),
                        pts: h.clone(),
                    });
                }
            }
        }
        let origin = ring_refs
            .first()
            .map(|r| r.pts[0])
            .unwrap_or(LatLon { lat: 0.0, lon: 0.0 });
        let outs: Vec<SimpRingOut> = if opts.simplify && !ring_refs.is_empty() {
            let rings: Vec<Vec<LatLon>> = ring_refs.iter().map(|r| r.pts.clone()).collect();
            simplify_rings(&rings, origin, &opts, ctl)?
        } else {
            ring_refs
                .iter()
                .map(|r| SimpRingOut {
                    radius: None,
                    pts: r
                        .pts
                        .iter()
                        .map(|p| {
                            let (x, y) = to_xy(*p, origin);
                            (x, y, 0usize)
                        })
                        .collect(),
                })
                .collect()
        };
        let mut per_geom: Vec<Vec<(Option<usize>, SimpRingOut)>> = vec![Vec::new(); geom_count];
        for (ri, r) in ring_refs.iter().enumerate() {
            per_geom[r.geom].push((r.hole, outs[ri].clone()));
        }
        for (gi, g) in geoms.iter().enumerate() {
            ctl.checkpoint()?;
            let mut pieces: Vec<OutPiece> = Vec::new();
            match &g.kind {
                GeomKind::Circle {
                    center, radius_m, ..
                } => {
                    pieces.push(OutPiece {
                        role: PieceRole::Outer,
                        kind: OutKind::Circle {
                            center: *center,
                            radius_m: *radius_m,
                        },
                        waypoints: Vec::new(),
                    });
                }
                GeomKind::Polygon { .. } => {
                    for (hole, o) in per_geom[gi].iter() {
                        let role = match hole {
                            None => PieceRole::Outer,
                            Some(k) => PieceRole::Hole(*k),
                        };
                        if let Some(radius) = o.radius {
                            let (x, y, _) = o.pts[0];
                            let center = from_xy(x, y, origin);
                            circle_conversion_count += 1;
                            pieces.push(OutPiece {
                                role,
                                kind: OutKind::Circle {
                                    center,
                                    radius_m: radius,
                                },
                                waypoints: Vec::new(),
                            });
                        } else {
                            let mut orig: Vec<(usize, LatLon)> = o
                                .pts
                                .iter()
                                .map(|&(x, y, oi)| (oi, from_xy(x, y, origin)))
                                .collect();
                            orig.sort_by_key(|(oi, _)| *oi);
                            let orig_pts: Vec<LatLon> = orig.into_iter().map(|(_, p)| p).collect();
                            let way: Vec<LatLon> = o
                                .pts
                                .iter()
                                .map(|&(x, y, _)| from_xy(x, y, origin))
                                .collect();
                            pieces.push(OutPiece {
                                role,
                                kind: OutKind::Polygon(orig_pts),
                                waypoints: way,
                            });
                        }
                    }
                }
            }
            let sg = build_simplified_geom(pieces, origin);
            if !sg.errors.is_empty() {
                any_simplified_invalid = true;
            }
            simplified[gi] = Some(sg);
            ctl.report(
                &i18n::tr!("be.lt_geo.geofence.progress_simplify_fence"),
                45.0 + 35.0 * (gi + 1) as f32 / geom_count as f32,
            );
        }
        if any_simplified_invalid {
            for (gi, sg) in simplified.iter().enumerate() {
                if let Some(sg) = sg {
                    for e in &sg.errors {
                        warnings.push(i18n::tr!(
                            "be.lt_geo.geofence.warn_simplified_validation_failed",
                            "index" => gi,
                            "error" => e
                        ));
                    }
                }
            }
            warnings.push(i18n::tr!("be.lt_geo.geofence.warn_simplified_invalid"));
        }
    }
    let exports_ok =
        !any_input_invalid && !any_simplified_invalid && simplified.iter().all(|s| s.is_some());
    let valid = exports_ok;

    // ---- 输出计数与汇总 ----
    let mut output_vertex_count = 0usize;
    let mut output_polygon_ring_count = 0usize;
    let mut output_circle_count = 0usize;
    for sg in simplified.iter().flatten() {
        for piece in &sg.pieces {
            match &piece.kind {
                OutKind::Polygon(pts) => {
                    output_vertex_count += pts.len();
                    output_polygon_ring_count += 1;
                }
                OutKind::Circle { .. } => output_circle_count += 1,
            }
        }
    }
    let input_self_int = metrics.iter().any(|m| m.self_intersection);
    let mut input_inc = 0.0;
    let mut input_exc = 0.0;
    let mut in_w = 0.0;
    let mut in_clat = 0.0;
    let mut in_clon = 0.0;
    for (g, m) in geoms.iter().zip(metrics.iter()) {
        if g.inclusion {
            input_inc += m.area_m2;
        } else {
            input_exc += m.area_m2;
        }
        let w = (if g.inclusion { 1.0 } else { -1.0 }) * m.area_m2;
        in_w += w;
        if let Some(c) = m.centroid {
            in_clat += w * c.lat;
            in_clon += w * c.lon;
        }
    }
    let input_centroid = if in_w > 1e-9 {
        Some(LatLon {
            lat: in_clat / in_w,
            lon: in_clon / in_w,
        })
    } else {
        None
    };
    let mut out_inc = 0.0;
    let mut out_exc = 0.0;
    let mut out_w = 0.0;
    let mut out_clat = 0.0;
    let mut out_clon = 0.0;
    for (gi, g) in geoms.iter().enumerate() {
        let Some(sg) = simplified[gi].as_ref() else {
            continue;
        };
        // 面积按几何净面积（外环 − 洞）计入包含/排除总量；质心按各环带符号面积加权。
        if g.inclusion {
            out_inc += sg.area_m2;
        } else {
            out_exc += sg.area_m2;
        }
        for (k, piece) in sg.pieces.iter().enumerate() {
            let area = sg.piece_areas[k];
            let is_outer = matches!(piece.role, PieceRole::Outer);
            let w =
                (if g.inclusion { 1.0 } else { -1.0 }) * (if is_outer { 1.0 } else { -1.0 }) * area;
            out_w += w;
            if let Some(c) = sg.piece_centroids[k] {
                out_clat += w * c.lat;
                out_clon += w * c.lon;
            }
        }
    }
    let output_centroid = if out_w > 1e-9 {
        Some(LatLon {
            lat: out_clat / out_w,
            lon: out_clon / out_w,
        })
    } else {
        None
    };

    // ---- 导出 ----
    let mut waypoints_text: Option<String> = None;
    let mut waypoints_item_count = 0usize;
    let mut param_text: Option<String> = None;
    let mut param_list: Vec<Value> = Vec::new();
    let mut param_notes: Vec<String> = Vec::new();
    let mut fence_type_mask: Option<u32> = None;
    let mut rgcs_polygon: Option<Value> = None;
    let mut rgcs_polygon_source: Option<&'static str> = None;
    let mut rgcs_notes: Vec<String> = Vec::new();
    let mut return_point: Option<LatLon> = None;
    let mut return_point_source: Option<&'static str> = None;
    let mut return_point_inside: Option<bool> = None;

    if exports_ok {
        ctl.report(&i18n::tr!("be.lt_geo.geofence.progress_build_export"), 85.0);
        // .waypoints_text（上游 generate_fence 输出格式）
        let mut lines = String::from("QGC WPL 110\n");
        let mut seq: u32 = 1;
        for (gi, g) in geoms.iter().enumerate() {
            let sg = simplified[gi].as_ref().expect("simplified geom");
            for piece in &sg.pieces {
                match piece.role {
                    PieceRole::Outer => match &piece.kind {
                        OutKind::Polygon(_) => {
                            let cmd: u32 = if g.inclusion { 5001 } else { 5002 };
                            let pts = &piece.waypoints;
                            let n = pts.len();
                            for (j, p) in pts.iter().enumerate() {
                                lines.push_str(&format!(
                                    "{} 0 3 {} {} 0 0 0 {} {} {} 1\n",
                                    seq,
                                    cmd,
                                    n,
                                    fmt6(p.lat),
                                    fmt6(p.lon),
                                    j
                                ));
                                seq += 1;
                            }
                        }
                        OutKind::Circle { center, radius_m } => {
                            let cmd: u32 = if g.inclusion { 5003 } else { 5004 };
                            lines.push_str(&format!(
                                "{} 0 3 {} {} 0 0 0 {} {} 0 1\n",
                                seq,
                                cmd,
                                js_num(*radius_m),
                                fmt6(center.lat),
                                fmt6(center.lon)
                            ));
                            seq += 1;
                        }
                    },
                    PieceRole::Hole(_) => match &piece.kind {
                        OutKind::Polygon(_) => {
                            let pts = &piece.waypoints;
                            let n = pts.len();
                            for (j, p) in pts.iter().enumerate() {
                                lines.push_str(&format!(
                                    "{} 0 3 5002 {} 0 0 0 {} {} {} 1\n",
                                    seq,
                                    n,
                                    fmt6(p.lat),
                                    fmt6(p.lon),
                                    j
                                ));
                                seq += 1;
                            }
                        }
                        OutKind::Circle { center, radius_m } => {
                            lines.push_str(&format!(
                                "{} 0 3 5004 {} 0 0 0 {} {} 0 1\n",
                                seq,
                                js_num(*radius_m),
                                fmt6(center.lat),
                                fmt6(center.lon)
                            ));
                            seq += 1;
                        }
                    },
                }
            }
        }
        waypoints_item_count = (seq - 1) as usize;
        waypoints_text = Some(lines);

        // 伴随 .param（仅启用开关与 FENCE_TYPE；顶点/圆项不在此文件）
        param_text = Some("FENCE_ENABLE,1\nFENCE_TYPE,4\n".to_string());
        param_list = vec![
            json!({"name": "FENCE_ENABLE", "value": 1}),
            json!({"name": "FENCE_TYPE", "value": FENCE_TYPE_POLYGON}),
        ];
        fence_type_mask = Some(FENCE_TYPE_POLYGON);
        param_notes.push(i18n::tr!("be.lt_geo.geofence.param_notes"));

        // 返航点 + RGCS 原生围栏定义（仅单包含几何）
        let inclusion_indices: Vec<usize> =
            (0..geom_count).filter(|&i| geoms[i].inclusion).collect();
        if inclusion_indices.len() == 1 {
            let gi = inclusion_indices[0];
            let sg = simplified[gi].as_ref().expect("simplified geom");
            let outer_kind = sg.pieces[0].kind.clone();
            let hole_kinds: Vec<OutKind> =
                sg.pieces.iter().skip(1).map(|p| p.kind.clone()).collect();
            let hole_refs: Vec<&OutKind> = hole_kinds.iter().collect();
            let (rp, rsrc, rinside) =
                choose_return_point(opts.return_point, &outer_kind, &hole_refs, &mut warnings);
            return_point = Some(rp);
            return_point_source = Some(rsrc);
            return_point_inside = Some(rinside);
            if geom_count == 1 {
                let mut upload_ring: Option<Vec<LatLon>> = None;
                match &outer_kind {
                    OutKind::Polygon(pts) => {
                        if sg.pieces.len() == 1 {
                            if pts.len() <= RGCS_MAX_VERTICES {
                                upload_ring = Some(pts.clone());
                                rgcs_polygon_source = Some("polygon");
                            } else {
                                rgcs_notes.push(i18n::tr!(
                                    "be.lt_geo.geofence.rgcs_note_too_many_vertices",
                                    "count" => pts.len(),
                                    "max" => RGCS_MAX_VERTICES
                                ));
                            }
                        } else {
                            rgcs_notes.push(i18n::tr!("be.lt_geo.geofence.rgcs_note_has_holes"));
                        }
                    }
                    OutKind::Circle { center, radius_m } => {
                        if opts.circle_segments >= MIN_CIRCLE_SEGMENTS {
                            let ring = circle_polygon(*center, *radius_m, opts.circle_segments);
                            upload_ring = Some(ring);
                            rgcs_polygon_source = Some("circle_approx");
                            let ratio = ((opts.circle_segments as f64) / (2.0 * PI))
                                * (2.0 * PI / opts.circle_segments as f64).sin();
                            let circle_source = if geoms[gi].source == "circle" {
                                i18n::tr!("be.lt_geo.geofence.circle_source_input")
                            } else {
                                i18n::tr!("be.lt_geo.geofence.circle_source_simplified")
                            };
                            rgcs_notes.push(i18n::tr!(
                                "be.lt_geo.geofence.rgcs_note_circle_approx",
                                "radius" => format!("{radius_m:.3}"),
                                "source" => circle_source,
                                "segments" => opts.circle_segments,
                                "ratio" => format!("{:.2}", ratio * 100.0)
                            ));
                        } else {
                            rgcs_notes.push(i18n::tr!(
                                "be.lt_geo.geofence.rgcs_note_circle_segments_zero"
                            ));
                        }
                    }
                }
                if let Some(ring) = upload_ring {
                    if ring.len() >= 3 && ring.len() <= RGCS_MAX_VERTICES {
                        let rp = return_point.unwrap_or(ring[0]);
                        let verts: Vec<Value> = ring.iter().map(|p| p.to_json()).collect();
                        rgcs_polygon = Some(json!({
                            "type": "fence.polygon.set",
                            "return_point": rp.to_json(),
                            "vertices": verts,
                        }));
                    }
                }
            } else {
                rgcs_notes.push(i18n::tr!(
                    "be.lt_geo.geofence.rgcs_note_multiple_geometries",
                    "count" => geom_count
                ));
            }
        } else if inclusion_indices.is_empty() {
            rgcs_notes.push(i18n::tr!("be.lt_geo.geofence.rgcs_note_no_inclusion"));
        } else {
            rgcs_notes.push(i18n::tr!(
                "be.lt_geo.geofence.rgcs_note_multiple_inclusions",
                "count" => inclusion_indices.len()
            ));
        }
    } else if !rgcs_notes.is_empty() {
        // 无效几何时无导出；仍保留空 notes 列表。
    }

    // ---- 组装 JSON ----
    let mut geom_json: Vec<Value> = Vec::with_capacity(geom_count);
    for (i, g) in geoms.iter().enumerate() {
        let errs = &geom_errors[i];
        let gvalid = errs.is_empty();
        let simplified_json = match (&simplified[i], gvalid) {
            (Some(sg), true) => Some(sg.to_json()),
            _ => None,
        };
        geom_json.push(json!({
            "index": i,
            "name": g.name,
            "role": if g.inclusion { "inclusion" } else { "exclusion" },
            "source": g.source,
            "valid": gvalid,
            "errors": errs.clone(),
            "warnings": g.warnings.clone(),
            "input": metrics[i].to_json(),
            "simplified": simplified_json,
        }));
    }

    let mut all_warnings = warnings.clone();
    for g in &geoms {
        for w in &g.warnings {
            all_warnings.push(w.clone());
        }
    }

    let inputs = json!({
        "simplify": opts.simplify,
        "area_threshold_m2": clean(opts.area_threshold_m2),
        "min_nodes": opts.min_nodes,
        "max_nodes": opts.max_nodes,
        "legacy_rotation": opts.legacy_rotation,
        "circle_polygon_segments": opts.circle_segments,
        "file_name": opts.file_name,
        "inclusion_default": opts.inclusion_default,
        "return_point": opts.return_point.map_or(Value::Null, |p| p.to_json()),
        "log_used": log_info.used,
        "log_kind": log_info.kind,
        "log_anchor": log_info.anchor.map_or(Value::Null, |(p, src)| json!({
            "lat": clean(p.lat),
            "lon": clean(p.lon),
            "source": src,
        })),
        "log_track": log_info.track.map_or(Value::Null, |t| json!({
            "point_count": t.point_count,
            "message": "GPS",
            "first_fix_s": clean(t.first_fix_s),
            "last_fix_s": clean(t.last_fix_s),
            "window_start_s": clean(t.window_start_s),
            "window_end_s": clean(t.window_end_s),
        })),
    });

    let summary = json!({
        "geometry_count": geom_count,
        "inclusion_count": geoms.iter().filter(|g| g.inclusion).count(),
        "exclusion_count": geoms.iter().filter(|g| !g.inclusion).count(),
        "polygon_count": geoms.iter().filter(|g| matches!(&g.kind, GeomKind::Polygon { .. })).count(),
        "circle_count": geoms.iter().filter(|g| matches!(&g.kind, GeomKind::Circle { .. })).count(),
        "input_valid": !any_input_invalid,
        "simplified_valid": !any_simplified_invalid,
        "simplification_applied": opts.simplify && has_polygon,
        "circle_conversion_count": circle_conversion_count,
        "input_vertex_count": total_input_vertices,
        "output_vertex_count": output_vertex_count,
        "output_polygon_ring_count": output_polygon_ring_count,
        "output_circle_count": output_circle_count,
        "waypoints_item_count": waypoints_item_count,
        "input_inclusion_area_m2": clean(input_inc),
        "input_exclusion_area_m2": clean(input_exc),
        "input_net_area_m2": clean(input_inc - input_exc),
        "output_inclusion_area_m2": clean(out_inc),
        "output_exclusion_area_m2": clean(out_exc),
        "output_net_area_m2": clean(out_inc - out_exc),
        "centroid": input_centroid.map_or(Value::Null, |c| c.to_json()),
        "output_centroid": output_centroid.map_or(Value::Null, |c| c.to_json()),
        "self_intersection": input_self_int,
    });

    let export_json = json!({
        "waypoints_file_name": format!("{}.waypoints", opts.file_name),
        "waypoints_item_count": waypoints_item_count,
        "waypoints_text": waypoints_text,
        "param_file_name": format!("{}.param", opts.file_name),
        "param_text": param_text,
        "params": param_list,
        "fence_type_mask": fence_type_mask,
        "param_notes": param_notes,
        "rgcs_polygon": rgcs_polygon,
        "rgcs_polygon_source": rgcs_polygon_source,
        "rgcs_polygon_notes": rgcs_notes,
        "return_point": return_point.map_or(Value::Null, |p| p.to_json()),
        "return_point_source": return_point_source,
        "return_point_inside": return_point_inside,
    });

    ctl.report(&i18n::tr!("be.lt_geo.common.progress_done"), 100.0);
    Ok(json!({
        "schema": SCHEMA,
        "kind": "geofence_generator",
        "valid": valid,
        "inputs": inputs,
        "geometries": geom_json,
        "summary": summary,
        "export": export_json,
        "warnings": all_warnings,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run_params(params: &Value) -> Value {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        i18n::with_locale(i18n::Locale::En, || run(None, params, &mut ctl))
            .expect("geofence_generator::run failed")
    }

    fn run_err(params: &Value) -> ToolError {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        i18n::with_locale(i18n::Locale::En, || run(None, params, &mut ctl))
            .expect_err("expected error")
    }

    /// 以 (lat0, lon0) 为原点，把局部平面 (东向 e, 北向 n) 米转成经纬度对象。
    fn local(lat0: f64, lon0: f64, e: f64, n: f64) -> Value {
        let origin = LatLon {
            lat: lat0,
            lon: lon0,
        };
        from_xy(n, e, origin).to_json()
    }

    fn square_ring(lat0: f64, lon0: f64, cx: f64, cy: f64, half: f64) -> Vec<Value> {
        vec![
            local(lat0, lon0, cx - half, cy - half),
            local(lat0, lon0, cx + half, cy - half),
            local(lat0, lon0, cx + half, cy + half),
            local(lat0, lon0, cx - half, cy + half),
            local(lat0, lon0, cx - half, cy - half),
        ]
    }

    #[test]
    fn projection_roundtrip_and_scale() {
        let origin = LatLon {
            lat: 47.0,
            lon: 8.0,
        };
        let p = LatLon {
            lat: 47.001,
            lon: 8.002,
        };
        let (x, y) = to_xy(p, origin);
        let back = from_xy(x, y, origin);
        assert!((back.lat - p.lat).abs() < 1e-12);
        assert!((back.lon - p.lon).abs() < 1e-12);
        // 1 纬度度 ≈ 111319 m
        let one_deg = to_xy(
            LatLon {
                lat: 48.0,
                lon: 8.0,
            },
            origin,
        );
        assert!((one_deg.0 - LATLON_TO_M).abs() < 1e-6);
        assert!(one_deg.1.abs() < 1e-9);
        // wrap_180
        assert!((wrap_180(190.0) - (-170.0)).abs() < 1e-12);
        assert!((wrap_180(-190.0) - 170.0).abs() < 1e-12);
    }

    #[test]
    fn square_area_centroid_and_rgcs_polygon() {
        let ring = square_ring(47.0, 8.0, 0.0, 0.0, 100.0); // 200m x 200m
        let params = json!({"vertices": ring, "file_name": "square"});
        let out = run_params(&params);
        assert_eq!(out["valid"], true);
        let area = out["geometries"][0]["input"]["area_m2"].as_f64().unwrap();
        assert!((area - 40000.0).abs() < 1.0, "area={area}");
        let c = &out["geometries"][0]["input"]["centroid"];
        assert!((c["lat"].as_f64().unwrap() - 47.0).abs() < 1e-9);
        assert!((c["lon"].as_f64().unwrap() - 8.0).abs() < 1e-9);
        assert_eq!(out["geometries"][0]["simplified"]["vertex_count"], 4);
        let rp = &out["export"]["return_point"];
        assert_eq!(out["export"]["return_point_source"], "centroid");
        assert_eq!(out["export"]["return_point_inside"], true);
        assert!((rp["lat"].as_f64().unwrap() - 47.0).abs() < 1e-7);
        let wp = out["export"]["waypoints_text"].as_str().unwrap();
        assert!(wp.starts_with("QGC WPL 110\n"));
        assert_eq!(wp.lines().count(), 5);
        assert!(
            wp.lines()
                .nth(1)
                .unwrap()
                .starts_with("1 0 3 5001 4 0 0 0 ")
        );
        let poly = &out["export"]["rgcs_polygon"];
        assert_eq!(poly["type"], "fence.polygon.set");
        assert_eq!(poly["vertices"].as_array().unwrap().len(), 4);
        assert_eq!(out["export"]["rgcs_polygon_source"], "polygon");
        assert_eq!(
            out["export"]["param_text"],
            "FENCE_ENABLE,1\nFENCE_TYPE,4\n"
        );
        assert_eq!(out["export"]["fence_type_mask"], 4);
        assert_eq!(out["export"]["waypoints_file_name"], "square.waypoints");
        // legacy 228 % 4 == 0：首顶点保持原输入首点
        let v0 = &poly["vertices"][0];
        assert!((v0["lat"].as_f64().unwrap() - ring[0]["lat"].as_f64().unwrap()).abs() < 1e-9);
    }

    #[test]
    fn legacy_rotation_changes_waypoints_order_only() {
        let lat0 = 47.0;
        let lon0 = 8.0;
        // 五边形：228 % 5 = 3
        let pts: Vec<Value> = [
            (0.0, 0.0),
            (120.0, -40.0),
            (170.0, 60.0),
            (60.0, 150.0),
            (-50.0, 90.0),
        ]
        .iter()
        .map(|&(e, n)| local(lat0, lon0, e, n))
        .collect();
        let p_legacy = json!({"vertices": pts, "file_name": "pent"});
        let out = run_params(&p_legacy);
        let wp = out["export"]["waypoints_text"].as_str().unwrap();
        let first_line = wp.lines().nth(1).unwrap();
        let mut it = first_line.split(' ');
        let _ = (
            it.next(),
            it.next(),
            it.next(),
            it.next(),
            it.next(),
            it.next(),
            it.next(),
            it.next(),
        );
        let first_lat: f64 = it.next().unwrap().parse().unwrap();
        let first_lon: f64 = it.next().unwrap().parse().unwrap();
        let exp_lat = pts[3]["lat"].as_f64().unwrap();
        let exp_lon = pts[3]["lon"].as_f64().unwrap();
        assert!(
            (first_lat - exp_lat).abs() < 2e-6,
            "{first_lat} vs {exp_lat}"
        );
        assert!(
            (first_lon - exp_lon).abs() < 2e-6,
            "{first_lon} vs {exp_lon}"
        );
        // 原生 JSON 顶点按原始顺序：首个顶点仍是输入 pts[0]（而 .waypoints 已旋转到 pts[3]）
        let v0 = &out["export"]["rgcs_polygon"]["vertices"][0];
        assert!((v0["lat"].as_f64().unwrap() - pts[0]["lat"].as_f64().unwrap()).abs() < 1e-9);
        assert!((v0["lon"].as_f64().unwrap() - pts[0]["lon"].as_f64().unwrap()).abs() < 1e-9);
        // 关闭 legacy rotation：首顶点为原输入首点
        let p_plain = json!({"vertices": pts, "legacy_rotation": false, "file_name": "pent"});
        let out2 = run_params(&p_plain);
        let wp2 = out2["export"]["waypoints_text"].as_str().unwrap();
        let first2: Vec<&str> = wp2.lines().nth(1).unwrap().split(' ').collect();
        assert!((first2[8].parse::<f64>().unwrap() - pts[0]["lat"].as_f64().unwrap()).abs() < 2e-6);
        assert_eq!(out2["inputs"]["legacy_rotation"], false);
    }

    #[test]
    fn bowtie_is_invalid_and_suppresses_exports() {
        let lat0 = 47.0;
        let lon0 = 8.0;
        let pts = vec![
            local(lat0, lon0, 0.0, 0.0),
            local(lat0, lon0, 120.0, 120.0),
            local(lat0, lon0, 120.0, 0.0),
            local(lat0, lon0, 0.0, 120.0),
        ];
        let out = run_params(&json!({"vertices": pts, "file_name": "bowtie"}));
        assert_eq!(out["valid"], false);
        let g = &out["geometries"][0];
        assert_eq!(g["valid"], false);
        assert_eq!(g["input"]["self_intersection"], true);
        assert_eq!(g["input"]["self_intersection_location"]["ring"], 0);
        assert!(
            g["errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e.as_str().unwrap().contains("self-intersects"))
        );
        assert!(g["simplified"].is_null());
        assert!(out["export"]["waypoints_text"].is_null());
        assert!(out["export"]["param_text"].is_null());
        assert!(out["export"]["rgcs_polygon"].is_null());
        assert_eq!(out["summary"]["input_valid"], false);
        assert!(out["export"]["return_point"].is_null());
        assert_eq!(out["summary"]["self_intersection"], true);
        // 导出字段没有非有限数
        let s = serde_json::to_string(&out).unwrap();
        assert!(!s.contains("NaN") && !s.contains("Infinity"));
    }

    #[test]
    fn spike_and_zero_area_are_invalid() {
        let lat0 = 47.0;
        let lon0 = 8.0;
        // A -> B -> A 折返尖刺
        let spike = vec![
            local(lat0, lon0, 0.0, 0.0),
            local(lat0, lon0, 100.0, 0.0),
            local(lat0, lon0, 100.0, 0.0 + 100.0),
            local(lat0, lon0, 100.0, 0.0),
        ];
        // 上面前三个不同顶点构成三角形但 D=A? 构造明确的尖刺：A,B,C,B
        let spike2 = vec![
            local(lat0, lon0, 0.0, 0.0),
            local(lat0, lon0, 100.0, 0.0),
            local(lat0, lon0, 50.0, 80.0),
            local(lat0, lon0, 100.0, 0.0),
        ];
        let _ = spike;
        let out = run_params(&json!({"vertices": spike2}));
        assert_eq!(out["valid"], false);
        let errors = out["geometries"][0]["errors"].as_array().unwrap();
        assert!(
            errors
                .iter()
                .any(|e| e.as_str().unwrap().contains("backtracks")),
            "{errors:?}"
        );
        assert!(out["export"]["waypoints_text"].is_null());
        // 共线三点 → 面积为零
        let line = vec![
            local(lat0, lon0, 0.0, 0.0),
            local(lat0, lon0, 50.0, 0.0),
            local(lat0, lon0, 100.0, 0.0),
        ];
        let out2 = run_params(&json!({"vertices": line}));
        assert_eq!(out2["valid"], false);
        let errors2 = out2["geometries"][0]["errors"].as_array().unwrap();
        assert!(
            errors2
                .iter()
                .any(|e| e.as_str().unwrap().contains("area is zero")),
            "{errors2:?}"
        );
    }

    #[test]
    fn hole_is_subtracted_and_emitted_as_exclusion() {
        let lat0 = 47.0;
        let lon0 = 8.0;
        let outer = square_ring(lat0, lon0, 0.0, 0.0, 100.0);
        let hole = square_ring(lat0, lon0, 10.0, 10.0, 25.0);
        let out = run_params(
            &json!({"polygons": [{"vertices": outer, "holes": [hole]}], "file_name": "holed"}),
        );
        assert_eq!(out["valid"], true);
        let area = out["geometries"][0]["input"]["area_m2"].as_f64().unwrap();
        assert!((area - 37500.0).abs() < 1.0, "area={area}");
        assert_eq!(out["geometries"][0]["input"]["holes_inside_outer"], true);
        let wp = out["export"]["waypoints_text"].as_str().unwrap();
        let lines: Vec<&str> = wp.lines().collect();
        assert_eq!(lines.len(), 9);
        for l in &lines[1..5] {
            assert!(l.contains(" 5001 4 0 0 0 "), "{l}");
        }
        for l in &lines[5..9] {
            assert!(l.contains(" 5002 4 0 0 0 "), "{l}");
        }
        // 带洞 → RGCS 单多边形不支持，rgcs_polygon 为 null 且有说明
        assert!(out["export"]["rgcs_polygon"].is_null());
        assert!(
            !out["export"]["rgcs_polygon_notes"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        // 返航点不能落在洞里
        let rp = &out["export"]["return_point"];
        assert_eq!(out["export"]["return_point_inside"], true);
        let (rx, ry) = to_xy(
            LatLon {
                lat: rp["lat"].as_f64().unwrap(),
                lon: rp["lon"].as_f64().unwrap(),
            },
            LatLon {
                lat: lat0,
                lon: lon0,
            },
        );
        let in_hole = rx > 10.0 - 25.0 && rx < 10.0 + 25.0 && ry > 10.0 - 25.0 && ry < 10.0 + 25.0;
        assert!(!in_hole, "return point in hole: {rx},{ry}");
    }

    #[test]
    fn hole_outside_outer_is_invalid() {
        let lat0 = 47.0;
        let lon0 = 8.0;
        let outer = square_ring(lat0, lon0, 0.0, 0.0, 50.0);
        let hole = square_ring(lat0, lon0, 200.0, 0.0, 10.0);
        let out = run_params(&json!({"polygons": [{"vertices": outer, "holes": [hole]}]}));
        assert_eq!(out["valid"], false);
        let errors = out["geometries"][0]["errors"].as_array().unwrap();
        assert!(
            errors
                .iter()
                .any(|e| e.as_str().unwrap().contains("is not inside the outer ring")),
            "{errors:?}"
        );
        assert_eq!(out["geometries"][0]["input"]["holes_inside_outer"], false);
    }

    #[test]
    fn concave_return_point_uses_interior_scan_and_explicit_outside_falls_back() {
        let lat0 = 47.0;
        let lon0 = 8.0;
        // U 形：外框 100x100，顶部中间 40 宽缺口到 y=30；(50, 57.5) 顶点均值与质心都落在缺口里
        let pts = vec![
            local(lat0, lon0, 0.0, 0.0),
            local(lat0, lon0, 100.0, 0.0),
            local(lat0, lon0, 100.0, 100.0),
            local(lat0, lon0, 70.0, 100.0),
            local(lat0, lon0, 70.0, 30.0),
            local(lat0, lon0, 30.0, 30.0),
            local(lat0, lon0, 30.0, 100.0),
            local(lat0, lon0, 0.0, 100.0),
        ];
        let out = run_params(&json!({"vertices": pts, "simplify": false}));
        assert_eq!(out["valid"], true);
        assert_eq!(out["export"]["return_point_source"], "interior_scan");
        assert_eq!(out["export"]["return_point_inside"], true);
        let rp = &out["export"]["return_point"];
        let (rx, ry) = to_xy(
            LatLon {
                lat: rp["lat"].as_f64().unwrap(),
                lon: rp["lon"].as_f64().unwrap(),
            },
            LatLon {
                lat: lat0,
                lon: lon0,
            },
        );
        let inside = point_in_ring(
            (rx, ry),
            &pts.iter()
                .map(|p| {
                    to_xy(
                        LatLon {
                            lat: p["lat"].as_f64().unwrap(),
                            lon: p["lon"].as_f64().unwrap(),
                        },
                        LatLon {
                            lat: lat0,
                            lon: lon0,
                        },
                    )
                })
                .collect::<Vec<_>>(),
        );
        assert!(inside, "return point should be inside U: {rx},{ry}");
        // 显式点落在缺口（围栏外）→ 回退并 warning
        let outside = local(lat0, lon0, 50.0, 60.0);
        let out2 =
            run_params(&json!({"vertices": pts, "simplify": false, "return_point": outside}));
        assert_eq!(
            out2["export"]["return_point_source"],
            "params_outside_fallback"
        );
        assert_eq!(out2["export"]["return_point_inside"], true);
        assert!(
            out2["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("return_point"))
        );
        // 显式点在围栏内 → 采用之
        let inside_pt = local(lat0, lon0, 15.0, 15.0);
        let out3 =
            run_params(&json!({"vertices": pts, "simplify": false, "return_point": inside_pt}));
        assert_eq!(out3["export"]["return_point_source"], "params");
        assert_eq!(out3["export"]["return_point_inside"], true);
        let rp3 = &out3["export"]["return_point"];
        assert!((rp3["lat"].as_f64().unwrap() - inside_pt["lat"].as_f64().unwrap()).abs() < 1e-12);
    }

    #[test]
    fn circle_input_exports_circle_and_rgcs_approximation() {
        let out = run_params(
            &json!({"center": {"lat": 47.0, "lon": 8.0}, "radius_m": 40.0, "file_name": "circ"}),
        );
        assert_eq!(out["valid"], true);
        let g = &out["geometries"][0];
        assert_eq!(g["source"], "circle");
        assert_eq!(g["input"]["type"], "circle");
        assert!(
            (g["input"]["area_m2"].as_f64().unwrap() - std::f64::consts::PI * 1600.0).abs() < 1e-6
        );
        assert_eq!(g["simplified"]["type"], "circle");
        assert_eq!(g["simplified"]["circle"]["radius_m"], 40.0);
        assert_eq!(g["simplified"]["vertices"].as_array().unwrap().len(), 0);
        // .waypoints：单个 5003 圆项，半径 40，中心 47/8
        let wp = out["export"]["waypoints_text"].as_str().unwrap();
        assert_eq!(
            wp,
            "QGC WPL 110\n1 0 3 5003 40 0 0 0 47.000000 8.000000 0 1\n"
        );
        // rgcs_polygon：36 边形近似
        let poly = &out["export"]["rgcs_polygon"];
        assert_eq!(out["export"]["rgcs_polygon_source"], "circle_approx");
        let verts = poly["vertices"].as_array().unwrap();
        assert_eq!(verts.len(), 36);
        assert_eq!(out["export"]["return_point_source"], "circle_center");
        let rp = &out["export"]["return_point"];
        assert!((rp["lat"].as_f64().unwrap() - 47.0).abs() < 1e-12);
        assert!((rp["lon"].as_f64().unwrap() - 8.0).abs() < 1e-12);
        // 近似面积 = n/2 r^2 sin(2π/n)
        let exp_area = 0.5 * 36.0 * 1600.0 * (2.0 * std::f64::consts::PI / 36.0).sin();
        let ring: Vec<LatLon> = verts
            .iter()
            .map(|p| LatLon {
                lat: p["lat"].as_f64().unwrap(),
                lon: p["lon"].as_f64().unwrap(),
            })
            .collect();
        let origin = ring[0];
        let xy: Vec<(f64, f64)> = ring.iter().map(|p| to_xy(*p, origin)).collect();
        let xs: Vec<f64> = xy.iter().map(|p| p.0).collect();
        let ys: Vec<f64> = xy.iter().map(|p| p.1).collect();
        let approx = ring_area(&xs, &ys);
        assert!(
            (approx - exp_area).abs() < 0.05,
            "approx area {approx} vs {exp_area}"
        );
        // 关闭近似
        let out0 = run_params(
            &json!({"center": {"lat": 47.0, "lon": 8.0}, "radius_m": 40.0, "circle_polygon_segments": 0}),
        );
        assert!(out0["export"]["rgcs_polygon"].is_null());
        assert_eq!(out0["export"]["rgcs_polygon_source"], Value::Null);
        assert!(
            !out0["export"]["rgcs_polygon_notes"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn regular_polygon_is_replaced_by_circle_like_upstream() {
        let lat0 = 47.0;
        let lon0 = 8.0;
        let n = 60;
        let r = 60.0;
        let mut pts: Vec<Value> = (0..n)
            .map(|i| {
                let th = 2.0 * std::f64::consts::PI * (i as f64) / (n as f64);
                local(lat0, lon0, r * th.cos(), r * th.sin())
            })
            .collect();
        pts.push(pts[0].clone());
        let out = run_params(&json!({"vertices": pts, "file_name": "g60"}));
        assert_eq!(out["valid"], true);
        let g = &out["geometries"][0];
        assert_eq!(g["simplified"]["type"], "circle");
        assert_eq!(g["simplified"]["vertex_count"], 0);
        assert_eq!(out["summary"]["circle_conversion_count"], 1);
        assert_eq!(out["summary"]["output_circle_count"], 1);
        let radius = g["simplified"]["circle"]["radius_m"].as_f64().unwrap();
        assert!((radius - 60.0).abs() < 0.01, "radius={radius}");
        let c = &g["simplified"]["circle"]["center"];
        assert!((c["lat"].as_f64().unwrap() - lat0).abs() < 1e-9);
        assert!((c["lon"].as_f64().unwrap() - lon0).abs() < 1e-9);
        let wp = out["export"]["waypoints_text"].as_str().unwrap();
        assert!(wp.lines().nth(1).unwrap().contains(" 5003 "), "{wp}");
        assert_eq!(out["summary"]["waypoints_item_count"], 1);
        assert_eq!(out["export"]["rgcs_polygon_source"], "circle_approx");
    }

    #[test]
    fn multiple_geometries_inclusion_and_exclusion_waypoints() {
        let lat0 = 47.0;
        let lon0 = 8.0;
        let outer = square_ring(lat0, lon0, 0.0, 0.0, 100.0);
        let inner = square_ring(lat0, lon0, 20.0, 20.0, 20.0);
        let out = run_params(&json!({
            "polygons": [
                {"vertices": outer, "name": "outer"},
                {"vertices": inner, "inclusion": false, "name": "keepout"}
            ],
            "file_name": "multi"
        }));
        assert_eq!(out["valid"], true);
        assert_eq!(out["summary"]["inclusion_count"], 1);
        assert_eq!(out["summary"]["exclusion_count"], 1);
        let wp = out["export"]["waypoints_text"].as_str().unwrap();
        let lines: Vec<&str> = wp.lines().collect();
        assert_eq!(lines.len(), 9);
        for l in &lines[1..5] {
            assert!(l.contains(" 5001 4 "), "{l}");
        }
        for l in &lines[5..9] {
            assert!(l.contains(" 5002 4 "), "{l}");
        }
        assert!(out["export"]["rgcs_polygon"].is_null());
        assert!(
            !out["export"]["rgcs_polygon_notes"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let inc = out["summary"]["input_inclusion_area_m2"].as_f64().unwrap();
        let exc = out["summary"]["input_exclusion_area_m2"].as_f64().unwrap();
        assert!((inc - 40000.0).abs() < 1.0);
        assert!((exc - 1600.0).abs() < 1.0);
        assert!((out["summary"]["input_net_area_m2"].as_f64().unwrap() - (inc - exc)).abs() < 1e-6);
    }

    #[test]
    fn simplify_false_keeps_input_order_and_no_circle_conversion() {
        let lat0 = 47.0;
        let lon0 = 8.0;
        let n = 60;
        let r = 60.0;
        let mut pts: Vec<Value> = (0..n)
            .map(|i| {
                let th = 2.0 * std::f64::consts::PI * (i as f64) / (n as f64);
                local(lat0, lon0, r * th.cos(), r * th.sin())
            })
            .collect();
        pts.push(pts[0].clone());
        let out = run_params(&json!({"vertices": pts, "simplify": false, "file_name": "g60"}));
        assert_eq!(out["valid"], true);
        assert_eq!(out["summary"]["simplification_applied"], false);
        assert_eq!(out["summary"]["circle_conversion_count"], 0);
        assert_eq!(out["summary"]["output_vertex_count"], 60);
        assert_eq!(out["geometries"][0]["simplified"]["type"], "polygon");
        let wp = out["export"]["waypoints_text"].as_str().unwrap();
        assert_eq!(wp.lines().count(), 61);
        assert!(wp.lines().nth(1).unwrap().contains(" 5001 60 "));
        assert_eq!(
            out["export"]["rgcs_polygon"]["vertices"]
                .as_array()
                .unwrap()
                .len(),
            60
        );
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("simplify=false"))
        );
    }

    #[test]
    fn bad_params_are_reported() {
        let cases: Vec<Value> = vec![
            json!({}),
            json!({"vertices": []}),
            json!({"vertices": [{"lat": 0, "lon": 0}, {"lat": 0, "lon": 1}]}),
            json!({"vertices": [{"lat": 91, "lon": 0}, {"lat": 0, "lon": 1}, {"lat": 1, "lon": 1}]}),
            json!({"vertices": [{"lat": 0, "lon": 200}, {"lat": 0, "lon": 1}, {"lat": 1, "lon": 1}]}),
            json!({"vertices": "nope"}),
            json!({"center": {"lat": 47.0, "lon": 8.0}, "radius_m": 0}),
            json!({"center": {"lat": 47.0, "lon": 8.0}, "radius_m": -5}),
            json!({"center": {"lat": 47.0, "lon": 8.0}, "radius_m": 200000}),
            json!({"center": {"lat": 47.0, "lon": 8.0}}),
            json!({"center": "somewhere", "radius_m": 10}),
            json!({"center": "log", "radius_m": 10}),
            json!({"log_track": true}),
            json!({"vertices": [{"lat": 0, "lon": 0}, {"lat": 0, "lon": 1}, {"lat": 1, "lon": 1}], "simplify": "yes"}),
            json!({"vertices": [{"lat": 0, "lon": 0}, {"lat": 0, "lon": 1}, {"lat": 1, "lon": 1}], "min_nodes": 2}),
            json!({"vertices": [{"lat": 0, "lon": 0}, {"lat": 0, "lon": 1}, {"lat": 1, "lon": 1}], "min_nodes": 100, "max_nodes": 50}),
            json!({"vertices": [{"lat": 0, "lon": 0}, {"lat": 0, "lon": 1}, {"lat": 1, "lon": 1}], "area_threshold_m2": -1}),
            json!({"vertices": [{"lat": 0, "lon": 0}, {"lat": 0, "lon": 1}, {"lat": 1, "lon": 1}], "circle_polygon_segments": 5}),
            json!({"vertices": [{"lat": 0, "lon": 0}, {"lat": 0, "lon": 1}, {"lat": 1, "lon": 1}], "polygons": []}),
            json!({"vertices": [{"lat": 0, "lon": 0}, {"lat": 0, "lon": 1}, {"lat": 1, "lon": 1}], "return_point": "x"}),
            json!({"polygons": [{"vertices": [{"lat": 0, "lon": 0}, {"lat": 0, "lon": 1}, {"lat": 1, "lon": 1}], "inclusion": false, "holes": [[{"lat": 0, "lon": 0}, {"lat": 0, "lon": 0.1}, {"lat": 0.1, "lon": 0.1}]]}]}),
            json!({"polygons": "x"}),
        ];
        for c in &cases {
            let e = run_err(c);
            match &e {
                ToolError::BadParams(msg) => {
                    assert!(!msg.is_empty(), "case {c}");
                    assert!(!msg.contains("not implemented"));
                }
                other => panic!("case {c}: expected BadParams, got {other:?}"),
            }
        }
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        let e = run(None, &json!([]), &mut ctl).unwrap_err();
        assert!(matches!(e, ToolError::BadParams(_)));
    }

    #[test]
    fn view_payload_with_polygon_and_circles_array() {
        // 与 GeofenceView.svelte 发送的 params 同形：polygons 数组 + circles 数组 + 默认选项。
        let ring = square_ring(47.0, 8.0, 0.0, 0.0, 50.0);
        let params = json!({
            "polygons": [{"vertices": ring}],
            "circles": [
                {"center": {"lat": 47.001, "lon": 8.001}, "radius_m": 26.0, "inclusion": true},
                {"center": {"lat": 47.002, "lon": 8.002}, "radius_m": 12.0, "inclusion": false}
            ],
            "simplify": true,
            "legacy_rotation": true,
            "area_threshold_m2": 100.0,
            "min_nodes": 50,
            "max_nodes": 250,
            "circle_polygon_segments": 36,
            "file_name": "geofence"
        });
        let out = run_params(&params);
        assert_eq!(out["valid"], true);
        assert_eq!(out["summary"]["geometry_count"], 3);
        assert_eq!(out["summary"]["polygon_count"], 1);
        assert_eq!(out["summary"]["circle_count"], 2);
        assert_eq!(out["summary"]["inclusion_count"], 2);
        assert_eq!(out["summary"]["exclusion_count"], 1);
        let wp = out["export"]["waypoints_text"].as_str().unwrap();
        let cmds: Vec<&str> = wp
            .lines()
            .skip(1)
            .map(|l| l.split(' ').nth(3).unwrap())
            .collect();
        assert_eq!(cmds, vec!["5001", "5001", "5001", "5001", "5003", "5004"]);
        assert_eq!(out["export"]["waypoints_item_count"], 6);
        // 多包含区（多边形 + 圆）→ 不生成 rgcs_polygon / 单一返航点，须走 .waypoints
        assert!(out["export"]["rgcs_polygon"].is_null());
        assert!(out["export"]["return_point"].is_null());
        assert!(
            !out["export"]["rgcs_polygon_notes"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        // 圆排除项在 .waypoints 中为 5004（半径 12）
        let last = wp.lines().last().unwrap();
        assert!(last.contains(" 5004 12 "), "{last}");
        let s = serde_json::to_string(&out).unwrap();
        assert!(!s.contains("NaN") && !s.contains("Infinity"));
    }

    #[test]
    fn cancellation_is_honoured() {
        let cancel = std::sync::atomic::AtomicBool::new(true);
        let mut progress = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut progress);
        let e = run(
            None,
            &json!({"vertices": [{"lat": 47.0, "lon": 8.0}, {"lat": 47.0, "lon": 8.01}, {"lat": 47.01, "lon": 8.01}]}),
            &mut ctl,
        )
        .unwrap_err();
        assert!(matches!(e, ToolError::Cancelled));
        assert_eq!(e.code(), "cancelled");
    }
}
