//! 一次飞行的「概要」——打开日志之后第一个问题：**这趟飞得怎么样**。
//!
//! ## 为什么单独一层
//!
//! 曲线回答的是"某个量怎么变"，而飞行概要回答的是"要不要担心"：
//! 飞了多久、最高多高、有没有报错、GPS 定位过没有、模式切了几次。
//! 这些结论**跨格式**（DataFlash / ULog / tlog）都一样，所以只能从
//! [LogFile] 的通用结构里算，不能每种格式写一份。
//!
//! ## 三条诚实原则
//!
//! 1. **算不出来就说算不出来**：字段不存在时给 0 并在 notes 里点名缺什么，
//!    绝不拿"另一个量"顶替（用 AMSL 高度当相对高度、用地面速度当空速）。
//! 2. **静态表只在有把握的地方用**：模式号 → 名字用的是固件里的枚举值，
//!    表里没有就原样 "mode 27"，不猜。
//! 3. **检查项只说事实**：checks 里每条都要能指回某条数据，不做"建议"。

use crate::parser::{EventLevel, FileKind, LogFile, TextEvent};

/// 一次飞行的概要。
#[derive(Debug, Clone, PartialEq)]
pub struct Analysis {
    pub kind: FileKind,
    /// ArduPilot / PX4 / unknown
    pub autopilot: &'static str,
    /// 固件版本串（能从日志里读出来才有；读不到就是空串）
    pub firmware: String,
    pub duration_s: f64,
    pub records: usize,
    /// 有数据的消息种类数（不是 FMT 表大小）
    pub messages: usize,
    pub params: usize,
    pub flight: Flight,
    pub events: Vec<EventOut>,
    pub checks: Vec<Check>,
    pub notes: Vec<String>,
}

/// 飞行数值。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Flight {
    /// 上锁/解锁统计出的飞行时长（秒）。飞控没记解锁状态时为 0。
    pub airborne_s: f64,
    pub max_alt_m: f64,
    pub max_speed_ms: f64,
    /// 水平累计里程（米），按相邻定位点大圆距离累加。
    pub distance_m: f64,
    pub modes: Vec<ModeChange>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModeChange {
    pub t_s: f64,
    pub time_us: u64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EventOut {
    pub t_s: f64,
    pub time_us: u64,
    pub level: &'static str,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub id: &'static str,
    pub time_us: Option<u64>,
    pub level: &'static str,
    pub name: String,
    pub detail: String,
}

/// 事件流上限。一条固件版本老、疯狂打日志的文件里 MSG 能有几十万条，
/// 全塞进 WS 帧会把前端卡死；概要本来就不是用来替代 log.series 的。
const MAX_EVENTS: usize = 1000;

/// 算概要。**不读第二遍文件**：全部基于已解析的 [LogFile]。
pub fn analyze(lf: &LogFile) -> Analysis {
    let mut notes: Vec<String> = Vec::new();
    let (t0, t1) = time_span(lf);
    let duration_s = if t1 > t0 { (t1 - t0) as f64 / 1e6 } else { 0.0 };

    let firmware = detect_firmware(lf, &mut notes);
    let family = vehicle_family(lf);
    // 直接构造而不是 Default::default() 再逐个赋值：五个字段都是"从日志里算出来的"，
    // 漏算一个就会静默留下 0（clippy 的 field_reassign_with_default 也在说同一件事）。
    let flight = Flight {
        max_alt_m: max_alt(lf, &mut notes),
        max_speed_ms: max_speed(lf, &mut notes),
        distance_m: distance(lf, &mut notes),
        airborne_s: airborne(lf, &mut notes),
        modes: modes(lf, family, t0, &mut notes),
    };

    let mut indices: Vec<usize> = if lf.text.len() <= MAX_EVENTS {
        (0..lf.text.len()).collect()
    } else {
        notes.push(i18n::tr!(
            "be.fw_log.analysis.events_truncated_note",
            "total" => lf.text.len(),
            "max" => MAX_EVENTS
        ));
        [EventLevel::Error, EventLevel::Warn, EventLevel::Info]
            .into_iter()
            .flat_map(|level| {
                lf.text
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(move |(_, event)| event.level == level)
                    .map(|(i, _)| i)
            })
            .take(MAX_EVENTS)
            .collect()
    };
    indices.sort_unstable();
    let events = indices
        .into_iter()
        .map(|i| {
            let e = &lf.text[i];
            EventOut {
                t_s: rel_s(e.time_us, t0),
                time_us: e.time_us,
                level: e.level.as_str(),
                text: e.text.clone(),
            }
        })
        .collect::<Vec<_>>();

    let checks = checks(lf, &events, &flight, duration_s);

    Analysis {
        kind: lf.kind,
        autopilot: autopilot_of(lf, &firmware),
        firmware,
        duration_s: round2(duration_s),
        records: lf.messages.len(),
        messages: lf.message_counts().len(),
        params: lf.params.len(),
        flight: Flight {
            airborne_s: round2(flight.airborne_s),
            max_alt_m: round2(flight.max_alt_m),
            max_speed_ms: round2(flight.max_speed_ms),
            distance_m: round2(flight.distance_m),
            modes: flight.modes,
        },
        events,
        checks,
        notes,
    }
}

#[test]
fn long_log_keeps_late_failsafe_and_counts_all_warnings() {
    let mut log = LogFile::with_kind(FileKind::DataFlash);
    log.text = (0..=MAX_EVENTS)
        .map(|i| TextEvent {
            time_us: i as u64 + 1,
            level: EventLevel::Warn,
            text: format!("warning {i}"),
        })
        .collect();
    log.text.push(TextEvent {
        time_us: MAX_EVENTS as u64 + 2,
        level: EventLevel::Error,
        text: "Battery failsafe".into(),
    });
    let result = analyze(&log);
    assert_eq!(result.events.len(), MAX_EVENTS);
    assert_eq!(result.events.last().unwrap().text, "Battery failsafe");
    assert!(result.checks.iter().any(|c| c.name
        == i18n::tr!("be.fw_log.analysis.check_warnings_name")
        && c.detail.starts_with(&(MAX_EVENTS + 1).to_string())));
}

fn round2(v: f64) -> f64 {
    if v.is_finite() {
        (v * 100.0).round() / 100.0
    } else {
        0.0
    }
}

fn rel_s(t_us: u64, t0: u64) -> f64 {
    round2(t_us.saturating_sub(t0) as f64 / 1e6)
}

/// 时间范围（跳过没有时间字段的记录）。brief 与 analyze 必须用同一判据，
/// 各自 min() 一遍就会分叉 —— 见 brief.rs 里的注释。
pub(crate) fn time_span(lf: &LogFile) -> (u64, u64) {
    let mut lo = u64::MAX;
    let mut hi = 0u64;
    for m in &lf.messages {
        // time_us == 0 的消息没有时间字段，参与范围统计会把结论带偏
        if m.time_us == 0 {
            continue;
        }
        lo = lo.min(m.time_us);
        hi = hi.max(m.time_us);
    }
    if lo == u64::MAX { (0, 0) } else { (lo, hi) }
}

// ---------------------------------------------------------------------------
// 固件与机型
// ---------------------------------------------------------------------------

/// 从日志里的"自我介绍"认固件。
///
/// DataFlash：开机横幅就是一条 MSG，内容形如
/// "ArduCopter V4.5.1 (0123abcd)" 或 "APM:Copter V3.6 (abcd)"。
/// ULog：I 记录里的 ver_sw + ver_hw。
fn detect_firmware(lf: &LogFile, notes: &mut Vec<String>) -> String {
    match lf.kind {
        FileKind::Ulog => {
            let ver = info(lf, "ver_sw");
            let hw = info(lf, "ver_hw");
            let name = info(lf, "sys_name");
            let mut s = String::new();
            if let Some(v) = ver {
                s.push_str(&v);
            }
            if let Some(h) = hw {
                if !s.is_empty() {
                    s.push_str(" (");
                    s.push_str(&h);
                    s.push(')');
                } else {
                    s = h;
                }
            }
            if s.is_empty() {
                if let Some(n) = name {
                    s = n;
                } else {
                    notes.push(i18n::tr!("be.fw_log.analysis.ulog_no_version_note"));
                }
            }
            s
        }
        FileKind::DataFlash | FileKind::Tlog => {
            // 只在前若干条事件里找开机横幅：MSG 有几千条，全扫就是浪费
            for e in lf.text.iter().take(40) {
                let t = e.text.trim();
                if t.starts_with("Ardu") || t.starts_with("APM:") {
                    return t.to_string();
                }
            }
            notes.push(i18n::tr!("be.fw_log.analysis.no_firmware_banner_note"));
            String::new()
        }
    }
}

/// 固件横幅（"ArduPlane V4.7.0-dev (f0ea3094)" / "1.14.0 (px4_fmu-v6x)"）。
///
/// 单独暴露出来给 log.opened 用：界面上的格式徽标要显示"这份日志是哪个固件的"，
/// 而它不该为了一个字符串去跑整份分析（那要遍历几十万条记录）。
pub fn firmware_banner(lf: &LogFile) -> String {
    let mut scratch = Vec::new();
    detect_firmware(lf, &mut scratch)
}

/// 认固件家族（公开版：给 log.opened 与界面用）。
///
/// DataFlash / ULog 的格式本身就说明是谁写的（.bin = ArduPilot，.ulg = PX4），
/// 但 **tlog 只说明"谁录的"**（地面站），不说明对面是谁。所以 tlog 要看
/// 固件横幅（"ArduPlane V4.7.0..."）来判，判不出就老实说 unknown。
pub fn autopilot_name(lf: &LogFile) -> &'static str {
    let firmware = if lf.kind == FileKind::Tlog {
        firmware_banner(lf)
    } else {
        String::new()
    };
    autopilot_of(lf, &firmware)
}

fn autopilot_of(lf: &LogFile, firmware: &str) -> &'static str {
    if lf.kind != FileKind::Tlog {
        return lf.kind.autopilot();
    }
    if firmware.contains("Ardu") || firmware.contains("APM:") {
        "ArduPilot"
    } else {
        lf.kind.autopilot()
    }
}

fn info(lf: &LogFile, key: &str) -> Option<String> {
    lf.info
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
        .filter(|v| !v.is_empty())
}

/// 机型家族。只用于"模式号 → 名字"的查表，认不出就不翻译。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Copter,
    Plane,
    Rover,
    Sub,
    Unknown,
}

fn vehicle_family(lf: &LogFile) -> Family {
    let mut hay = String::new();
    for e in lf.text.iter().take(40) {
        hay.push_str(&e.text);
        hay.push('\n');
    }
    for (k, v) in &lf.info {
        hay.push_str(k);
        hay.push('=');
        hay.push_str(v);
        hay.push('\n');
    }
    let h = hay.to_ascii_lowercase();
    if h.contains("arducopter") || h.contains("apm:copter") || h.contains("copter") {
        Family::Copter
    } else if h.contains("arduplane") || h.contains("apm:plane") || h.contains("plane") {
        Family::Plane
    } else if h.contains("ardurover")
        || h.contains("apmrover")
        || h.contains("ardu rover")
        || h.contains("rover")
    {
        Family::Rover
    } else if h.contains("ardusub") || h.contains("apm:sub") {
        Family::Sub
    } else {
        Family::Unknown
    }
}

/// ArduPilot 的模式枚举（各机型 Mode::Number）。
///
/// 这些值**跨版本稳定**（固件不会给已有模式换号），所以可以静态列。
/// 表里没有的值一律 "mode N" —— 猜错模式名比不显示更糟。
fn apm_mode_name(family: Family, v: i64) -> Option<&'static str> {
    const COPTER: &[(i64, &str)] = &[
        (0, "STABILIZE"),
        (1, "ACRO"),
        (2, "ALT_HOLD"),
        (3, "AUTO"),
        (4, "GUIDED"),
        (5, "LOITER"),
        (6, "RTL"),
        (7, "CIRCLE"),
        (9, "LAND"),
        (11, "DRIFT"),
        (13, "SPORT"),
        (14, "FLIP"),
        (15, "AUTOTUNE"),
        (16, "POSHOLD"),
        (17, "BRAKE"),
        (18, "THROW"),
        (19, "AVOID_ADSB"),
        (20, "GUIDED_NOGPS"),
        (21, "SMART_RTL"),
        (22, "FLOWHOLD"),
        (23, "FOLLOW"),
        (24, "ZIGZAG"),
        (25, "SYSTEMID"),
        (26, "AUTOROTATE"),
        (27, "AUTO_RTL"),
        (28, "TURTLE"),
    ];
    const PLANE: &[(i64, &str)] = &[
        (0, "MANUAL"),
        (1, "CIRCLE"),
        (2, "STABILIZE"),
        (3, "TRAINING"),
        (4, "ACRO"),
        (5, "FBWA"),
        (6, "FBWB"),
        (7, "CRUISE"),
        (8, "AUTOTUNE"),
        (10, "AUTO"),
        (11, "RTL"),
        (12, "LOITER"),
        (13, "TAKEOFF"),
        (14, "AVOID_ADSB"),
        (15, "GUIDED"),
        (17, "QSTABILIZE"),
        (18, "QHOVER"),
        (19, "QLOITER"),
        (20, "QLAND"),
        (21, "QRTL"),
        (22, "QAUTOTUNE"),
        (23, "QACRO"),
        (24, "THERMAL"),
        (25, "LOITER_ALT_QLAND"),
    ];
    const ROVER: &[(i64, &str)] = &[
        (0, "MANUAL"),
        (1, "ACRO"),
        (3, "STEERING"),
        (4, "HOLD"),
        (5, "LOITER"),
        (6, "FOLLOW"),
        (7, "SIMPLE"),
        (10, "AUTO"),
        (11, "RTL"),
        (12, "SMART_RTL"),
        (15, "GUIDED"),
        (16, "INITIALISING"),
    ];
    const SUB: &[(i64, &str)] = &[
        (0, "STABILIZE"),
        (1, "ACRO"),
        (2, "ALT_HOLD"),
        (3, "AUTO"),
        (4, "GUIDED"),
        (7, "CIRCLE"),
        (9, "SURFACE"),
        (16, "POSHOLD"),
        (19, "MANUAL"),
        (24, "MOTOR_DETECT"),
    ];
    let table = match family {
        Family::Copter => COPTER,
        Family::Plane => PLANE,
        Family::Rover => ROVER,
        Family::Sub => SUB,
        Family::Unknown => return None,
    };
    table.iter().find(|(n, _)| *n == v).map(|(_, s)| *s)
}

/// PX4 的飞行模式（commander_state.main_state 的枚举值，uORB 里定死的）。
fn px4_mode_name(v: i64) -> Option<&'static str> {
    Some(match v {
        0 => "MANUAL",
        1 => "ALTCTL",
        2 => "POSCTL",
        3 => "AUTO_MISSION",
        4 => "AUTO_LOITER",
        5 => "AUTO_RTL",
        6 => "ACRO",
        7 => "DESCEND",
        8 => "TERMINATION",
        9 => "OFFBOARD",
        10 => "STAB",
        11 => "AUTO_TAKEOFF",
        12 => "AUTO_LAND",
        13 => "AUTO_FOLLOW_TARGET",
        14 => "AUTO_PRECLAND",
        15 => "ORBIT",
        16 => "AUTO_VTOL_TAKEOFF",
        // PX4 v1.15 起允许外部（自定义）模式，17..24 就是它们的位置。
        // 实际日志里出现过 18，若不列出来会显示成 "mode 18"。
        17 => "EXTERNAL1",
        18 => "EXTERNAL2",
        19 => "EXTERNAL3",
        20 => "EXTERNAL4",
        21 => "EXTERNAL5",
        22 => "EXTERNAL6",
        23 => "EXTERNAL7",
        24 => "EXTERNAL8",
        _ => return None,
    })
}

fn mode_name(lf: &LogFile, family: Family, v: i64) -> String {
    let name = if lf.kind == FileKind::Ulog {
        px4_mode_name(v)
    } else {
        apm_mode_name(family, v)
    };
    name.map_or_else(|| format!("mode {v}"), str::to_string)
}

// ---------------------------------------------------------------------------
// 数值
// ---------------------------------------------------------------------------

/// 取某消息某字段的全部数值点。字段名大小写不敏感（logparse 已处理）。
fn points(lf: &LogFile, msg: &str, field: &str) -> Vec<(u64, f64)> {
    if lf.format_by_name(msg).is_none() {
        return Vec::new();
    }
    lf.series(msg, field)
        .into_iter()
        .filter(|(_, v)| v.is_finite())
        .collect()
}

/// 依次尝试几个来源，返回第一个非空的。
fn first_points<'a>(
    lf: &LogFile,
    sources: &[(&'a str, &'a str)],
) -> Option<(&'a str, Vec<(u64, f64)>)> {
    for (msg, field) in sources {
        let p = points(lf, msg, field);
        if !p.is_empty() {
            return Some((msg, p));
        }
    }
    None
}

fn max_of(p: &[(u64, f64)]) -> f64 {
    p.iter().fold(f64::NEG_INFINITY, |a, (_, v)| a.max(*v))
}

/// 最大相对高度（米）。
///
/// 只用**相对高度**来源，绝不拿 AMSL 顶替：AMSL 的"最大值"是起飞场地的海拔，
/// 把它当飞行高度会给出一个看起来合理、实际完全错的数字。
fn max_alt(lf: &LogFile, notes: &mut Vec<String>) -> f64 {
    if lf.kind == FileKind::Tlog {
        // GLOBAL_POSITION_INT.relative_alt 是**毫米**（相对起飞点），
        // 而 VFR_HUD.alt 是 AMSL 米 —— 只有前者能当"飞了多高"。
        let p = points(lf, "GLOBAL_POSITION_INT", "relative_alt");
        if !p.is_empty() {
            let m = p
                .iter()
                .fold(f64::NEG_INFINITY, |a, (_, v)| a.max(v / 1000.0));
            return m.max(0.0);
        }
        notes.push(i18n::tr!("be.fw_log.analysis.tlog_no_relative_alt_note"));
        return 0.0;
    }
    if lf.kind == FileKind::Ulog {
        // vehicle_local_position.z 是 NED 向下，取负得高度
        let p = points(lf, "vehicle_local_position", "z");
        if !p.is_empty() {
            let m = p.iter().fold(f64::NEG_INFINITY, |a, (_, z)| a.max(-z));
            return m.max(0.0);
        }
        // 全球位置高度是 AMSL，与相对高度的零点不同；只有在没有局部位置时兜底，
        // 并在 notes 里点名 —— 否则用户会把"机场海拔"当成"飞了多高"。
        let p = points(lf, "vehicle_global_position", "alt");
        if !p.is_empty() {
            notes.push(i18n::tr!("be.fw_log.analysis.no_local_position_alt_note"));
            return max_of(&p);
        }
        notes.push(i18n::tr!("be.fw_log.analysis.no_altitude_data_note"));
        return 0.0;
    }
    if let Some((_, p)) = first_points(lf, &[("CTUN", "Alt"), ("POS", "Alt")]) {
        return max_of(&p);
    }
    notes.push(i18n::tr!("be.fw_log.analysis.no_relative_alt_data_note"));
    0.0
}

/// 最大地速（m/s）。
fn max_speed(lf: &LogFile, notes: &mut Vec<String>) -> f64 {
    if lf.kind == FileKind::Tlog {
        let p = points(lf, "VFR_HUD", "groundspeed");
        if !p.is_empty() {
            return max_of(&p);
        }
        // 兜底：GLOBAL_POSITION_INT 的速度分量是 cm/s
        let vx = points(lf, "GLOBAL_POSITION_INT", "vx");
        let vy = points(lf, "GLOBAL_POSITION_INT", "vy");
        if !vx.is_empty() && vx.len() == vy.len() {
            return vx
                .iter()
                .zip(vy.iter())
                .fold(0.0f64, |a, ((_, x), (_, y))| {
                    a.max((x * x + y * y).sqrt() / 100.0)
                });
        }
        notes.push(i18n::tr!("be.fw_log.analysis.tlog_no_speed_note"));
        return 0.0;
    }
    if lf.kind == FileKind::Ulog {
        // 速度在 vehicle_local_position 里分量给（vx/vy），要合成
        let vx = points(lf, "vehicle_local_position", "vx");
        let vy = points(lf, "vehicle_local_position", "vy");
        if !vx.is_empty() && vx.len() == vy.len() {
            return vx
                .iter()
                .zip(vy.iter())
                .fold(0.0f64, |a, ((_, x), (_, y))| a.max((x * x + y * y).sqrt()));
        }
        if let Some((_, p)) = first_points(lf, &[("vehicle_gps_position", "vel_m_s")]) {
            return max_of(&p);
        }
        notes.push(i18n::tr!("be.fw_log.analysis.no_horizontal_speed_note"));
        return 0.0;
    }
    if let Some((_, p)) = first_points(lf, &[("GPS", "Spd")]) {
        return max_of(&p);
    }
    notes.push(i18n::tr!("be.fw_log.analysis.no_gps_ground_speed_note"));
    0.0
}

/// 水平累计里程（米）。相邻点大圆距离求和。
///
/// 用相邻点累加而不是首尾直线距离：绕飞一圈回到原点时，直线距离是 0，
/// 而用户问"飞了多远"想知道的是航迹长度。
fn distance(lf: &LogFile, notes: &mut Vec<String>) -> f64 {
    let (lat, lon) = if lf.kind == FileKind::Tlog {
        // MAVLink 的 lat/lon 是 deg*1e7 的整数，转回度
        let p = points(lf, "GLOBAL_POSITION_INT", "lat");
        if p.is_empty() {
            notes.push(i18n::tr!("be.fw_log.analysis.tlog_no_distance_note"));
            return 0.0;
        }
        let conv = |v: Vec<(u64, f64)>| -> Vec<(u64, f64)> {
            v.into_iter().map(|(t, x)| (t, x / 1e7)).collect()
        };
        (conv(p), conv(points(lf, "GLOBAL_POSITION_INT", "lon")))
    } else if lf.kind == FileKind::Ulog {
        // 注意：格式存在 != 有记录。PX4 的 ULog 里 oftc 会定义 vehicle_global_position
        // 却一条都不写（没定位时），所以这里要看**点数**，不能只看 define。
        if points(lf, "vehicle_global_position", "lat").is_empty() {
            notes.push(i18n::tr!("be.fw_log.analysis.no_global_position_note"));
            return 0.0;
        }
        (
            points(lf, "vehicle_global_position", "lat"),
            points(lf, "vehicle_global_position", "lon"),
        )
    } else {
        if lf.format_by_name("GPS").is_none() {
            notes.push(i18n::tr!("be.fw_log.analysis.no_gps_position_note"));
            return 0.0;
        }
        (points(lf, "GPS", "Lat"), points(lf, "GPS", "Lng"))
    };

    let mut sum = 0.0;
    let mut prev: Option<(f64, f64)> = None;
    for (l1, l2) in lat.iter().zip(lon.iter()) {
        let (la, lo) = (l1.1, l2.1);
        // (0,0) 是"还没有定位"的占位值，不是真实坐标 —— 算进去会凭空多出几千公里
        if la.abs() < 1e-6 && lo.abs() < 1e-6 {
            prev = None;
            continue;
        }
        if let Some((pla, plo)) = prev {
            sum += haversine_m(pla, plo, la, lo);
        }
        prev = Some((la, lo));
    }
    sum
}

/// 两点大圆距离（米），球半径 6371008.8 m（IUGG 平均半径）。
fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = p2 - p1;
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * 6_371_008.8 * a.sqrt().clamp(0.0, 1.0).asin()
}

/// 解锁总时长（秒）。
///
/// DataFlash 看 ARM.ArmState（1 = 解锁）；ULog 看 vehicle_status.arming_state
/// （2 = ARMED），老日志只有 vehicle_control_mode.flag_armed（1 = 解锁）。
/// 三个都没有就返回 0 并说清楚 —— 不要用"有速度"这种间接判据硬凑。
fn airborne(lf: &LogFile, notes: &mut Vec<String>) -> f64 {
    if lf.kind == FileKind::Tlog {
        // HEARTBEAT 的 base_mode 是位掩码枚举，MAVLink 序列化层不保证它以数值出现
        // （实测 mavlink-rs 把它序列化成名字串），所以 tlog 里拿不到可靠的解锁位。
        // 与其用"有速度""有高度"去猜，不如说清楚：这条数据只在飞控内部日志里有。
        notes.push(i18n::tr!("be.fw_log.analysis.tlog_no_arming_state_note"));
        return 0.0;
    }
    let ulog_status = lf.kind == FileKind::Ulog && lf.format_by_name("vehicle_status").is_some();
    let src: Option<Vec<(u64, f64)>> = if lf.kind == FileKind::Ulog {
        let a = points(lf, "vehicle_status", "arming_state");
        if !a.is_empty() {
            Some(a)
        } else {
            let b = points(lf, "vehicle_control_mode", "flag_armed");
            if b.is_empty() { None } else { Some(b) }
        }
    } else {
        let a = points(lf, "ARM", "ArmState");
        if a.is_empty() { None } else { Some(a) }
    };

    let Some(pts) = src else {
        notes.push(i18n::tr!("be.fw_log.analysis.no_arming_state_note"));
        return 0.0;
    };

    // 判据：ULog 的 arming_state 用 2，其它两种用 1
    let armed_value = if ulog_status { 2.0 } else { 1.0 };

    let mut total = 0.0f64;
    let mut start: Option<u64> = None;
    let mut last = 0u64;
    for (t, v) in &pts {
        let armed = (*v - armed_value).abs() < 0.5;
        match (armed, start) {
            (true, None) => start = Some(*t),
            (false, Some(s)) => {
                total += t.saturating_sub(s) as f64 / 1e6;
                start = None;
            }
            _ => {}
        }
        last = *t;
    }
    // 日志在解锁状态下结束（掉电/没落地）：算到最后一个采样点
    if let Some(s) = start {
        total += last.saturating_sub(s) as f64 / 1e6;
    }
    total
}

/// 模式变化序列。
///
/// 只保留"变了的时刻"：模式消息是高频记录的（每秒一条），逐条发给界面没有意义。
fn modes(lf: &LogFile, family: Family, t0: u64, notes: &mut Vec<String>) -> Vec<ModeChange> {
    // ULog 有两个来源，编号同一套枚举：
    //   commander_state.main_state —— 高层模式（用户视角）
    //   vehicle_status.nav_state   —— 导航状态（commander_state 没被记时兜底）
    // 只认前一个会得到"没有模式记录"，而日志里其实一直有 nav_state。
    let mut used_fallback = false;
    let (msg, field) = if lf.kind == FileKind::Ulog {
        if lf.format_by_name("commander_state").is_some()
            && !points(lf, "commander_state", "main_state").is_empty()
        {
            ("commander_state", "main_state")
        } else {
            used_fallback = true;
            ("vehicle_status", "nav_state")
        }
    } else {
        ("MODE", "Mode")
    };
    let pts = points(lf, msg, field);
    if pts.is_empty() {
        notes.push(i18n::tr!(
            "be.fw_log.analysis.no_mode_records_note",
            "msg" => msg,
            "field" => field
        ));
        return Vec::new();
    }
    if used_fallback {
        notes.push(i18n::tr!("be.fw_log.analysis.mode_fallback_note"));
    }
    let mut out: Vec<ModeChange> = Vec::new();
    let mut prev: Option<i64> = None;
    for (t, v) in pts {
        let n = v as i64;
        if prev == Some(n) {
            continue;
        }
        prev = Some(n);
        out.push(ModeChange {
            t_s: rel_s(t, t0),
            time_us: t,
            name: mode_name(lf, family, n),
        });
    }
    out
}

// ---------------------------------------------------------------------------
// 检查项
// ---------------------------------------------------------------------------

/// 把"日志本身的问题"和"飞行里的问题"分开列。
///
/// 顺序有意义：先证明解析可信，再说飞行。用户看到"GPS 全程无定位"之前，
/// 应该先知道这份文件是不是被完整解析了。
fn checks(lf: &LogFile, events: &[EventOut], flight: &Flight, duration_s: f64) -> Vec<Check> {
    let mut out: Vec<Check> = Vec::new();

    if lf.messages.is_empty() {
        out.push(Check {
            level: "error",
            id: "records",
            time_us: None,
            name: i18n::tr!("be.fw_log.analysis.check_records_name"),
            detail: i18n::tr!("be.fw_log.analysis.check_records_detail"),
        });
    }

    // ---- 解析完整性 ----
    let st = &lf.stats;
    let mut bad: Vec<String> = Vec::new();
    if st.resync_bytes > 0 {
        bad.push(i18n::tr!(
            "be.fw_log.analysis.integrity_resync",
            "bytes" => st.resync_bytes
        ));
    }
    if st.unknown_type > 0 {
        bad.push(i18n::tr!(
            "be.fw_log.analysis.integrity_unknown_type",
            "count" => st.unknown_type
        ));
    }
    if st.truncated > 0 {
        bad.push(i18n::tr!(
            "be.fw_log.analysis.integrity_truncated",
            "count" => st.truncated
        ));
    }
    if st.length_mismatch > 0 {
        bad.push(i18n::tr!(
            "be.fw_log.analysis.integrity_length_mismatch",
            "count" => st.length_mismatch
        ));
    }
    if st.malformed_fmt > 0 {
        bad.push(i18n::tr!(
            "be.fw_log.analysis.integrity_malformed_fmt",
            "count" => st.malformed_fmt
        ));
    }
    if !bad.is_empty() {
        let level = if st.resync_bytes > 0 || st.unknown_type > 0 {
            "warn"
        } else {
            "info"
        };
        out.push(Check {
            level,
            id: "log_integrity",
            time_us: None,
            name: i18n::tr!("be.fw_log.analysis.check_integrity_name"),
            detail: bad.join(&i18n::tr!("be.fw_log.analysis.list_separator")),
        });
    }

    // ---- 末尾截断（正常现象，PITFALLS A8）----
    if st.first_desync_at.is_some() && st.truncated > 0 {
        out.push(Check {
            level: "info",
            id: "truncated",
            time_us: None,
            name: i18n::tr!("be.fw_log.analysis.check_trailing_name"),
            detail: i18n::tr!("be.fw_log.analysis.check_trailing_detail"),
        });
    }

    // ---- 错误事件 ----
    let errs = lf
        .text
        .iter()
        .filter(|e| e.level == EventLevel::Error)
        .count();
    let warns = lf
        .text
        .iter()
        .filter(|e| e.level == EventLevel::Warn)
        .count();
    if errs > 0 {
        let sample: Vec<String> = events
            .iter()
            .filter(|e| e.level == "error")
            .take(3)
            .map(|e| format!("{}s {}", e.t_s, e.text))
            .collect();
        out.push(Check {
            level: "error",
            id: "errors",
            time_us: None,
            name: i18n::tr!("be.fw_log.analysis.check_errors_name"),
            detail: i18n::tr!(
                "be.fw_log.analysis.check_errors_detail",
                "count" => errs,
                "sample" => sample.join(" / ")
            ),
        });
    }
    if warns > 0 {
        out.push(Check {
            level: "warn",
            id: "warnings",
            time_us: None,
            name: i18n::tr!("be.fw_log.analysis.check_warnings_name"),
            detail: i18n::tr!(
                "be.fw_log.analysis.check_warnings_detail",
                "count" => warns
            ),
        });
    }

    // ---- GPS 定位 ----
    let fix = match lf.kind {
        FileKind::Ulog => points(lf, "vehicle_gps_position", "fix_type"),
        FileKind::Tlog => points(lf, "GPS_RAW_INT", "fix_type"),
        FileKind::DataFlash => points(lf, "GPS", "Status"),
    };
    if lf.kind == FileKind::DataFlash {
        let mut gps = Check {
            id: "gps",
            name: "GPS".into(),
            time_us: None,
            level: "missing",
            detail: i18n::tr!("be.fw_log.analysis.gps_no_samples"),
        };
        if let Some((t, best)) = fix.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1)) {
            gps.level = if best < 3.0 { "warn" } else { "info" };
            gps.detail = if best < 3.0 {
                i18n::tr!(
                    "be.fw_log.analysis.gps_no_3d_fix",
                    "best" => format!("{best:.0}")
                )
            } else {
                let count = fix.iter().filter(|(_, v)| *v >= 3.0).count();
                i18n::tr!(
                    "be.fw_log.analysis.gps_3d_fix_stats",
                    "count" => count,
                    "total" => fix.len(),
                    "best" => format!("{best:.0}")
                )
            };
            gps.time_us = Some(t);
        }
        out.push(gps);
        for (id, name, msg, fields, unit, minimum) in [
            (
                "battery",
                i18n::tr!("be.fw_log.analysis.check_battery_name"),
                "BAT",
                &["Volt"][..],
                " V",
                true,
            ),
            (
                "vibration",
                i18n::tr!("be.fw_log.analysis.check_vibration_name"),
                "VIBE",
                &["VibeX", "VibeY", "VibeZ"][..],
                " m/s²",
                false,
            ),
            (
                "ekf_innovation",
                "EKF".to_string(),
                "XKF4",
                &["SV"][..],
                "",
                false,
            ),
        ] {
            let sample = fields
                .iter()
                .flat_map(|field| {
                    points(lf, msg, field)
                        .into_iter()
                        .map(move |(t, v)| (t, v, field))
                })
                .min_by(|a, b| {
                    if minimum {
                        a.1.total_cmp(&b.1)
                    } else {
                        b.1.total_cmp(&a.1)
                    }
                });
            let (level, detail, time_us) = match sample {
                Some((t, v, field)) => {
                    let stat = if minimum {
                        i18n::tr!("be.fw_log.analysis.stat_lowest")
                    } else {
                        i18n::tr!("be.fw_log.analysis.stat_highest")
                    };
                    (
                        "info",
                        i18n::tr!(
                            "be.fw_log.analysis.stat_sample_detail",
                            "msg" => msg,
                            "field" => field,
                            "stat" => stat,
                            "value" => format!("{v:.2}"),
                            "unit" => unit
                        ),
                        Some(t),
                    )
                }
                None => (
                    "missing",
                    i18n::tr!(
                        "be.fw_log.analysis.stat_no_samples_detail",
                        "msg" => msg,
                        "fields" => fields.join("/")
                    ),
                    None,
                ),
            };
            out.push(Check {
                id,
                name,
                level,
                detail,
                time_us,
            });
        }
    } else if let Some(best) = fix.iter().map(|(_, v)| *v).reduce(f64::max)
        && best < 3.0
    {
        out.push(Check {
            id: "gps",
            time_us: None,
            level: "warn",
            name: "GPS".to_string(),
            detail: i18n::tr!(
                "be.fw_log.analysis.gps_no_3d_fix",
                "best" => format!("{best:.0}")
            ),
        });
    }

    // ---- 时长 ----
    if duration_s <= 0.0 {
        out.push(Check {
            level: "warn",
            id: "duration",
            time_us: None,
            name: i18n::tr!("be.fw_log.analysis.check_duration_name"),
            detail: i18n::tr!("be.fw_log.analysis.check_duration_detail"),
        });
    }

    // ---- 航迹 ----
    if flight.distance_m <= 0.0 {
        out.push(Check {
            level: "info",
            id: "track",
            time_us: None,
            name: i18n::tr!("be.fw_log.analysis.check_track_name"),
            detail: i18n::tr!("be.fw_log.analysis.check_track_detail"),
        });
    }

    out
}

/// 事件行里找第一条指定级别的（调试/测试用）。
pub fn first_event(lf: &LogFile, level: EventLevel) -> Option<&TextEvent> {
    lf.text.iter().find(|e| e.level == level)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_bytes;

    /// 拼 FMT 记录（与 tests/parse.rs 同一套布局：89 字节）
    fn fmt(type_id: u8, length: u8, name: &str, format: &str, columns: &str) -> Vec<u8> {
        let mut v = vec![0xA3, 0x95, 0x80, type_id, length];
        let mut put = |s: &str, cap: usize| {
            let b = s.as_bytes();
            let n = b.len().min(cap);
            v.extend_from_slice(&b[..n]);
            v.extend(std::iter::repeat_n(0u8, cap - n));
        };
        put(name, 4);
        put(format, 16);
        put(columns, 64);
        v
    }

    /// 拼一条 MSG（Q + Z，68 字节）：时间 + 文本
    fn msg_rec(text: &str, time_us: u64) -> Vec<u8> {
        let mut v = vec![0xA3, 0x95, 0x21];
        v.extend_from_slice(&time_us.to_le_bytes());
        let b = text.as_bytes();
        let n = b.len().min(64);
        v.extend_from_slice(&b[..n]);
        v.extend(std::iter::repeat_n(0u8, 64 - n));
        v
    }

    fn log() -> LogFile {
        let mut buf = Vec::new();
        buf.extend(fmt(
            0x80,
            89,
            "FMT",
            "BBnNZ",
            "Type,Length,Name,Format,Columns",
        ));
        buf.extend(fmt(0x21, 75, "MSG", "QZ", "TimeUS,Message"));
        buf.extend(fmt(0x22, 15, "CTUN", "Qf", "TimeUS,Alt"));
        buf.extend(fmt(0x23, 12, "ARM", "QB", "TimeUS,ArmState"));
        buf.extend(fmt(0x24, 24, "GPS", "QLLfB", "TimeUS,Lat,Lng,Spd,Status"));
        buf.extend(fmt(0x25, 12, "MODE", "QB", "TimeUS,Mode"));

        buf.extend(msg_rec("ArduCopter V4.5.1 (deadbeef)", 1_000_000));

        let ctun = |t: u64, alt: f32| {
            let mut v = vec![0xA3, 0x95, 0x22];
            v.extend_from_slice(&t.to_le_bytes());
            v.extend_from_slice(&alt.to_le_bytes());
            v
        };
        buf.extend(ctun(1_000_000, 0.0));
        buf.extend(ctun(5_000_000, 42.5));
        buf.extend(ctun(9_000_000, 10.0));

        let arm = |t: u64, s: u8| {
            let mut v = vec![0xA3, 0x95, 0x23];
            v.extend_from_slice(&t.to_le_bytes());
            v.push(s);
            v
        };
        buf.extend(arm(1_000_000, 0));
        buf.extend(arm(2_000_000, 1));
        buf.extend(arm(8_000_000, 0));

        let gps = |t: u64, lat: f64, lng: f64, spd: f32, st: u8| {
            let mut v = vec![0xA3, 0x95, 0x24];
            v.extend_from_slice(&t.to_le_bytes());
            v.extend_from_slice(&((lat * 1e7) as i32).to_le_bytes());
            v.extend_from_slice(&((lng * 1e7) as i32).to_le_bytes());
            v.extend_from_slice(&spd.to_le_bytes());
            v.push(st);
            v
        };
        // 纬度每 0.0001 度约 11.1 m；两点之间约 22 m
        buf.extend(gps(2_000_000, 47.0, 8.0, 3.0, 3));
        buf.extend(gps(3_000_000, 47.0001, 8.0, 12.5, 3));
        buf.extend(gps(4_000_000, 47.0002, 8.0, 0.0, 3));

        let mode = |t: u64, m: u8| {
            let mut v = vec![0xA3, 0x95, 0x25];
            v.extend_from_slice(&t.to_le_bytes());
            v.push(m);
            v
        };
        buf.extend(mode(1_000_000, 0));
        buf.extend(mode(2_000_000, 4));
        buf.extend(mode(3_000_000, 4)); // 重复不算切换
        buf.extend(mode(6_000_000, 6));

        parse_bytes(&buf).expect("the constructed log must parse")
    }

    #[test]
    fn dataflash_health_preserves_extreme_sample_times_and_missing_fields() {
        let mut bytes = fmt(0x80, 89, "FMT", "BBnNZ", "Type,Length,Name,Format,Columns");
        bytes.extend(fmt(0x31, 15, "BAT", "Qf", "TimeUS,Volt"));
        bytes.extend(fmt(0x32, 15, "VIBE", "Qf", "TimeUS,VibeZ"));
        for (id, t, value) in [
            (0x31, 10_u64, 16.0_f32),
            (0x31, 20, 14.5),
            (0x31, 30, f32::NAN),
            (0x32, 40, 3.0),
        ] {
            bytes.extend([0xa3, 0x95, id]);
            bytes.extend(t.to_le_bytes());
            bytes.extend(value.to_le_bytes());
        }
        let report = analyze(&parse_bytes(&bytes).unwrap());
        let find = |id| report.checks.iter().find(|c| c.id == id).unwrap();
        assert_eq!(find("battery").time_us, Some(20));
        assert!(find("battery").detail.contains("14.50"));
        assert_eq!(find("vibration").time_us, Some(40));
        assert_eq!(find("ekf_innovation").level, "missing");
        assert_eq!(find("gps").level, "missing");
        assert_eq!(find("gps").time_us, None);
    }

    #[test]
    fn summary_reads_flight_numbers() {
        let lf = log();
        let a = analyze(&lf);
        assert_eq!(a.kind, FileKind::DataFlash);
        assert_eq!(a.autopilot, "ArduPilot");
        assert!(
            a.firmware.contains("ArduCopter"),
            "firmware banner: {}",
            a.firmware
        );
        assert!((a.duration_s - 8.0).abs() < 0.01, "{}", a.duration_s);
        assert!((a.flight.max_alt_m - 42.5).abs() < 0.01);
        assert!((a.flight.max_speed_ms - 12.5).abs() < 0.01);
        assert!(
            (a.flight.airborne_s - 6.0).abs() < 0.01,
            "{}",
            a.flight.airborne_s
        );
        assert!(
            (a.flight.distance_m - 22.2).abs() < 1.0,
            "{}",
            a.flight.distance_m
        );
    }

    #[test]
    fn mode_changes_are_deduplicated_and_named() {
        let a = analyze(&log());
        let names: Vec<&str> = a.flight.modes.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["STABILIZE", "GUIDED", "RTL"]);
        assert!((a.flight.modes[1].t_s - 1.0).abs() < 0.01);
    }

    #[test]
    fn missing_pieces_are_named_not_faked() {
        let mut buf = Vec::new();
        buf.extend(fmt(
            0x80,
            89,
            "FMT",
            "BBnNZ",
            "Type,Length,Name,Format,Columns",
        ));
        buf.extend(fmt(0x21, 75, "MSG", "QZ", "TimeUS,Message"));
        buf.extend(msg_rec("ArduPlane V4.5.1 (x)", 1_000_000));
        let lf = parse_bytes(&buf).unwrap();
        let a = analyze(&lf);
        assert_eq!(a.flight.max_alt_m, 0.0);
        assert!(
            a.notes
                .iter()
                .any(|n| n == &i18n::tr!("be.fw_log.analysis.no_relative_alt_data_note"))
        );
        assert!(
            a.notes
                .iter()
                .any(|n| n == &i18n::tr!("be.fw_log.analysis.no_arming_state_note"))
        );
        // 有 MSG 横幅，但没有 GPS / 位置 -> 航迹检查要说清楚
        assert!(a.events.iter().any(|e| e.text.contains("ArduPlane")));
        assert!(
            a.checks
                .iter()
                .any(|c| c.name == i18n::tr!("be.fw_log.analysis.check_track_name"))
        );
    }

    #[test]
    fn haversine_matches_known_distance() {
        // 赤道上 1 经度 ≈ 111.19 km
        let d = haversine_m(0.0, 0.0, 0.0, 1.0);
        assert!((d - 111_195.0).abs() < 200.0, "{d}");
        assert_eq!(haversine_m(1.0, 2.0, 1.0, 2.0), 0.0);
    }
}
