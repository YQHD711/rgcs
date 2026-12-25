// OSD 模块的协议/状态机/测试体量大；以下 lint 属风格取舍（不改变行为），局部放行。
#![allow(
    clippy::derivable_impls,
    clippy::large_enum_variant,
    clippy::wrong_self_convention,
    clippy::too_many_arguments,
    clippy::field_reassign_with_default,
    clippy::bool_assert_comparison
)]

//! OSD 屏幕（OSD5 / OSD6 的 9 个可调参数槽位）。
//!
//! 对标 ArduPilot WebTools 的 OSDParamScreenEditor（GPL-3.0-or-later），但**不内嵌其页面/JS/CSS**：
//! 这里用 RGCS 自己的 Rust 数据模型、离线转换、MAVLink 编解码与读写状态机原生实现；
//! 前端面板（`web/src/studio/panels/OsdPanel.svelte` + `osdFeed.ts`）走同一套语义。
//!
//! ## 数据模型（屏幕 5/6 × 9 槽位 = 18 个）
//!
//! 每个槽位（`OSD{5,6}_PARAM{1..9}_*`）在飞控上有 10 个参数：
//!
//! | 后缀 | 含义 | 编辑器字段 |
//! |---|---|---|
//! | `KEY` / `IDX` / `GRP` | 目标参数的内部编号（固件 `ParamKey`），.param 里只有这些数字 | 不可离线还原 |
//! | `TYPE` | 槽位类型（0 普通 / 1 串口协议 / 2 舵机功能 / 3 辅助功能 / 4 飞行模式 / 5-7 失控保护动作） | `config_type` |
//! | `MIN` / `MAX` / `INCR` | OSD 可调范围与步长 | `min` / `max` / `increment` |
//! | `EN` | 槽位启用（1）或禁用（0） | `enabled` |
//! | `X` / `Y` | 屏幕位置（0..29 / 0..15），本编辑器不修改 | — |
//!
//! 编辑器只直接写 `MIN/MAX/INCR/EN`；参数名 → `KEY/IDX/GRP` 的映射由飞控固件完成，
//! 因此 `OSD_PARAM_CONFIG` 走的是参数名（16 字符）而不是数字。
//!
//! 上游 WebTools 的 `<Vehicle>_params.json` 只提供**参数元数据**（显示名、范围、步长），
//! 不包含 18 个槽位的固件默认分配；编辑器的默认状态是 18 个空槽位/禁用（`Slot::default`）。
//! 飞控固件默认的 KEY/IDX/GRP 无法离线反推，也不应凭空编造。
//!
//! 机型（Plane / Copter / Rover）差异来自三份元数据（`osd_meta.json`，由 ArduPilot pdef 生成的
//! 三份上游参数表整理而来，仅保留 name/范围/步长）：可选参数集与个别参数范围不同；
//! 默认机型 Plane；连接后按 HEARTBEAT 的 `MAV_TYPE` 初判，读完参数列表后再按特征参数确认
//! （`Q_ENABLE` → Plane；`MODE1` 且无 `FLTMODE1` → Rover；`PILOT_SPD_UP`/`PILOT_SPEED_UP` → Copter），
//! 与上游 `usb.js` 的 `VEHICLE_FROM_MAV_TYPE` / `vehicleFromParams` 一致。
//!
//! ## 离线格式
//!
//! * JSON 项目：`{"format":1,"vehicle":"Plane","slots":{"5:1":{name,min,max,increment,config_type,enabled,source},...}}`
//!   （与上游 `ardupilot_osd_config.json` 双向兼容；缺 `enabled` 时按 name 是否非空推断）。
//! * `.param`：只含 `OSD{5,6}_PARAM{1..9}_{EN,MIN,MAX,INCR}` 的数字/启用值；**不含参数名**。
//!   导入时忽略 KEY/IDX/GRP/TYPE（与上游一致：没有固件无法由数字还原名）。
//!
//! ## 在线读写（MAVLink）
//!
//! 只用 ArduPilot 的 OSD 参数配置消息（mavlink `all` 方言里已生成）：
//! `OSD_PARAM_CONFIG`(11033) / `OSD_PARAM_CONFIG_REPLY`(11034) /
//! `OSD_PARAM_SHOW_CONFIG`(11035) / `OSD_PARAM_SHOW_CONFIG_REPLY`(11036)，
//! 外加 `PARAM_REQUEST_LIST` / `PARAM_VALUE` / `PARAM_REQUEST_READ` / `PARAM_SET`。
//!
//! 流程对齐上游 `usb.js`：
//! 1. `Read`：拉参数列表 → 依次 `SHOW_CONFIG` 读 18 槽 → 用 `OSDn_PARAMm_EN` 解析启用态 →
//!    建立**基线**（`read_id`）。任何启用的槽位若参数名为空，基线作废、禁止写；
//!    读不到 EN 的槽位标记 `en_unknown`，不进入基线（不会被写）。
//! 2. `Write`：必须带上次成功读取的 `read_id` + 显式 `confirm:true`，只写与基线不同的槽位；
//!    写前先整批校验（启用槽位：参数名非空、在飞控参数表里、范围/步进合法；禁用槽位：只发 EN=0，
//!    保留飞控上的原分配）；逐槽 `OSD_PARAM_CONFIG` → 等 `CONFIG_REPLY` → 写 EN → 回读校验；
//!    任意失败立即停止并作废基线（必须重新读取后才能再写）。不回写 `OSD5_ENABLE`/`OSD6_ENABLE`。
//! 3. 写入必须由用户显式动作触发；服务端拒绝没有 `confirm:true` 的 `osd.write`。
//!
//! 状态机不直接碰串口：`OsdMachine` 吃/吐 `MavMessage` 与广播 JSON 帧，由 gcsd 链路循环接线，
//! 因而可脱离链路单测（见本文件 `tests`）。

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use mav_core::MavMessage;
use mav_core::mavlink::dialects::all::{
    MavAutopilot, MavParamType, MavType, OSD_PARAM_CONFIG_DATA, OSD_PARAM_SHOW_CONFIG_DATA,
    OsdParamConfigError, OsdParamConfigType, PARAM_REQUEST_LIST_DATA, PARAM_REQUEST_READ_DATA,
    PARAM_SET_DATA,
};
use num_traits::FromPrimitive;
use serde_json::{Map, Value, json};

use crate::hub::Hub;

/// 可编辑的 OSD 屏幕编号（OSD5、OSD6 是用户可调参数屏）。
pub const SCREENS: [u8; 2] = [5, 6];
/// 每屏可调槽位数。
pub const SLOTS_PER_SCREEN: u8 = 9;
/// 总槽位数：18。
pub const TOTAL_SLOTS: usize = 18;

/// 上游 `usb.js` 的超时常量。
const READ_PARAMS_TIMEOUT: Duration = Duration::from_secs(30);
const READ_PARAMS_STABLE: Duration = Duration::from_secs(4);
const SHOW_TIMEOUT: Duration = Duration::from_millis(2600);
const CONFIG_TIMEOUT: Duration = Duration::from_millis(3500);
const PARAM_TIMEOUT: Duration = Duration::from_millis(2500);

// ---------------------------------------------------------------------------
// 机型
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Vehicle {
    Plane,
    Copter,
    Rover,
}

impl Default for Vehicle {
    fn default() -> Self {
        Self::Plane
    }
}

impl Vehicle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plane => "Plane",
            Self::Copter => "Copter",
            Self::Rover => "Rover",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "Plane" | "plane" | "ArduPlane" => Some(Self::Plane),
            "Copter" | "copter" | "ArduCopter" => Some(Self::Copter),
            "Rover" | "rover" | "ArduRover" => Some(Self::Rover),
            _ => None,
        }
    }

    /// 与上游 `VEHICLE_FROM_MAV_TYPE` 相同的映射（未知类型返回 None，不改当前选择）。
    pub fn from_mav_type(t: u8) -> Option<Self> {
        let t = t as u32;
        let plane = [
            MavType::MAV_TYPE_FIXED_WING,
            MavType::MAV_TYPE_VTOL_TAILSITTER_DUOROTOR,
            MavType::MAV_TYPE_VTOL_TAILSITTER_QUADROTOR,
            MavType::MAV_TYPE_VTOL_TILTROTOR,
        ];
        let copter = [
            MavType::MAV_TYPE_QUADROTOR,
            MavType::MAV_TYPE_COAXIAL,
            MavType::MAV_TYPE_HELICOPTER,
            MavType::MAV_TYPE_HEXAROTOR,
            MavType::MAV_TYPE_OCTOROTOR,
            MavType::MAV_TYPE_TRICOPTER,
            MavType::MAV_TYPE_DECAROTOR,
            MavType::MAV_TYPE_DODECAROTOR,
        ];
        let rover = [
            MavType::MAV_TYPE_GROUND_ROVER,
            MavType::MAV_TYPE_SURFACE_BOAT,
        ];
        if plane.iter().any(|x| *x as u32 == t) {
            Some(Self::Plane)
        } else if copter.iter().any(|x| *x as u32 == t) {
            Some(Self::Copter)
        } else if rover.iter().any(|x| *x as u32 == t) {
            Some(Self::Rover)
        } else {
            None
        }
    }

    /// 读完参数列表后按特征参数确认机型（HEARTBEAT 的 MAV_TYPE 分不清 QuadPlane 等）。
    pub fn from_param_names<I, S>(names: I) -> Option<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let (mut q, mut mode1, mut fltmode1, mut copter) = (false, false, false, false);
        for n in names {
            match n.as_ref() {
                "Q_ENABLE" => q = true,
                "MODE1" => mode1 = true,
                "FLTMODE1" => fltmode1 = true,
                "PILOT_SPD_UP" | "PILOT_SPEED_UP" => copter = true,
                _ => {}
            }
        }
        if q {
            Some(Self::Plane)
        } else if mode1 && !fltmode1 {
            Some(Self::Rover)
        } else if copter {
            Some(Self::Copter)
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------------------
// 槽位 / 工程数据模型
// ---------------------------------------------------------------------------

/// 槽位键（`"5:1"` … `"6:9"`）。
pub fn slot_key(screen: u8, index: u8) -> String {
    format!("{screen}:{index}")
}

/// 解析 `"5:1"`；只接受屏幕 5/6、槽位 1..9。
pub fn parse_slot_key(key: &str) -> Option<(u8, u8)> {
    let (s, i) = key.split_once(':')?;
    let screen: u8 = s.parse().ok()?;
    let index: u8 = i.parse().ok()?;
    if SCREENS.contains(&screen) && (1..=SLOTS_PER_SCREEN).contains(&index) {
        Some((screen, index))
    } else {
        None
    }
}

/// 固定顺序的 18 个槽位键（5:1..5:9, 6:1..6:9）。
pub fn all_slot_keys() -> Vec<String> {
    let mut out = Vec::with_capacity(TOTAL_SLOTS);
    for screen in SCREENS {
        for index in 1..=SLOTS_PER_SCREEN {
            out.push(slot_key(screen, index));
        }
    }
    out
}

/// 槽位启用参数名：`OSD5_PARAM1_EN`。
pub fn en_param(screen: u8, index: u8) -> String {
    format!("OSD{screen}_PARAM{index}_EN")
}

/// 槽位类型（`OSD_PARAM_CONFIG_TYPE`）的中文说明。
pub fn config_type_label(t: u8) -> String {
    match t {
        0 => i18n::tr!("be.srv_ws.osd.config_type_normal"),
        1 => i18n::tr!("be.srv_ws.osd.config_type_serial"),
        2 => i18n::tr!("be.srv_ws.osd.config_type_servo"),
        3 => i18n::tr!("be.srv_ws.osd.config_type_aux"),
        4 => i18n::tr!("be.srv_ws.osd.config_type_flight_mode"),
        5 => i18n::tr!("be.srv_ws.osd.config_type_failsafe"),
        6 => i18n::tr!("be.srv_ws.osd.config_type_failsafe1"),
        7 => i18n::tr!("be.srv_ws.osd.config_type_failsafe2"),
        _ => i18n::tr!("be.srv_ws.osd.config_type_unknown"),
    }
}

/// 一个 OSD 参数槽位。字符串字段沿用上游 JSON 的形状（空串 = 未填）。
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub name: String,
    pub min: String,
    pub max: String,
    pub increment: String,
    pub config_type: u8,
    pub enabled: bool,
    pub source: String,
    /// 运行时字段：该槽位目标参数在飞控中的当前值（不进项目 JSON）。
    pub current: Option<f32>,
    /// 运行时字段：EN 未读到（该槽位不进入基线，禁止写）。
    pub en_unknown: bool,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            name: String::new(),
            min: String::new(),
            max: String::new(),
            increment: String::new(),
            config_type: 0,
            enabled: false,
            source: "Offline".into(),
            current: None,
            en_unknown: false,
        }
    }
}

impl Slot {
    pub fn blank(source: &str) -> Self {
        Self {
            source: source.to_string(),
            ..Self::default()
        }
    }

    /// 项目 JSON 的一个槽位对象（只含 7 个持久字段，与上游一致）。
    pub fn to_project_json(&self) -> Value {
        json!({
            "name": self.name,
            "min": self.min,
            "max": self.max,
            "increment": self.increment,
            "config_type": self.config_type,
            "enabled": self.enabled,
            "source": self.source,
        })
    }

    /// WS 读结果/状态里的槽位：多带当前值与 `en_unknown`（仅运行时）。
    pub fn to_state_json(&self, current: Option<f32>) -> Value {
        let mut obj = Map::new();
        obj.insert("name".into(), json!(self.name));
        obj.insert("min".into(), json!(self.min));
        obj.insert("max".into(), json!(self.max));
        obj.insert("increment".into(), json!(self.increment));
        obj.insert("config_type".into(), json!(self.config_type));
        obj.insert("enabled".into(), json!(self.enabled));
        obj.insert("source".into(), json!(self.source));
        if let Some(c) = current.filter(|c| c.is_finite()) {
            obj.insert("current".into(), json!(c));
        }
        if self.en_unknown {
            obj.insert("en_unknown".into(), json!(true));
        }
        Value::Object(obj)
    }
}

/// OSD 项目：`format` + 机型 + 18 槽位。
#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub format: u32,
    pub vehicle: Vehicle,
    pub slots: BTreeMap<String, Slot>,
}

impl Project {
    pub fn new(vehicle: Vehicle) -> Self {
        let mut slots = BTreeMap::new();
        for key in all_slot_keys() {
            slots.insert(key, Slot::default());
        }
        Self {
            format: 1,
            vehicle,
            slots,
        }
    }

    pub fn slot(&self, screen: u8, index: u8) -> Option<&Slot> {
        self.slots.get(&slot_key(screen, index))
    }

    pub fn slot_mut(&mut self, screen: u8, index: u8) -> Option<&mut Slot> {
        self.slots.get_mut(&slot_key(screen, index))
    }

    /// 上游 `loadJson` 的等价实现：`slots` 必须是对象；只认识的 key 生效；缺 `enabled` 时按 name 推断；
    /// 非法的 `vehicle` 回退到 `fallback_vehicle`（默认值由调用方给）。
    pub fn from_json_value(v: &Value, fallback_vehicle: Vehicle) -> Result<Self, String> {
        let obj = v
            .as_object()
            .ok_or(i18n::tr!("be.srv_ws.osd.json_top_must_be_object"))?;
        let slots_obj = obj
            .get("slots")
            .and_then(Value::as_object)
            .ok_or("Missing slots object")?;
        let vehicle = obj
            .get("vehicle")
            .and_then(Value::as_str)
            .and_then(Vehicle::parse)
            .unwrap_or(fallback_vehicle);
        let mut project = Self::new(vehicle);
        for key in all_slot_keys() {
            if let Some(raw) = slots_obj.get(&key) {
                if raw.is_object() {
                    project
                        .slots
                        .insert(key, slot_from_json_value(raw, "JSON file"));
                }
            }
        }
        Ok(project)
    }

    pub fn from_json_str(text: &str, fallback_vehicle: Vehicle) -> Result<Self, String> {
        let v: Value = serde_json::from_str(text)
            .map_err(|e| i18n::tr!("be.srv_ws.osd.json_parse_failed", "e" => e))?;
        Self::from_json_value(&v, fallback_vehicle)
    }

    /// 项目 JSON 的 Value 形态（`format/vehicle/slots`，全部 18 槽位）。
    pub fn to_json_value(&self) -> Value {
        let mut slots = Map::new();
        for key in all_slot_keys() {
            let slot = self.slots.get(&key).cloned().unwrap_or_default();
            slots.insert(key, slot.to_project_json());
        }
        json!({
            "format": self.format,
            "vehicle": self.vehicle.as_str(),
            "slots": Value::Object(slots),
        })
    }

    /// 与上游 `Save JSON` 相同形状的文件文本（2 空格缩进 + 结尾换行）。
    pub fn to_json_string(&self) -> String {
        let mut s =
            serde_json::to_string_pretty(&self.to_json_value()).unwrap_or_else(|_| "{}".into());
        s.push('\n');
        s
    }

    /// 离线规范化：补齐 18 槽位、去首尾空白、参数名转大写、清运行时字段。不改变 `enabled`。
    pub fn normalize(&mut self) {
        for key in all_slot_keys() {
            self.slots.entry(key).or_default();
        }
        for slot in self.slots.values_mut() {
            slot.name = slot.name.trim().to_uppercase();
            slot.min = slot.min.trim().to_string();
            slot.max = slot.max.trim().to_string();
            slot.increment = slot.increment.trim().to_string();
            if slot.source.is_empty() {
                slot.source = "Offline".into();
            }
            slot.current = None;
            slot.en_unknown = false;
        }
    }
}

/// JSON 值 → 字符串（对齐上游 `String(x ?? '')` 的宽容度：数字按十进制文本，null/缺失为空串）。
fn value_text(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(_) => String::new(),
    }
}

fn js_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// 一个 JSON 槽位对象 → `Slot`（上游 `loadJson` 语义；`default_source` 为 `"JSON file"` 或 `"Edited"`）。
pub fn slot_from_json_value(raw: &Value, default_source: &str) -> Slot {
    let name = value_text(raw.get("name")).to_uppercase();
    let enabled = match raw.get("enabled") {
        None => !name.is_empty(),
        Some(v) => js_truthy(v),
    };
    let config_type = raw
        .get("config_type")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite())
        .map(|x| x.trunc().clamp(0.0, 255.0) as u8)
        .unwrap_or(0);
    Slot {
        name,
        min: value_text(raw.get("min")),
        max: value_text(raw.get("max")),
        increment: value_text(raw.get("increment")),
        config_type,
        enabled,
        source: raw
            .get("source")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_source)
            .to_string(),
        current: None,
        en_unknown: false,
    }
}

// ---------------------------------------------------------------------------
// 数字语义
// ---------------------------------------------------------------------------

/// 严格数字解析（用于校验/导出）：空白、非数字、Inf/NaN 都返回 None。
pub fn parse_num(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// 近似 JS `Number(s)`：空串按 0 处理（仅用于 `sameNumber` 这类比较）。
fn js_number(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() {
        Some(0.0)
    } else {
        t.parse::<f64>().ok().filter(|v| v.is_finite())
    }
}

/// 飞控以 float32 存这些范围值，因此比较在 f32 精度上做（与上游 `sameNumber` 一致）：
/// 相对容差 2^-23，没有绝对下限，以免把 1e-6 → 1e-5 当成没变。
pub fn same_number(a: &str, b: &str) -> bool {
    let (Some(x), Some(y)) = (js_number(a), js_number(b)) else {
        return false;
    };
    let (x, y) = (x as f32, y as f32);
    if !x.is_finite() || !y.is_finite() {
        return false;
    }
    if x == y {
        return true;
    }
    (x - y).abs() <= x.abs().max(y.abs()) * 2f32.powi(-23)
}

/// 把飞控回读的 float32 写成“能还原同一个 f32 的最短十进制”。
///
/// 上游 `fcText` 用 toPrecision 逐位试；Rust 的 `f32::Display` 本身就是最短往返表示，
/// 所以未改动的范围值（如 16777215、0.1）会原样写回，不会因精度截断产生假差异。
pub fn fc_text(v: f32) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    if v == 0.0 {
        return "0".into();
    }
    format!("{v}")
}

// ---------------------------------------------------------------------------
// 校验 / 差异 / 写入计划（纯函数，供离线校验与在线写入共用）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Issue {
    pub key: String,
    pub field: String,
    pub message: String,
}

fn issue(key: &str, field: &str, message: impl Into<String>) -> Issue {
    Issue {
        key: key.to_string(),
        field: field.to_string(),
        message: message.into(),
    }
}

/// 离线校验：启用槽位必须有名字、三个数字字段、min ≤ max、increment > 0、config_type 0..=7。
/// 禁用槽位不校验数值（它们不会被写，导出时另做数字检查）。
pub fn validate_project(project: &Project) -> Vec<Issue> {
    let mut out = Vec::new();
    for key in all_slot_keys() {
        let Some(slot) = project.slots.get(&key) else {
            continue;
        };
        if !slot.enabled {
            continue;
        }
        if slot.name.trim().is_empty() {
            out.push(issue(
                &key,
                "name",
                i18n::tr!("be.srv_ws.osd.issue_name_required"),
            ));
        }
        let (lo, hi, inc) = (
            parse_num(&slot.min),
            parse_num(&slot.max),
            parse_num(&slot.increment),
        );
        if lo.is_none() {
            out.push(issue(
                &key,
                "min",
                i18n::tr!("be.srv_ws.osd.issue_min_required"),
            ));
        }
        if hi.is_none() {
            out.push(issue(
                &key,
                "max",
                i18n::tr!("be.srv_ws.osd.issue_max_required"),
            ));
        }
        if inc.is_none() {
            out.push(issue(
                &key,
                "increment",
                i18n::tr!("be.srv_ws.osd.issue_increment_required"),
            ));
        }
        if let (Some(a), Some(b)) = (lo, hi) {
            if a > b {
                out.push(issue(
                    &key,
                    "min",
                    i18n::tr!("be.srv_ws.osd.issue_min_gt_max"),
                ));
            }
        }
        if let Some(i) = inc {
            if i <= 0.0 {
                out.push(issue(
                    &key,
                    "increment",
                    i18n::tr!("be.srv_ws.osd.issue_increment_positive"),
                ));
            }
        }
        if slot.config_type > 7 {
            out.push(issue(
                &key,
                "config_type",
                i18n::tr!("be.srv_ws.osd.issue_config_type_range"),
            ));
        }
    }
    out
}

/// 与上游 `slotChanged` 一致：启用态变化算变化；都禁用时忽略其余字段；
/// 都启用时比较 name（trim + 大写）、config_type 与 f32 精度下的三个范围值。
pub fn slot_changed(desired: &Slot, original: &Slot) -> bool {
    if desired.enabled != original.enabled {
        return true;
    }
    if !desired.enabled {
        return false;
    }
    if desired.name.trim().to_uppercase() != original.name.trim().to_uppercase() {
        return true;
    }
    if desired.config_type != original.config_type {
        return true;
    }
    !same_number(&desired.min, &original.min)
        || !same_number(&desired.max, &original.max)
        || !same_number(&desired.increment, &original.increment)
}

/// 一个待写槽位的数值（f32，因为线上就是 float32）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Numbers {
    pub min: f32,
    pub max: f32,
    pub increment: f32,
}

/// 一个待写入的槽位变更。`numbers == None` 表示禁用：只写 EN=0，保留飞控上的原分配。
#[derive(Debug, Clone, PartialEq)]
pub struct SlotChange {
    pub screen: u8,
    pub index: u8,
    pub key: String,
    pub slot: Slot,
    pub numbers: Option<Numbers>,
}

/// 构造写入计划（**纯函数**）：只包含与基线不同的槽位；任一启用槽位不合法就整批拒绝，
/// 在发第一帧之前失败（避免写到一半才发现后面的槽位不合法）。
pub fn build_write_plan(
    desired: &BTreeMap<String, Slot>,
    baseline: &BTreeMap<String, Slot>,
    fc_params: &HashMap<String, FcParam>,
) -> Result<Vec<SlotChange>, String> {
    let mut out = Vec::new();
    for key in all_slot_keys() {
        let Some(original) = baseline.get(&key) else {
            // 不在基线里的槽位不写（对应上游 `if (!(key in baseline)) continue`）。
            continue;
        };
        let Some(want) = desired.get(&key) else {
            continue;
        };
        if !slot_changed(want, original) {
            continue;
        }
        let (screen, index) = parse_slot_key(&key)
            .ok_or_else(|| i18n::tr!("be.srv_ws.osd.invalid_slot_key", "key" => key))?;
        let mut slot = want.clone();
        slot.name = slot.name.trim().to_uppercase();
        slot.min = slot.min.trim().to_string();
        slot.max = slot.max.trim().to_string();
        slot.increment = slot.increment.trim().to_string();
        if slot.enabled {
            if slot.name.is_empty() {
                return Err(i18n::tr!(
                    "be.srv_ws.osd.slot_enabled_without_name",
                    "screen" => screen,
                    "index" => index
                ));
            }
            if !fc_params.contains_key(&slot.name) {
                return Err(i18n::tr!(
                    "be.srv_ws.osd.param_not_in_fc_list",
                    "name" => slot.name
                ));
            }
            let (lo, hi, inc) = (
                parse_num(&slot.min).ok_or_else(|| {
                    i18n::tr!(
                        "be.srv_ws.osd.slot_min_must_be_number",
                        "screen" => screen,
                        "index" => index
                    )
                })?,
                parse_num(&slot.max).ok_or_else(|| {
                    i18n::tr!(
                        "be.srv_ws.osd.slot_max_must_be_number",
                        "screen" => screen,
                        "index" => index
                    )
                })?,
                parse_num(&slot.increment).ok_or_else(|| {
                    i18n::tr!(
                        "be.srv_ws.osd.slot_increment_must_be_number",
                        "screen" => screen,
                        "index" => index
                    )
                })?,
            );
            if lo > hi {
                return Err(i18n::tr!(
                    "be.srv_ws.osd.slot_min_gt_max",
                    "screen" => screen,
                    "index" => index
                ));
            }
            if inc <= 0.0 {
                return Err(i18n::tr!(
                    "be.srv_ws.osd.slot_increment_must_positive",
                    "screen" => screen,
                    "index" => index
                ));
            }
            if slot.config_type > 7 {
                return Err(i18n::tr!(
                    "be.srv_ws.osd.slot_config_type_range",
                    "screen" => screen,
                    "index" => index
                ));
            }
            out.push(SlotChange {
                screen,
                index,
                key: key.clone(),
                slot,
                numbers: Some(Numbers {
                    min: lo as f32,
                    max: hi as f32,
                    increment: inc as f32,
                }),
            });
        } else {
            // 禁用槽位只写 EN=0；需要飞控参数表里有 EN 参数才能发 PARAM_SET。
            let en = en_param(screen, index);
            if !fc_params.contains_key(&en) {
                return Err(i18n::tr!(
                    "be.srv_ws.osd.en_param_not_in_fc_list",
                    "en" => en
                ));
            }
            out.push(SlotChange {
                screen,
                index,
                key: key.clone(),
                slot,
                numbers: None,
            });
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 参数元数据（机型差异；仅 name + 范围 + 步进，供参数选择与 Fill missing ranges）
// ---------------------------------------------------------------------------

/// 由三份上游 `<Vehicle>_params.json`（ArduPilot pdef 生成，GPL-3.0-or-later）整理的紧凑元数据：
/// `{ "Copter": [["NAME", low|null, high|null, inc|null], ...], ... }`。
const OSD_META_JSON: &str = include_str!("osd_meta.json");

fn all_meta() -> &'static Value {
    static META: OnceLock<Value> = OnceLock::new();
    META.get_or_init(|| {
        serde_json::from_str(OSD_META_JSON).expect("osd_meta.json must be valid JSON")
    })
}

fn vehicle_meta(vehicle: Vehicle) -> &'static [Value] {
    all_meta()
        .get(vehicle.as_str())
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// 某机型的参数元数据条目数（Copter/Plane/Rover 分别约 5.7k/5.8k/5.5k）。
pub fn metadata_len(vehicle: Vehicle) -> usize {
    vehicle_meta(vehicle).len()
}

fn find_meta(vehicle: Vehicle, name: &str) -> Option<&'static [Value]> {
    vehicle_meta(vehicle)
        .iter()
        .find(|e| e.get(0).and_then(Value::as_str) == Some(name))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
}

/// 该机型是否收录某参数（大小写敏感，飞控参数名大写）。
pub fn metadata_has(vehicle: Vehicle, name: &str) -> bool {
    find_meta(vehicle, name).is_some()
}

/// `Fill missing ranges`：只填空的 min/max/increment；元数据是建议值，不覆盖用户已填内容。
/// 返回填充的字段数（与上游 `fillMissing` 的 count 一致）。
pub fn fill_missing_ranges(project: &mut Project) -> usize {
    let vehicle = project.vehicle;
    let mut count = 0;
    for slot in project.slots.values_mut() {
        if slot.name.is_empty() {
            continue;
        }
        let Some(meta) = find_meta(vehicle, &slot.name) else {
            continue;
        };
        for (field, idx) in [("min", 1usize), ("max", 2), ("increment", 3)] {
            let empty = match field {
                "min" => slot.min.is_empty(),
                "max" => slot.max.is_empty(),
                _ => slot.increment.is_empty(),
            };
            if !empty {
                continue;
            }
            if let Some(v) = meta.get(idx).and_then(Value::as_str) {
                if !v.is_empty() {
                    match field {
                        "min" => slot.min = v.to_string(),
                        "max" => slot.max = v.to_string(),
                        _ => slot.increment = v.to_string(),
                    }
                    count += 1;
                }
            }
        }
    }
    count
}

// ---------------------------------------------------------------------------
// .param 导入 / 导出
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ParamImport {
    /// 实际应用的数字/启用字段数（与上游 `parseParam` 的 count 一致；KEY/IDX/GRP/TYPE 不计）。
    pub count: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParamField {
    Min,
    Max,
    Incr,
    En,
}

/// 识别 `OSD{5,6}_PARAM{1..9}_{MIN,MAX,INCR,EN}`；其它一律 None。
fn parse_param_field(name: &str) -> Option<(u8, u8, ParamField)> {
    let rest = name.strip_prefix("OSD")?;
    let bytes = rest.as_bytes();
    if bytes.len() < 11 {
        return None;
    }
    let screen = bytes[0];
    if screen != b'5' && screen != b'6' {
        return None;
    }
    if &rest[1..7] != "_PARAM" {
        return None;
    }
    let idx = bytes[7];
    if !(b'1'..=b'9').contains(&idx) || bytes[8] != b'_' {
        return None;
    }
    let field = match &rest[9..] {
        "MIN" => ParamField::Min,
        "MAX" => ParamField::Max,
        "INCR" => ParamField::Incr,
        "EN" => ParamField::En,
        _ => return None,
    };
    Some((screen - b'0', idx - b'0', field))
}

/// 导入 `.param` / `.parm` / `.txt`（上游 `parseParam` 的等价实现）。
///
/// 支持 `NAME,VALUE` / `NAME VALUE` / `NAME=VALUE`；`#` 开头的行忽略；只认识 OSD5/6 的
/// MIN/MAX/INCR/EN。KEY/IDX/GRP/TYPE 被忽略——没有固件无法由数字还原参数名。
/// EN 的值必须是有限数字（非 0 即启用）；其它字段保留原始字符串，导出时再校验数字。
pub fn import_param_text(project: &mut Project, text: &str) -> ParamImport {
    let mut result = ParamImport::default();
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed
            .split(|c: char| c.is_whitespace() || c == ',' || c == '=')
            .filter(|s| !s.is_empty());
        let (Some(name), Some(value)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Some((screen, index, field)) = parse_param_field(name) else {
            continue;
        };
        let key = slot_key(screen, index);
        let Some(slot) = project.slots.get_mut(&key) else {
            continue;
        };
        match field {
            ParamField::En => match parse_num(value) {
                Some(v) => {
                    slot.enabled = v != 0.0;
                    result.count += 1;
                }
                None => result.warnings.push(i18n::tr!(
                    "be.srv_ws.osd.import_not_number",
                    "key" => key,
                    "name" => name,
                    "value" => value
                )),
            },
            ParamField::Min => {
                slot.min = value.to_string();
                result.count += 1;
            }
            ParamField::Max => {
                slot.max = value.to_string();
                result.count += 1;
            }
            ParamField::Incr => {
                slot.increment = value.to_string();
                result.count += 1;
            }
        }
    }
    result
}

/// 导出数字 `.param`：每个槽位 EN 一行，MIN/MAX/INCR 非空才输出；不写 KEY/IDX/GRP/TYPE。
/// 任一非空数值字段不是有限数字时返回 Err（对应上游取消导出），不产生半截文件。
pub fn export_param_text(project: &Project) -> Result<String, String> {
    let mut lines: Vec<String> = vec![
        "# RGCS OSD screen: numeric slot settings ONLY".to_string(),
        "# WARNING: This file does not set OSD slot parameter names (KEY/IDX/GRP).".to_string(),
        "# Verify all assignments on the FC before using these settings.".to_string(),
    ];
    for screen in SCREENS {
        for index in 1..=SLOTS_PER_SCREEN {
            let key = slot_key(screen, index);
            let slot = project.slots.get(&key).cloned().unwrap_or_default();
            let prefix = format!("OSD{screen}_PARAM{index}_");
            lines.push(format!("{prefix}EN,{}", if slot.enabled { 1 } else { 0 }));
            for (field, suffix) in [
                (&slot.min, "MIN"),
                (&slot.max, "MAX"),
                (&slot.increment, "INCR"),
            ] {
                let value = field.trim();
                if value.is_empty() {
                    continue;
                }
                if parse_num(value).is_none() {
                    return Err(i18n::tr!(
                        "be.srv_ws.osd.export_invalid_number",
                        "screen" => screen,
                        "index" => index,
                        "suffix" => suffix,
                        "value" => value
                    ));
                }
                lines.push(format!("{prefix}{suffix},{value}"));
            }
        }
    }
    Ok(lines.join("\n") + "\n")
}

// ---------------------------------------------------------------------------
// 在线链路：状态机
// ---------------------------------------------------------------------------

/// 飞控参数表里的一条：值 + 参数类型（PARAM_SET 要原样回填参数类型）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FcParam {
    pub value: f32,
    pub param_type: u8,
}

/// 发给 gcsd 链路循环的命令（由 WS `osd.read` / `osd.write` 入队）。
#[derive(Debug, Clone)]
pub enum OsdCmd {
    Read {
        req_id: String,
    },
    Write {
        req_id: String,
        read_id: String,
        slots: BTreeMap<String, Slot>,
    },
}

pub type OsdTx = tokio::sync::mpsc::Sender<OsdCmd>;

/// 状态机动作：发一条 MAVLink；广播一帧 JSON；更新 hub 的 `osd.state` 快照。
#[derive(Debug)]
pub enum OsdAction {
    Send(MavMessage),
    Broadcast(String),
    Snapshot(Value),
}

fn bcast(v: Value) -> OsdAction {
    OsdAction::Broadcast(v.to_string())
}

fn send(m: MavMessage) -> OsdAction {
    OsdAction::Send(m)
}

#[derive(Debug, Clone)]
struct Baseline {
    read_id: String,
    slots: BTreeMap<String, Slot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadStage {
    Params,
    Slots,
}

#[derive(Debug, Clone)]
enum ReadPending {
    Show {
        key: String,
        screen: u8,
        index: u8,
        request_id: u32,
        deadline: Instant,
    },
    ReadEn {
        key: String,
        screen: u8,
        index: u8,
        param: String,
        deadline: Instant,
    },
}

struct ReadOp {
    req_id: String,
    stage: ReadStage,
    params_deadline: Instant,
    last_count: usize,
    last_change: Instant,
    param_count: Option<u16>,
    pending: Option<ReadPending>,
    pending_slot: Option<Slot>,
    read_results: BTreeMap<String, Slot>,
    warnings: Vec<String>,
    errors: Vec<String>,
    successes: usize,
    next_slot: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum WritePhase {
    Start,
    WaitConfigReply { request_id: u32, deadline: Instant },
    WaitEnableAck { want: f32, deadline: Instant },
    WaitVerifyShow { request_id: u32, deadline: Instant },
    WaitVerifyDisable { deadline: Instant },
}

struct WriteOp {
    req_id: String,
    changes: Vec<SlotChange>,
    idx: usize,
    phase: WritePhase,
    warnings: Vec<String>,
    written: Vec<String>,
}

enum Op {
    Read(ReadOp),
    Write(WriteOp),
}

/// OSD 在线读写状态机（每个链路一份）。
///
/// 纯逻辑：吃 `MavMessage`、吐 `MavMessage` / 广播 JSON；不触碰网络与串口。
pub struct OsdMachine {
    target: Option<(u8, u8)>,
    vehicle: Vehicle,
    fc_params: HashMap<String, FcParam>,
    slots: BTreeMap<String, Slot>,
    baseline: Option<Baseline>,
    read_seq: u64,
    next_id: u32,
    op: Option<Op>,
}

impl Default for OsdMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl OsdMachine {
    pub fn new() -> Self {
        Self {
            target: None,
            vehicle: Vehicle::Plane,
            fc_params: HashMap::new(),
            slots: Project::new(Vehicle::Plane).slots,
            baseline: None,
            read_seq: 0,
            next_id: 100,
            op: None,
        }
    }

    fn next_request_id(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 100;
        }
        self.next_id
    }

    fn from_target(&self, sysid: u8, compid: u8) -> bool {
        self.target == Some((sysid, compid))
    }

    fn target_or_default(&self) -> (u8, u8) {
        self.target.unwrap_or((1, 1))
    }

    fn fc_param_type(&self, name: &str) -> MavParamType {
        self.fc_params
            .get(name)
            .and_then(|p| MavParamType::from_u8(p.param_type))
            .unwrap_or(MavParamType::MAV_PARAM_TYPE_REAL32)
    }

    fn slots_value(&self) -> Value {
        let mut map = Map::new();
        for key in all_slot_keys() {
            let slot = self.slots.get(&key).cloned().unwrap_or_default();
            let current = if slot.name.is_empty() {
                slot.current
            } else {
                self.fc_params
                    .get(&slot.name)
                    .map(|p| p.value)
                    .or(slot.current)
            };
            map.insert(key, slot.to_state_json(current));
        }
        Value::Object(map)
    }

    /// 当前状态快照（`osd.state`，供 `osd.get` / 刷新页面恢复）。
    pub fn snapshot(&self) -> Value {
        let baseline_ready = self.baseline.is_some();
        let read_id = self.baseline.as_ref().map(|b| b.read_id.clone());
        let baseline_keys: Vec<String> = self
            .baseline
            .as_ref()
            .map(|b| b.slots.keys().cloned().collect())
            .unwrap_or_default();
        json!({
            "type": "osd.state",
            "available": true,
            "read_id": read_id,
            "baseline_ready": baseline_ready,
            "baseline_keys": baseline_keys,
            "vehicle": self.vehicle.as_str(),
            "slots": self.slots_value(),
            "fc_param_count": self.fc_params.len(),
        })
    }

    fn snapshot_action(&self) -> OsdAction {
        OsdAction::Snapshot(self.snapshot())
    }

    /// 处理一条 WS 层命令：入队/立即报错。
    pub fn submit(&mut self, cmd: OsdCmd, now: Instant) -> Vec<OsdAction> {
        let mut actions = Vec::new();
        if self.op.is_some() {
            let (req_id, op) = match &cmd {
                OsdCmd::Read { req_id } => (req_id.clone(), "read"),
                OsdCmd::Write { req_id, .. } => (req_id.clone(), "write"),
            };
            actions.push(bcast(json!({
                "type": "osd.error", "req_id": req_id, "op": op, "code": "busy",
                "message": i18n::tr!("be.srv_ws.osd.busy")
            })));
            return actions;
        }
        match cmd {
            OsdCmd::Read { req_id } => {
                let Some((ts, tc)) = self.target else {
                    actions.push(bcast(json!({
                        "type": "osd.error", "req_id": req_id, "op": "read", "code": "no_heartbeat",
                        "message": i18n::tr!("be.srv_ws.osd.read_no_heartbeat")
                    })));
                    return actions;
                };
                // 与上游 readFC 一致：每次读取先丢掉旧基线与旧的飞控参数表。
                self.baseline = None;
                self.fc_params.clear();
                self.op = Some(Op::Read(ReadOp {
                    req_id: req_id.clone(),
                    stage: ReadStage::Params,
                    params_deadline: now + READ_PARAMS_TIMEOUT,
                    last_count: 0,
                    last_change: now,
                    param_count: None,
                    pending: None,
                    pending_slot: None,
                    read_results: BTreeMap::new(),
                    warnings: Vec::new(),
                    errors: Vec::new(),
                    successes: 0,
                    next_slot: 0,
                }));
                actions.push(send(MavMessage::PARAM_REQUEST_LIST(
                    PARAM_REQUEST_LIST_DATA {
                        target_system: ts,
                        target_component: tc,
                    },
                )));
                actions.push(bcast(json!({
                    "type": "osd.progress", "req_id": req_id, "op": "read", "stage": "params",
                    "done": 0, "total": 0
                })));
                actions.push(self.snapshot_action());
            }
            OsdCmd::Write {
                req_id,
                read_id,
                slots,
            } => {
                let Some(baseline) = self.baseline.clone() else {
                    actions.push(bcast(json!({
                        "type": "osd.error", "req_id": req_id, "op": "write", "code": "not_read",
                        "message": i18n::tr!("be.srv_ws.osd.write_not_read")
                    })));
                    return actions;
                };
                if read_id != baseline.read_id {
                    actions.push(bcast(json!({
                        "type": "osd.error", "req_id": req_id, "op": "write", "code": "stale",
                        "message": i18n::tr!("be.srv_ws.osd.write_stale")
                    })));
                    return actions;
                }
                let skipped: Vec<String> = slots
                    .keys()
                    .filter(|k| !baseline.slots.contains_key(*k))
                    .cloned()
                    .collect();
                match build_write_plan(&slots, &baseline.slots, &self.fc_params) {
                    Err(message) => {
                        actions.push(bcast(json!({
                            "type": "osd.error", "req_id": req_id, "op": "write", "code": "bad_request",
                            "message": message
                        })));
                    }
                    Ok(changes) => {
                        let mut warnings = Vec::new();
                        if !skipped.is_empty() {
                            warnings.push(i18n::tr!(
                                "be.srv_ws.osd.skipped_not_in_baseline",
                                "keys" => skipped.join(", ")
                            ));
                        }
                        if changes.is_empty() {
                            actions.push(bcast(json!({
                                "type": "osd.write.result", "req_id": req_id, "ok": true,
                                "read_id": baseline.read_id, "written": [],
                                "slots": self.slots_value(), "warnings": warnings
                            })));
                        } else {
                            let total = changes.len();
                            let mut op = WriteOp {
                                req_id: req_id.clone(),
                                changes,
                                idx: 0,
                                phase: WritePhase::Start,
                                warnings,
                                written: Vec::new(),
                            };
                            actions.push(bcast(json!({
                                "type": "osd.progress", "req_id": req_id, "op": "write", "stage": "writing",
                                "done": 0, "total": total
                            })));
                            self.start_write_change(&mut op, now, &mut actions);
                            self.op = Some(Op::Write(op));
                        }
                    }
                }
            }
        }
        actions
    }

    /// 处理一条来自链路的 MAVLink 消息。
    pub fn on_message(
        &mut self,
        msg: &MavMessage,
        sysid: u8,
        compid: u8,
        now: Instant,
    ) -> Vec<OsdAction> {
        let mut actions = Vec::new();
        if let MavMessage::HEARTBEAT(d) = msg {
            let is_ap = d.autopilot == MavAutopilot::MAV_AUTOPILOT_ARDUPILOTMEGA;
            let is_gcs = d.mavtype == MavType::MAV_TYPE_GCS;
            let is_gimbal = d.mavtype == MavType::MAV_TYPE_GIMBAL;
            if is_ap && !is_gcs && !is_gimbal {
                if self.target.is_none() {
                    self.target = Some((sysid, compid));
                }
                if let Some(v) = Vehicle::from_mav_type(d.mavtype as u8) {
                    self.vehicle = v;
                }
            }
            return actions;
        }
        if !self.from_target(sysid, compid) {
            return actions;
        }
        // 任何来自目标飞控的 PARAM_VALUE 都更新参数表（与上游 onMessage 一致）；
        // 读完基线后飞控周期重发的参数也能让“Current value”保持新鲜。
        let mut pv: Option<(String, f32, u16)> = None;
        if let MavMessage::PARAM_VALUE(d) = msg {
            let name = d.param_id.to_str().unwrap_or("").to_string();
            if !name.is_empty() {
                self.fc_params.insert(
                    name.clone(),
                    FcParam {
                        value: d.param_value,
                        param_type: d.param_type as u8,
                    },
                );
                pv = Some((name, d.param_value, d.param_count));
            }
        }
        let Some(op) = self.op.take() else {
            return actions;
        };
        match op {
            Op::Read(mut r) => {
                let keep = match pv.as_ref() {
                    Some((name, value, count)) => {
                        self.read_on_param_value(&mut r, name, *value, *count, now, &mut actions)
                    }
                    None => self.read_on_message(&mut r, msg, now, &mut actions),
                };
                if keep {
                    self.op = Some(Op::Read(r));
                }
            }
            Op::Write(mut w) => {
                let keep = self.write_on_message(
                    &mut w,
                    msg,
                    pv.as_ref().map(|(n, v, _)| (n.as_str(), *v)),
                    now,
                    &mut actions,
                );
                if keep {
                    self.op = Some(Op::Write(w));
                }
            }
        }
        actions
    }

    /// 链路循环的周期 tick：参数列表收齐/稳定判定、各阶段超时。
    pub fn tick(&mut self, now: Instant) -> Vec<OsdAction> {
        let mut actions = Vec::new();
        let Some(op) = self.op.take() else {
            return actions;
        };
        match op {
            Op::Read(mut r) => {
                let keep = self.read_tick(&mut r, now, &mut actions);
                if keep {
                    self.op = Some(Op::Read(r));
                }
            }
            Op::Write(mut w) => {
                let keep = self.write_tick(&mut w, now, &mut actions);
                if keep {
                    self.op = Some(Op::Write(w));
                }
            }
        }
        actions
    }

    /// 链路断开：中止在途操作、作废基线、清空飞控参数与槽位（下一次链路从干净状态开始）。
    pub fn on_link_down(&mut self) -> Vec<OsdAction> {
        let mut actions = Vec::new();
        if let Some(op) = self.op.take() {
            let (req_id, opname) = match op {
                Op::Read(r) => (r.req_id, "read"),
                Op::Write(w) => (w.req_id, "write"),
            };
            actions.push(bcast(json!({
                "type": "osd.error", "req_id": req_id, "op": opname, "code": "disconnected",
                "message": i18n::tr!("be.srv_ws.osd.disconnected")
            })));
        }
        self.target = None;
        self.baseline = None;
        self.fc_params.clear();
        self.vehicle = Vehicle::Plane;
        self.slots = Project::new(Vehicle::Plane).slots;
        actions
    }

    // ---- 读流程 ----

    fn read_on_param_value(
        &mut self,
        op: &mut ReadOp,
        name: &str,
        value: f32,
        count: u16,
        now: Instant,
        actions: &mut Vec<OsdAction>,
    ) -> bool {
        match op.stage {
            ReadStage::Params => {
                if op.param_count.is_none() && count > 0 {
                    op.param_count = Some(count);
                }
                if self.fc_params.len() != op.last_count {
                    op.last_count = self.fc_params.len();
                    op.last_change = now;
                }
                if let Some(total) = op.param_count {
                    if total > 0 && self.fc_params.len() >= total as usize {
                        return self.finish_params(op, now, actions);
                    }
                }
                true
            }
            ReadStage::Slots => {
                let Some(ReadPending::ReadEn {
                    key,
                    screen,
                    index,
                    param,
                    ..
                }) = op.pending.clone()
                else {
                    return true;
                };
                if param != name {
                    return true;
                }
                op.pending = None;
                let mut slot = op
                    .pending_slot
                    .take()
                    .unwrap_or_else(|| Slot::blank("FC read"));
                slot.enabled = value >= 0.5;
                slot.source = "FC read".into();
                self.advance_read_slot(op, slot, &key, screen, index, now, actions)
            }
        }
    }

    fn read_on_message(
        &mut self,
        op: &mut ReadOp,
        msg: &MavMessage,
        now: Instant,
        actions: &mut Vec<OsdAction>,
    ) -> bool {
        let MavMessage::OSD_PARAM_SHOW_CONFIG_REPLY(d) = msg else {
            return true;
        };
        if op.stage != ReadStage::Slots {
            return true;
        }
        let Some(ReadPending::Show {
            key,
            screen,
            index,
            request_id,
            ..
        }) = op.pending.clone()
        else {
            return true;
        };
        if d.request_id != request_id {
            return true;
        }
        op.pending = None;
        let result = d.result;
        if result == OsdParamConfigError::OSD_PARAM_INVALID_PARAMETER_INDEX {
            // 没有分配参数，或存储的 KEY/IDX/GRP 已解析不到：当作空的可写槽位（与上游一致）。
            let slot = Slot::blank("FC read (unassigned)");
            return self.advance_read_slot(op, slot, &key, screen, index, now, actions);
        }
        if result != OsdParamConfigError::OSD_PARAM_SUCCESS {
            op.warnings.push(i18n::tr!(
                "be.srv_ws.osd.read_failed_result",
                "screen" => screen,
                "index" => index,
                "result" => result as u8
            ));
            op.next_slot += 1;
            return self.start_next_slot(op, now, actions);
        }
        let name = d.param_id.to_str().unwrap_or("").trim().to_uppercase();
        let mut slot = Slot {
            name: name.clone(),
            min: fc_text(d.min_value),
            max: fc_text(d.max_value),
            increment: fc_text(d.increment),
            config_type: d.config_type as u8,
            enabled: true,
            source: "FC read".into(),
            current: None,
            en_unknown: false,
        };
        let en_name = en_param(screen, index);
        if let Some(p) = self.fc_params.get(&en_name).copied() {
            slot.enabled = p.value >= 0.5;
            return self.advance_read_slot(op, slot, &key, screen, index, now, actions);
        }
        // 参数列表里没有 EN：单独 PARAM_REQUEST_READ 再问一次。
        let rid = self.next_request_id();
        let _ = rid;
        let (ts, tc) = self.target_or_default();
        op.pending_slot = Some(slot);
        op.pending = Some(ReadPending::ReadEn {
            key,
            screen,
            index,
            param: en_name.clone(),
            deadline: now + PARAM_TIMEOUT,
        });
        actions.push(send(MavMessage::PARAM_REQUEST_READ(
            PARAM_REQUEST_READ_DATA {
                param_index: -1,
                target_system: ts,
                target_component: tc,
                param_id: en_name.as_str().into(),
            },
        )));
        true
    }

    fn advance_read_slot(
        &mut self,
        op: &mut ReadOp,
        mut slot: Slot,
        key: &str,
        screen: u8,
        index: u8,
        now: Instant,
        actions: &mut Vec<OsdAction>,
    ) -> bool {
        if slot.enabled && slot.name.is_empty() {
            op.warnings.push(i18n::tr!(
                "be.srv_ws.osd.read_enabled_empty_name",
                "screen" => screen,
                "index" => index
            ));
        }
        if !slot.name.is_empty() {
            slot.current = self.fc_params.get(&slot.name).map(|p| p.value);
        }
        op.read_results.insert(key.to_string(), slot);
        op.successes += 1;
        op.next_slot += 1;
        self.start_next_slot(op, now, actions)
    }

    fn finish_params(
        &mut self,
        op: &mut ReadOp,
        now: Instant,
        actions: &mut Vec<OsdAction>,
    ) -> bool {
        // 参数列表到齐后按特征参数确认机型（HEARTBEAT 的 MAV_TYPE 分不清 QuadPlane 等）。
        if let Some(v) = Vehicle::from_param_names(self.fc_params.keys().map(String::as_str)) {
            self.vehicle = v;
        }
        op.stage = ReadStage::Slots;
        op.next_slot = 0;
        op.pending = None;
        op.pending_slot = None;
        actions.push(bcast(json!({
            "type": "osd.progress", "req_id": op.req_id, "op": "read", "stage": "slots",
            "done": 0, "total": TOTAL_SLOTS
        })));
        self.start_next_slot(op, now, actions)
    }

    fn start_next_slot(
        &mut self,
        op: &mut ReadOp,
        now: Instant,
        actions: &mut Vec<OsdAction>,
    ) -> bool {
        if op.next_slot >= TOTAL_SLOTS {
            self.finish_read(op, actions);
            return false;
        }
        let keys = all_slot_keys();
        let key = keys[op.next_slot].clone();
        let Some((screen, index)) = parse_slot_key(&key) else {
            op.next_slot += 1;
            return self.start_next_slot(op, now, actions);
        };
        let rid = self.next_request_id();
        let (ts, tc) = self.target_or_default();
        op.pending = Some(ReadPending::Show {
            key,
            screen,
            index,
            request_id: rid,
            deadline: now + SHOW_TIMEOUT,
        });
        actions.push(bcast(json!({
            "type": "osd.progress", "req_id": op.req_id, "op": "read", "stage": "slots",
            "done": op.next_slot, "total": TOTAL_SLOTS
        })));
        actions.push(send(MavMessage::OSD_PARAM_SHOW_CONFIG(
            OSD_PARAM_SHOW_CONFIG_DATA {
                request_id: rid,
                target_system: ts,
                target_component: tc,
                osd_screen: screen,
                osd_index: index,
            },
        )));
        true
    }

    fn read_tick(&mut self, op: &mut ReadOp, now: Instant, actions: &mut Vec<OsdAction>) -> bool {
        match op.stage {
            ReadStage::Params => {
                let timed_out = now >= op.params_deadline;
                let stable = now.saturating_duration_since(op.last_change) > READ_PARAMS_STABLE
                    && self.fc_params.len() > 20;
                let enough = op
                    .param_count
                    .is_some_and(|c| c > 0 && self.fc_params.len() >= c as usize);
                if timed_out || stable || enough {
                    return self.finish_params(op, now, actions);
                }
                true
            }
            ReadStage::Slots => {
                let Some(pending) = op.pending.clone() else {
                    return true;
                };
                let expired = match &pending {
                    ReadPending::Show { deadline, .. } => now >= *deadline,
                    ReadPending::ReadEn { deadline, .. } => now >= *deadline,
                };
                if !expired {
                    return true;
                }
                op.pending = None;
                match pending {
                    ReadPending::Show {
                        key, screen, index, ..
                    } => {
                        op.warnings.push(i18n::tr!(
                            "be.srv_ws.osd.show_config_timeout",
                            "screen" => screen,
                            "index" => index
                        ));
                        let _ = key;
                        op.next_slot += 1;
                        self.start_next_slot(op, now, actions)
                    }
                    ReadPending::ReadEn {
                        key,
                        screen,
                        index,
                        param,
                        ..
                    } => {
                        let mut slot = op
                            .pending_slot
                            .take()
                            .unwrap_or_else(|| Slot::blank("FC read"));
                        slot.en_unknown = true;
                        slot.source = "FC read (EN unknown)".into();
                        op.warnings.push(i18n::tr!(
                            "be.srv_ws.osd.read_en_unknown",
                            "screen" => screen,
                            "index" => index,
                            "param" => param
                        ));
                        self.advance_read_slot(op, slot, &key, screen, index, now, actions)
                    }
                }
            }
        }
    }

    fn finish_read(&mut self, op: &ReadOp, actions: &mut Vec<OsdAction>) {
        if op.successes == 0 {
            self.baseline = None;
            actions.push(bcast(json!({
                "type": "osd.error", "req_id": op.req_id, "op": "read", "code": "no_reply",
                "message": i18n::tr!("be.srv_ws.osd.no_slot_replies")
            })));
            actions.push(self.snapshot_action());
            return;
        }
        // 成功读到的槽位写回编辑器状态；读失败的槽位保留旧编辑值（与上游 next/null 行为一致）。
        for (key, raw) in &op.read_results {
            let mut slot = raw.clone();
            slot.current = if slot.name.is_empty() {
                None
            } else {
                self.fc_params.get(&slot.name).map(|p| p.value)
            };
            self.slots.insert(key.clone(), slot);
        }
        let unresolved: Vec<String> = op
            .read_results
            .iter()
            .filter(|(_, s)| s.enabled && s.name.trim().is_empty())
            .map(|(k, _)| k.clone())
            .collect();
        let mut warnings = op.warnings.clone();
        let mut base = BTreeMap::new();
        for (key, raw) in &op.read_results {
            if raw.en_unknown {
                continue;
            }
            if let Some(slot) = self.slots.get(key) {
                base.insert(key.clone(), slot.clone());
            }
        }
        let read_id = if unresolved.is_empty() {
            self.read_seq += 1;
            let id = format!("osd-read-{}", self.read_seq);
            self.baseline = Some(Baseline {
                read_id: id.clone(),
                slots: base,
            });
            Some(id)
        } else {
            warnings.push(i18n::tr!(
                "be.srv_ws.osd.unresolved_enabled_slots",
                "count" => unresolved.len(),
                "keys" => unresolved.join(", ")
            ));
            self.baseline = None;
            None
        };
        let baseline_ready = self.baseline.is_some();
        let baseline_keys: Vec<String> = self
            .baseline
            .as_ref()
            .map(|b| b.slots.keys().cloned().collect())
            .unwrap_or_default();
        actions.push(bcast(json!({
            "type": "osd.read.result",
            "req_id": op.req_id,
            "ok": true,
            "read_id": read_id,
            "baseline_ready": baseline_ready,
            "baseline_keys": baseline_keys,
            "vehicle": self.vehicle.as_str(),
            "slots": self.slots_value(),
            "fc_param_count": self.fc_params.len(),
            "warnings": warnings,
            "errors": op.errors,
        })));
        actions.push(self.snapshot_action());
    }

    // ---- 写流程 ----

    fn start_write_change(&mut self, op: &mut WriteOp, now: Instant, actions: &mut Vec<OsdAction>) {
        let Some(change) = op.changes.get(op.idx).cloned() else {
            return;
        };
        let (ts, tc) = self.target_or_default();
        if !change.slot.enabled {
            let en = en_param(change.screen, change.index);
            let ptype = self.fc_param_type(&en);
            op.phase = WritePhase::WaitEnableAck {
                want: 0.0,
                deadline: now + PARAM_TIMEOUT,
            };
            actions.push(send(MavMessage::PARAM_SET(PARAM_SET_DATA {
                param_value: 0.0,
                target_system: ts,
                target_component: tc,
                param_id: en.as_str().into(),
                param_type: ptype,
            })));
            return;
        }
        let numbers = change.numbers.unwrap_or(Numbers {
            min: 0.0,
            max: 0.0,
            increment: 1.0,
        });
        let rid = self.next_request_id();
        op.phase = WritePhase::WaitConfigReply {
            request_id: rid,
            deadline: now + CONFIG_TIMEOUT,
        };
        let config_type = OsdParamConfigType::from_u8(change.slot.config_type)
            .unwrap_or(OsdParamConfigType::OSD_PARAM_NONE);
        actions.push(send(MavMessage::OSD_PARAM_CONFIG(OSD_PARAM_CONFIG_DATA {
            request_id: rid,
            min_value: numbers.min,
            max_value: numbers.max,
            increment: numbers.increment,
            target_system: ts,
            target_component: tc,
            osd_screen: change.screen,
            osd_index: change.index,
            param_id: change.slot.name.as_str().into(),
            config_type,
        })));
    }

    fn write_on_message(
        &mut self,
        op: &mut WriteOp,
        msg: &MavMessage,
        pv: Option<(&str, f32)>,
        now: Instant,
        actions: &mut Vec<OsdAction>,
    ) -> bool {
        match msg {
            MavMessage::OSD_PARAM_CONFIG_REPLY(d) => {
                let WritePhase::WaitConfigReply { request_id, .. } = op.phase else {
                    return true;
                };
                if d.request_id != request_id {
                    return true;
                }
                let Some(change) = op.changes.get(op.idx).cloned() else {
                    self.fail_write(
                        op,
                        i18n::tr!("be.srv_ws.osd.internal_change_index_oob"),
                        actions,
                    );
                    return false;
                };
                if d.result != OsdParamConfigError::OSD_PARAM_SUCCESS {
                    let msg = i18n::tr!(
                        "be.srv_ws.osd.write_config_rejected",
                        "screen" => change.screen,
                        "index" => change.index,
                        "name" => change.slot.name,
                        "result" => d.result as u8
                    );
                    self.fail_write(op, msg, actions);
                    return false;
                }
                // 写 EN=1（上游在 CONFIG 成功后显式 setEnable(true)）。
                let en = en_param(change.screen, change.index);
                let ptype = self.fc_param_type(&en);
                let (ts, tc) = self.target_or_default();
                op.phase = WritePhase::WaitEnableAck {
                    want: 1.0,
                    deadline: now + PARAM_TIMEOUT,
                };
                actions.push(send(MavMessage::PARAM_SET(PARAM_SET_DATA {
                    param_value: 1.0,
                    target_system: ts,
                    target_component: tc,
                    param_id: en.as_str().into(),
                    param_type: ptype,
                })));
                true
            }
            MavMessage::OSD_PARAM_SHOW_CONFIG_REPLY(d) => {
                let WritePhase::WaitVerifyShow { request_id, .. } = op.phase else {
                    return true;
                };
                if d.request_id != request_id {
                    return true;
                }
                let Some(change) = op.changes.get(op.idx).cloned() else {
                    self.fail_write(
                        op,
                        i18n::tr!("be.srv_ws.osd.internal_change_index_oob"),
                        actions,
                    );
                    return false;
                };
                if d.result != OsdParamConfigError::OSD_PARAM_SUCCESS {
                    let msg = i18n::tr!(
                        "be.srv_ws.osd.verify_show_failed",
                        "key" => change.key,
                        "result" => d.result as u8
                    );
                    self.fail_write(op, msg, actions);
                    return false;
                }
                let name = d.param_id.to_str().unwrap_or("").trim().to_uppercase();
                let actual = Slot {
                    name: name.clone(),
                    min: fc_text(d.min_value),
                    max: fc_text(d.max_value),
                    increment: fc_text(d.increment),
                    config_type: d.config_type as u8,
                    enabled: true,
                    source: "FC read".into(),
                    current: self.fc_params.get(&name).map(|p| p.value),
                    en_unknown: false,
                };
                let wanted = &change.slot;
                if actual.name != wanted.name.trim().to_uppercase() {
                    let msg = i18n::tr!(
                        "be.srv_ws.osd.verify_name_mismatch",
                        "key" => change.key,
                        "sent" => wanted.name,
                        "got" => actual.name
                    );
                    self.fail_write(op, msg, actions);
                    return false;
                }
                if actual.config_type != wanted.config_type {
                    let msg = i18n::tr!(
                        "be.srv_ws.osd.verify_config_type_mismatch",
                        "key" => change.key,
                        "sent" => wanted.config_type,
                        "got" => actual.config_type
                    );
                    self.fail_write(op, msg, actions);
                    return false;
                }
                let mismatch = !same_number(&actual.min, &wanted.min)
                    || !same_number(&actual.max, &wanted.max)
                    || !same_number(&actual.increment, &wanted.increment);
                if mismatch {
                    let got = i18n::tr!(
                        "be.srv_ws.osd.range_summary",
                        "min" => actual.min,
                        "max" => actual.max,
                        "increment" => actual.increment
                    );
                    if wanted.config_type == 0 {
                        let msg = i18n::tr!(
                            "be.srv_ws.osd.verify_range_mismatch",
                            "key" => change.key,
                            "got" => got
                        );
                        self.fail_write(op, msg, actions);
                        return false;
                    }
                    // 类型槽位由飞控使用固定范围，范围不一致是预期行为，仅提示。
                    op.warnings.push(i18n::tr!(
                        "be.srv_ws.osd.typed_slot_fixed_range",
                        "screen" => change.screen,
                        "index" => change.index,
                        "name" => actual.name,
                        "config_type" => wanted.config_type,
                        "got" => got
                    ));
                }
                self.slots.insert(change.key.clone(), actual.clone());
                if let Some(b) = self.baseline.as_mut() {
                    b.slots.insert(change.key.clone(), actual);
                }
                op.written.push(change.key);
                self.advance_write(op, now, actions)
            }
            MavMessage::PARAM_VALUE(_) => {
                let Some((name, value)) = pv else {
                    return true;
                };
                let Some(change) = op.changes.get(op.idx).cloned() else {
                    return true;
                };
                let en = en_param(change.screen, change.index);
                if name != en {
                    return true;
                }
                match op.phase {
                    WritePhase::WaitEnableAck { want, .. } => {
                        if (value - want).abs() >= 0.01 {
                            return true;
                        }
                        let (ts, tc) = self.target_or_default();
                        if want >= 0.5 {
                            let rid = self.next_request_id();
                            op.phase = WritePhase::WaitVerifyShow {
                                request_id: rid,
                                deadline: now + SHOW_TIMEOUT,
                            };
                            actions.push(send(MavMessage::OSD_PARAM_SHOW_CONFIG(
                                OSD_PARAM_SHOW_CONFIG_DATA {
                                    request_id: rid,
                                    target_system: ts,
                                    target_component: tc,
                                    osd_screen: change.screen,
                                    osd_index: change.index,
                                },
                            )));
                        } else {
                            op.phase = WritePhase::WaitVerifyDisable {
                                deadline: now + PARAM_TIMEOUT,
                            };
                            actions.push(send(MavMessage::PARAM_REQUEST_READ(
                                PARAM_REQUEST_READ_DATA {
                                    param_index: -1,
                                    target_system: ts,
                                    target_component: tc,
                                    param_id: en.as_str().into(),
                                },
                            )));
                        }
                        true
                    }
                    WritePhase::WaitVerifyDisable { .. } => {
                        if value != 0.0 {
                            let msg = i18n::tr!(
                                "be.srv_ws.osd.disable_not_effective",
                                "key" => change.key,
                                "value" => value
                            );
                            self.fail_write(op, msg, actions);
                            return false;
                        }
                        let mut actual = self
                            .baseline
                            .as_ref()
                            .and_then(|b| b.slots.get(&change.key).cloned())
                            .unwrap_or_else(|| change.slot.clone());
                        actual.enabled = false;
                        actual.source = "FC read".into();
                        actual.current = if actual.name.is_empty() {
                            None
                        } else {
                            self.fc_params.get(&actual.name).map(|p| p.value)
                        };
                        self.slots.insert(change.key.clone(), actual.clone());
                        if let Some(b) = self.baseline.as_mut() {
                            b.slots.insert(change.key.clone(), actual);
                        }
                        op.written.push(change.key);
                        self.advance_write(op, now, actions)
                    }
                    _ => true,
                }
            }
            _ => true,
        }
    }

    fn advance_write(
        &mut self,
        op: &mut WriteOp,
        now: Instant,
        actions: &mut Vec<OsdAction>,
    ) -> bool {
        op.idx += 1;
        op.phase = WritePhase::Start;
        if op.idx >= op.changes.len() {
            self.finish_write(op, actions);
            return false;
        }
        actions.push(bcast(json!({
            "type": "osd.progress", "req_id": op.req_id, "op": "write", "stage": "writing",
            "done": op.idx, "total": op.changes.len()
        })));
        self.start_write_change(op, now, actions);
        true
    }

    fn write_tick(&mut self, op: &mut WriteOp, now: Instant, actions: &mut Vec<OsdAction>) -> bool {
        if op.phase == WritePhase::Start {
            self.start_write_change(op, now, actions);
            return true;
        }
        let expired = match op.phase {
            WritePhase::WaitConfigReply { deadline, .. } => now >= deadline,
            WritePhase::WaitEnableAck { deadline, .. } => now >= deadline,
            WritePhase::WaitVerifyShow { deadline, .. } => now >= deadline,
            WritePhase::WaitVerifyDisable { deadline, .. } => now >= deadline,
            WritePhase::Start => false,
        };
        if !expired {
            return true;
        }
        let what = match op.phase {
            WritePhase::WaitConfigReply { .. } => i18n::tr!("be.srv_ws.osd.phase_wait_config"),
            WritePhase::WaitEnableAck { .. } => i18n::tr!("be.srv_ws.osd.phase_wait_enable_ack"),
            WritePhase::WaitVerifyShow { .. } => i18n::tr!("be.srv_ws.osd.phase_wait_verify_show"),
            WritePhase::WaitVerifyDisable { .. } => {
                i18n::tr!("be.srv_ws.osd.phase_wait_verify_disable")
            }
            WritePhase::Start => String::new(),
        };
        let key = op
            .changes
            .get(op.idx)
            .map(|c| c.key.clone())
            .unwrap_or_else(|| "?".into());
        let msg = i18n::tr!(
            "be.srv_ws.osd.write_phase_timeout",
            "key" => key,
            "what" => what
        );
        self.fail_write(op, msg, actions);
        false
    }

    fn fail_write(&mut self, op: &WriteOp, message: String, actions: &mut Vec<OsdAction>) {
        // 与上游一致：任何写失败都作废基线，必须重新 Read 才能再写。
        self.baseline = None;
        actions.push(bcast(json!({
            "type": "osd.error",
            "req_id": op.req_id,
            "op": "write",
            "code": "write_failed",
            "message": message,
            "written": op.written.len(),
            "total": op.changes.len(),
        })));
        actions.push(self.snapshot_action());
    }

    fn finish_write(&mut self, op: &WriteOp, actions: &mut Vec<OsdAction>) {
        let read_id = if let Some(b) = self.baseline.as_mut() {
            self.read_seq += 1;
            let id = format!("osd-read-{}", self.read_seq);
            b.read_id = id.clone();
            Some(id)
        } else {
            None
        };
        let baseline_keys: Vec<String> = self
            .baseline
            .as_ref()
            .map(|b| b.slots.keys().cloned().collect())
            .unwrap_or_default();
        actions.push(bcast(json!({
            "type": "osd.write.result",
            "req_id": op.req_id,
            "ok": true,
            "read_id": read_id,
            "baseline_keys": baseline_keys,
            "written": op.written,
            "slots": self.slots_value(),
            "warnings": op.warnings,
        })));
        actions.push(self.snapshot_action());
    }
}

// ---------------------------------------------------------------------------
// WebSocket 控制帧分发（由 server/lib.rs 的 osd.* 分支调用）
// ---------------------------------------------------------------------------

pub fn normalize_req_id(v: &Value) -> Option<String> {
    match v.get("req_id") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn id_text(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn error_frame(req_id: &str, op: &str, code: &str, message: &str) -> String {
    json!({"type": "osd.error", "req_id": req_id, "op": op, "code": code, "message": message})
        .to_string()
}

fn submit_error(req_id: &str, op: &str, code: &str) -> String {
    let message = match code {
        "busy" => i18n::tr!("be.srv_ws.osd.busy"),
        "not_supported" => i18n::tr!("be.srv_ws.osd.submit_not_supported"),
        _ => i18n::tr!("be.srv_ws.osd.submit_failed"),
    };
    error_frame(req_id, op, code, &message)
}

/// 处理 `osd.get` / `osd.meta` / `osd.set` / `osd.read` / `osd.write`，返回一帧 JSON 文本。
///
/// * `osd.get` → `osd.state`（当前链路是否支持 + 上次读/写后的快照）；
/// * `osd.meta {vehicle}` → `osd.meta`（该机型参数 name/范围/步长，按需加载）；
/// * `osd.set {project}` → `osd.project`（离线校验 + 规范化，不写飞控）；
/// * `osd.read {req_id}` → 入队 `osd.queued`，随后 gcsd 广播 `osd.progress` / `osd.read.result` / `osd.error`；
/// * `osd.write {req_id, read_id, confirm:true, slots}` → 入队 `osd.queued`，随后 `osd.progress` /
///   `osd.write.result` / `osd.error`。没有 `confirm:true` 一律拒绝（写入必须由用户显式确认）。
pub fn ws_dispatch(v: &Value, hub: &Hub) -> String {
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
    match ty {
        "osd.get" => {
            let available = hub.osd_available();
            let mut state = hub.osd_state().map(|s| (*s).clone()).unwrap_or_else(|| {
                json!({
                    "type": "osd.state", "available": false, "read_id": null,
                    "baseline_ready": false, "vehicle": null, "slots": null, "fc_param_count": 0
                })
            });
            if let Some(obj) = state.as_object_mut() {
                obj.insert("available".into(), json!(available));
                if !available {
                    obj.insert("read_id".into(), Value::Null);
                    obj.insert("baseline_ready".into(), json!(false));
                    obj.insert("slots".into(), Value::Null);
                }
            }
            state.to_string()
        }
        "osd.meta" => {
            let vehicle = v
                .get("vehicle")
                .and_then(Value::as_str)
                .and_then(Vehicle::parse)
                .unwrap_or(Vehicle::Plane);
            let params = Value::Array(vehicle_meta(vehicle).to_vec());
            json!({"type": "osd.meta", "vehicle": vehicle.as_str(), "params": params}).to_string()
        }
        "osd.set" => {
            let fallback = v
                .get("vehicle")
                .and_then(Value::as_str)
                .and_then(Vehicle::parse)
                .unwrap_or(Vehicle::Plane);
            let source = if let Some(p) = v.get("project") {
                p
            } else if v.get("slots").is_some() {
                v
            } else {
                return error_frame(
                    "",
                    "set",
                    "bad_request",
                    &i18n::tr!("be.srv_ws.osd.missing_project"),
                );
            };
            match Project::from_json_value(source, fallback) {
                Err(e) => error_frame("", "set", "bad_request", &e),
                Ok(mut project) => {
                    project.normalize();
                    let errors = validate_project(&project);
                    let warnings: Vec<String> = Vec::new();
                    json!({
                        "type": "osd.project",
                        "ok": errors.is_empty(),
                        "project": project.to_json_value(),
                        "errors": errors,
                        "warnings": warnings,
                    })
                    .to_string()
                }
            }
        }
        "osd.read" => {
            let Some(req_id) = normalize_req_id(v) else {
                return error_frame(
                    "",
                    "read",
                    "bad_request",
                    &i18n::tr!("be.srv_ws.common.missing_req_id"),
                );
            };
            match hub.submit_osd(OsdCmd::Read {
                req_id: req_id.clone(),
            }) {
                Ok(()) => json!({"type": "osd.queued", "op": "read", "req_id": req_id}).to_string(),
                Err(code) => submit_error(&req_id, "read", &code),
            }
        }
        "osd.write" => {
            let Some(req_id) = normalize_req_id(v) else {
                return error_frame(
                    "",
                    "write",
                    "bad_request",
                    &i18n::tr!("be.srv_ws.common.missing_req_id"),
                );
            };
            // 安全闸门：必须由用户显式动作确认（前端在差异确认对话框点“确认写入”后才带 confirm:true）。
            if v.get("confirm") != Some(&Value::Bool(true)) {
                return error_frame(
                    &req_id,
                    "write",
                    "not_confirmed",
                    &i18n::tr!("be.srv_ws.osd.write_needs_confirm"),
                );
            }
            let Some(read_id) = id_text(v.get("read_id")) else {
                return error_frame(
                    &req_id,
                    "write",
                    "bad_request",
                    &i18n::tr!("be.srv_ws.osd.missing_read_id"),
                );
            };
            let Some(obj) = v.get("slots").and_then(Value::as_object) else {
                return error_frame(
                    &req_id,
                    "write",
                    "bad_request",
                    &i18n::tr!("be.srv_ws.osd.missing_slots"),
                );
            };
            let mut slots = BTreeMap::new();
            for (key, raw) in obj {
                if parse_slot_key(key).is_none() {
                    return error_frame(
                        &req_id,
                        "write",
                        "bad_request",
                        &i18n::tr!("be.srv_ws.osd.unknown_slot_key", "key" => key),
                    );
                }
                if !raw.is_object() {
                    return error_frame(
                        &req_id,
                        "write",
                        "bad_request",
                        &i18n::tr!("be.srv_ws.osd.slot_must_be_object", "key" => key),
                    );
                }
                slots.insert(key.clone(), slot_from_json_value(raw, "Edited"));
            }
            match hub.submit_osd(OsdCmd::Write {
                req_id: req_id.clone(),
                read_id,
                slots,
            }) {
                Ok(()) => {
                    json!({"type": "osd.queued", "op": "write", "req_id": req_id}).to_string()
                }
                Err(code) => submit_error(&req_id, "write", &code),
            }
        }
        _ => error_frame(
            "",
            "unknown",
            "bad_request",
            &i18n::tr!("be.srv_ws.osd.unknown_command"),
        ),
    }
}

// ---------------------------------------------------------------------------
// 单测
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use mav_core::mavlink::MessageData;
    use mav_core::mavlink::dialects::all::{
        HEARTBEAT_DATA, OSD_PARAM_CONFIG_REPLY_DATA, OSD_PARAM_SHOW_CONFIG_REPLY_DATA,
        PARAM_VALUE_DATA,
    };

    fn heartbeat(mavtype: MavType) -> MavMessage {
        MavMessage::HEARTBEAT(HEARTBEAT_DATA {
            custom_mode: 0,
            mavtype,
            autopilot: MavAutopilot::MAV_AUTOPILOT_ARDUPILOTMEGA,
            base_mode: Default::default(),
            system_status: Default::default(),
            mavlink_version: 3,
        })
    }

    fn param_value(name: &str, value: f32, count: u16, index: u16, ptype: u8) -> MavMessage {
        MavMessage::PARAM_VALUE(PARAM_VALUE_DATA {
            param_value: value,
            param_count: count,
            param_index: index,
            param_id: name.into(),
            param_type: MavParamType::from_u8(ptype).unwrap(),
        })
    }

    fn sent(actions: &[OsdAction]) -> Vec<&MavMessage> {
        actions
            .iter()
            .filter_map(|a| match a {
                OsdAction::Send(m) => Some(m),
                _ => None,
            })
            .collect()
    }

    fn broadcasts(actions: &[OsdAction]) -> Vec<Value> {
        actions
            .iter()
            .filter_map(|a| match a {
                OsdAction::Broadcast(s) => serde_json::from_str(s).ok(),
                _ => None,
            })
            .collect()
    }

    fn first_bcast(actions: &[OsdAction], ty: &str) -> Option<Value> {
        broadcasts(actions)
            .into_iter()
            .find(|v| v.get("type").and_then(Value::as_str) == Some(ty))
    }

    // ---- 模型 / 映射 ----

    #[test]
    fn slot_keys_cover_18_slots_in_order() {
        let keys = all_slot_keys();
        assert_eq!(keys.len(), TOTAL_SLOTS);
        assert_eq!(keys[0], "5:1");
        assert_eq!(keys[8], "5:9");
        assert_eq!(keys[9], "6:1");
        assert_eq!(keys[17], "6:9");
        for key in &keys {
            let (s, i) = parse_slot_key(key).expect("valid key");
            assert_eq!(slot_key(s, i), *key);
        }
        assert!(parse_slot_key("5:0").is_none());
        assert!(parse_slot_key("5:10").is_none());
        assert!(parse_slot_key("4:1").is_none());
        assert!(parse_slot_key("7:1").is_none());
        assert_eq!(en_param(5, 1), "OSD5_PARAM1_EN");
        assert_eq!(en_param(6, 9), "OSD6_PARAM9_EN");
    }

    #[test]
    fn default_project_has_18_empty_disabled_slots() {
        let p = Project::new(Vehicle::Plane);
        assert_eq!(p.slots.len(), 18);
        assert!(
            p.slots
                .values()
                .all(|s| !s.enabled && s.name.is_empty() && s.source == "Offline")
        );
        let v = p.to_json_value();
        assert_eq!(v["format"], 1);
        assert_eq!(v["vehicle"], "Plane");
        assert_eq!(v["slots"].as_object().unwrap().len(), 18);
        assert_eq!(v["slots"]["5:1"]["config_type"], 0);
    }

    #[test]
    fn json_roundtrip_and_upstream_compat() {
        // 上游 Save JSON 的形状（带/不带 enabled 两种）；缺 enabled 时按 name 推断。
        let text = r#"{
          "format": 1, "vehicle": "Copter",
          "slots": {
            "5:1": {"name": "batt_capacity", "min": "0", "max": "10000", "increment": "50", "config_type": 0, "enabled": true, "source": "JSON file"},
            "5:2": {"name": "RSSI_TYPE", "min": "0", "max": "3", "increment": "1", "config_type": 4, "source": "FC read"},
            "6:1": {"name": "", "min": "", "max": "", "increment": "", "config_type": 0, "enabled": true},
            "9:9": {"name": "NOT_A_SLOT"}
          }
        }"#;
        let p = Project::from_json_str(text, Vehicle::Plane).unwrap();
        assert_eq!(p.vehicle, Vehicle::Copter);
        assert_eq!(p.slot(5, 1).unwrap().name, "BATT_CAPACITY");
        assert!(p.slot(5, 1).unwrap().enabled);
        assert_eq!(p.slot(5, 2).unwrap().name, "RSSI_TYPE");
        assert!(
            p.slot(5, 2).unwrap().enabled,
            "missing enabled with a non-empty name → enabled"
        );
        assert_eq!(p.slot(5, 2).unwrap().config_type, 4);
        assert!(
            p.slot(6, 1).unwrap().enabled,
            "explicit enabled:true is preserved (validation blocks writing it)"
        );
        assert!(!p.slot(6, 2).unwrap().enabled);
        assert!(p.slot(5, 1).unwrap().source == "JSON file");
        // 未知槽位被忽略，缺省槽位保持为空。
        assert_eq!(p.slots.len(), 18);
        // 输出 → 解析 → 输出 稳定。
        let out = p.to_json_string();
        assert!(out.ends_with('\n'));
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["vehicle"], "Copter");
        assert_eq!(v["slots"].as_object().unwrap().len(), 18);
        assert_eq!(v["slots"]["5:1"]["name"], "BATT_CAPACITY");
        assert_eq!(v["slots"]["6:9"]["enabled"], false);
        let p2 = Project::from_json_str(&out, Vehicle::Plane).unwrap();
        let mut pn = p.clone();
        pn.normalize();
        let mut p2n = p2;
        p2n.normalize();
        assert_eq!(pn.slots, p2n.slots);
    }

    #[test]
    fn json_rejects_missing_slots_and_bad_vehicle_falls_back() {
        assert!(Project::from_json_str("{}", Vehicle::Rover).is_err());
        assert!(Project::from_json_str("[]", Vehicle::Rover).is_err());
        assert!(Project::from_json_str("not json", Vehicle::Rover).is_err());
        let p = Project::from_json_str(
            r#"{"format":1,"vehicle":"Boat","slots":{}}"#,
            Vehicle::Rover,
        )
        .unwrap();
        assert_eq!(p.vehicle, Vehicle::Rover);
    }

    #[test]
    fn vehicle_detection_matches_upstream() {
        assert_eq!(
            Vehicle::from_mav_type(MavType::MAV_TYPE_FIXED_WING as u8),
            Some(Vehicle::Plane)
        );
        assert_eq!(
            Vehicle::from_mav_type(MavType::MAV_TYPE_QUADROTOR as u8),
            Some(Vehicle::Copter)
        );
        assert_eq!(
            Vehicle::from_mav_type(MavType::MAV_TYPE_GROUND_ROVER as u8),
            Some(Vehicle::Rover)
        );
        assert_eq!(Vehicle::from_mav_type(MavType::MAV_TYPE_GCS as u8), None);
        assert_eq!(
            Vehicle::from_param_names(["Q_ENABLE", "FLTMODE1"]),
            Some(Vehicle::Plane)
        );
        assert_eq!(
            Vehicle::from_param_names(["MODE1", "RSSI_TYPE"]),
            Some(Vehicle::Rover)
        );
        assert_eq!(
            Vehicle::from_param_names(["FLTMODE1", "PILOT_SPD_UP"]),
            Some(Vehicle::Copter)
        );
        assert_eq!(
            Vehicle::from_param_names(["PILOT_SPEED_UP"]),
            Some(Vehicle::Copter)
        );
        assert_eq!(Vehicle::from_param_names(["BATT_CAPACITY"]), None);
        // Copter 也有 FLTMODE1，因此 “MODE1 且无 FLTMODE1” 才是 Rover。
        assert_eq!(Vehicle::from_param_names(["MODE1", "FLTMODE1"]), None);
    }

    #[test]
    fn metadata_is_per_vehicle_and_fills_only_empty_ranges() {
        assert!(metadata_len(Vehicle::Copter) > 5000);
        assert!(metadata_len(Vehicle::Plane) > 5000);
        assert!(metadata_len(Vehicle::Rover) > 5000);
        assert!(metadata_has(Vehicle::Plane, "Q_ENABLE"));
        assert!(!metadata_has(Vehicle::Copter, "Q_ENABLE"));
        assert!(metadata_has(Vehicle::Rover, "MODE1"));
        assert!(!metadata_has(Vehicle::Copter, "MODE1"));
        assert!(metadata_has(Vehicle::Copter, "PILOT_SPD_UP"));
        // 找一条确实带范围与步进的 Copter 参数，验证只填空字段。
        let meta = vehicle_meta(Vehicle::Copter);
        let entry = meta
            .iter()
            .find(|e| {
                e.get(1).and_then(Value::as_str).is_some()
                    && e.get(3).and_then(Value::as_str).is_some()
            })
            .expect("metadata should have a ranged parameter");
        let name = entry[0].as_str().unwrap();
        let low = entry[1].as_str().unwrap();
        let inc = entry[3].as_str().unwrap();
        let mut p = Project::new(Vehicle::Copter);
        {
            let s = p.slot_mut(5, 1).unwrap();
            s.name = name.to_string();
            s.enabled = true;
            s.max = "999".into();
        }
        let n = fill_missing_ranges(&mut p);
        let s = p.slot(5, 1).unwrap();
        assert_eq!(s.min, low);
        assert_eq!(s.max, "999", "an existing value must not be overwritten");
        assert_eq!(s.increment, inc);
        assert_eq!(n, 2);
        // 未知参数不动。
        let mut q = Project::new(Vehicle::Plane);
        q.slot_mut(5, 1).unwrap().name = "NOT_A_REAL_PARAM_XYZ".into();
        assert_eq!(fill_missing_ranges(&mut q), 0);
    }

    #[test]
    fn param_field_parser_is_exact() {
        assert_eq!(
            parse_param_field("OSD5_PARAM1_EN"),
            Some((5, 1, ParamField::En))
        );
        assert_eq!(
            parse_param_field("OSD6_PARAM9_INCR"),
            Some((6, 9, ParamField::Incr))
        );
        assert_eq!(
            parse_param_field("OSD5_PARAM1_MIN"),
            Some((5, 1, ParamField::Min))
        );
        assert_eq!(
            parse_param_field("OSD5_PARAM1_MAX"),
            Some((5, 1, ParamField::Max))
        );
        assert!(parse_param_field("OSD5_PARAM1_KEY").is_none());
        assert!(parse_param_field("OSD5_PARAM1_IDX").is_none());
        assert!(parse_param_field("OSD5_PARAM1_GRP").is_none());
        assert!(parse_param_field("OSD5_PARAM1_TYPE").is_none());
        assert!(parse_param_field("OSD5_PARAM10_EN").is_none());
        assert!(parse_param_field("OSD4_PARAM1_EN").is_none());
        assert!(parse_param_field("OSD5_PARAM1_ENX").is_none());
        assert!(parse_param_field("BATT_CAPACITY").is_none());
    }

    #[test]
    fn param_import_accepts_commas_spaces_equals_comments_and_ignores_names() {
        let text = [
            "# comment",
            "OSD5_PARAM1_EN,1",
            "OSD5_PARAM1_MIN = 0",
            "OSD5_PARAM1_MAX\t10000",
            "OSD5_PARAM1_INCR,50",
            "OSD5_PARAM1_KEY,42",
            "OSD5_PARAM1_IDX,7",
            "OSD5_PARAM1_GRP,3",
            "OSD5_PARAM1_TYPE,4",
            "OSD6_PARAM9_EN 0",
            "OSD6_PARAM9_MAX, 2.5",
            "OSD6_PARAM9_MIN,bogus",
            "BATT_CAPACITY,5000",
            "OSD5_PARAM1_EN,notanumber",
            "garbage",
        ]
        .join("\n");
        let mut p = Project::new(Vehicle::Plane);
        let r = import_param_text(&mut p, &text);
        assert_eq!(
            r.count, 7,
            "EN/MIN/MAX/INCR + EN + MAX + MIN(raw): 7 fields in total"
        );
        assert_eq!(
            r.warnings.len(),
            1,
            "an invalid EN value is ignored with a warning"
        );
        let s = p.slot(5, 1).unwrap();
        assert!(s.enabled);
        assert_eq!(
            (s.min.as_str(), s.max.as_str(), s.increment.as_str()),
            ("0", "10000", "50")
        );
        assert_eq!(
            s.name, "",
            "KEY/IDX/GRP must not be turned back into a parameter name"
        );
        let t = p.slot(6, 9).unwrap();
        assert!(!t.enabled);
        assert_eq!(t.max, "2.5");
        assert_eq!(
            t.min, "bogus",
            "upstream import does not validate MIN/MAX/INCR numbers; export rejects them instead"
        );
    }

    #[test]
    fn param_export_is_stable_and_rejects_bad_numbers() {
        let mut p = Project::new(Vehicle::Copter);
        {
            let s = p.slot_mut(5, 1).unwrap();
            s.name = "BATT_CAPACITY".into();
            s.enabled = true;
            s.min = " 0 ".into();
            s.max = "10000".into();
            s.increment = "50".into();
        }
        {
            let s = p.slot_mut(6, 9).unwrap();
            s.enabled = false;
            s.max = "2.5".into();
        }
        let text = export_param_text(&p).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("# RGCS OSD screen"));
        assert!(lines.contains(&"OSD5_PARAM1_EN,1"));
        assert!(lines.contains(&"OSD5_PARAM1_MIN,0"));
        assert!(lines.contains(&"OSD5_PARAM1_MAX,10000"));
        assert!(lines.contains(&"OSD5_PARAM1_INCR,50"));
        assert!(lines.contains(&"OSD6_PARAM9_EN,0"));
        assert!(lines.contains(&"OSD6_PARAM9_MAX,2.5"));
        assert!(
            !text.contains("OSD5_PARAM1_KEY") && !text.lines().any(|l| l.ends_with("_KEY,4")),
            "export must not contain KEY lines"
        );
        assert!(!text.contains("BATT_CAPACITY"));
        assert_eq!(
            text.matches("_EN,").count(),
            18,
            "all 18 enabled flags are always exported"
        );
        // 重新导入后数字/启用状态一致。
        let mut q = Project::new(Vehicle::Plane);
        let r = import_param_text(&mut q, &text);
        assert_eq!(
            r.count,
            18 + 3 + 1,
            "18 EN + MIN/MAX/INCR of 5:1 + MAX of 6:9"
        );
        assert_eq!(q.slot(5, 1).unwrap().max, "10000");
        assert!(q.slot(5, 1).unwrap().enabled);
        assert!(!q.slot(6, 9).unwrap().enabled);
        assert_eq!(q.slot(6, 9).unwrap().max, "2.5");
        // 非数字字段：整份导出取消。
        let mut bad = p.clone();
        bad.slot_mut(5, 2).unwrap().max = "abc".into();
        assert!(export_param_text(&bad).is_err());
    }

    #[test]
    fn validation_and_slot_changed_follow_upstream_rules() {
        let mut p = Project::new(Vehicle::Plane);
        assert!(validate_project(&p).is_empty());
        p.slot_mut(5, 1).unwrap().enabled = true;
        let issues = validate_project(&p);
        assert_eq!(issues.iter().filter(|i| i.field == "name").count(), 1);
        assert_eq!(issues.iter().filter(|i| i.field == "min").count(), 1);
        assert_eq!(issues.iter().filter(|i| i.field == "max").count(), 1);
        assert_eq!(issues.iter().filter(|i| i.field == "increment").count(), 1);
        {
            let s = p.slot_mut(5, 1).unwrap();
            s.name = "BATT_CAPACITY".into();
            s.min = "10".into();
            s.max = "5".into();
            s.increment = "0".into();
        }
        let issues = validate_project(&p);
        assert!(
            issues
                .iter()
                .any(|i| i.field == "min"
                    && i.message == i18n::tr!("be.srv_ws.osd.issue_min_gt_max"))
        );
        assert!(issues.iter().any(|i| i.field == "increment"
            && i.message == i18n::tr!("be.srv_ws.osd.issue_increment_positive")));
        {
            let s = p.slot_mut(5, 1).unwrap();
            s.min = "0".into();
            s.max = "10".into();
            s.increment = "1".into();
            s.config_type = 8;
        }
        assert!(
            validate_project(&p)
                .iter()
                .any(|i| i.field == "config_type")
        );
        p.slot_mut(5, 1).unwrap().config_type = 4;
        assert!(validate_project(&p).is_empty(), "typed slot is valid");
        // 禁用槽位有垃圾数字：离线校验不管（导出会另拦）。
        let mut q = Project::new(Vehicle::Plane);
        q.slot_mut(5, 1).unwrap().max = "abc".into();
        assert!(validate_project(&q).is_empty());
        // slot_changed
        let a = Slot {
            name: "BATT_CAPACITY".into(),
            min: "0".into(),
            max: "10000".into(),
            increment: "50".into(),
            config_type: 0,
            enabled: true,
            ..Slot::default()
        };
        let mut b = a.clone();
        assert!(
            !slot_changed(&b, &a),
            "identical f32 ranges are not a change"
        );
        b.min = "0.0".into();
        assert!(!slot_changed(&b, &a));
        b.max = "10001".into();
        assert!(slot_changed(&b, &a));
        b = a.clone();
        b.name = " batt_capacity ".into();
        assert!(
            !slot_changed(&b, &a),
            "name comparison trims and uppercases"
        );
        b = a.clone();
        b.config_type = 4;
        assert!(slot_changed(&b, &a));
        b = a.clone();
        b.enabled = false;
        assert!(
            slot_changed(&b, &a),
            "an enabled-state change counts even with the same name"
        );
        b.min = "999".into();
        let c = Slot {
            enabled: false,
            ..Slot::default()
        };
        assert!(
            !slot_changed(&b, &c),
            "when both are disabled, ignore the other fields"
        );
        assert!(same_number("0.1", "0.100000001"));
        assert!(!same_number("1e-6", "1e-5"));
        assert!(!same_number("abc", "1"));
    }

    #[test]
    fn fc_text_roundtrips_float32() {
        for v in [0.1f32, 16777215.0, 1e-6, 123.456, -3.5, 2.5e-7] {
            let s = fc_text(v);
            let back: f32 = s.parse().unwrap();
            assert_eq!(back.to_bits(), v.to_bits(), "{v} -> {s}");
        }
        assert_eq!(fc_text(0.0), "0");
        assert_eq!(fc_text(-0.0), "0");
        assert_eq!(fc_text(0.1), "0.1");
        assert_eq!(fc_text(16777215.0), "16777215");
        assert_eq!(fc_text(f32::NAN), "NaN");
    }

    #[test]
    fn write_plan_only_contains_changed_valid_slots() {
        let mut baseline = BTreeMap::new();
        for key in all_slot_keys() {
            baseline.insert(key, Slot::default());
        }
        let mut original = Slot::default();
        original.name = "BATT_CAPACITY".into();
        original.enabled = true;
        original.min = "0".into();
        original.max = "10000".into();
        original.increment = "50".into();
        baseline.insert("5:1".into(), original.clone());
        let mut fc = HashMap::new();
        for n in [
            "BATT_CAPACITY",
            "RSSI_TYPE",
            "OSD5_PARAM1_EN",
            "OSD5_PARAM2_EN",
            "OSD6_PARAM1_EN",
        ] {
            fc.insert(
                n.to_string(),
                FcParam {
                    value: 1.0,
                    param_type: 9,
                },
            );
        }
        let mut desired = baseline.clone();
        // 5:1 改 max；5:2 新增启用；6:1 启用新参数（需 EN 参数存在）。
        desired.get_mut("5:1").unwrap().max = "20000".into();
        {
            let s = desired.get_mut("5:2").unwrap();
            s.name = "BATT_CAPACITY".into();
            s.enabled = true;
            s.min = "0".into();
            s.max = "100".into();
            s.increment = "1".into();
        }
        {
            let s = desired.get_mut("6:1").unwrap();
            s.name = "RSSI_TYPE".into();
            s.enabled = true;
            s.min = "0".into();
            s.max = "3".into();
            s.increment = "1".into();
        }
        let plan = build_write_plan(&desired, &baseline, &fc).unwrap();
        let keys: Vec<&str> = plan.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["5:1", "5:2", "6:1"]);
        assert_eq!(plan[0].numbers.unwrap().max, 20000.0);
        assert!(plan[1].numbers.is_some());
        // 5:1 未改 min/inc → 计划里仍是基线值；只改 max。
        assert_eq!(plan[0].numbers.unwrap().min, 0.0);
        // 6:1 启用新参数。
        assert_eq!(plan[2].slot.name, "RSSI_TYPE");

        // 禁用：只写 EN=0，不校验/不需要数字。
        let mut d2 = baseline.clone();
        {
            let s = d2.get_mut("5:1").unwrap();
            s.enabled = false;
            s.min = "garbage".into();
        }
        let plan2 = build_write_plan(&d2, &baseline, &fc).unwrap();
        assert_eq!(plan2.len(), 1);
        assert_eq!(plan2[0].key, "5:1");
        assert!(plan2[0].numbers.is_none());

        // 启用但参数不在飞控参数表 → 整批拒绝。
        let mut d3 = baseline.clone();
        {
            let s = d3.get_mut("5:2").unwrap();
            s.name = "NOT_THERE".into();
            s.enabled = true;
            s.min = "0".into();
            s.max = "1".into();
            s.increment = "1".into();
        }
        assert!(
            build_write_plan(&d3, &baseline, &fc)
                .unwrap_err()
                .contains(&i18n::tr!(
                    "be.srv_ws.osd.param_not_in_fc_list",
                    "name" => "NOT_THERE"
                ))
        );
        // 启用但步进 0 → 拒绝。
        let mut d4 = baseline.clone();
        {
            let s = d4.get_mut("5:2").unwrap();
            s.name = "BATT_CAPACITY".into();
            s.enabled = true;
            s.min = "0".into();
            s.max = "1".into();
            s.increment = "0".into();
        }
        assert!(
            build_write_plan(&d4, &baseline, &fc)
                .unwrap_err()
                .contains(&i18n::tr!(
                    "be.srv_ws.osd.slot_increment_must_positive",
                    "screen" => 5,
                    "index" => 2
                ))
        );
        // 无变化 → 空计划。
        assert!(
            build_write_plan(&baseline, &baseline, &fc)
                .unwrap()
                .is_empty()
        );
    }

    // ---- 协议编解码 ----

    fn roundtrip(msg: &MavMessage) -> MavMessage {
        let header = mav_core::mavlink::MavHeader {
            system_id: 255,
            component_id: 190,
            sequence: 7,
        };
        let mut buf = Vec::new();
        mav_core::mavlink::write_v2_msg(&mut buf, header, msg).expect("encode v2");
        assert_eq!(buf[0], 0xFD, "MAVLink v2 start marker");
        let mut reader = mav_core::mavlink::MavlinkReader::new(&buf[..]);
        let (h, decoded): (mav_core::mavlink::MavHeader, MavMessage) =
            reader.read_any_message().expect("decode");
        assert_eq!((h.system_id, h.component_id), (255, 190));
        decoded
    }

    #[test]
    fn osd_param_messages_roundtrip_with_exact_wire_fields() {
        let cfg = MavMessage::OSD_PARAM_CONFIG(OSD_PARAM_CONFIG_DATA {
            request_id: 0x0102_0304,
            min_value: -12.5,
            max_value: 16777215.0,
            increment: 0.1,
            target_system: 1,
            target_component: 1,
            osd_screen: 5,
            osd_index: 9,
            param_id: "BATT_CAPACITY".into(),
            config_type: OsdParamConfigType::OSD_PARAM_FLIGHT_MODE,
        });
        match roundtrip(&cfg) {
            MavMessage::OSD_PARAM_CONFIG(d) => {
                assert_eq!(d.request_id, 0x0102_0304);
                assert_eq!((d.target_system, d.target_component), (1, 1));
                assert_eq!((d.osd_screen, d.osd_index), (5, 9));
                assert_eq!(d.param_id.to_str().unwrap(), "BATT_CAPACITY");
                assert_eq!(d.config_type, OsdParamConfigType::OSD_PARAM_FLIGHT_MODE);
                assert_eq!(d.min_value, -12.5);
                assert_eq!(d.max_value, 16777215.0);
                assert_eq!(d.increment, 0.1f32);
            }
            other => panic!("expected OSD_PARAM_CONFIG, got {other:?}"),
        }
        let show = MavMessage::OSD_PARAM_SHOW_CONFIG(OSD_PARAM_SHOW_CONFIG_DATA {
            request_id: 101,
            target_system: 1,
            target_component: 1,
            osd_screen: 6,
            osd_index: 9,
        });
        match roundtrip(&show) {
            MavMessage::OSD_PARAM_SHOW_CONFIG(d) => {
                assert_eq!((d.request_id, d.osd_screen, d.osd_index), (101, 6, 9));
                assert_eq!((d.target_system, d.target_component), (1, 1));
            }
            other => panic!("expected OSD_PARAM_SHOW_CONFIG, got {other:?}"),
        }
        let reply = MavMessage::OSD_PARAM_SHOW_CONFIG_REPLY(OSD_PARAM_SHOW_CONFIG_REPLY_DATA {
            request_id: 102,
            min_value: 0.0,
            max_value: 10000.0,
            increment: 50.0,
            result: OsdParamConfigError::OSD_PARAM_SUCCESS,
            param_id: "BATT_CAPACITY".into(),
            config_type: OsdParamConfigType::OSD_PARAM_NONE,
        });
        match roundtrip(&reply) {
            MavMessage::OSD_PARAM_SHOW_CONFIG_REPLY(d) => {
                assert_eq!(d.request_id, 102);
                assert_eq!(d.result, OsdParamConfigError::OSD_PARAM_SUCCESS);
                assert_eq!(d.param_id.to_str().unwrap(), "BATT_CAPACITY");
                assert_eq!(d.config_type, OsdParamConfigType::OSD_PARAM_NONE);
                assert_eq!(
                    (d.min_value, d.max_value, d.increment),
                    (0.0, 10000.0, 50.0)
                );
            }
            other => panic!("expected OSD_PARAM_SHOW_CONFIG_REPLY, got {other:?}"),
        }
        let creply = MavMessage::OSD_PARAM_CONFIG_REPLY(OSD_PARAM_CONFIG_REPLY_DATA {
            request_id: 103,
            result: OsdParamConfigError::OSD_PARAM_INVALID_PARAMETER,
        });
        match roundtrip(&creply) {
            MavMessage::OSD_PARAM_CONFIG_REPLY(d) => {
                assert_eq!(d.request_id, 103);
                assert_eq!(d.result, OsdParamConfigError::OSD_PARAM_INVALID_PARAMETER);
            }
            other => panic!("expected OSD_PARAM_CONFIG_REPLY, got {other:?}"),
        }
        // 消息 ID 与 mavlink 定义一致（防止将来方言升级悄悄换号）。
        assert_eq!(
            mav_core::mavlink::dialects::all::OSD_PARAM_CONFIG_DATA::ID,
            11033
        );
        assert_eq!(
            mav_core::mavlink::dialects::all::OSD_PARAM_CONFIG_REPLY_DATA::ID,
            11034
        );
        assert_eq!(
            mav_core::mavlink::dialects::all::OSD_PARAM_SHOW_CONFIG_DATA::ID,
            11035
        );
        assert_eq!(
            mav_core::mavlink::dialects::all::OSD_PARAM_SHOW_CONFIG_REPLY_DATA::ID,
            11036
        );
    }

    // ---- 状态机驱动辅助 ----

    fn target_ready() -> (OsdMachine, Instant) {
        let mut m = OsdMachine::new();
        let now = Instant::now();
        m.on_message(&heartbeat(MavType::MAV_TYPE_QUADROTOR), 1, 1, now);
        (m, now)
    }

    /// 驱动一次成功的 Read：参数表 4 条，18 槽中仅 5:1（BATT_CAPACITY，启用）与 6:1（RSSI_TYPE，启用）有分配。
    fn drive_read(m: &mut OsdMachine, now: Instant) -> (Value, String) {
        let acts = m.submit(
            OsdCmd::Read {
                req_id: "r1".into(),
            },
            now,
        );
        assert!(matches!(
            &acts[0],
            OsdAction::Send(MavMessage::PARAM_REQUEST_LIST(_))
        ));
        assert!(first_bcast(&acts, "osd.progress").is_some());
        let params = [
            ("BATT_CAPACITY", 5000.0f32, 9u8),
            ("RSSI_TYPE", 0.0, 9),
            ("OSD5_PARAM1_EN", 1.0, 9),
            ("OSD6_PARAM1_EN", 1.0, 9),
        ];
        let mut acts = Vec::new();
        for (i, (name, value, ty)) in params.iter().enumerate() {
            acts = m.on_message(
                &param_value(name, *value, params.len() as u16, i as u16, *ty),
                1,
                1,
                now,
            );
        }
        // 第 4 条 PARAM_VALUE 收齐后立即进入槽位阶段，发出第一条 SHOW_CONFIG。
        let mut last_acts = acts;
        let mut saw_result: Option<Value> = None;
        let mut last_show_id = 0u32;
        for _round in 0..30 {
            if let Some(v) = first_bcast(&last_acts, "osd.read.result") {
                saw_result = Some(v);
                break;
            }
            let sent_msgs: Vec<MavMessage> = sent(&last_acts).into_iter().cloned().collect();
            let show = sent_msgs.iter().find_map(|msg| match msg {
                MavMessage::OSD_PARAM_SHOW_CONFIG(d) => {
                    Some((d.request_id, d.osd_screen, d.osd_index))
                }
                _ => None,
            });
            let Some((rid, screen, index)) = show else {
                panic!(
                    "read flow did not send SHOW_CONFIG; actions broadcast: {:?}",
                    broadcasts(&last_acts)
                );
            };
            last_show_id = rid;
            // 5:1 → BATT_CAPACITY；6:1 → RSSI_TYPE；其余 → INVALID_PARAMETER_INDEX。
            let reply = if screen == 5 && index == 1 {
                MavMessage::OSD_PARAM_SHOW_CONFIG_REPLY(OSD_PARAM_SHOW_CONFIG_REPLY_DATA {
                    request_id: rid,
                    min_value: 0.0,
                    max_value: 16777215.0,
                    increment: 0.1,
                    result: OsdParamConfigError::OSD_PARAM_SUCCESS,
                    param_id: "BATT_CAPACITY".into(),
                    config_type: OsdParamConfigType::OSD_PARAM_NONE,
                })
            } else if screen == 6 && index == 1 {
                MavMessage::OSD_PARAM_SHOW_CONFIG_REPLY(OSD_PARAM_SHOW_CONFIG_REPLY_DATA {
                    request_id: rid,
                    min_value: 0.0,
                    max_value: 3.0,
                    increment: 1.0,
                    result: OsdParamConfigError::OSD_PARAM_SUCCESS,
                    param_id: "RSSI_TYPE".into(),
                    config_type: OsdParamConfigType::OSD_PARAM_FLIGHT_MODE,
                })
            } else {
                MavMessage::OSD_PARAM_SHOW_CONFIG_REPLY(OSD_PARAM_SHOW_CONFIG_REPLY_DATA {
                    request_id: rid,
                    min_value: 0.0,
                    max_value: 0.0,
                    increment: 0.0,
                    result: OsdParamConfigError::OSD_PARAM_INVALID_PARAMETER_INDEX,
                    param_id: "".into(),
                    config_type: OsdParamConfigType::OSD_PARAM_NONE,
                })
            };
            last_acts = m.on_message(&reply, 1, 1, now);
        }
        assert!(last_show_id > 0, "SHOW_CONFIG should have been sent");
        let v = saw_result.expect("expected osd.read.result");
        let read_id = v["read_id"].as_str().expect("baseline ready").to_string();
        (v, read_id)
    }

    #[test]
    fn read_flow_builds_baseline_and_detects_vehicle() {
        let (mut m, now) = target_ready();
        let (v, read_id) = drive_read(&mut m, now);
        assert_eq!(v["type"], "osd.read.result");
        assert_eq!(v["req_id"], "r1");
        assert_eq!(v["ok"], true);
        assert_eq!(v["baseline_ready"], true);
        assert_eq!(
            v["vehicle"], "Copter",
            "when the parameter list has no identifying parameter, keep using the HEARTBEAT MAV_TYPE"
        );
        assert_eq!(v["fc_param_count"], 4);
        let s = &v["slots"]["5:1"];
        assert_eq!(s["name"], "BATT_CAPACITY");
        assert_eq!(s["enabled"], true);
        assert_eq!(s["min"], "0");
        assert_eq!(s["max"], "16777215");
        assert_eq!(s["increment"], "0.1");
        assert_eq!(s["source"], "FC read");
        assert_eq!(s["current"], 5000.0);
        assert_eq!(v["slots"]["6:1"]["name"], "RSSI_TYPE");
        assert_eq!(v["slots"]["6:1"]["config_type"], 4);
        assert_eq!(v["slots"]["5:2"]["name"], "");
        assert_eq!(v["slots"]["5:2"]["enabled"], false);
        assert_eq!(v["slots"]["5:2"]["source"], "FC read (unassigned)");
        assert!(m.snapshot()["read_id"].is_string());
        assert_eq!(m.snapshot()["read_id"], read_id);
        // 基线包含 18 个成功回复的槽位。
        assert_eq!(m.baseline.as_ref().unwrap().slots.len(), 18);
        // 再读一次拿到新 read_id，旧 read_id 失效。
        let (_, read_id2) = drive_read(&mut m, now);
        assert_ne!(read_id, read_id2);
    }

    #[test]
    fn read_without_heartbeat_and_second_command_while_busy() {
        let mut m = OsdMachine::new();
        let now = Instant::now();
        let a = m.submit(OsdCmd::Read { req_id: "x".into() }, now);
        let e = first_bcast(&a, "osd.error").unwrap();
        assert_eq!(e["code"], "no_heartbeat");
        let (mut m, now) = target_ready();
        // 写入在没有基线时被拒。
        let c = m.submit(
            OsdCmd::Write {
                req_id: "w".into(),
                read_id: "nope".into(),
                slots: BTreeMap::new(),
            },
            now,
        );
        let e = first_bcast(&c, "osd.error").unwrap();
        assert_eq!(e["code"], "not_read");
        let a = m.submit(OsdCmd::Read { req_id: "x".into() }, now);
        assert!(sent(&a).len() == 1);
        let b = m.submit(OsdCmd::Read { req_id: "y".into() }, now);
        let e = first_bcast(&b, "osd.error").unwrap();
        assert_eq!(e["code"], "busy");
    }

    /// 驱动一次成功的 Write：改 5:1 的 max、启用 5:2（BATT_CAPACITY），并禁用 6:1。
    fn drive_write(m: &mut OsdMachine, now: Instant, read_id: &str) -> Vec<Value> {
        let mut slots = m.slots.clone();
        {
            let s = slots.get_mut("5:1").unwrap();
            s.max = "10000".into();
        }
        {
            let s = slots.get_mut("5:2").unwrap();
            s.name = "BATT_CAPACITY".into();
            s.enabled = true;
            s.min = "0".into();
            s.max = "100".into();
            s.increment = "1".into();
        }
        slots.get_mut("6:1").unwrap().enabled = false;
        let desired = slots.clone();
        let acts = m.submit(
            OsdCmd::Write {
                req_id: "w1".into(),
                read_id: read_id.into(),
                slots,
            },
            now,
        );
        let mut all: Vec<Value> = broadcasts(&acts);
        let mut last = acts;
        let mut now = now;
        for _step in 0..40 {
            let msgs: Vec<MavMessage> = sent(&last).into_iter().cloned().collect();
            let mut next_actions = Vec::new();
            let mut handled = false;
            for msg in msgs {
                match msg {
                    MavMessage::OSD_PARAM_CONFIG(d) => {
                        handled = true;
                        now += Duration::from_millis(1);
                        let reply =
                            MavMessage::OSD_PARAM_CONFIG_REPLY(OSD_PARAM_CONFIG_REPLY_DATA {
                                request_id: d.request_id,
                                result: OsdParamConfigError::OSD_PARAM_SUCCESS,
                            });
                        next_actions = m.on_message(&reply, 1, 1, now);
                    }
                    MavMessage::PARAM_SET(d) => {
                        handled = true;
                        now += Duration::from_millis(1);
                        let name = d.param_id.to_str().unwrap().to_string();
                        // 飞控回显 PARAM_VALUE。
                        let pv = param_value(&name, d.param_value, 4, 0, d.param_type as u8);
                        next_actions = m.on_message(&pv, 1, 1, now);
                    }
                    MavMessage::OSD_PARAM_SHOW_CONFIG(d) => {
                        handled = true;
                        now += Duration::from_millis(1);
                        // 回读：5 槽的期望值来自编辑器的 desired；用 state 里的值构造回读。
                        let key = slot_key(d.osd_screen, d.osd_index);
                        let want = desired.get(&key).cloned().unwrap_or_default();
                        // 飞控接受并回读编辑器期望的名字/类型/范围。
                        let (min, max, inc) =
                            (want.min.clone(), want.max.clone(), want.increment.clone());
                        let reply = MavMessage::OSD_PARAM_SHOW_CONFIG_REPLY(
                            OSD_PARAM_SHOW_CONFIG_REPLY_DATA {
                                request_id: d.request_id,
                                min_value: min.parse().unwrap(),
                                max_value: max.parse().unwrap(),
                                increment: inc.parse().unwrap(),
                                result: OsdParamConfigError::OSD_PARAM_SUCCESS,
                                param_id: want.name.as_str().into(),
                                config_type: OsdParamConfigType::from_u8(want.config_type)
                                    .unwrap_or(OsdParamConfigType::OSD_PARAM_NONE),
                            },
                        );
                        next_actions = m.on_message(&reply, 1, 1, now);
                    }
                    MavMessage::PARAM_REQUEST_READ(d) => {
                        handled = true;
                        now += Duration::from_millis(1);
                        let name = d.param_id.to_str().unwrap().to_string();
                        let pv = param_value(&name, 0.0, 4, 0, 9);
                        next_actions = m.on_message(&pv, 1, 1, now);
                    }
                    MavMessage::PARAM_REQUEST_LIST(_) => {
                        handled = true;
                        let pvs = [
                            param_value("BATT_CAPACITY", 5000.0, 4, 0, 9),
                            param_value("RSSI_TYPE", 0.0, 4, 1, 9),
                            param_value("OSD5_PARAM1_EN", 1.0, 4, 2, 9),
                            param_value("OSD6_PARAM1_EN", 1.0, 4, 3, 9),
                        ];
                        for pv in pvs {
                            next_actions = m.on_message(&pv, 1, 1, now);
                        }
                    }
                    _ => {}
                }
                let b = broadcasts(&next_actions);
                all.extend(b);
                if all
                    .iter()
                    .any(|v| v["type"] == "osd.write.result" || v["type"] == "osd.error")
                {
                    return all;
                }
            }
            if !handled {
                // 可能只剩广播（例如排队/进度）；用 tick 推进超时。
                now += Duration::from_secs(10);
                next_actions = m.tick(now);
                let b = broadcasts(&next_actions);
                all.extend(b);
                if all
                    .iter()
                    .any(|v| v["type"] == "osd.write.result" || v["type"] == "osd.error")
                {
                    return all;
                }
                if sent(&next_actions).is_empty() {
                    break;
                }
            }
            last = next_actions;
        }
        all
    }

    #[test]
    fn write_flow_writes_only_changed_slots_and_verifies_readback() {
        let (mut m, now) = target_ready();
        let (_, read_id) = drive_read(&mut m, now);
        let all = drive_write(&mut m, now, &read_id);
        let result = all
            .iter()
            .find(|v| v["type"] == "osd.write.result")
            .unwrap_or_else(|| panic!("write should succeed: {all:?}"));
        assert_eq!(result["ok"], true);
        assert_eq!(result["req_id"], "w1");
        let written: Vec<&str> = result["written"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(written, vec!["5:1", "5:2", "6:1"]);
        let new_read_id = result["read_id"].as_str().unwrap();
        assert_ne!(
            new_read_id, read_id,
            "the baseline id is refreshed after a successful write"
        );
        // 状态已更新为回读值。
        assert_eq!(m.slots["5:1"].max, "10000");
        assert_eq!(m.slots["5:2"].name, "BATT_CAPACITY");
        assert_eq!(m.slots["5:2"].enabled, true);
        assert_eq!(m.slots["6:1"].enabled, false);
        assert_eq!(m.baseline.as_ref().unwrap().read_id, new_read_id);
        assert_eq!(m.baseline.as_ref().unwrap().slots["5:1"].max, "10000");
        // 用旧 read_id 再写 → stale。
        let stale = m.submit(
            OsdCmd::Write {
                req_id: "w2".into(),
                read_id: read_id.clone(),
                slots: m.slots.clone(),
            },
            now,
        );
        assert_eq!(first_bcast(&stale, "osd.error").unwrap()["code"], "stale");
        // 用新 read_id、无改动 → 空写，不应发任何 MAVLink。
        let noop = m.submit(
            OsdCmd::Write {
                req_id: "w3".into(),
                read_id: new_read_id.into(),
                slots: m.slots.clone(),
            },
            now,
        );
        assert!(
            sent(&noop).is_empty(),
            "must not send any frame when nothing changed"
        );
        let r = first_bcast(&noop, "osd.write.result").unwrap();
        assert_eq!(r["written"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn write_rejects_invalid_slot_batch_before_sending_anything() {
        let (mut m, now) = target_ready();
        let (_, read_id) = drive_read(&mut m, now);
        let mut slots = m.slots.clone();
        {
            let s = slots.get_mut("5:2").unwrap();
            s.name = "NOT_IN_FC".into();
            s.enabled = true;
            s.min = "0".into();
            s.max = "1".into();
            s.increment = "1".into();
        }
        let acts = m.submit(
            OsdCmd::Write {
                req_id: "bad".into(),
                read_id,
                slots,
            },
            now,
        );
        assert!(
            sent(&acts).is_empty(),
            "validation failure must not send any frame"
        );
        let e = first_bcast(&acts, "osd.error").unwrap();
        assert_eq!(e["code"], "bad_request");
        assert!(e["message"].as_str().unwrap().contains(&i18n::tr!(
            "be.srv_ws.osd.param_not_in_fc_list",
            "name" => "NOT_IN_FC"
        )));
        // 基线仍有效（未开始写）。
        assert!(m.baseline.is_some());
    }

    #[test]
    fn read_timeout_produces_partial_result_and_marks_en_unknown_baseline() {
        // 用一条只返回参数、不返回 SHOW 回复的读：应超时，successes==0 → no_reply。
        let (mut m, now) = target_ready();
        let acts = m.submit(OsdCmd::Read { req_id: "t".into() }, now);
        assert!(sent(&acts).len() == 1);
        let p = param_value("BATT_CAPACITY", 1.0, 1, 0, 9);
        let a = m.on_message(&p, 1, 1, now);
        assert!(first_bcast(&a, "osd.read.result").is_none());
        // 跳过一个 SHOW 超时：应继续发下一个 SHOW，直到 18 个都超时。
        let mut now2 = now + Duration::from_secs(5);
        let mut acts = m.tick(now2);
        let mut guard = 0;
        while first_bcast(&acts, "osd.error").is_none() {
            guard += 1;
            assert!(
                guard < 40,
                "the read timeout flow must finish in a bounded number of steps"
            );
            let msgs: Vec<MavMessage> = sent(&acts).into_iter().cloned().collect();
            assert!(
                msgs.iter()
                    .any(|msg| matches!(msg, MavMessage::OSD_PARAM_SHOW_CONFIG(_))),
                "after a timeout, continue with the next slot"
            );
            now2 += Duration::from_secs(5);
            acts = m.tick(now2);
        }
        let e = first_bcast(&acts, "osd.error").unwrap();
        assert_eq!(e["code"], "no_reply");
        assert!(m.baseline.is_none());
    }

    #[test]
    fn link_down_aborts_inflight_and_clears_baseline() {
        let (mut m, now) = target_ready();
        let (_, read_id) = drive_read(&mut m, now);
        let _ = m.submit(
            OsdCmd::Read {
                req_id: "r2".into(),
            },
            now,
        );
        let acts = m.on_link_down();
        let e = first_bcast(&acts, "osd.error").unwrap();
        assert_eq!(e["code"], "disconnected");
        assert_eq!(e["req_id"], "r2");
        assert!(m.baseline.is_none());
        assert!(m.target.is_none());
        let _ = read_id;
        // 新链路需要重新心跳+读取。
        let a = m.submit(
            OsdCmd::Read {
                req_id: "r3".into(),
            },
            now,
        );
        assert_eq!(
            first_bcast(&a, "osd.error").unwrap()["code"],
            "no_heartbeat"
        );
    }

    // ---- WS 分发 ----

    #[test]
    fn ws_write_requires_explicit_confirm_and_read_id() {
        let hub = Hub::new(8);
        let v: Value = serde_json::from_str(&ws_dispatch(
            &json!({"type": "osd.write", "req_id": "w"}),
            &hub,
        ))
        .unwrap();
        assert_eq!(v["type"], "osd.error");
        assert_eq!(v["code"], "not_confirmed");
        let v: Value = serde_json::from_str(&ws_dispatch(
            &json!({"type": "osd.write", "req_id": "w", "confirm": false}),
            &hub,
        ))
        .unwrap();
        assert_eq!(v["code"], "not_confirmed");
        let v: Value = serde_json::from_str(&ws_dispatch(
            &json!({"type": "osd.write", "req_id": "w", "confirm": true}),
            &hub,
        ))
        .unwrap();
        assert_eq!(v["code"], "bad_request");
        assert!(v["message"].as_str().unwrap().contains("read_id"));
        let v: Value = serde_json::from_str(&ws_dispatch(&json!({"type": "osd.write", "req_id": "w", "confirm": true, "read_id": "x", "slots": {"9:9": {}}}), &hub)).unwrap();
        assert_eq!(v["code"], "bad_request");
        assert!(v["message"].as_str().unwrap().contains("9:9"));
    }

    #[test]
    fn ws_offline_meta_set_get_work_without_link() {
        let hub = Hub::new(8);
        // osd.get：无链路 → available false。
        let v: Value =
            serde_json::from_str(&ws_dispatch(&json!({"type": "osd.get"}), &hub)).unwrap();
        assert_eq!(v["type"], "osd.state");
        assert_eq!(v["available"], false);
        // osd.meta：三机型都有数据，且含各自特有参数。
        for (veh, needle) in [
            ("Copter", "PILOT_SPD_UP"),
            ("Plane", "Q_ENABLE"),
            ("Rover", "MODE1"),
        ] {
            let v: Value = serde_json::from_str(&ws_dispatch(
                &json!({"type": "osd.meta", "vehicle": veh}),
                &hub,
            ))
            .unwrap();
            assert_eq!(v["type"], "osd.meta");
            assert_eq!(v["vehicle"], veh);
            let arr = v["params"].as_array().unwrap();
            assert!(arr.len() > 5000);
            assert!(
                arr.iter().any(|e| e[0] == needle),
                "{veh} should contain {needle}"
            );
        }
        // osd.set：规范化 + 校验。
        let v: Value = serde_json::from_str(&ws_dispatch(
            &json!({"type": "osd.set", "project": {"format": 1, "vehicle": "Copter", "slots": {"5:1": {"name": " batt_capacity ", "min": "0", "max": "100", "increment": "1", "enabled": true}}}}),
            &hub,
        ))
        .unwrap();
        assert_eq!(v["type"], "osd.project");
        assert_eq!(v["ok"], true);
        assert_eq!(v["project"]["vehicle"], "Copter");
        assert_eq!(v["project"]["slots"]["5:1"]["name"], "BATT_CAPACITY");
        let v: Value = serde_json::from_str(&ws_dispatch(
            &json!({"type": "osd.set", "project": {"slots": {"6:9": {"name": "RSSI_TYPE", "enabled": true, "min": "5", "max": "1", "increment": "0"}}}}),
            &hub,
        ))
        .unwrap();
        assert_eq!(v["ok"], false);
        assert!(
            v["errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["field"] == "min")
        );
        assert!(
            v["errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["field"] == "increment")
        );
        // 未知命令 / 缺 req_id。
        let v: Value =
            serde_json::from_str(&ws_dispatch(&json!({"type": "osd.read"}), &hub)).unwrap();
        assert_eq!(v["code"], "bad_request");
    }

    #[test]
    fn ws_read_without_link_reports_not_supported() {
        let hub = Hub::new(8);
        let v: Value = serde_json::from_str(&ws_dispatch(
            &json!({"type": "osd.read", "req_id": "r"}),
            &hub,
        ))
        .unwrap();
        assert_eq!(v["type"], "osd.error");
        assert_eq!(v["code"], "not_supported");
    }

    #[test]
    fn hub_osd_channel_and_snapshot_roundtrip() {
        let hub = Hub::new(8);
        assert!(
            !hub.osd_available(),
            "cannot read or write before a channel is injected"
        );
        let v: Value =
            serde_json::from_str(&ws_dispatch(&json!({"type": "osd.get"}), &hub)).unwrap();
        assert_eq!(v["available"], false);
        assert!(v["slots"].is_null());
        let (tx, mut rx) = tokio::sync::mpsc::channel::<OsdCmd>(4);
        hub.set_osd(tx);
        assert!(hub.osd_available());
        hub.submit_osd(OsdCmd::Read { req_id: "r".into() }).unwrap();
        match rx.try_recv().unwrap() {
            OsdCmd::Read { req_id } => assert_eq!(req_id, "r"),
            _ => panic!("expected a Read command"),
        }
        // gcsd 结果写入快照后，osd.get 返回可用 + 上次结果；新客户端可据此恢复。
        hub.set_osd_state(Some(json!({
            "type": "osd.state", "available": true, "read_id": "osd-read-1",
            "baseline_ready": true, "baseline_keys": ["5:1"], "vehicle": "Copter",
            "slots": {}, "fc_param_count": 3
        })));
        let v: Value =
            serde_json::from_str(&ws_dispatch(&json!({"type": "osd.get"}), &hub)).unwrap();
        assert_eq!(v["available"], true);
        assert_eq!(v["read_id"], "osd-read-1");
        assert_eq!(v["vehicle"], "Copter");
        // 链路清空：通道与快照一起清掉，旧基线不再可用。
        hub.clear_link_channels();
        assert!(!hub.osd_available());
        let v: Value =
            serde_json::from_str(&ws_dispatch(&json!({"type": "osd.get"}), &hub)).unwrap();
        assert_eq!(v["available"], false);
        assert!(v["slots"].is_null());
        assert_eq!(
            hub.submit_osd(OsdCmd::Read { req_id: "x".into() })
                .unwrap_err(),
            "not_supported"
        );
    }
}
