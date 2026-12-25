//! GUIDED 模式「飞到指定位置」（`SET_POSITION_TARGET_GLOBAL_INT`, msgid 86）的入口与校验。
//!
//! 与 [`crate::manual_cmd`] 同构：**帧校验留在这里，MAVLink 组装留给 gcsd**。
//! 理由同 `Hub::set_manual` 的注释——发送必须由持有 `MavSession` 的一方做，
//! 所以本模块只产出 [`GotoTarget`]。
//!
//! **为什么不走 `command_tx`**：`SET_POSITION_TARGET_GLOBAL_INT` 是**独立消息**，
//! 不是 `COMMAND_LONG`——飞控不回 `COMMAND_ACK`，而且位置目标在 ArduPilot 里有
//! 超时（`GUID_TIMEOUT`，默认 3 s），需要 ~1 Hz 持续重发。塞进「排队等回执」
//! 的命令队列会把队列占死，用户的解锁 / 切模式命令全被拒。

use std::time::Duration;

/// 目标高度下限（米，相对 home）。
///
/// 负值不是笔误：home 高度不一定在地面最低点，略低于 0 是合法的。
/// 但 -10 m 以下基本只有两种来源——「把米当成厘米」或者地图点偏了，宁可拒掉。
pub const ALT_MIN_M: f32 = -10.0;

/// 目标高度上限（米，相对 home）。500 m 是目视飞行的量级，再高就是误操作。
pub const ALT_MAX_M: f32 = 500.0;

/// ArduCopter 的 GUIDED 模式编号（遥测字段 37 = `custom_mode`）。
///
/// **车型相关**：ArduCopter 是 4；ArduPlane / Rover 的 GUIDED 是 15。
/// 当前地面站面向 Copter（见 `docs/ACCEPTANCE.md` 的 SITL 验收记录），
/// 换车型时这里必须一起改，否则「点飞到此处」会被判成模式不对。
pub const CUST_MODE_GUIDED: f32 = 4.0;

/// `MAV_FRAME_GLOBAL_RELATIVE_ALT_INT`(6)：lat/lon 是 deg×1e7，高度相对 home。
/// 与任务（mission）用的 frame 同一个，不混用会让飞机飞错高度。
pub const FRAME_GLOBAL_RELATIVE_ALT_INT: u8 = 6;

/// 目标保持时长：超过就停止重发。
///
/// 没有它，一次误点会让地面站一直往飞控灌 setpoint。60 s 足够飞到任何
/// 目视范围内的点，超时后飞控按自己的位置环停在原地（不是失控）。
pub const HOLD: Duration = Duration::from_secs(60);

/// 位置 setpoint 的 `type_mask`：**只控位置**，其余维度全部 IGNORE。
///
/// 逐位（u16，与 mavlink `PositionTargetTypemask` 一一对应）：
///
/// | bit | 值 | 名称 | 这里 |
/// |-----|------|------|------|
/// | 0 | 0x0001 | `X_IGNORE` | **清**：要发 lat |
/// | 1 | 0x0002 | `Y_IGNORE` | **清**：要发 lon |
/// | 2 | 0x0004 | `Z_IGNORE` | **清**：要发 alt |
/// | 3 | 0x0008 | `VX_IGNORE` | 置：不控速度 |
/// | 4 | 0x0010 | `VY_IGNORE` | 置 |
/// | 5 | 0x0020 | `VZ_IGNORE` | 置 |
/// | 6 | 0x0040 | `AX_IGNORE` | 置：不控加速度 |
/// | 7 | 0x0080 | `AY_IGNORE` | 置 |
/// | 8 | 0x0100 | `AZ_IGNORE` | 置 |
/// | 9 | 0x0200 | `FORCE_SET` | **清**：加速度已被忽略，「用力代替加速度」没有意义 |
/// | 10 | 0x0400 | `YAW_IGNORE` | 置：不改机头指向 |
/// | 11 | 0x0800 | `YAW_RATE_IGNORE` | 置 |
///
/// 合计 = 0x0DF8，与 QGroundControl / dronekit 的「纯位置」setpoint 一致。
/// 单测 `typemask_ignores_everything_but_position` 会验证这个值。
pub const TYPEMASK_POSITION_ONLY: u16 =
    (1 << 3) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 7) | (1 << 8) | (1 << 10) | (1 << 11);

/// 一帧「飞到此处」的目标。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GotoTarget {
    /// WGS84 纬度（度）
    pub lat_deg: f64,
    /// WGS84 经度（度）
    pub lon_deg: f64,
    /// 相对起飞点（home）的高度，**米**。
    ///
    /// 注意：`SET_POSITION_TARGET_GLOBAL_INT.alt` 的线上类型是 `float`，单位米。
    /// 只有 `MISSION_ITEM_INT.z` 才是毫米——两者容易混，混了就是飞错高度。
    pub alt_m: f32,
}

///
/// 当前是否处在「接受位置目标」的模式。
///
/// **两种固件的模式编号完全不是一个体系**：
///
///   ArduPilot(Copter)   GUIDED   = 4
///   PX4                 OFFBOARD = 6 << 16 = 393216
///                       （PX4 的 custom_mode 是 main_mode<<16 | sub_mode）
///
/// 只认 ArduPilot 的 4 会让 PX4 用户永远收到 `not_guided`——
/// 他们明明在 OFFBOARD，地面站却说「请先切到 GUIDED」，而且**说的方法也不对**：
/// PX4 里根本没有叫 GUIDED 的模式。
///
/// 用容差比较：`custom_mode` 经遥测走的是 `f32` 字段。
pub fn is_guided(custom_mode: f32) -> bool {
    const APS: f32 = 4.0; // ArduPilot Copter GUIDED
    const PX4_OFFBOARD: f32 = 393_216.0; // 6 << 16
    (custom_mode - APS).abs() < 0.5 || (custom_mode - PX4_OFFBOARD).abs() < 0.5
}

/// 给用户看的「你该切到哪个模式」——**两种固件的话术不同**。
///
/// 统一说「切到 GUIDED」对 PX4 用户是错的指引，PX4 里没有这个模式名。
pub fn guided_mode_hint(autopilot: u8) -> String {
    if autopilot == 12 {
        i18n::tr!("be.srv_ws.guided_cmd.hint_offboard")
    } else {
        i18n::tr!("be.srv_ws.guided_cmd.hint_guided")
    }
}

///
/// 校验并归一化一帧 `guided.goto`。
///
/// 只做**纯数值**校验（模式检查在 WS 层做，因为错误码不同：
/// 模式不对是 `not_guided`，数值不对是 `bad_request`）。
///
/// **不 clamp**：超范围就拒，和 `manual_cmd` 一样——clamp 会让用户以为
/// 飞机接受了 600 m 其实只飞 500 m。
pub fn validate(v: &serde_json::Value) -> Result<GotoTarget, String> {
    let get = |k: &str| -> Result<f64, String> {
        let x = v
            .get(k)
            .and_then(|x| x.as_f64())
            .ok_or_else(|| i18n::tr!("be.srv_ws.guided_cmd.missing_field", "field" => k))?;
        if !x.is_finite() {
            return Err(i18n::tr!("be.srv_ws.common.not_finite", "field" => k));
        }
        Ok(x)
    };
    let lat = get("lat")?;
    let lon = get("lon")?;
    let alt = get("alt")? as f32;
    if !(-90.0..=90.0).contains(&lat) {
        return Err(i18n::tr!("be.srv_ws.guided_cmd.lat_range", "lat" => lat));
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err(i18n::tr!("be.srv_ws.guided_cmd.lon_range", "lon" => lon));
    }
    if !(ALT_MIN_M..=ALT_MAX_M).contains(&alt) {
        return Err(i18n::tr!(
            "be.srv_ws.guided_cmd.alt_range",
            "alt_min" => ALT_MIN_M,
            "alt_max" => ALT_MAX_M,
            "alt" => alt
        ));
    }
    Ok(GotoTarget {
        lat_deg: lat,
        lon_deg: lon,
        alt_m: alt,
    })
}

/// 度 → deg×1e7（`lat_int` / `lon_int` 的线上表示）。
///
/// **四舍五入**而不是截断：截断在负经度上会朝 0 偏一格（一格约 1.1 cm），
/// 偏得不多，但没有理由偏。
pub fn deg_to_e7(deg: f64) -> i32 {
    (deg * 1e7).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_normal_target() {
        let t = validate(&json!({"lat":47.3977419,"lon":8.5455939,"alt":15.0})).unwrap();
        assert!((t.lat_deg - 47.3977419).abs() < 1e-9);
        assert!((t.lon_deg - 8.5455939).abs() < 1e-9);
        assert!((t.alt_m - 15.0).abs() < 1e-6);
    }

    #[test]
    fn accepts_altitude_boundaries() {
        // 边界本身合法：-10 与 500 是"允许范围"的两端，不是排除值
        assert!(validate(&json!({"lat":0.0,"lon":0.0,"alt":-10.0})).is_ok());
        assert!(validate(&json!({"lat":0.0,"lon":0.0,"alt":500.0})).is_ok());
    }

    #[test]
    fn rejects_altitude_out_of_range() {
        let low = validate(&json!({"lat":0.0,"lon":0.0,"alt":-10.5})).unwrap_err();
        assert!(low.contains("alt"), "{low}");
        let high = validate(&json!({"lat":0.0,"lon":0.0,"alt":500.5})).unwrap_err();
        assert!(high.contains("alt"), "{high}");
    }

    #[test]
    fn rejects_lat_lon_out_of_range() {
        assert!(validate(&json!({"lat":91.0,"lon":0.0,"alt":10.0})).is_err());
        assert!(validate(&json!({"lat":0.0,"lon":181.0,"alt":10.0})).is_err());
    }

    #[test]
    fn rejects_missing_field() {
        assert!(validate(&json!({"lat":0.0,"lon":0.0})).is_err());
        assert!(validate(&json!({"lon":0.0,"alt":10.0})).is_err());
    }

    #[test]
    fn mode_check() {
        // ArduPilot Copter 的 GUIDED
        assert!(is_guided(4.0));
        assert!(!is_guided(0.0)); // STABILIZE
        assert!(!is_guided(3.0)); // AUTO
        assert!(!is_guided(9.0)); // LAND

        // PX4 的 OFFBOARD = main_mode 6 << 16。
        // **这条不加的话，PX4 用户永远收到 not_guided**——
        // 他们明明在 OFFBOARD，地面站却让他们切一个 PX4 里不存在的模式。
        assert!(is_guided(393_216.0));
        // PX4 的 AUTO.MISSION (4<<16|4) 不是位置目标模式
        assert!(!is_guided(262_148.0));
    }

    #[test]
    fn mode_hint_speaks_the_right_language() {
        // 统一说「切到 GUIDED」对 PX4 用户是错误指引——PX4 里没有这个模式名
        assert_eq!(
            guided_mode_hint(3),
            i18n::tr!("be.srv_ws.guided_cmd.hint_guided")
        );
        assert_eq!(
            guided_mode_hint(12),
            i18n::tr!("be.srv_ws.guided_cmd.hint_offboard")
        );
    }

    #[test]
    fn typemask_ignores_everything_but_position() {
        // 标准「纯位置」setpoint
        assert_eq!(TYPEMASK_POSITION_ONLY, 0x0DF8);
        // 位置三个维度必须可写（对应位为 0，否则飞控会忽略我们发的坐标）
        for bit in 0..3 {
            assert_eq!(
                TYPEMASK_POSITION_ONLY & (1 << bit),
                0,
                "position bit {bit} should not be IGNOREd"
            );
        }
        // 速度 / 加速度 / 偏航必须被忽略（否则要把那些字段都填成有意义的值）
        for bit in 3..=8 {
            assert_ne!(
                TYPEMASK_POSITION_ONLY & (1 << bit),
                0,
                "bit {bit} should be IGNOREd"
            );
        }
        assert_ne!(
            TYPEMASK_POSITION_ONLY & (1 << 10),
            0,
            "YAW_IGNORE should be set"
        );
        assert_ne!(
            TYPEMASK_POSITION_ONLY & (1 << 11),
            0,
            "YAW_RATE_IGNORE should be set"
        );
    }

    #[test]
    fn deg_to_e7_rounds() {
        assert_eq!(deg_to_e7(47.3977419), 473_977_419);
        assert_eq!(deg_to_e7(-122.3456789), -1_223_456_789);
        assert_eq!(deg_to_e7(0.0), 0);
    }
}
