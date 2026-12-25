//! mission —— 航点数据模型与 int32 坐标转换（阶段 3）。
//!
//! 只做**数据与编解码**，不做协议 IO（那在 `gcsd`）。
//!
//! ## 坐标铁律（PITFALLS B1）
//!
//! `MISSION_ITEM_INT` 的 x/y 是 **int32 度的 1e7 倍**，转换必须**向零截断**。
//! 用 `as i32` 恰好是向零截断；`floor()` 会让负数偏一个单位。
//! 这个差异在赤道附近是 1.1 厘米，但**验收要求"精确相等"**，所以不是学术问题。

pub mod fence;
pub mod io;
pub mod rally;
pub mod stats;
pub mod survey;
pub mod template;
pub mod transfer;

use serde::{Deserialize, Serialize};

/// 度 × 1e7（与 MAVLink 的 `MISSION_ITEM_INT` 一致）
pub const DEG_SCALE: f64 = 1e7;

/// 浮点度 → int32（度×1e7），**向零截断**。
///
/// `as i32` 在 Rust 里是向零截断（`-1.7 as i32 == -1`），正是 MAVLink 要的。
/// 饱和处理越界值而不是 panic：非法输入应该被上层校验挡掉，这里只保证不崩。
pub fn deg_to_int32(deg: f64) -> i32 {
    let v = deg * DEG_SCALE;
    if v.is_nan() {
        return 0;
    }
    v.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// int32（度×1e7）→ 浮点度。**不做任何取整**。
pub fn int32_to_deg(v: i32) -> f64 {
    f64::from(v) / DEG_SCALE
}

/// 一个航点。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Waypoint {
    /// 序号（0 起）。上传/下载时用这个对齐。
    pub seq: u16,
    /// `MAV_CMD`（16=航点、22=起飞、21=降落…）
    pub command: u16,
    /// 坐标系（`MAV_FRAME`）。**必须原样保留**：相对高度与绝对高度混用会让飞机飞错高度。
    pub frame: u8,
    /// 度
    pub lat: f64,
    /// 度
    pub lon: f64,
    /// 米（语义随 frame 变化）
    pub alt: f64,
    pub param1: f32,
    pub param2: f32,
    pub param3: f32,
    pub param4: f32,
    /// 当前航点（用户在地图上选中的那条）
    pub current: bool,
    /// 到达后自动继续（false = 悬停等待用户确认）
    pub autocontinue: bool,
}

impl Waypoint {
    /// 用 int32 坐标构造（下载路径：飞控给的就是 int32）。
    pub fn from_int(seq: u16, command: u16, frame: u8, x: i32, y: i32, alt: f64) -> Self {
        Self {
            seq,
            command,
            frame,
            lat: int32_to_deg(x),
            lon: int32_to_deg(y),
            alt,
            param1: 0.0,
            param2: 0.0,
            param3: 0.0,
            param4: 0.0,
            current: false,
            autocontinue: true,
        }
    }

    /// 转成 int32 坐标（上传路径）。
    pub fn to_int(&self) -> (i32, i32) {
        (deg_to_int32(self.lat), deg_to_int32(self.lon))
    }
}

/// 一条任务。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mission {
    pub items: Vec<Waypoint>,
}

///
/// 两个 `MAV_FRAME` 是不是「同一个意思」。
///
/// **必须放宽这一条**：我们上传用 `MISSION_ITEM_INT` + frame 6
/// （`GLOBAL_RELATIVE_ALT_INT`），ArduPilot 内部按非 INT 表示存储，
/// **下载回来会变成 frame 3**（`GLOBAL_RELATIVE_ALT`）。
///
/// 实测过：上传 frame=6，SITL 回 frame=3，alt 不变（50m）。
/// 如果严格比较，上传后自动核对会**每次都说坐标系不一致**，
/// 而实际上高度基准完全一样——这种假警报会让人不再看核对结果。
///
/// 等价组：
///   0 GLOBAL           ≡ 5 GLOBAL_INT
///   3 GLOBAL_RELATIVE  ≡ 6 GLOBAL_RELATIVE_ALT_INT
///   10 GLOBAL_TERRAIN_ALT ≡ 11 GLOBAL_TERRAIN_ALT_INT
pub fn frames_equivalent(a: u8, b: u8) -> bool {
    if a == b {
        return true;
    }
    let norm = |f: u8| match f {
        5 => 0,   // GLOBAL_INT      -> GLOBAL
        6 => 3,   // RELATIVE_ALT_INT -> RELATIVE_ALT
        11 => 10, // TERRAIN_ALT_INT -> TERRAIN_ALT
        other => other,
    };
    norm(a) == norm(b)
}

impl Mission {
    pub fn new() -> Self {
        Self { items: Vec::new() }
    }

    /// 重新编号（增删航点后必须调用，否则序号会断）。
    pub fn renumber(&mut self) {
        for (i, w) in self.items.iter_mut().enumerate() {
            w.seq = i as u16;
        }
    }

    /// 与另一条任务逐点比较。返回第一个不同的序号和原因。
    ///
    /// 阶段 3 的验收就是靠它：与 MP 互传后**坐标必须 int32 完全相等**。
    pub fn diff(&self, other: &Mission) -> Option<(usize, String)> {
        if self.items.len() != other.items.len() {
            return Some((
                0,
                i18n::tr!(
                    "be.mission_misc.lib.diff_count",
                    "a" => self.items.len(),
                    "b" => other.items.len()
                ),
            ));
        }
        for (i, (a, b)) in self.items.iter().zip(&other.items).enumerate() {
            if (a.lat, a.lon) != (b.lat, b.lon) {
                return Some((
                    i,
                    i18n::tr!(
                        "be.mission_misc.lib.diff_coords",
                        "alat" => format!("{:.7}", a.lat),
                        "alon" => format!("{:.7}", a.lon),
                        "blat" => format!("{:.7}", b.lat),
                        "blon" => format!("{:.7}", b.lon)
                    ),
                ));
            }
            if a.command != b.command || !frames_equivalent(a.frame, b.frame) {
                return Some((
                    i,
                    i18n::tr!(
                        "be.mission_misc.lib.diff_command_frame",
                        "a_cmd" => a.command,
                        "b_cmd" => b.command,
                        "a_frame" => a.frame,
                        "b_frame" => b.frame
                    ),
                ));
            }
            if (a.alt - b.alt).abs() > 1e-6 {
                return Some((
                    i,
                    i18n::tr!(
                        "be.mission_misc.lib.diff_altitude",
                        "a" => a.alt,
                        "b" => b.alt
                    ),
                ));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn frame_6_and_3_are_equivalent() {
        // 实测：上传 frame=6，ArduPilot 存成 3，语义一样（都是相对 home 高度）
        assert!(super::frames_equivalent(6, 3));
        assert!(super::frames_equivalent(3, 6));
        // INT 与非 INT 的 GLOBAL 也等价
        assert!(super::frames_equivalent(5, 0));
        // 但相对高度与绝对高度**绝不等价**——混了就是飞错高度
        assert!(!super::frames_equivalent(3, 0));
        assert!(!super::frames_equivalent(6, 5));
        // 相同值当然等价
        assert!(super::frames_equivalent(3, 3));
    }
    use super::*;

    #[test]
    fn positive_coords_roundtrip() {
        assert_eq!(deg_to_int32(47.397_741_9), 473_977_419);
        assert!((int32_to_deg(473_977_419) - 47.397_741_9).abs() < 1e-9);
    }

    #[test]
    fn negative_coords_truncate_toward_zero() {
        // 这是 PITFALLS B1 点名的那件事
        assert_eq!(deg_to_int32(-122.080_035_1), -1_220_800_351);
        // -1e-7 度：trunc 得 -1，floor 会得 -1；但 -1.5e-7 度 trunc 得 -1、floor 得 -2
        assert_eq!(deg_to_int32(-1.5e-7), -1);
        // 极小的负数截断到 0（向零）
        assert_eq!(deg_to_int32(-0.4e-7), 0);
    }

    #[test]
    fn int32_roundtrip_is_lossless() {
        for v in [0, 1, -1, 473_977_419, -1_220_800_351, i32::MAX, i32::MIN] {
            assert_eq!(
                deg_to_int32(int32_to_deg(v)),
                v,
                "int32 {v} round-trip failed"
            );
        }
    }

    #[test]
    fn nan_and_out_of_range_do_not_panic() {
        assert_eq!(deg_to_int32(f64::NAN), 0);
        assert_eq!(deg_to_int32(1e300), i32::MAX);
        assert_eq!(deg_to_int32(-1e300), i32::MIN);
    }

    #[test]
    fn mission_diff_detects_coord_change() {
        let mut a = Mission::new();
        a.items
            .push(Waypoint::from_int(0, 16, 6, 473_977_419, 85_455_939, 50.0));
        let mut b = a.clone();
        assert!(a.diff(&b).is_none());
        b.items[0].lat = int32_to_deg(473_977_420); // 差 1e-7 度 ≈ 1 cm
        assert!(
            a.diff(&b).is_some(),
            "a single int32 unit difference must be detected"
        );
    }

    #[test]
    fn renumber_fixes_sequence() {
        let mut m = Mission::new();
        m.items.push(Waypoint::from_int(7, 16, 6, 0, 0, 0.0));
        m.items.push(Waypoint::from_int(9, 16, 6, 0, 0, 0.0));
        m.renumber();
        assert_eq!(m.items[0].seq, 0);
        assert_eq!(m.items[1].seq, 1);
    }
}
