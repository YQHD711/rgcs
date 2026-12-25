//! 字段字典。
//!
//! **铁律**（PITFALLS B2）：内部一律 SI 单位；原始消息的单位写在注释里，
//! 转换只在本 crate 内发生一次。
//!
//! 字段 id 是**外部契约**（proto/frames.md §3）：永不改语义、永不复用。
//!
//! ## 为什么每个字段必须带「聚合语义」
//!
//! 同一份日志里同时存在：零均值振荡（角速度、振动）、单调量（电压、剩余电量）、
//! 环绕角（航向 359 度与 1 度的均值是 **180 度**）、坐标（经纬度）、位域（EKF 标志）、
//! 枚举（模式号）。用一套 min/max/mean 打通全部字段，会同时产出三个错误结论：
//! 振动「很稳」、电压「很好」、航向「反着飞」。
//!
//! 所以语义写在字典里，三个消费方共用同一份：
//!
//! * 离线 brief（crates/logparse/src/brief.rs）
//! * 实时快照（/api/v1/snapshot）
//! * 面板的数值格式化（web/src/studio）
//!
//! 加字段必须同时给 Stat 与 digits —— 这是**编译期强制**的：
//! FieldDef 少给一个字段就编不过，不会像注释那样腐烂。

/// 字段的聚合语义。
///
/// 每个变体对应一种「怎么把一串采样压成一个有意义的数」。
/// Stat::windowable 决定它能不能进窗口统计。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stat {
    /// 峰值：越高峰越危险（高度、电流、GPS 误差、延迟）
    Peak,
    /// 谷值：越低越危险（电压、剩余电量、信号质量、卫星数）
    Trough,
    /// 均方根：零均值振荡的真实强度（角速度、振动）。
    /// 用 mean 会得到恒接近 0 的假「稳定」。
    Rms,
    /// 均值：持续量（油门、负载）
    Mean,
    /// 绝对值峰值并保留符号：「右滚 12 度」比「正负 12 度」有用
    MaxAbs,
    /// 环绕角：0/360 接缝处必须走圆周均值，否则 355 与 5 会算成 180
    Circular,
    /// 占空比：布尔量（armed）在一个窗口里成立的比例
    DutyCycle,
    /// 累计量：窗口末值减首值（mAh、里程）
    Accumulate,
    /// 坐标：**不可聚合**。跨 180 度经线会直接崩，只能作为轨迹几何量处理
    Position,
    /// 枚举：**不可聚合**。应表达为时间分段或变化事件
    Enum,
    /// 位域：**不可聚合**。必须按位展开，数值 min/max 是垃圾
    Flags,
}

impl Stat {
    /// 这个字段能不能进窗口统计。false 的字段只允许以「分段 / 事件」形式出现。
    pub fn windowable(self) -> bool {
        !matches!(self, Stat::Position | Stat::Enum | Stat::Flags)
    }

    /// 一句人话，给工具描述与面板提示用。
    pub fn describe(self) -> String {
        match self {
            Stat::Peak => i18n::tr!("be.mission_misc.fields.stat_peak"),
            Stat::Trough => i18n::tr!("be.mission_misc.fields.stat_trough"),
            Stat::Rms => i18n::tr!("be.mission_misc.fields.stat_rms"),
            Stat::Mean => i18n::tr!("be.mission_misc.fields.stat_mean"),
            Stat::MaxAbs => i18n::tr!("be.mission_misc.fields.stat_max_abs"),
            Stat::Circular => i18n::tr!("be.mission_misc.fields.stat_circular"),
            Stat::DutyCycle => i18n::tr!("be.mission_misc.fields.stat_duty_cycle"),
            Stat::Accumulate => i18n::tr!("be.mission_misc.fields.stat_accumulate"),
            Stat::Position => i18n::tr!("be.mission_misc.fields.stat_position"),
            Stat::Enum => i18n::tr!("be.mission_misc.fields.stat_enum"),
            Stat::Flags => i18n::tr!("be.mission_misc.fields.stat_flags"),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FieldDef {
    pub id: u16,
    pub name: &'static str,
    /// 内部单位（SI）。不是原始消息单位。
    pub unit: &'static str,
    /// 给人/给模型看的单位。角度类在这里换成 deg ——
    /// 内部算 rad 是对的，但把 rad 交给模型等于让它自己乘 57.3。
    pub disp_unit: &'static str,
    /// 聚合语义。
    pub stat: Stat,
    /// 输出精度（小数位），按 disp_unit 的量级给。
    pub digits: u8,
}

pub const FIELDS: &[FieldDef] = &[
    FieldDef {
        id: 1,
        name: "roll",
        unit: "rad",
        disp_unit: "deg",
        stat: Stat::MaxAbs,
        digits: 1,
    },
    FieldDef {
        id: 2,
        name: "pitch",
        unit: "rad",
        disp_unit: "deg",
        stat: Stat::MaxAbs,
        digits: 1,
    },
    FieldDef {
        id: 3,
        name: "yaw",
        unit: "rad",
        disp_unit: "deg",
        stat: Stat::Circular,
        digits: 0,
    },
    FieldDef {
        id: 4,
        name: "rollspeed",
        unit: "rad/s",
        disp_unit: "deg/s",
        stat: Stat::Rms,
        digits: 2,
    },
    FieldDef {
        id: 5,
        name: "pitchspeed",
        unit: "rad/s",
        disp_unit: "deg/s",
        stat: Stat::Rms,
        digits: 2,
    },
    FieldDef {
        id: 6,
        name: "yawspeed",
        unit: "rad/s",
        disp_unit: "deg/s",
        stat: Stat::Rms,
        digits: 2,
    },
    FieldDef {
        id: 7,
        name: "lat",
        unit: "deg",
        disp_unit: "deg",
        stat: Stat::Position,
        digits: 6,
    },
    FieldDef {
        id: 8,
        name: "lon",
        unit: "deg",
        disp_unit: "deg",
        stat: Stat::Position,
        digits: 6,
    },
    FieldDef {
        id: 9,
        name: "alt_msl",
        unit: "m",
        disp_unit: "m",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 10,
        name: "alt_rel",
        unit: "m",
        disp_unit: "m",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 11,
        name: "vx",
        unit: "m/s",
        disp_unit: "m/s",
        stat: Stat::MaxAbs,
        digits: 1,
    },
    FieldDef {
        id: 12,
        name: "vy",
        unit: "m/s",
        disp_unit: "m/s",
        stat: Stat::MaxAbs,
        digits: 1,
    },
    FieldDef {
        id: 13,
        name: "vz",
        unit: "m/s",
        disp_unit: "m/s",
        stat: Stat::MaxAbs,
        digits: 1,
    },
    FieldDef {
        id: 14,
        name: "hdg",
        unit: "deg",
        disp_unit: "deg",
        stat: Stat::Circular,
        digits: 0,
    },
    FieldDef {
        id: 15,
        name: "groundspeed",
        unit: "m/s",
        disp_unit: "m/s",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 16,
        name: "airspeed",
        unit: "m/s",
        disp_unit: "m/s",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 17,
        name: "throttle",
        unit: "%",
        disp_unit: "%",
        stat: Stat::Mean,
        digits: 0,
    },
    FieldDef {
        id: 18,
        name: "climb",
        unit: "m/s",
        disp_unit: "m/s",
        stat: Stat::MaxAbs,
        digits: 1,
    },
    FieldDef {
        id: 19,
        name: "heading",
        unit: "deg",
        disp_unit: "deg",
        stat: Stat::Circular,
        digits: 0,
    },
    FieldDef {
        id: 20,
        name: "alt_vfr",
        unit: "m",
        disp_unit: "m",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 21,
        name: "battery_voltage",
        unit: "V",
        disp_unit: "V",
        stat: Stat::Trough,
        digits: 2,
    },
    FieldDef {
        id: 22,
        name: "battery_current",
        unit: "A",
        disp_unit: "A",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 23,
        name: "battery_remaining",
        unit: "%",
        disp_unit: "%",
        stat: Stat::Trough,
        digits: 0,
    },
    FieldDef {
        id: 24,
        name: "load",
        unit: "%",
        disp_unit: "%",
        stat: Stat::Peak,
        digits: 0,
    },
    FieldDef {
        id: 25,
        name: "voltage_2",
        unit: "V",
        disp_unit: "V",
        stat: Stat::Trough,
        digits: 2,
    },
    FieldDef {
        id: 26,
        name: "current_2",
        unit: "A",
        disp_unit: "A",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 27,
        name: "gps_fix",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Trough,
        digits: 0,
    },
    FieldDef {
        id: 28,
        name: "gps_sats",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Trough,
        digits: 0,
    },
    FieldDef {
        id: 29,
        name: "gps_eph",
        unit: "m",
        disp_unit: "m",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 30,
        name: "gps_epv",
        unit: "m",
        disp_unit: "m",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 31,
        name: "gps_lat",
        unit: "deg",
        disp_unit: "deg",
        stat: Stat::Position,
        digits: 6,
    },
    FieldDef {
        id: 32,
        name: "gps_lon",
        unit: "deg",
        disp_unit: "deg",
        stat: Stat::Position,
        digits: 6,
    },
    FieldDef {
        id: 33,
        name: "gps_alt",
        unit: "m",
        disp_unit: "m",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 34,
        name: "gps_vel",
        unit: "m/s",
        disp_unit: "m/s",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 35,
        name: "gps_cog",
        unit: "deg",
        disp_unit: "deg",
        stat: Stat::Circular,
        digits: 0,
    },
    FieldDef {
        id: 36,
        name: "armed",
        unit: "0/1",
        disp_unit: "0/1",
        stat: Stat::DutyCycle,
        digits: 0,
    },
    FieldDef {
        id: 37,
        name: "custom_mode",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Enum,
        digits: 0,
    },
    FieldDef {
        id: 38,
        name: "system_status",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Enum,
        digits: 0,
    },
    FieldDef {
        id: 39,
        name: "autopilot",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Enum,
        digits: 0,
    },
    FieldDef {
        id: 40,
        name: "heartbeat_age",
        unit: "s",
        disp_unit: "s",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 41,
        name: "link_quality",
        unit: "%",
        disp_unit: "%",
        stat: Stat::Trough,
        digits: 0,
    },
    FieldDef {
        id: 42,
        name: "attitude_age",
        unit: "s",
        disp_unit: "s",
        stat: Stat::Peak,
        digits: 2,
    },
    FieldDef {
        id: 43,
        name: "mode_name",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Enum,
        digits: 0,
    },
    FieldDef {
        id: 44,
        name: "press_abs",
        unit: "hPa",
        disp_unit: "hPa",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 45,
        name: "press_alt",
        unit: "m",
        disp_unit: "m",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 46,
        name: "temp",
        unit: "degC",
        disp_unit: "degC",
        stat: Stat::Peak,
        digits: 1,
    },
    // 47/48 来自 EKF_STATUS_REPORT 的 velocity_variance / pos_horiz_variance。
    // **MAVLink 的 variance 是历史误称**：ArduPilot 的 getVariances() 实际返回
    // sqrtF(velTestRatio) / sqrtF(posTestRatio)，即「创新检验比」——
    // 0 = 测量与 EKF 解完全一致，1 = 滤波器能接受的最大不一致（超过即拒绝该测量）。
    // 量纲为 1：不是方差、也不是米。日志侧 XKF4.SV/SP 是同一个量。
    FieldDef {
        id: 47,
        name: "ekf_vel_ratio",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Peak,
        digits: 2,
    },
    FieldDef {
        id: 48,
        name: "ekf_pos_horiz",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Peak,
        digits: 2,
    },
    FieldDef {
        id: 49,
        name: "vibe_x",
        unit: "m/s2",
        disp_unit: "m/s2",
        stat: Stat::Rms,
        digits: 3,
    },
    FieldDef {
        id: 50,
        name: "vibe_y",
        unit: "m/s2",
        disp_unit: "m/s2",
        stat: Stat::Rms,
        digits: 3,
    },
    FieldDef {
        id: 51,
        name: "vibe_z",
        unit: "m/s2",
        disp_unit: "m/s2",
        stat: Stat::Rms,
        digits: 3,
    },
    FieldDef {
        id: 52,
        name: "rc_rssi",
        unit: "%",
        disp_unit: "%",
        stat: Stat::Trough,
        digits: 0,
    },
    FieldDef {
        id: 53,
        name: "home_dist",
        unit: "m",
        disp_unit: "m",
        stat: Stat::Peak,
        digits: 0,
    },
    FieldDef {
        id: 54,
        name: "home_alt",
        unit: "m",
        disp_unit: "m",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 55,
        name: "wp_dist",
        unit: "m",
        disp_unit: "m",
        stat: Stat::Trough,
        digits: 1,
    },
    FieldDef {
        id: 56,
        name: "wp_index",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Enum,
        digits: 0,
    },
    FieldDef {
        id: 57,
        name: "sats_visible",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Trough,
        digits: 0,
    },
    FieldDef {
        id: 58,
        name: "ekf_flags",
        unit: "bitmask",
        disp_unit: "bitmask",
        stat: Stat::Flags,
        digits: 0,
    },
    FieldDef {
        id: 59,
        name: "power_status",
        unit: "bitmask",
        disp_unit: "bitmask",
        stat: Stat::Flags,
        digits: 0,
    },
    FieldDef {
        id: 60,
        name: "clocksync_offset",
        unit: "s",
        disp_unit: "s",
        stat: Stat::Peak,
        digits: 3,
    },
    FieldDef {
        id: 61,
        name: "batt_temp",
        unit: "degC",
        disp_unit: "degC",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 62,
        name: "batt_cell_max",
        unit: "V",
        disp_unit: "V",
        stat: Stat::Peak,
        digits: 2,
    },
    FieldDef {
        id: 63,
        name: "batt_cell_min",
        unit: "V",
        disp_unit: "V",
        stat: Stat::Trough,
        digits: 2,
    },
    FieldDef {
        id: 64,
        name: "batt_mah",
        unit: "mAh",
        disp_unit: "mAh",
        stat: Stat::Accumulate,
        digits: 0,
    },
    FieldDef {
        id: 65,
        name: "sens_health",
        unit: "bitmask",
        disp_unit: "bitmask",
        stat: Stat::Flags,
        digits: 0,
    },
    FieldDef {
        id: 66,
        name: "drop_rate",
        unit: "%",
        disp_unit: "%",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 67,
        name: "err1",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Enum,
        digits: 0,
    },
    FieldDef {
        id: 68,
        name: "err2",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Enum,
        digits: 0,
    },
    FieldDef {
        id: 69,
        name: "err3",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Enum,
        digits: 0,
    },
    FieldDef {
        id: 70,
        name: "err4",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Enum,
        digits: 0,
    },
    FieldDef {
        id: 71,
        name: "sens_present",
        unit: "bitmask",
        disp_unit: "bitmask",
        stat: Stat::Flags,
        digits: 0,
    },
    FieldDef {
        id: 72,
        name: "sens_enabled",
        unit: "bitmask",
        disp_unit: "bitmask",
        stat: Stat::Flags,
        digits: 0,
    },
    // ---- 73~78：PX4 上「有数据但以前没进快照」的那批 ----
    //
    // 起因：状态总览在 PX4 真机上有 14 格是「—」。逐条对原始消息后发现分三类：
    //   真没有（无 GPS、未配电池监测）、语义没接（ESTIMATOR_STATUS / EXTENDED_SYS_STATE）、
    //   字段不在表里（ALTITUDE / LOCAL_POSITION_NED 的高度与速度）。
    // 前一类只能如实说「没有」，后两类是纯浪费 —— 飞控 10~30 Hz 一直在发。
    FieldDef {
        id: 73,
        name: "landed_state",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Enum,
        digits: 0,
    },
    FieldDef {
        id: 74,
        name: "est_pos_vert_ratio",
        unit: "-",
        disp_unit: "-",
        stat: Stat::Mean,
        digits: 2,
    },
    FieldDef {
        id: 75,
        name: "est_pos_horiz_acc",
        unit: "m",
        disp_unit: "m",
        stat: Stat::Peak,
        digits: 2,
    },
    FieldDef {
        id: 76,
        name: "est_pos_vert_acc",
        unit: "m",
        disp_unit: "m",
        stat: Stat::Peak,
        digits: 2,
    },
    FieldDef {
        id: 77,
        name: "local_dist",
        unit: "m",
        disp_unit: "m",
        stat: Stat::Peak,
        digits: 1,
    },
    FieldDef {
        id: 78,
        name: "local_up",
        unit: "m",
        disp_unit: "m",
        stat: Stat::MaxAbs,
        digits: 1,
    },
];

/// id 上限（含）。字段 0 不使用。
pub const MAX_FIELD_ID: usize = 78;

pub fn def(id: u16) -> Option<FieldDef> {
    FIELDS.iter().copied().find(|f| f.id == id)
}

/// 名字 → 字段 id。MCAP 回放要把 JSON 里的字段名映射回定长帧的下标。
///
/// 72 条线性扫描在这个调用频率（回放 10 Hz × 60 字段 = 600 次/秒）下完全够，
/// 不值得为它引入 HashMap 与一次性的静态初始化。
pub fn id_by_name(name: &str) -> Option<u16> {
    FIELDS.iter().find(|f| f.name == name).map(|f| f.id)
}

/// 名字 → 字段定义。brief / 面板要拿 stat 与 digits，id 不够用。
pub fn def_by_name(name: &str) -> Option<FieldDef> {
    FIELDS.iter().copied().find(|f| f.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_contiguous_and_unique() {
        let mut ids: Vec<u16> = FIELDS.iter().map(|f| f.id).collect();
        let n = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n, "duplicate field ids");
        assert_eq!(*ids.first().unwrap(), 1);
        assert_eq!(*ids.last().unwrap() as usize, MAX_FIELD_ID);
        assert_eq!(n, MAX_FIELD_ID);
    }

    #[test]
    fn id_by_name_roundtrip() {
        for f in FIELDS {
            assert_eq!(id_by_name(f.name), Some(f.id), "{}", f.name);
        }
        assert_eq!(id_by_name("not_a_field"), None);
    }

    #[test]
    fn lookup_works() {
        assert_eq!(def(1).unwrap().name, "roll");
        assert_eq!(def(60).unwrap().name, "clocksync_offset");
        assert!(def(0).is_none());
    }

    #[test]
    fn every_field_declares_semantics() {
        for f in FIELDS {
            // 不可聚合的字段一定属于那三类，不会静默混进窗口统计
            if !f.stat.windowable() {
                assert!(
                    matches!(f.stat, Stat::Position | Stat::Enum | Stat::Flags),
                    "{}: non-windowable stat has no alternative representation",
                    f.name
                );
            }
            // 精度必须和量级匹配
            match f.name {
                "lat" | "lon" | "gps_lat" | "gps_lon" => assert_eq!(f.digits, 6, "{}", f.name),
                "armed" | "gps_fix" | "gps_sats" => assert_eq!(f.digits, 0, "{}", f.name),
                _ => {}
            }
        }
    }

    #[test]
    fn circular_fields_are_exactly_the_wrapping_ones() {
        for f in FIELDS {
            let wraps = matches!(f.name, "yaw" | "hdg" | "heading" | "gps_cog");
            assert_eq!(
                f.stat == Stat::Circular,
                wraps,
                "{}: wrapping angles must be marked Circular and only they",
                f.name
            );
        }
    }

    #[test]
    fn vibration_is_rms_not_mean() {
        for f in FIELDS.iter().filter(|f| f.name.starts_with("vibe_")) {
            assert_eq!(
                f.stat,
                Stat::Rms,
                "{}: using mean for vibration would always be 0",
                f.name
            );
        }
    }
}
