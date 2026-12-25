//! telemetry —— 把 MAVLink 消息聚合成一个定长数值快照。
//!
//! 设计要点：
//!
//! * 快照是 `[f32; SLOTS]` 定长数组（`SLOTS = MAX_FIELD_ID + 1`，当前 79 槽）：渲染层直接按下标读，不产生对象（PITFALLS F2）。
//! * 每个字段有一个 `valid` 位与一个 `dirty` 位；只有 dirty 的字段会进数据帧。
//! * 所有单位转换集中在这里，且**每条都写明来源消息的原始单位**（PITFALLS B2）。

pub mod fields;

pub use fields::{FIELDS, FieldDef, MAX_FIELD_ID};

use mav_core::MavMessage;
use mav_core::mavlink::dialects::all::*;

pub const SLOTS: usize = MAX_FIELD_ID + 1;

/// 两点间的水平距离（米）。
///
/// 用 haversine 而不是等距圆柱投影：参数范围就是几百米到几公里，
/// 但真机上偶尔会有「飞出去 20 km」的场面，投影误差在那里会变成几百米的偏差。
fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const R: f64 = 6_371_000.0;
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = (lat2 - lat1).to_radians();
    let dl = (lon2 - lon1).to_radians();
    let a = (dp * 0.5).sin().powi(2) + p1.cos() * p2.cos() * (dl * 0.5).sin().powi(2);
    2.0 * R * a.sqrt().asin()
}

#[derive(Debug, Clone)]
pub struct Aggregator {
    values: [f32; SLOTS],
    // **必须是 u128**：字段编号已经到 71，u64 只到 63，`1u64 << 71` 会直接 panic。
    valid: u128,
    dirty: u128,
    ///
    /// `HOME_POSITION` 给的家坐标（度）。
    ///
    /// 不是字段：它是「算离 home 多远」的中间量，界面要的是距离（字段 53/54）
    /// 而不是家的经纬度。存下来是因为 GLOBAL_POSITION_INT 与 HOME_POSITION 是两条
    /// 不同频率的消息，算术只能在两者都到过之后做。
    home: Option<(f64, f64, f32)>,
    /// 是否收到过 GLOBAL_POSITION_INT。
    ///
    /// 用来决定**谁当主源**：`ALTITUDE` 与 `LOCAL_POSITION_NED` 也能给高度与速度，
    /// 但它们的基准和 GLOBAL_POSITION_INT 不一样（PX4 的 `altitude_relative` 相对
    /// EKF 原点，`relative_alt` 相对 home）。两个源同时写同一个字段，格会在 10 cm~几米
    /// 之间来回跳 —— 看起来像「高度不稳」，其实是两个坐标系轮流说话。
    /// 所以：有 GLOBAL_POSITION_INT 就只认它，没有（PX4 室内/无 GPS 常见）才用替代源。
    gpi_seen: bool,
}

impl Default for Aggregator {
    fn default() -> Self {
        Self::new()
    }
}

impl Aggregator {
    pub fn new() -> Self {
        Self {
            values: [0.0; SLOTS],
            valid: 0,
            dirty: 0,
            home: None,
            gpi_seen: false,
        }
    }

    #[inline]
    pub fn value(&self, id: u16) -> f32 {
        self.values[id as usize]
    }

    #[inline]
    pub fn is_valid(&self, id: u16) -> bool {
        self.valid & (1u128 << id) != 0
    }

    /// 写入一个字段；值未变化时不置 dirty（这是"只推变化字段"的基石）。
    ///
    /// **非有限值直接丢弃**。PX4 在"这个估计量现在没有"时发的是 **NaN**，不是省略字段
    /// —— `VFR_HUD.airspeed`、`ESTIMATOR_STATUS` 的 vel_ratio / pos_horiz_ratio 实测都是
    /// 这样（JSON 侧表现为 `null`）。NaN 一旦进快照会带来两个后果：
    ///   1. `values[i] != v` 对 NaN 恒为真，于是这一格**每帧都标脏、每帧都推**；
    ///   2. 界面无论怎么格式化都只能显示 "NaN"，看着像格式化 bug，其实是没数据。
    ///
    /// 丢弃 = 保持「未收到」，前端显示「—」，这才是真话。
    #[inline]
    pub fn set(&mut self, id: u16, v: f32) {
        if !v.is_finite() {
            return;
        }
        let i = id as usize;
        if i >= SLOTS {
            return;
        }
        let bit = 1u128 << id;
        if self.valid & bit == 0 || self.values[i] != v {
            self.values[i] = v;
            self.dirty |= bit;
            self.valid |= bit;
        }
    }

    /// 把所有**曾经有效**的字段标脏，让下一次推送变成一帧全量。
    ///
    /// 什么时候需要：**时间轴 seek 之后**。正常推送只发变化的字段，因为前端手里有旧值；
    /// 但跳到另一个时刻时，前端手里的"旧值"来自完全不同的时间点，
    /// 未变化的字段不会被重新确认，画面就停在原地（实测：seek 后只推 11 个字段）。
    pub fn mark_all_dirty(&mut self) {
        self.dirty |= self.valid;
    }

    pub fn take_dirty(&mut self) -> u128 {
        let d = self.dirty;
        self.dirty = 0;
        d
    }

    pub fn dirty(&self) -> u128 {
        self.dirty
    }

    /// 全部有效字段（用于给新客户端发快照）。
    pub fn all_valid(&self) -> u128 {
        self.valid
    }

    /// 消费一条消息，更新所有相关字段。返回是否有字段变化。
    pub fn on_message(&mut self, msg: &MavMessage) -> bool {
        match msg {
            // ATTITUDE：roll/pitch/yaw 已是弧度，直接存（PITFALLS B4）
            MavMessage::ATTITUDE(d) => {
                self.set(1, d.roll);
                self.set(2, d.pitch);
                self.set(3, d.yaw);
                self.set(4, d.rollspeed);
                self.set(5, d.pitchspeed);
                self.set(6, d.yawspeed);
            }
            // GLOBAL_POSITION_INT：lat/lon 是 deg×1e7；alt/relative_alt 是毫米；v 是 cm/s；hdg 是 cdeg
            MavMessage::GLOBAL_POSITION_INT(d) => {
                // 一旦有了它，它就是高度/速度的唯一来源（见 gpi_seen 的注释）。
                self.gpi_seen = true;
                self.set(7, d.lat as f32 * 1e-7);
                self.set(8, d.lon as f32 * 1e-7);
                self.set(9, d.alt as f32 * 1e-3);
                self.set(10, d.relative_alt as f32 * 1e-3);
                self.set(11, f32::from(d.vx) * 0.01);
                self.set(12, f32::from(d.vy) * 0.01);
                self.set(13, f32::from(d.vz) * 0.01);
                // hdg = UINT16_MAX 表示未知，别当成 655.35°
                if d.hdg != u16::MAX {
                    self.set(14, f32::from(d.hdg) * 0.01);
                }
                // 离 home 的水平距离与高度差：两条消息频率不同（GLOBAL_POSITION_INT 10 Hz、
                // HOME_POSITION 1 Hz），家坐标没到之前不写 —— 写 0 会让人以为「就在 home 上」。
                if let Some((hlat, hlon, halt)) = self.home {
                    let lat = f64::from(d.lat) * 1e-7;
                    let lon = f64::from(d.lon) * 1e-7;
                    self.set(53, haversine_m(lat, lon, hlat, hlon) as f32);
                    self.set(54, d.alt as f32 * 1e-3 - halt);
                }
            }
            // VFR_HUD：airspeed/groundspeed/alt/climb 是 m/s 与 m；heading 是度；throttle 是 0..100
            MavMessage::VFR_HUD(d) => {
                self.set(15, d.groundspeed);
                self.set(16, d.airspeed);
                self.set(17, f32::from(d.throttle));
                self.set(18, d.climb);
                self.set(19, f32::from(d.heading));
                self.set(20, d.alt);
            }
            // ALTITUDE(141)：EKF 自己的高度（米），PX4 10 Hz 常发。
            //
            // 只在没有 GLOBAL_POSITION_INT 时补 9/10（见 gpi_seen 的注释）。
            // PX4 在无 GPS 的台架上也照发这条，而 GLOBAL_POSITION_INT 要有全局位置才发 ——
            // 所以「室内 / 无 GPS」这个最常见的场景下，面板上原来「高度」整列是空的。
            MavMessage::ALTITUDE(d) => {
                if !self.gpi_seen {
                    self.set(9, d.altitude_amsl);
                    self.set(10, d.altitude_relative);
                }
            }
            // LOCAL_POSITION_NED(32)：相对 EKF 原点的位置与速度（米、米/秒），PX4 30 Hz。
            //
            //   * vx/vy/vz 在无 GLOBAL_POSITION_INT 时补 11/12/13；
            //   * 77/78 是**「相对起飞点」**的量，GLOBAL_POSITION_INT 根本给不出来
            //     （它只有经纬度，没有「离原点多远」），所以这两项无条件写。
            //     z 是 NED 的「下」，取反成「上」，与界面上「高度」的直觉一致。
            MavMessage::LOCAL_POSITION_NED(d) => {
                if !self.gpi_seen {
                    self.set(11, d.vx);
                    self.set(12, d.vy);
                    self.set(13, d.vz);
                }
                self.set(77, (d.x * d.x + d.y * d.y).sqrt());
                self.set(78, -d.z);
            }
            // SYS_STATUS：voltage_battery 是 mV，current_battery 是 cA（-1 = 未知），
            // load 是 d%（千分比），battery_remaining 是 %（-1 = 未知）
            MavMessage::SYS_STATUS(d) => {
                if d.voltage_battery != u16::MAX {
                    self.set(21, f32::from(d.voltage_battery) * 1e-3);
                }
                if d.current_battery != -1 {
                    self.set(22, f32::from(d.current_battery) * 0.01);
                }
                if d.battery_remaining != -1 {
                    self.set(23, f32::from(d.battery_remaining));
                }
                // load 是 CPU 占用（千分比）：0.1 → %
                self.set(24, f32::from(d.load) * 0.1);
                // 传感器健康位：按「有多少个必需传感器报健康」折算成百分比更直观，
                // 但保留原始位掩码更有诊断价值（哪一位对应什么在界面上解释）。
                let present = d.onboard_control_sensors_present.bits();
                let health = d.onboard_control_sensors_health.bits();
                self.set(65, health as f32);
                self.set(71, present as f32);
                self.set(72, d.onboard_control_sensors_enabled.bits() as f32);
                // 丢包率：drop_rate_comm 是 c%（0.01% 为单位）
                self.set(66, f32::from(d.drop_rate_comm) * 0.01);
                self.set(67, f32::from(d.errors_count1));
                self.set(68, f32::from(d.errors_count2));
                self.set(69, f32::from(d.errors_count3));
                self.set(70, f32::from(d.errors_count4));
            }
            // GPS_RAW_INT：lat/lon deg×1e7；alt 毫米；eph/epv 是 cm；vel 是 cm/s；cog 是 cdeg
            MavMessage::GPS_RAW_INT(d) => {
                // fix_type 是枚举：0=NO_GPS 1=NO_FIX 2=2D 3=3D 4=DGPS 5=RTK_FLOAT 6=RTK_FIXED
                self.set(27, f32::from(d.fix_type as u8));
                self.set(28, f32::from(d.satellites_visible));
                let unknown = u16::MAX;
                if d.eph != unknown {
                    self.set(29, f32::from(d.eph) * 0.01);
                }
                if d.epv != unknown {
                    self.set(30, f32::from(d.epv) * 0.01);
                }
                self.set(31, d.lat as f32 * 1e-7);
                self.set(32, d.lon as f32 * 1e-7);
                self.set(33, d.alt as f32 * 1e-3);
                if d.vel != unknown {
                    self.set(34, f32::from(d.vel) * 0.01);
                }
                if d.cog != unknown {
                    self.set(35, f32::from(d.cog) * 0.01);
                }
            }
            // HEARTBEAT：base_mode 的 bit7 是 SAFETY_ARMED；custom_mode 是飞行模式编号
            MavMessage::HEARTBEAT(d) => {
                let armed = d
                    .base_mode
                    .contains(MavModeFlag::MAV_MODE_FLAG_SAFETY_ARMED);
                self.set(36, if armed { 1.0 } else { 0.0 });
                self.set(37, d.custom_mode as f32);
                self.set(38, d.system_status as u8 as f32);
                self.set(39, d.autopilot as u8 as f32);
            }
            // ---- 飞控内部状态 ----
            //
            // 下面这几条以前**只定义了字段、从来没写过值**（字段表里 45~60 全空），
            // 所以面板上振动/温度/EKF/RSSI 永远是「—」。这不是显示问题，是没解析。

            // VIBRATION(241)：三轴振动（m/s²）。ArduPilot 建议 >30 就要减振。
            MavMessage::VIBRATION(d) => {
                self.set(49, d.vibration_x);
                self.set(50, d.vibration_y);
                self.set(51, d.vibration_z);
            }
            // SCALED_PRESSURE(29)：气压（hPa）+ 温度（cdegC）
            MavMessage::SCALED_PRESSURE(d) => {
                // 40/41 是 heartbeat_age / link_quality —— 一开始写错成这两个，
                // 结果界面上「心跳 965.99 s、链路质量 401%」（那其实是气压和气压高度）。
                self.set(44, d.press_abs);
                // 气压高度用国际标准大气估算：44330 * (1 - (p/p0)^(1/5.255))
                // p0 = 1013.25 hPa。这不是飞控的 EKF 高度，只是「气压计读到多少」的换算。
                if d.press_abs > 0.0 {
                    let ratio = (d.press_abs / 1013.25).clamp(0.01, 1.2);
                    self.set(45, 44330.0 * (1.0 - ratio.powf(1.0 / 5.255)));
                }
                self.set(46, f32::from(d.temperature) * 0.01);
            }
            // BATTERY_STATUS(147)：PX4 的电池细节主要走这条（SYS_STATUS 只给个总电压）
            // temperature 是 cdegC，-1 = 未知；cell 电压是 mV，u16::MAX = 空槽
            MavMessage::BATTERY_STATUS(d) => {
                // 三个哨兵都要排：-1（老 MAVLink 约定）、i16::MIN、i16::MAX。
                // PX4 实测用的是 **INT16_MAX**，只排 -1 的话界面上会出现「327.67 °C」。
                if d.temperature != i16::MIN && d.temperature != -1 && d.temperature != i16::MAX {
                    self.set(61, f32::from(d.temperature) * 0.01);
                }
                let cells: Vec<f32> = d
                    .voltages
                    .iter()
                    .filter(|v| **v != u16::MAX && **v != 0)
                    .map(|v| f32::from(*v) * 1e-3)
                    .collect();
                if let Some(max) = cells.iter().cloned().reduce(f32::max) {
                    self.set(62, max);
                }
                if let Some(min) = cells.iter().cloned().reduce(f32::min) {
                    self.set(63, min);
                }
                if d.current_consumed != -1 {
                    self.set(64, d.current_consumed as f32);
                }
                // 电池总电压也从这里补一份：SYS_STATUS 在 PX4 上常常是 0xFFFF
                if !cells.is_empty() {
                    let sum: f32 = cells.iter().sum();
                    self.set(21, sum);
                }
                // 电流/剩余电量同理：PX4 的 SYS_STATUS 这两项恒为 -1（"未知"），
                // 只有 BATTERY_STATUS 是有效的。**两边都只在"已知"时才写**，
                // 所以谁先到都不冲突；两条都没有就一直显示「—」。
                if d.current_battery != -1 {
                    self.set(22, f32::from(d.current_battery) * 0.01);
                }
                if d.battery_remaining != -1 {
                    self.set(23, f32::from(d.battery_remaining));
                }
            }
            // EKF_STATUS_REPORT(193)：估计器收敛状态。
            //
            // 比 SYS_STATUS 的健康位有用得多：PX4 的健康位是另一套语义（实测与 present
            // 完全不相交），而 EKF 的 flags 直接回答「姿态/速度/位置现在能不能信」。
            // MAV_EKF_STATUS_FLAG：ATTITUDE=1 VELOCITY_HORIZ=2 VELOCITY_VERT=4
            //   POS_HORIZ_REL=8 POS_HORIZ_ABS=16 POS_VERT_ABS=32 POS_VERT_AGL=64
            //   CONST_POS_MODE=128 PRED_POS_HORIZ_REL=256 PRED_POS_HORIZ_ABS=512
            //   GPS_GLITCH=1024 ACCEL_ERROR=2048
            MavMessage::EKF_STATUS_REPORT(d) => {
                self.set(58, f32::from(d.flags.bits()));
                self.set(47, d.velocity_variance);
                self.set(48, d.pos_horiz_variance);
            }
            // ESTIMATOR_STATUS(230)：**PX4 的 EKF 状态走这条，不是 EKF_STATUS_REPORT**。
            //
            // 实测：COM14 上 PX4 1.18 一次 EKF_STATUS_REPORT 都没发，只发 ESTIMATOR_STATUS
            // 1 Hz。于是面板上「EKF」整组是「—」—— 而飞控其实一直在说
            // 「姿态、垂直速度、绝对垂直位置都收敛，水平位置没有」。
            //
            // 两者的位定义是**同一套**（MAV_EKF_STATUS_FLAG 与 ESTIMATOR_STATUS_FLAGS
            // 前 12 位逐位对齐：1 姿态 / 2 水平速度 / 4 垂直速度 / 8 相对水平位置 /
            // 16 绝对水平位置 / 32 绝对垂直位置 / 64 相对地面高度 / 128 恒定位置模式），
            // 所以 flags 可以原样写进 58，界面那套位判断不用改。
            //
            // 「没有这个估计量」时 PX4 发的是 **NaN**（vel_ratio / pos_horiz_ratio 实测为 null），
            // 由 set() 统一丢弃，字段保持「未收到」。
            MavMessage::ESTIMATOR_STATUS(d) => {
                self.set(58, f32::from(d.flags.bits()));
                self.set(47, d.vel_ratio);
                self.set(48, d.pos_horiz_ratio);
                self.set(74, d.pos_vert_ratio);
                self.set(75, d.pos_horiz_accuracy);
                self.set(76, d.pos_vert_accuracy);
            }
            // EXTENDED_SYS_STATE(245)：landed_state 直接回答「现在在地上还是在空中」。
            // 判 «能不能解锁» / «是不是真的起来了» 比看高度可靠 —— 气压高度在地面也有 0.3 m 抖动。
            MavMessage::EXTENDED_SYS_STATE(d) => {
                self.set(73, f32::from(d.landed_state as u8));
            }
            // RC_CHANNELS(65)：rssi 是 0..=100 的百分比；**255 = 飞控不知道**。
            // 当成 255% 显示过——那比不显示更糟。
            MavMessage::RC_CHANNELS(d) => {
                if d.rssi != u8::MAX {
                    self.set(52, f32::from(d.rssi));
                }
            }
            // NAV_CONTROLLER_OUTPUT(62)：wp_dist 是「到下一个航点的距离」（米）
            MavMessage::NAV_CONTROLLER_OUTPUT(d) => {
                self.set(55, f32::from(d.wp_dist));
            }
            // MISSION_CURRENT(42)：当前航点序号（1 基，0 = 没有任务）
            MavMessage::MISSION_CURRENT(d) => {
                self.set(56, f32::from(d.seq));
            }
            // HOME_POSITION(242)：家坐标。lat/lon 是 deg×1e7，alt 是毫米（MSL）。
            // 自己算「离 home 多远」：ArduPilot 没有直接给这个量的消息，
            // Mission Planner 也是拿两次坐标算的（见下面的 haversine）。
            MavMessage::HOME_POSITION(d) => {
                if d.latitude != 0 || d.longitude != 0 {
                    self.home = Some((
                        f64::from(d.latitude) * 1e-7,
                        f64::from(d.longitude) * 1e-7,
                        d.altitude as f32 * 1e-3,
                    ));
                }
            }
            // SYS_STATUS 的其余部分：传感器健康、通信丢包、错误计数
            // （on_message 里已经处理了电压/电流/剩余/load，这里补内部状态）
            _ => return self.dirty != 0,
        }
        self.dirty != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attitude(roll: f32) -> MavMessage {
        MavMessage::ATTITUDE(ATTITUDE_DATA {
            time_boot_ms: 1,
            roll,
            pitch: 0.1,
            yaw: 0.2,
            rollspeed: 0.0,
            pitchspeed: 0.0,
            yawspeed: 0.0,
        })
    }

    #[test]
    fn attitude_keeps_radians() {
        let mut a = Aggregator::new();
        // 30° = π/6 rad
        let thirty_deg = std::f32::consts::FRAC_PI_6;
        a.on_message(&attitude(thirty_deg));
        assert!((a.value(1) - thirty_deg).abs() < 1e-6);
        assert!(a.is_valid(1));
        assert!(a.is_valid(6));
    }

    #[test]
    fn dirty_only_on_change() {
        let mut a = Aggregator::new();
        a.on_message(&attitude(0.5));
        let d1 = a.take_dirty();
        assert!(d1 & (1 << 1) != 0);
        // 同值重复：不 dirty
        a.on_message(&attitude(0.5));
        assert_eq!(a.take_dirty(), 0);
        // 变值：dirty
        a.on_message(&attitude(0.6));
        assert!(a.take_dirty() & (1 << 1) != 0);
    }

    #[test]
    fn global_position_int_unit_conversion() {
        let mut a = Aggregator::new();
        a.on_message(&MavMessage::GLOBAL_POSITION_INT(GLOBAL_POSITION_INT_DATA {
            time_boot_ms: 0,
            lat: 473_977_419, // 47.3977419°
            lon: 85_539_000,  // 8.5539°
            alt: 500_000,     // 500 m in mm
            relative_alt: 120_000,
            vx: 100, // 1 m/s
            vy: -50,
            vz: 0,
            hdg: 9000, // 90°
        }));
        assert!((a.value(7) - 47.397_743).abs() < 1e-5);
        assert!((a.value(9) - 500.0).abs() < 1e-3);
        assert!((a.value(11) - 1.0).abs() < 1e-6);
        assert!((a.value(14) - 90.0).abs() < 1e-3);
    }

    #[test]
    fn sys_status_sentinels_not_written() {
        let mut a = Aggregator::new();
        a.on_message(&MavMessage::SYS_STATUS(SYS_STATUS_DATA {
            voltage_battery: 12_340, // 12.34 V
            current_battery: -1,     // 未知
            battery_remaining: -1,   // 未知
            load: 250,               // 25.0 %
            ..Default::default()
        }));
        assert!((a.value(21) - 12.34).abs() < 1e-3);
        assert!(
            !a.is_valid(22),
            "current=-1 means unknown and must not be written"
        );
        assert!(!a.is_valid(23));
        assert!((a.value(24) - 25.0).abs() < 1e-3);
    }

    #[test]
    fn heartbeat_armed_bit() {
        let mut a = Aggregator::new();
        a.on_message(&MavMessage::HEARTBEAT(HEARTBEAT_DATA {
            custom_mode: 3,
            mavtype: MavType::MAV_TYPE_QUADROTOR,
            autopilot: MavAutopilot::MAV_AUTOPILOT_ARDUPILOTMEGA,
            base_mode: MavModeFlag::MAV_MODE_FLAG_SAFETY_ARMED,
            system_status: MavState::MAV_STATE_ACTIVE,
            mavlink_version: 3,
        }));
        assert_eq!(a.value(36), 1.0);
        assert_eq!(a.value(37), 3.0);
    }

    /// NaN 不是"数据"，不能进快照。
    ///
    /// 存在理由：PX4 用 NaN 表示"这个量现在没有"（airspeed / vel_ratio 实测如此）。
    /// 一旦写进去，`values[i] != v` 恒真 → 每帧都脏、每帧都推，且界面只能显示 NaN。
    #[test]
    fn non_finite_values_are_dropped() {
        let mut a = Aggregator::new();
        a.set(16, f32::NAN);
        assert!(!a.is_valid(16), "NaN must not make the field valid");
        assert_eq!(
            a.take_dirty(),
            0,
            "NaN must not mark the field dirty either"
        );
        a.set(16, f32::INFINITY);
        assert!(!a.is_valid(16));
        a.set(16, 12.0);
        assert!(a.is_valid(16));
    }

    fn altitude(amsl: f32, rel: f32) -> MavMessage {
        MavMessage::ALTITUDE(ALTITUDE_DATA {
            time_usec: 1,
            altitude_monotonic: amsl,
            altitude_local: rel,
            altitude_relative: rel,
            altitude_amsl: amsl,
            altitude_terrain: f32::NAN,
            bottom_clearance: f32::NAN,
        })
    }

    /// 无 GPS 时用 ALTITUDE 补高度；有 GLOBAL_POSITION_INT 之后只认它，避免两套基准打架。
    #[test]
    fn altitude_is_fallback_until_global_position_arrives() {
        let mut a = Aggregator::new();
        a.on_message(&altitude(376.5, 8.9));
        assert!(
            (a.value(9) - 376.5).abs() < 1e-3,
            "without GPI, ALTITUDE should be used"
        );
        assert!((a.value(10) - 8.9).abs() < 1e-3);

        a.on_message(&MavMessage::GLOBAL_POSITION_INT(GLOBAL_POSITION_INT_DATA {
            time_boot_ms: 0,
            lat: 473_977_419,
            lon: 85_539_000,
            alt: 400_000,
            relative_alt: 50_000,
            vx: 0,
            vy: 0,
            vz: 0,
            hdg: 0,
        }));
        assert!((a.value(9) - 400.0).abs() < 1e-3);

        // GPI 之后再来的 ALTITUDE 不能把值改回去（否则界面会在两个基准间跳）
        a.on_message(&altitude(376.5, 8.9));
        assert!(
            (a.value(9) - 400.0).abs() < 1e-3,
            "when GPI is present, only GPI must be used"
        );
        assert!((a.value(10) - 50.0).abs() < 1e-3);
    }

    /// 相对起飞点的位置与速度：GLOBAL_POSITION_INT 给不出来，LOCAL_POSITION_NED 可以。
    #[test]
    fn local_position_gives_takeoff_frame_and_velocity() {
        let mut a = Aggregator::new();
        a.on_message(&MavMessage::LOCAL_POSITION_NED(LOCAL_POSITION_NED_DATA {
            time_boot_ms: 0,
            x: 3.0,
            y: -4.0,
            z: -8.86, // NED 的「下」为负 = 在上方 8.86 m
            vx: 1.5,
            vy: 0.0,
            vz: -0.2,
        }));
        assert!(
            (a.value(77) - 5.0).abs() < 1e-5,
            "horizontal distance = hypot(3, -4)"
        );
        assert!((a.value(78) - 8.86).abs() < 1e-5, "local_up = -z");
        assert!(
            (a.value(11) - 1.5).abs() < 1e-6,
            "without GPI, use the LPN velocity"
        );
        assert!((a.value(13) + 0.2).abs() < 1e-6);
    }

    /// PX4 的估计器状态走 ESTIMATOR_STATUS；位定义与 ArduPilot 的 EKF 标志逐位一致。
    #[test]
    fn estimator_status_maps_to_ekf_fields() {
        let mut a = Aggregator::new();
        a.on_message(&MavMessage::ESTIMATOR_STATUS(ESTIMATOR_STATUS_DATA {
            time_usec: 0,
            vel_ratio: f32::NAN, // PX4 在没有该估计量时发 NaN
            pos_horiz_ratio: f32::NAN,
            pos_vert_ratio: 0.0028,
            mag_ratio: f32::NAN,
            hagl_ratio: f32::NAN,
            tas_ratio: f32::NAN,
            pos_horiz_accuracy: 0.014,
            pos_vert_accuracy: 0.263,
            flags: EstimatorStatusFlags::ESTIMATOR_ATTITUDE
                | EstimatorStatusFlags::ESTIMATOR_VELOCITY_VERT
                | EstimatorStatusFlags::ESTIMATOR_POS_VERT_ABS,
        }));
        // 1 | 4 | 32 = 37
        assert_eq!(a.value(58), 37.0);
        assert!(
            !a.is_valid(47),
            "the NaN check must keep it as not received"
        );
        assert!(!a.is_valid(48));
        assert!((a.value(74) - 0.0028).abs() < 1e-6);
        assert!((a.value(75) - 0.014).abs() < 1e-6);
        assert!((a.value(76) - 0.263).abs() < 1e-6);
    }

    /// 落地状态：地面 / 空中是飞行前检查里最硬的一条，不能靠气压高度猜。
    #[test]
    fn landed_state_comes_from_extended_sys_state() {
        let mut a = Aggregator::new();
        a.on_message(&MavMessage::EXTENDED_SYS_STATE(EXTENDED_SYS_STATE_DATA {
            vtol_state: MavVtolState::MAV_VTOL_STATE_UNDEFINED,
            landed_state: MavLandedState::MAV_LANDED_STATE_ON_GROUND,
        }));
        assert_eq!(a.value(73), 1.0);
        a.on_message(&MavMessage::EXTENDED_SYS_STATE(EXTENDED_SYS_STATE_DATA {
            vtol_state: MavVtolState::MAV_VTOL_STATE_UNDEFINED,
            landed_state: MavLandedState::MAV_LANDED_STATE_IN_AIR,
        }));
        assert_eq!(a.value(73), 2.0);
    }
}
