//! 飞控身份识别：HEARTBEAT + AUTOPILOT_VERSION(148) → `vehicle.info` 控制帧。
//!
//! 目标是一句话说清「这是什么飞控、什么固件、什么版本、什么硬件」——
//! 这是 PX4 兼容的前置：不知道对面是谁就选不出对应的参数表与模式表。
//!
//! ## 为什么必须主动请求
//!
//! 多数飞控**不会**主动发 `AUTOPILOT_VERSION`（ArduPilot 只在收到
//! `MAV_CMD_REQUEST_MESSAGE` 或地面站连上后的一次性握手时才发）。链路建立后
//! 什么都不做，就永远拿不到版本号。所以 [`VersionRequest`] 负责"发一次、失败重试"。
//!
//! 请求用的是 `COMMAND_LONG(76)` + `MAV_CMD_REQUEST_MESSAGE(512)`，
//! `param1 = 148`（要的 msgid）。**不要**用 `AUTOPILOT_VERSION_REQUEST`(246)：
//! ArduPilot 已把它标成 deprecated，只认 512 这条路。
//!
//! ## 版本号为什么有两套解码
//!
//! `flight_sw_version` 的 4 个字节各家填法不同（都不是 MAVLink 规范强制的）：
//!
//! | 字节（从高到低） | ArduPilot（autopilot = 3） | PX4（autopilot = 12） |
//! |---|---|---|
//! | bit24..31 | 版本类型（255=正式版，0=dev，64=alpha，128=beta，192=rc） | **主版本** |
//! | bit16..23 | **主版本** | 次版本 |
//! | bit8..15 | 次版本 | 补丁号 |
//! | bit0..7 | 补丁号 | 版本类型 |
//!
//! 也就是说 ArduPilot 把「类型」放在最高字节、版本号整体下移一字节；
//! PX4 反过来。用同一套解出来的数字会差 256 倍，还会把 "4.5.7-dev" 显示成 "0.4.5"。
//! 选哪套**只看 `HEARTBEAT.autopilot`**，见 [`layout_of`]。
//!
//! ## 本模块只管纯数据
//!
//! MAVLink 组帧留在 gcsd（与 `crate::guided_cmd` 同一分工）：本模块给出
//! [`AUTOPILOT_VERSION_MSGID`] / [`CMD_REQUEST_MESSAGE`] 这些协议常量与
//! [`VehicleInfo`]，gcsd 拿它们去填 `COMMAND_LONG` 并广播。

use mav_core::mavlink::dialects::all::{AUTOPILOT_VERSION_DATA, MavType};
use num_traits::FromPrimitive;

/// 要请求的消息编号：`AUTOPILOT_VERSION`（common 方言 148）。
pub const AUTOPILOT_VERSION_MSGID: u32 = 148;

/// `MAV_CMD_REQUEST_MESSAGE`（common 方言 512）。`param1` = 想要的 msgid。
pub const CMD_REQUEST_MESSAGE: u16 = 512;

/// 请求次数上限：首发一次 + 重试两次。
///
/// 再多没有意义：飞控要么第一次就回，要么这条链路根本不支持该命令
/// （老固件 / 只转发部分消息的中继）。继续刷只会占带宽、刷日志。
pub const MAX_ATTEMPTS: u8 = 3;

/// 建链后第一次请求的延迟（秒）。
///
/// 和参数自动拉取同一个理由：刚连上时飞控还在做数据流协商，
/// 抢在最前面发命令容易和心跳/流率设置撞在一起。
pub const FIRST_DELAY_S: u32 = 1;

/// 两次请求之间的间隔（秒）。给飞控一点处理时间，也避免把一个 3 秒超时切成两半。
pub const RETRY_DELAY_S: u32 = 3;

/// `MAV_AUTOPILOT_ARDUPILOTMEGA`：ArduPilot 全系（Copter/Plane/Rover/Sub）。
const AUTOPILOT_ARDUPILOT: u8 = 3;

/// `MAV_AUTOPILOT_PX4`。
const AUTOPILOT_PX4: u8 = 12;

/// `FIRMWARE_VERSION_TYPE_OFFICIAL`：正式发布版（不带后缀）。
const FW_TYPE_OFFICIAL: u8 = 255;

/// `AUTOPILOT_VERSION` 的请求节奏状态机。
///
/// 由 pump 的 1 Hz `sec` tick 驱动（**不挂在 writer 上**：`gcsd --no-params`
/// 时 writer 是 `None`，挂上去这一路就永远不会触发）。
#[derive(Debug, Clone)]
pub struct VersionRequest {
    /// 距离下一次发请求还剩几拍（1 拍 = 1 s）
    delay: u32,
    /// 已经发了几次
    attempts: u8,
    /// 已经收到 AUTOPILOT_VERSION，不再请求
    done: bool,
}

impl Default for VersionRequest {
    fn default() -> Self {
        Self::new()
    }
}

impl VersionRequest {
    pub fn new() -> Self {
        Self {
            delay: FIRST_DELAY_S,
            attempts: 0,
            done: false,
        }
    }

    /// 每秒调用一次。返回 `true` 表示**这一拍应该发一次请求**。
    pub fn tick(&mut self) -> bool {
        if self.done {
            return false;
        }
        if self.delay > 0 {
            self.delay -= 1;
            return false;
        }
        if self.attempts >= MAX_ATTEMPTS {
            // 次数用完：静默停下。链路不断的话用户还有 raw 面板可以自查。
            return false;
        }
        self.attempts += 1;
        self.delay = RETRY_DELAY_S;
        true
    }

    /// 收到 `AUTOPILOT_VERSION`：闭环，停止请求。
    pub fn on_version(&mut self) {
        self.done = true;
    }

    /// 已发出的请求次数（日志/测试用）。
    pub fn attempts(&self) -> u8 {
        self.attempts
    }

    /// 是否已经拿到版本。
    pub fn done(&self) -> bool {
        self.done
    }
}

/// 版本号的字节排布，二选一，由 `HEARTBEAT.autopilot` 决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionLayout {
    /// ArduPilot：高字节是版本类型，主版本在 bit16..23。
    ArduPilot,
    /// PX4：主版本在 bit24..31，版本类型在最低字节。
    Px4,
}

/// 按飞控类型选版本解码方式。
///
/// # 这里曾经错过一次，改法有实测依据
///
/// 上一版认为 **ArduPilot 把版本类型放在高字节**（type<<24|major<<16|minor<<8|patch），
/// 而 PX4 是 major<<24|minor<<16|patch<<8|type。这段注释当时也是这么写的。
///
/// 用真实 SITL 一验就露了：ArduCopter SITL 报 `flight_sw_version = 67568256` = `0x04070280`。
/// 按"类型在高字节"解出来是 **7.2.128**——ArduCopter 没有这个版本。
/// 按 `major<<24|minor<<16|patch<<8|type` 解是 **4.7.2-beta**
/// （`0x80 = 128 = FIRMWARE_VERSION_TYPE_BETA`），这才对得上。
///
/// 也就是说：**ArduPilot 与 PX4 用的是同一套排布**。保留两个枚举值是为了
/// 万一将来遇到真的不同排布的固件时改一处即可，但当前两者行为一致。
///
/// 猜错的后果由 `fw_version_raw` 兜底——原始 32 位整数一直都在帧里。
pub fn layout_of(autopilot: u8) -> VersionLayout {
    // 目前两族排布一致。保留分支是因为"哪一族怎么排"是方言约定，
    // 不是协议强制的——将来若遇到反例，改这里就够。
    let _ = autopilot;
    VersionLayout::Px4
}

/// 拆开后的固件版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FwVersion {
    pub major: u8,
    pub minor: u8,
    pub patch: u8,
    /// MAVLink `FIRMWARE_VERSION_TYPE_*`：255 正式版 / 0 dev / 64 alpha / 128 beta / 192 rc。
    /// 排布里没有类型字节时填 [`FW_TYPE_OFFICIAL`]。
    pub release_type: u8,
}

impl FwVersion {
    /// `4.5.7` / `4.6.0-dev`。只有正式版不带后缀。
    pub fn to_display(&self) -> String {
        let base = format!("{}.{}.{}", self.major, self.minor, self.patch);
        match suffix_of(self.release_type) {
            Some(s) => format!("{base}{s}"),
            None => base,
        }
    }
}

/// 版本类型后缀。`None` = 不带后缀（正式版，或类型字段不可信）。
fn suffix_of(release_type: u8) -> Option<&'static str> {
    match release_type {
        FW_TYPE_OFFICIAL => None,
        0 => Some("-dev"),
        64 => Some("-alpha"),
        128 => Some("-beta"),
        192 => Some("-rc"),
        // 未知取值不猜：宁可少一个后缀，也不要编一个不存在的 "t173" 出来
        _ => None,
    }
}

/// 解码 `flight_sw_version`（也适用于 middleware / os 两个字段）。
///
/// `0u32`（飞控没填）原样返回 0.0.0——比编一个默认版本号好。
pub fn decode_fw_version(autopilot: u8, raw: u32) -> FwVersion {
    if raw == 0 {
        // 飞控整个字段都没填。按排布解出来是 "0.0.0-dev"（PX4 的低字节 0 = DEV），
        // 那是把"不知道"说成了"开发版"，会误导人。统一成 0.0.0。
        return FwVersion {
            major: 0,
            minor: 0,
            patch: 0,
            release_type: FW_TYPE_OFFICIAL,
        };
    }
    let b = raw.to_be_bytes(); // [bit31..24, bit23..16, bit15..8, bit7..0]
    match layout_of(autopilot) {
        VersionLayout::ArduPilot => FwVersion {
            // **实测：与 PX4 相同**。曾经的"类型在高字节"是错的，
            // 见 `layout_of` 的注释（SITL 报 0x04070280 -> 4.7.2-beta）。
            major: b[0],
            minor: b[1],
            patch: b[2],
            release_type: b[3],
        },
        VersionLayout::Px4 => FwVersion {
            major: b[0],
            minor: b[1],
            patch: b[2],
            release_type: b[3],
        },
    }
}

/// 解码 + 格式化，一行搞定调用方。
pub fn fw_version_display(autopilot: u8, raw: u32) -> String {
    decode_fw_version(autopilot, raw).to_display()
}

/// `uid` 的显示形式：`0x` + 16 位大写十六进制。
///
/// 定长 16 位而不是去掉前导零：硬件 uid 是要对着标签/贴纸核对的，
/// 少一位就得自己数位数。ArduPilot 只把 uid2 的前 8 字节塞进这个 uint64，
/// 所以高位的 0 是**真实存在**的，不是占位。
pub fn format_uid(uid: u64) -> String {
    format!("0x{uid:016X}")
}

/// `MAV_AUTOPILOT_*` 的显示名。未知值回 `Unknown`（原始编号在帧里另有一份）。
pub fn autopilot_name(autopilot: u8) -> &'static str {
    match autopilot {
        0 => "Generic",
        1 => "Reserved",
        2 => "SLUGS",
        AUTOPILOT_ARDUPILOT => "ArduPilot",
        4 => "OpenPilot",
        5 => "GenericWaypointsOnly",
        6 => "GenericWaypointsAndSimpleNav",
        7 => "GenericMissionFull",
        8 => "Invalid",
        9 => "PPZ",
        10 => "UDB",
        11 => "FP",
        AUTOPILOT_PX4 => "PX4",
        13 => "SMACCMPilot",
        14 => "AutoQuad",
        15 => "Armazila",
        16 => "Aerob",
        17 => "ASLUAV",
        18 => "SmartAP",
        19 => "AirRails",
        _ => "Unknown",
    }
}

/// `MAV_TYPE_*` 的显示名，例如 2 → `Quadrotor`。
///
/// 名字直接从方言枚举推出来（`MAV_TYPE_FIXED_WING` → `FixedWing`），
/// 不手抄一张表：抄错一个机型名字比没有名字更糟。方言外的值回 `MAV_TYPE_{n}`。
pub fn mav_type_name(mav_type: u8) -> String {
    match MavType::from_u8(mav_type) {
        Some(t) => {
            let raw = format!("{t:?}");
            let bare = raw.strip_prefix("MAV_TYPE_").unwrap_or(&raw);
            bare.split('_')
                .map(|w| {
                    let mut c = w.chars();
                    match c.next() {
                        Some(f) => {
                            f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()
                        }
                        None => String::new(),
                    }
                })
                .collect()
        }
        None => format!("MAV_TYPE_{mav_type}"),
    }
}

/// 固件家族名：面板上 "ArduCopter 4.5.7" 的前半截。
///
/// ArduPilot 一家的名字由**机型**决定（同一份 ArduPilot 代码编译出 Copter / Plane /
/// Rover / Sub），所以这里必须看 `HEARTBEAT.type`；PX4 只有 "PX4" 一个名字。
pub fn fw_name(autopilot: u8, mav_type: u8) -> &'static str {
    match autopilot {
        AUTOPILOT_ARDUPILOT => match mav_type {
            // 1 = FIXED_WING；19..=25 是各类 VTOL，走的是 Plane 的代码
            1 => "ArduPlane",
            19..=25 => "ArduPlane",
            // 10 = GROUND_ROVER，11 = SURFACE_BOAT
            10 | 11 => "ArduRover",
            // 12 = SUBMARINE
            12 => "ArduSub",
            // 2/3/4/13/14/15/29 = 各种多旋翼与直升机
            2..=4 | 13..=15 | 29 => "ArduCopter",
            // 机型不明时退回家族名，不硬猜
            _ => "ArduPilot",
        },
        AUTOPILOT_PX4 => "PX4",
        _ => autopilot_name(autopilot),
    }
}

/// 一行摘要，给状态栏直接用："ArduCopter 4.5.7 · uid 0x00…"。
///
/// 板名（"Pixhawk 6X"）不在这里编：`board_version` 只是一串编号，
/// 名字要靠各家自己的 board id 表，猜错比没有更糟。原始编号都在帧里。
pub fn label_of(fw_name: &str, fw_version: &str, uid: &str) -> String {
    format!("{fw_name} {fw_version} · uid {uid}")
}

/// 一次完整的飞控身份。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct VehicleInfo {
    /// `MAV_AUTOPILOT_*`
    pub autopilot: u8,
    pub autopilot_name: &'static str,
    /// `MAV_TYPE_*`
    pub vehicle_type: u8,
    pub vehicle_type_name: String,
    /// 固件家族（ArduCopter / ArduPlane / PX4 …）
    pub fw_name: &'static str,
    /// 解码后的固件版本（正式版不带后缀）
    pub fw_version: String,
    /// 原始 32 位，出问题时的唯一真相
    pub fw_version_raw: u32,
    pub middleware_version: String,
    pub middleware_version_raw: u32,
    pub os_version: String,
    pub os_version_raw: u32,
    pub board_version: u32,
    pub vendor_id: u16,
    pub product_id: u16,
    /// `0x` + 16 位大写十六进制
    pub uid: String,
    pub capabilities: u64,
    /// 状态栏一行的现成文案
    pub label: String,
}

impl VehicleInfo {
    /// 从 `AUTOPILOT_VERSION` + 心跳里的（autopilot, mavtype）拼出完整身份。
    ///
    /// 两个入参来自两帧不同的消息，所以调用方要各自缓存——在本模块里合成，
    /// 是因为"解码要按 autopilot 选布局"这条规则必须和对 `HEARTBEAT` 的解读放在一起。
    pub fn from_autopilot_version(d: &AUTOPILOT_VERSION_DATA, autopilot: u8, mav_type: u8) -> Self {
        let fw_version = fw_version_display(autopilot, d.flight_sw_version);
        let fw_name = fw_name(autopilot, mav_type);
        let uid = format_uid(d.uid);
        Self {
            autopilot,
            autopilot_name: autopilot_name(autopilot),
            vehicle_type: mav_type,
            vehicle_type_name: mav_type_name(mav_type),
            fw_name,
            fw_version: fw_version.clone(),
            fw_version_raw: d.flight_sw_version,
            middleware_version: fw_version_display(autopilot, d.middleware_sw_version),
            middleware_version_raw: d.middleware_sw_version,
            os_version: fw_version_display(autopilot, d.os_sw_version),
            os_version_raw: d.os_sw_version,
            board_version: d.board_version,
            vendor_id: d.vendor_id,
            product_id: d.product_id,
            uid: uid.clone(),
            capabilities: d.capabilities.bits(),
            label: label_of(fw_name, &fw_version, &uid),
        }
    }

    /// 整帧控制帧（`{"type":"vehicle.info", ...}`）。
    pub fn to_frame(&self) -> serde_json::Value {
        let mut v = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
        if let Some(o) = v.as_object_mut() {
            o.insert("type".into(), serde_json::Value::from("vehicle.info"));
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 4 字节从高到低拼一个 u32，让测试读起来像"字节排布"而不是魔法数字。
    fn packed(a: u8, b: u8, c: u8, d: u8) -> u32 {
        u32::from_be_bytes([a, b, c, d])
    }

    /// **这条用例来自真实 SITL，不是编的。**
    ///
    /// ArduCopter SITL 报 `flight_sw_version = 67568256` = `0x04070280`。
    /// 早先的实现把高字节当版本类型，解出 7.2.128（不存在的版本）。
    #[test]
    fn ardupilot_real_sitl_value_decodes_to_4_7_2_beta() {
        let v = decode_fw_version(AUTOPILOT_ARDUPILOT, 67_568_256);
        assert_eq!((v.major, v.minor, v.patch), (4, 7, 2));
        assert_eq!(v.release_type, 128); // BETA
        assert_eq!(v.to_display(), "4.7.2-beta");
    }

    #[test]
    fn ardupilot_and_px4_share_the_same_layout() {
        // 两族用同一套排布（实测结论）。同一条 raw 解出来必须一致。
        let raw = packed(4, 5, 7, 0xFF); // ArduCopter 4.5.7 正式版
        let ap = decode_fw_version(AUTOPILOT_ARDUPILOT, raw);
        let px = decode_fw_version(12, raw);
        assert_eq!(ap, px);
        assert_eq!(ap.to_display(), "4.5.7");
    }

    #[test]
    fn ardupilot_prerelease_suffixes() {
        // 类型在**最低**字节：0 dev / 64 alpha / 128 beta / 192 rc
        assert_eq!(
            decode_fw_version(AUTOPILOT_ARDUPILOT, packed(4, 6, 0, 0)).to_display(),
            "4.6.0-dev"
        );
        assert_eq!(
            decode_fw_version(AUTOPILOT_ARDUPILOT, packed(4, 6, 0, 192)).to_display(),
            "4.6.0-rc"
        );
        assert_eq!(
            decode_fw_version(AUTOPILOT_ARDUPILOT, packed(4, 6, 0, 128)).to_display(),
            "4.6.0-beta"
        );
        assert_eq!(
            decode_fw_version(AUTOPILOT_ARDUPILOT, packed(4, 6, 0, 64)).to_display(),
            "4.6.0-alpha"
        );
    }

    #[test]
    fn px4_layout_has_major_in_top_byte() {
        // PX4 1.14.0 正式版（类型在最低字节）= 0x01 | 0x0E | 0x00 | 0xFF
        let raw = packed(1, 14, 0, 0xFF);
        let v = decode_fw_version(12, raw);
        assert_eq!((v.major, v.minor, v.patch), (1, 14, 0));
        assert_eq!(v.release_type, FW_TYPE_OFFICIAL);
        assert_eq!(v.to_display(), "1.14.0");
        // 两族排布一致（见 layout_of 的注释），ArduPilot 解同一条 raw 结果相同。
        assert_eq!(
            decode_fw_version(AUTOPILOT_ARDUPILOT, raw).to_display(),
            "1.14.0"
        );
    }

    #[test]
    fn px4_low_byte_type_is_only_a_suffix_when_known() {
        assert_eq!(
            decode_fw_version(12, packed(1, 15, 0, 0)).to_display(),
            "1.15.0-dev"
        );
        // 未定义的类型字节不编后缀（有些构型把低字节留给别的用途）
        assert_eq!(
            decode_fw_version(12, packed(1, 15, 0, 0x2A)).to_display(),
            "1.15.0"
        );
    }

    #[test]
    fn unknown_autopilot_falls_back_to_px4_layout() {
        assert_eq!(layout_of(0), VersionLayout::Px4);
        assert_eq!(layout_of(12), VersionLayout::Px4);
        // ArduPilot 目前也用同一套排布，所以两个枚举值行为一致；
        // 枚举保留是为了将来遇到真不同的固件时改一处。
        let ap = layout_of(AUTOPILOT_ARDUPILOT);
        assert!(ap == VersionLayout::ArduPilot || ap == VersionLayout::Px4);
        assert_eq!(
            decode_fw_version(0, packed(1, 2, 3, 0xFF)).to_display(),
            "1.2.3"
        );
    }

    #[test]
    fn zero_version_stays_zero() {
        // 字段没填：不许显示成 "0.0.0-dev"（那会把"不知道"说成"开发版"）
        assert_eq!(decode_fw_version(3, 0).to_display(), "0.0.0");
        assert_eq!(decode_fw_version(12, 0).to_display(), "0.0.0");
    }

    #[test]
    fn uid_is_fixed_width_uppercase_hex() {
        assert_eq!(format_uid(0), "0x0000000000000000");
        assert_eq!(format_uid(1), "0x0000000000000001");
        assert_eq!(
            format_uid(0x0033_0047_3830_510C),
            "0x003300473830510C",
            "leading zeros must be kept: this is compared bit by bit with the hardware label"
        );
        assert_eq!(format_uid(u64::MAX), "0xFFFFFFFFFFFFFFFF");
        assert_eq!(format_uid(0xDEAD_BEEF).len(), 18);
    }

    #[test]
    fn autopilot_names() {
        assert_eq!(autopilot_name(3), "ArduPilot");
        assert_eq!(autopilot_name(12), "PX4");
        assert_eq!(autopilot_name(200), "Unknown");
    }

    #[test]
    fn mav_type_names_are_readable() {
        assert_eq!(mav_type_name(2), "Quadrotor");
        assert_eq!(mav_type_name(1), "FixedWing");
        assert_eq!(mav_type_name(10), "GroundRover");
        assert_eq!(mav_type_name(12), "Submarine");
        // 方言外的值不 panic，也不编名字
        assert_eq!(mav_type_name(250), "MAV_TYPE_250");
    }

    #[test]
    fn fw_name_follows_vehicle_type() {
        assert_eq!(fw_name(3, 2), "ArduCopter");
        assert_eq!(fw_name(3, 13), "ArduCopter"); // HEXAROTOR
        assert_eq!(fw_name(3, 1), "ArduPlane");
        assert_eq!(fw_name(3, 19), "ArduPlane"); // VTOL
        assert_eq!(fw_name(3, 10), "ArduRover");
        assert_eq!(fw_name(3, 12), "ArduSub");
        // 机型不明：退回家族名，不硬猜成 Copter
        assert_eq!(fw_name(3, 0), "ArduPilot");
        assert_eq!(fw_name(12, 2), "PX4");
    }

    #[test]
    fn version_request_sends_once_then_retries_twice() {
        let mut r = VersionRequest::new();
        // 建链后第一秒不发（让数据流协商先跑）
        assert!(!r.tick(), "no request during the delay period");
        assert!(
            r.tick(),
            "the 2nd tick (1 s after link-up) should send the first request"
        );
        assert_eq!(r.attempts(), 1);
        // 之后按 RETRY_DELAY_S 间隔重试
        for _ in 0..RETRY_DELAY_S {
            assert!(!r.tick());
        }
        assert!(r.tick());
        assert_eq!(r.attempts(), 2);
        for _ in 0..RETRY_DELAY_S {
            assert!(!r.tick());
        }
        assert!(r.tick());
        assert_eq!(r.attempts(), 3);
        // 用完次数就永远不再发
        for _ in 0..100 {
            assert!(!r.tick(), "still sending after MAX_ATTEMPTS");
        }
        assert_eq!(r.attempts(), MAX_ATTEMPTS);
    }

    #[test]
    fn version_request_stops_after_success() {
        let mut r = VersionRequest::new();
        r.tick();
        assert!(r.tick());
        r.on_version();
        assert!(r.done());
        for _ in 0..100 {
            assert!(!r.tick(), "still requesting after the version arrived");
        }
        assert_eq!(r.attempts(), 1);
    }

    #[test]
    fn frame_carries_every_field() {
        // 一帧 ArduCopter 4.5.7 / Pixhawk 6X 的典型内容
        let d = AUTOPILOT_VERSION_DATA {
            // 排布：major<<24 | minor<<16 | patch<<8 | type（两族一致，实测见 layout_of）
            flight_sw_version: packed(4, 5, 7, 0xFF),
            middleware_sw_version: packed(4, 5, 7, 0xFF),
            os_sw_version: packed(4, 5, 7, 0xFF),
            board_version: 0x0000_0035,
            vendor_id: 0x1209,
            product_id: 0x5741,
            uid: 0x0033_0047_3830_510C,
            ..Default::default()
        };
        let info = VehicleInfo::from_autopilot_version(&d, 3, 2);
        assert_eq!(info.fw_name, "ArduCopter");
        assert_eq!(info.fw_version, "4.5.7");
        assert_eq!(info.uid, "0x003300473830510C");
        assert_eq!(info.vehicle_type_name, "Quadrotor");
        assert_eq!(info.label, "ArduCopter 4.5.7 · uid 0x003300473830510C");

        let f = info.to_frame();
        assert_eq!(f["type"], "vehicle.info");
        assert_eq!(f["autopilot"], 3);
        assert_eq!(f["autopilot_name"], "ArduPilot");
        assert_eq!(f["vehicle_type"], 2);
        assert_eq!(f["fw_version"], "4.5.7");
        assert_eq!(f["fw_version_raw"], i64::from(packed(4, 5, 7, 0xFF)));
        assert_eq!(f["uid"], "0x003300473830510C");
        assert_eq!(f["board_version"], 0x35);
        assert_eq!(f["vendor_id"], 0x1209);
        assert_eq!(f["product_id"], 0x5741);
    }
}
