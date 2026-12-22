//! 日志字段 -> 字段字典（telemetry::fields）的映射。
//!
//! ## 为什么需要这一层
//!
//! 两种固件的字段名**没有任何共同点**：
//!
//! | 语义 | ArduPilot（DataFlash） | PX4（ULog） |
//! |---|---|---|
//! | 姿态 | ATT.Roll（**度**） | vehicle_attitude.q[0..3]（**四元数**） |
//! | 角速度 | IMU.GyrX（rad/s） | vehicle_angular_velocity.xyz[0] |
//! | 相对高度 | POS.RelHomeAlt | vehicle_local_position.z（**NED，向下为正**） |
//! | 电压 | BAT.Volt | battery_status.voltage_v |
//! | 振动 | VIBE.VibeX | （无对应消息） |
//!
//! 更麻烦的是**同名不同量纲**：DataFlash 的 ATT 存度，MAVLink 的 ATTITUDE 存弧度，
//! 而 PX4 连姿态都不是欧拉角。任何「直接按名字取数」的写法都会在第二种固件上静默出错。
//!
//! 所以映射表是显式的、逐字段的，且**单位换算是表的一部分**（Transform），
//! 不是调用方的责任。
//!
//! ## 覆盖范围与缺口
//!
//! [\`NOT_IN_LOG\`] 列出「日志里根本不存在、只能实时看」的字段（链路质量、
//! 心跳年龄、GCS 侧计数器……）。测试断言：字典里每个字段要么在 [\`MAPPINGS\`] 里，
//! 要么在 [\`NOT_IN_LOG\`] 里 —— 新加字段忘了映射会**编译不过测试**。

use crate::LogFile;

/// 日志侧的单位到字典单位的换算。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Transform {
    /// 原样
    Identity,
    /// 日志存度，字典存弧度（DataFlash 的 ATT/XKF1）
    DegToRad,
    /// 日志存 1e-7 度（DataFlash 的 GPS.Lat/Lng）
    E7,
    /// 日志存 0..1 的比例，字典存百分数
    FracToPct,
    /// 取负（NED 的 z 向下为正，字典的 vz 向上为正）
    Neg,
    /// 取负后转百分数。PX4 的 thrust_body[2] 是机体系 NED 推力（向下为负），
    /// 所以 -0.64 才是 64% 的推力设定。
    NegFracToPct,
    /// 毫米 -> 米。PX4 的 vehicle_gps_position.alt 是 int32 毫米
    /// （实测 436453 -> 436.45 m，直接当米用会大 1000 倍）。
    MmToM,
}

/// 怎么从一条消息里读出这个值。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Read {
    /// 单字段标量
    Scalar,
    /// 四元数 q[0..3] 的滚转角
    QuatRoll,
    /// 四元数 q[0..3] 的俯仰角
    QuatPitch,
    /// 四元数 q[0..3] 的偏航角
    QuatYaw,
}

#[derive(Debug, Clone, Copy)]
pub struct Source {
    pub msg: &'static str,
    pub field: &'static str,
    pub read: Read,
    pub tx: Transform,
}

const fn sc(msg: &'static str, field: &'static str, tx: Transform) -> Source {
    Source {
        msg,
        field,
        read: Read::Scalar,
        tx,
    }
}
const fn s(msg: &'static str, field: &'static str) -> Source {
    sc(msg, field, Transform::Identity)
}
const fn sd(msg: &'static str, field: &'static str) -> Source {
    sc(msg, field, Transform::DegToRad)
}
const fn se7(msg: &'static str, field: &'static str) -> Source {
    sc(msg, field, Transform::E7)
}
const fn sf(msg: &'static str, field: &'static str) -> Source {
    sc(msg, field, Transform::FracToPct)
}
const fn sn(msg: &'static str, field: &'static str) -> Source {
    sc(msg, field, Transform::Neg)
}
const fn snp(msg: &'static str, field: &'static str) -> Source {
    sc(msg, field, Transform::NegFracToPct)
}
const fn smm(msg: &'static str, field: &'static str) -> Source {
    sc(msg, field, Transform::MmToM)
}
const fn sq(msg: &'static str, read: Read) -> Source {
    Source {
        msg,
        field: "q",
        read,
        tx: Transform::Identity,
    }
}

/// 一个字段的候选源。按顺序取第一个「消息存在且能读」的。
#[derive(Debug, Clone, Copy)]
pub struct FieldSource {
    /// 字典里的字段名（telemetry::fields）。
    pub target: &'static str,
    pub ap: &'static [Source],
    pub px4: &'static [Source],
}

/// 全部可映射字段。
pub const MAPPINGS: &[FieldSource] = &[
    // ---- 姿态 ----
    FieldSource {
        target: "roll",
        ap: &[sd("ATT", "Roll"), sd("XKF1", "Roll")],
        px4: &[sq("vehicle_attitude", Read::QuatRoll)],
    },
    FieldSource {
        target: "pitch",
        ap: &[sd("ATT", "Pitch"), sd("XKF1", "Pitch")],
        px4: &[sq("vehicle_attitude", Read::QuatPitch)],
    },
    FieldSource {
        target: "yaw",
        ap: &[sd("ATT", "Yaw"), sd("XKF1", "Yaw")],
        px4: &[sq("vehicle_attitude", Read::QuatYaw)],
    },
    // ---- 角速度（rad/s，直通）----
    FieldSource {
        target: "rollspeed",
        ap: &[s("IMU", "GyrX")],
        px4: &[
            s("vehicle_angular_velocity", "xyz[0]"),
            s("sensor_combined", "gyro_rad[0]"),
        ],
    },
    FieldSource {
        target: "pitchspeed",
        ap: &[s("IMU", "GyrY")],
        px4: &[
            s("vehicle_angular_velocity", "xyz[1]"),
            s("sensor_combined", "gyro_rad[1]"),
        ],
    },
    FieldSource {
        target: "yawspeed",
        ap: &[s("IMU", "GyrZ")],
        px4: &[
            s("vehicle_angular_velocity", "xyz[2]"),
            s("sensor_combined", "gyro_rad[2]"),
        ],
    },
    // ---- 位置 ----
    FieldSource {
        target: "lat",
        ap: &[se7("GPS", "Lat")],
        px4: &[
            s("vehicle_global_position", "lat"),
            s("vehicle_gps_position", "lat"),
        ],
    },
    FieldSource {
        target: "lon",
        ap: &[se7("GPS", "Lng")],
        px4: &[
            s("vehicle_global_position", "lon"),
            s("vehicle_gps_position", "lon"),
        ],
    },
    FieldSource {
        target: "alt_msl",
        ap: &[s("GPS", "Alt"), s("BARO", "AltAMSL")],
        px4: &[s("vehicle_global_position", "alt")],
    },
    // POS.RelHomeAlt 才是「相对 home」；POS.Alt 是绝对值（实测 434 m 对 3.9 m）。
    //
    // PX4 侧**故意留空**：vehicle_local_position.z 的原点取决于 EKF 重置，
    // 实测同一份日志里 Neg 之后得到 -12.1 m —— 那不是「相对 home」，是相对
    // 某个未知的局部原点。给错的高度比不给更糟。
    FieldSource {
        target: "alt_rel",
        ap: &[s("POS", "RelHomeAlt")],
        px4: &[],
    },
    FieldSource {
        target: "alt_vfr",
        ap: &[s("BARO", "AltAMSL")],
        px4: &[s("vehicle_global_position", "alt")],
    },
    // ---- 速度 ----
    FieldSource {
        target: "vx",
        ap: &[s("XKF1", "VN")],
        px4: &[s("vehicle_local_position", "vx")],
    },
    FieldSource {
        target: "vy",
        ap: &[s("XKF1", "VE")],
        px4: &[s("vehicle_local_position", "vy")],
    },
    FieldSource {
        target: "vz",
        ap: &[sn("XKF1", "VD")],
        px4: &[s("vehicle_local_position", "vz")],
    },
    FieldSource {
        target: "groundspeed",
        ap: &[s("GPS", "Spd")],
        px4: &[s("vehicle_gps_position", "vel_m_s")],
    },
    FieldSource {
        target: "gps_vel",
        ap: &[s("GPS", "Spd")],
        px4: &[s("vehicle_gps_position", "vel_m_s")],
    },
    // ---- 油门（日志存 0..1）----
    FieldSource {
        target: "throttle",
        ap: &[sf("CTUN", "ThO")],
        // PX4 的 thrust_body[2] 向下为负：实测 -0.64 -> 64%
        px4: &[snp("vehicle_rates_setpoint", "thrust_body[2]")],
    },
    // ---- 电池 ----
    FieldSource {
        target: "battery_voltage",
        ap: &[s("BAT", "Volt")],
        px4: &[
            s("battery_status", "voltage_v"),
            s("battery_status", "voltage_filtered_v"),
        ],
    },
    FieldSource {
        target: "battery_current",
        ap: &[s("BAT", "Curr")],
        px4: &[
            s("battery_status", "current_a"),
            s("battery_status", "current_filtered_a"),
        ],
    },
    FieldSource {
        target: "battery_remaining",
        ap: &[s("BAT", "RemPct")],
        px4: &[sf("battery_status", "remaining")],
    },
    FieldSource {
        target: "batt_temp",
        ap: &[s("BAT", "Temp")],
        px4: &[s("battery_status", "temperature")],
    },
    FieldSource {
        target: "batt_mah",
        ap: &[s("BAT", "CurrTot")],
        px4: &[s("battery_status", "discharged_mah")],
    },
    // ---- 振动（PX4 这份日志没有对应的 vibration 消息）----
    FieldSource {
        target: "vibe_x",
        ap: &[s("VIBE", "VibeX")],
        px4: &[],
    },
    FieldSource {
        target: "vibe_y",
        ap: &[s("VIBE", "VibeY")],
        px4: &[],
    },
    FieldSource {
        target: "vibe_z",
        ap: &[s("VIBE", "VibeZ")],
        px4: &[],
    },
    // ---- GPS ----
    FieldSource {
        target: "gps_fix",
        ap: &[s("GPS", "Status")],
        px4: &[s("vehicle_gps_position", "fix_type")],
    },
    FieldSource {
        target: "gps_sats",
        ap: &[s("GPS", "NSats")],
        px4: &[s("vehicle_gps_position", "satellites_used")],
    },
    FieldSource {
        target: "gps_eph",
        ap: &[s("GPA", "HAcc"), s("GPS", "HDop")],
        px4: &[
            s("vehicle_local_position", "eph"),
            s("vehicle_gps_position", "eph"),
        ],
    },
    FieldSource {
        target: "gps_epv",
        ap: &[s("GPA", "VAcc")],
        px4: &[
            s("vehicle_local_position", "epv"),
            s("vehicle_gps_position", "epv"),
        ],
    },
    FieldSource {
        target: "gps_lat",
        ap: &[se7("GPS", "Lat")],
        px4: &[s("vehicle_gps_position", "lat")],
    },
    FieldSource {
        target: "gps_lon",
        ap: &[se7("GPS", "Lng")],
        px4: &[s("vehicle_gps_position", "lon")],
    },
    FieldSource {
        target: "gps_alt",
        ap: &[s("GPS", "Alt")],
        // ULog 里是毫米（int32）
        px4: &[smm("vehicle_gps_position", "alt")],
    },
    FieldSource {
        target: "gps_cog",
        ap: &[s("GPS", "GCrs")],
        px4: &[s("vehicle_gps_position", "cog_rad")],
    },
    // ---- EKF 质量 ----
    //
    // 47/48 存的是**创新检验比**（0 = 测量与 EKF 解完全一致，1 = 滤波器能接受的最大
    // 不一致，超过即拒绝该测量），不是方差——MAVLink 的 `*_variance` 是历史误称，
    // ArduPilot 的 getVariances() 实际返回 `sqrtF(velTestRatio)`。
    //
    // 两个源都必须是**同一个量**，否则实时与离线分析会给出不同结论：
    //   AP   XKF4.SV / SP        —— 与 EKF_STATUS_REPORT 同源（都走 getVariances）
    //   PX4  *_test_ratio        —— ECL 的检验比，同样以 1 为接受/拒绝分界
    //
    // 不再把 SVT（空速方差）与 SH（高度）当作速度/水平位置的兜底：它们是**别的物理量**，
    // 只在主字段缺席时才会被取到，届时会把「空速检验比」当成「速度检验比」报出去。
    FieldSource {
        target: "ekf_vel_ratio",
        ap: &[s("XKF4", "SV")],
        px4: &[
            s("estimator_status_0", "vel_test_ratio"),
            s("estimator_status", "vel_test_ratio"),
        ],
    },
    FieldSource {
        target: "ekf_pos_horiz",
        ap: &[s("XKF4", "SP")],
        px4: &[
            s("estimator_status_0", "pos_test_ratio"),
            s("estimator_status", "pos_test_ratio"),
        ],
    },
    // ---- 估计器垂直/精度（字段 74~76）----
    //
    // 74 两边都有：AP 的 XKF4.SH 就是高度创新检验比，PX4 的 estimator_status.hgt_test_ratio 同义。
    // 75/76 只有 PX4 有：ArduPilot 日志里没有 1σ 位置精度这一项（它只记检验比），
    // 所以 ap 留空 —— 留空等于「这份固件没有」，不是「忘了写」。
    FieldSource {
        target: "est_pos_vert_ratio",
        ap: &[s("XKF4", "SH")],
        px4: &[
            s("estimator_status_0", "hgt_test_ratio"),
            s("estimator_status", "hgt_test_ratio"),
        ],
    },
    FieldSource {
        target: "est_pos_horiz_acc",
        ap: &[],
        px4: &[
            s("estimator_status_0", "pos_horiz_accuracy"),
            s("estimator_status", "pos_horiz_accuracy"),
        ],
    },
    FieldSource {
        target: "est_pos_vert_acc",
        ap: &[],
        px4: &[
            s("estimator_status_0", "pos_vert_accuracy"),
            s("estimator_status", "pos_vert_accuracy"),
        ],
    },
    // ---- 气压 / 温度 ----
    FieldSource {
        target: "press_abs",
        ap: &[s("BARO", "Press")],
        px4: &[],
    },
    FieldSource {
        target: "press_alt",
        ap: &[s("BARO", "AltAMSL"), s("BARO", "Alt")],
        px4: &[s("vehicle_global_position", "alt")],
    },
    FieldSource {
        target: "temp",
        ap: &[s("BARO", "Temp"), s("IMU", "T")],
        px4: &[s("battery_status", "temperature")],
    },
    // ---- 解锁状态（AP 的 ARM 只有变化时记，样本很少，不进窗口也够用）----
    FieldSource {
        target: "armed",
        ap: &[s("ARM", "ArmState")],
        px4: &[],
    },
    // ---- CPU 负载 ----
    FieldSource {
        target: "load",
        ap: &[],
        px4: &[sf("cpuload", "load")],
    },
];

/// 日志里**不存在**、只能实时看的字段。列在这里是为了让覆盖检查有明确归属：
/// 字典里每个字段要么有映射，要么在这张名单里，不存在第三种状态。
pub const NOT_IN_LOG: &[&str] = &[
    // 链路与 GCS 侧概念（只有地面站自己知道）
    "heartbeat_age",
    "link_quality",
    "attitude_age",
    "clocksync_offset",
    "drop_rate",
    // 模式与枚举（日志里是 MODE 消息 / ULog 的 mode 标记，走分段而不是数值）
    "custom_mode",
    "system_status",
    "autopilot",
    "mode_name",
    "wp_index",
    // 任务与家（日志里有 CMD/MISE，但要重建任务状态机才有意义）
    "home_dist",
    "home_alt",
    "wp_dist",
    "sats_visible",
    // 错误码（日志里是 ERR 消息，已由 checks/events 表达）
    "err1",
    "err2",
    "err3",
    "err4",
    // 位域（必须按位展开成事件）
    "ekf_flags",
    "power_status",
    "sens_health",
    "sens_present",
    "sens_enabled",
    // 第二路电池 / 空速 / 爬升率：日志里有，但语义与第一路重复，
    // 等真的有双电池机型再映射（现在映射等于假装知道哪一路是主）
    "voltage_2",
    "current_2",
    // 单节电压：PX4 的 voltage_cell_v[] 在未接线数时全是 0（实测），
    // AP 的 BAT 消息根本没有这个字段 —— 两边都给不出可信值。
    "batt_cell_max",
    "batt_cell_min",
    "airspeed",
    "climb",
    "hdg",
    "heading",
    "rc_rssi",
    // 落地状态（73）：日志侧没有同义量。AP 没有 EXTENDED_SYS_STATE 这条 MAVLink 消息；
    // PX4 的 vehicle_land_detected.landed 是**布尔**，与这里的 5 态枚举不是一套语义，
    // 映射过去会把「起飞中/降落中」永远压成「地面」。宁可空着。
    "landed_state",
    // 相对起飞点的距离/高度（77/78）：日志里只有 x/y/z 三个分量，
    // brief 不做派生几何（hypot / 取反），所以列在这里而不是硬凑一个近似。
    "local_dist",
    "local_up",
];

/// 取某个字段在某份日志里的序列：(相对微秒, 已换算到字典单位的值)。
///
/// 找不到源（消息或字段不存在）返回空 Vec —— 调用方据此跳过，
/// **不猜、不补零**。
pub fn series_of(lf: &LogFile, src: Source) -> Vec<(u64, f64)> {
    match src.read {
        Read::Scalar => {
            let pts = lf.series(src.msg, src.field);
            pts.into_iter()
                .map(|(t, v)| (t, apply(src.tx, v)))
                .collect()
        }
        _ => quat_series(lf, src),
    }
}

fn apply(tx: Transform, v: f64) -> f64 {
    match tx {
        Transform::Identity => v,
        Transform::DegToRad => v.to_radians(),
        Transform::E7 => v * 1e-7,
        Transform::FracToPct => v * 100.0,
        Transform::Neg => -v,
        Transform::NegFracToPct => -v * 100.0,
        Transform::MmToM => v * 0.001,
    }
}

/// 与 roll 反馈采用相同的弧度单位。新版 ULog 优先读 q_d，旧版回退到 roll_body。
pub fn roll_setpoint_rad(lf: &LogFile) -> Vec<(u64, f64)> {
    if lf.kind == crate::FileKind::DataFlash {
        return series_of(lf, sd("ATT", "DesRoll"));
    }
    let Some(fmt) = lf.format_by_name("vehicle_attitude_setpoint") else {
        return Vec::new();
    };
    lf.messages
        .iter()
        .filter(|m| m.type_id == fmt.type_id)
        .filter_map(|m| {
            let q = ["q_d[0]", "q_d[1]", "q_d[2]", "q_d[3]"].map(|field| num(lf, m, field));
            let angle = match q {
                [Some(w), Some(x), Some(y), Some(z)] => roll_rad(w, x, y, z),
                _ => None,
            }
            .or_else(|| num(lf, m, "roll_body").filter(|v| v.is_finite()))?;
            Some((m.time_us, angle))
        })
        .collect()
}

fn roll_rad(w: f64, x: f64, y: f64, z: f64) -> Option<f64> {
    let norm2 = w * w + x * x + y * y + z * z;
    if !norm2.is_finite() || norm2 < 1e-12 {
        return None;
    }
    Some((2.0 * (w * x + y * z)).atan2(norm2 - 2.0 * (x * x + y * y)))
}

/// 四元数 -> 欧拉角。PX4 的 q 顺序是 [w, x, y, z]。
///
/// 不逐字段读的理由：欧拉角是**四个分量的联合函数**，单独取 q[0] 没有意义。
fn quat_series(lf: &LogFile, src: Source) -> Vec<(u64, f64)> {
    let Some(fmt) = lf.format_by_name(src.msg) else {
        return Vec::new();
    };
    let tid = fmt.type_id;
    let mut out = Vec::new();
    for m in lf.messages.iter().filter(|m| m.type_id == tid) {
        let w = num(lf, m, "q[0]").or_else(|| num(lf, m, "q0"));
        let x = num(lf, m, "q[1]").or_else(|| num(lf, m, "q1"));
        let y = num(lf, m, "q[2]").or_else(|| num(lf, m, "q2"));
        let z = num(lf, m, "q[3]").or_else(|| num(lf, m, "q3"));
        let (Some(w), Some(x), Some(y), Some(z)) = (w, x, y, z) else {
            continue;
        };
        let v = match src.read {
            Read::QuatRoll => match roll_rad(w, x, y, z) {
                Some(angle) => angle,
                None => continue,
            },
            Read::QuatPitch => (2.0 * (w * y - z * x)).clamp(-1.0, 1.0).asin(),
            Read::QuatYaw => (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z)),
            Read::Scalar => continue,
        };
        out.push((m.time_us, v));
    }
    out
}

fn num(lf: &LogFile, m: &crate::Message, field: &str) -> Option<f64> {
    match lf.field(m, field)? {
        crate::FieldValue::F64(v) => Some(v),
        crate::FieldValue::I64(v) => Some(v as f64),
        crate::FieldValue::Bytes(_) => None,
    }
}

/// 按固件类型选源：DataFlash 走 ap，ULog / tlog 走 px4。
pub fn sources_for(lf: &LogFile, fs: &'static FieldSource) -> &'static [Source] {
    match lf.kind {
        crate::FileKind::DataFlash => fs.ap,
        _ => fs.px4,
    }
}
