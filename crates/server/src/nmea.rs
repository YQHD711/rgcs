//! NMEA 0183 输出（对标 Mission Planner Ctrl-G / QGC 的 GPS 注入）。
//!
//! 把遥测快照里的本机 GPS 位置编成标准 NMEA 句子（GGA / RMC），经 UDP 发给
//! 外部设备（天线跟踪器、图传、第二地面站）。这里只做**纯生成与校验**，
//! 不含 socket / 定时器（那些在 `NmeaService` 里），因此能脱离飞控本机自测。
//!
//! ## 数据口径
//!
//! * 经纬度来自 `gps_lat/gps_lon`（字段 31/32，GPS_RAW_INT，度）优先，
//!   回落到 `lat/lon`（字段 7/8，GLOBAL_POSITION_INT，度）——前者是 GPS 接收机原值，
//!   后者是 EKF 融合值；天线跟踪要的是接收机位置，融合值只在没有 GPS_RAW_INT 时用。
//! * 高度用 `gps_alt`（字段 33，MSL）优先，回落 `alt_msl`（字段 9）。
//! * 时间用**本机 UTC 墙上时钟**：遥测快照没有 UTC 时间戳，飞控的 `time_boot_ms`
//!   也不是日历时间。MP 的 Ctrl-G 同样用地面站本机时钟打 NMEA 时间。
//!
//! ## 纪律
//!
//! * 坐标无效（fix<2 或经纬度为 0/超范围）时**不产出句子**，宁可不发也不发假坐标。
//! * 句子必须符合 NMEA 校验和规则（`*` 后两位十六进制 XOR），便于外部设备校验。
//! * 只生成 `$GPGGA` / `$GPRMC` 两种最通用的句子，不臆造 GSA/GSV 的卫星星空数据。

use std::time::{SystemTime, UNIX_EPOCH};
use tracing::warn;

/// 一行 NMEA 的最小输入：一组同一时刻的 GPS 观测量。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpsFix {
    /// 纬度（度，南为负）
    pub lat: f64,
    /// 经度（度，西为负）
    pub lon: f64,
    /// 海拔（米，MSL）
    pub alt_msl: f64,
    /// GPS_RAW_INT.fix_type：0 无 GPS / 1 无定位 / 2 2D / 3 3D / 4 DGPS / 5 RTK 浮点 / 6 RTK 固定
    pub fix_type: u8,
    /// 可见卫星数
    pub sats: u8,
    /// 地速（m/s）
    pub speed: f64,
    /// 地面航向（度，0..360）
    pub cog: f64,
}

/// UTC 墙上时钟拆分（时/分/秒/日/月/年，年为四位）。
///
/// 用 `SystemTime` 的 UNIX 秒自己算日历：不引 chrono/time 依赖，且纯函数可单测。
/// 算法是 Howard Hinnant 的 civil_from_days，1970-01-01 起算，历法与 UNIX 一致。
pub fn utc_parts(unix_secs: i64) -> (u32, u32, u32, u32, u32, i32) {
    let days = unix_secs.div_euclid(86_400);
    let sod = unix_secs.rem_euclid(86_400) as u32;
    let (hour, min, sec) = (sod / 3600, (sod % 3600) / 60, sod % 60);

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = mp + if mp < 10 { 3 } else { -9 }; // [1, 12]
    let year = y + if m <= 2 { 1 } else { 0 };
    (hour, min, sec, d as u32, m as u32, year as i32)
}

/// 十进制度 → NMEA 的 `ddmm.mmmm` + 半球字符。
///
/// NMEA 用「度分」而不是十进制度：37.5° → `3750.0000`。分的小数保留 4 位
/// （约 0.18 m 分辨率），与常见 GPS 模块输出一致。
pub fn deg_to_ddmm(value: f64, positive: char, negative: char) -> Option<(String, char)> {
    if !value.is_finite() {
        return None;
    }
    let hemi = if value >= 0.0 { positive } else { negative };
    let a = value.abs();
    let deg = a.trunc();
    let minutes = (a - deg) * 60.0;
    // 处理 59.99996' 进位到下一度，避免输出 "1259.9999" 这种非法分
    let (deg, minutes) = if minutes >= 60.0 - 1e-9 {
        (deg + 1.0, 0.0)
    } else {
        (deg, minutes)
    };
    if deg > 180.0 || minutes < 0.0 || minutes >= 60.0 {
        return None;
    }
    let width = if positive == 'N' { 2 } else { 3 };
    Some((
        format!("{:0width$}{:07.4}", deg as u32, minutes, width = width),
        hemi,
    ))
}

/// NMEA 校验和：`$` 之后到 `*` 之前所有字符的 XOR，大写两位十六进制。
pub fn checksum(body: &str) -> u8 {
    body.bytes().fold(0u8, |acc, b| acc ^ b)
}

/// 包装成完整句子：`$BODY*CS\r\n`。
pub fn sentence(body: &str) -> String {
    format!("${}*{:02X}\r\n", body, checksum(body))
}

/// 坐标是否可用于输出。
///
/// 拒绝 (0,0)（GPS 未定位时的默认值）、超范围和无效 fix；
/// 这样外部设备不会把一个"假的几内亚湾坐标"当成飞机位置去指向。
pub fn usable(fix: &GpsFix) -> bool {
    if fix.fix_type < 2 {
        return false;
    }
    let (lat, lon) = (fix.lat, fix.lon);
    if !lat.is_finite() || !lon.is_finite() {
        return false;
    }
    if lat.abs() > 90.0 || lon.abs() > 180.0 {
        return false;
    }
    // 0,0 视为未定位（真实飞机在几内亚湾的概率远低于 GPS 默认值）
    lat.abs() > 1e-6 || lon.abs() > 1e-6
}

/// GGA（Global Positioning System Fix Data）：位置、fix 质量、卫星数、高度。
///
/// 时间用传入的本机 UTC 秒；HDOP 用 `gps_eph` 近似不可靠，这里留空（NMEA 允许）。
pub fn gga(fix: &GpsFix, unix_secs: i64) -> Option<String> {
    if !usable(fix) {
        return None;
    }
    let (lat, ns) = deg_to_ddmm(fix.lat, 'N', 'S')?;
    let (lon, ew) = deg_to_ddmm(fix.lon, 'E', 'W')?;
    let (h, m, s, _, _, _) = utc_parts(unix_secs);
    let quality = match fix.fix_type {
        6 => 4, // RTK fixed → NMEA 4
        5 => 5, // RTK float  → NMEA 5
        4 => 2, // DGPS       → NMEA 2
        _ => 1, // 2D/3D      → NMEA 1
    };
    // $GPGGA,time,lat,NS,lon,EW,quality,sats,hdop,alt,M,geoid,M,age,station*CS
    let body = format!(
        "GPGGA,{h:02}{m:02}{s:02}.00,{lat},{ns},{lon},{ew},{quality},{:02},,{:.1},M,,M,,",
        fix.sats.min(99),
        fix.alt_msl
    );
    Some(sentence(&body))
}

/// RMC（Recommended Minimum Navigation Information）：位置、速度、航向、日期。
pub fn rmc(fix: &GpsFix, unix_secs: i64) -> Option<String> {
    if !usable(fix) {
        return None;
    }
    let (lat, ns) = deg_to_ddmm(fix.lat, 'N', 'S')?;
    let (lon, ew) = deg_to_ddmm(fix.lon, 'E', 'W')?;
    let (h, m, s, d, mo, y) = utc_parts(unix_secs);
    let status = if fix.fix_type >= 2 { 'A' } else { 'V' };
    let speed_kn = fix.speed.max(0.0) * 1.943_844_5; // m/s → knots
    let cog = fix.cog.rem_euclid(360.0);
    // $GPRMC,time,status,lat,NS,lon,EW,speed,cog,date,magvar,EW,mode*CS
    let body = format!(
        "GPRMC,{h:02}{m:02}{s:02}.00,{status},{lat},{ns},{lon},{ew},{speed_kn:.1},{cog:.1},{d:02}{mo:02}{:02},,,A",
        y.rem_euclid(100)
    );
    Some(sentence(&body))
}

/// 生成一次完整输出（GGA + RMC 两行）；无有效定位时返回空串（不推假数据）。
pub fn frame(fix: &GpsFix, unix_secs: i64) -> String {
    match (gga(fix, unix_secs), rmc(fix, unix_secs)) {
        (Some(a), Some(b)) => format!("{a}{b}"),
        _ => String::new(),
    }
}

/// 当前 UTC UNIX 秒（系统时钟倒退时不产生负数，交给 utc_parts 的 div_euclid 兜底）。
pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 后台服务：把遥测快照按 2 Hz（可配 1..10 Hz）编成 NMEA，经 UDP 发出。
// ---------------------------------------------------------------------------

/// 运行期状态（配置 + 最近发送情况）。一把 Mutex 同步保护，读写都很短。
#[derive(Debug)]
pub struct NmeaState {
    pub enabled: bool,
    /// UDP 目标（单播）。None = 没配目标，任务空转不发。
    pub target: Option<std::net::SocketAddr>,
    /// 输出频率（Hz），1..=10，默认 2
    pub rate_hz: u8,
    last_sent: Option<std::time::Instant>,
    last_error: Option<String>,
    sent_frames: u64,
}

impl Default for NmeaState {
    fn default() -> Self {
        Self {
            enabled: false,
            target: None,
            rate_hz: 2,
            last_sent: None,
            last_error: None,
            sent_frames: 0,
        }
    }
}

impl NmeaState {
    /// 生成 `nmea.state` 控制帧的 body（不含 type 字段）。
    pub fn status_json(&self) -> serde_json::Value {
        let age_ms = self.last_sent.map(|t| t.elapsed().as_millis());
        serde_json::json!({
            "enabled": self.enabled,
            "target": self.target.map(|a| a.to_string()),
            "rateHz": self.rate_hz,
            "sentFrames": self.sent_frames,
            "lastSentAgeMs": age_ms,
            "lastError": self.last_error,
        })
    }
}

/// 配置校验：把字符串目标解析成 SocketAddr，拒绝组播与非法端口。
pub fn parse_target(s: &str) -> Result<std::net::SocketAddr, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(i18n::tr!("be.srv_http.nmea.target_empty"));
    }
    let addr: std::net::SocketAddr = trimmed
        .parse()
        .map_err(|_| i18n::tr!("be.srv_http.nmea.target_invalid", "target" => trimmed))?;
    if addr.ip().is_multicast() || addr.ip().is_unspecified() {
        return Err(i18n::tr!(
            "be.srv_http.nmea.target_must_be_unicast",
            "target" => trimmed
        ));
    }
    if addr.port() == 0 {
        return Err(i18n::tr!("be.srv_http.nmea.target_port_zero"));
    }
    Ok(addr)
}

/// 从遥测聚合器抽一组同刻的 GPS 观测量；缺坐标时返回 None（不造假）。
pub fn fix_from_aggregator(ag: &telemetry::Aggregator) -> Option<GpsFix> {
    const ID_LAT: u16 = 7;
    const ID_LON: u16 = 8;
    const ID_ALT_MSL: u16 = 9;
    const ID_GPS_LAT: u16 = 31;
    const ID_GPS_LON: u16 = 32;
    const ID_GPS_ALT: u16 = 33;
    const ID_FIX: u16 = 27;
    const ID_SATS: u16 = 28;
    const ID_VEL: u16 = 34;
    const ID_COG: u16 = 35;

    let pick = |primary: u16, fallback: u16| -> f64 {
        if ag.is_valid(primary) {
            f64::from(ag.value(primary))
        } else if ag.is_valid(fallback) {
            f64::from(ag.value(fallback))
        } else {
            f64::NAN
        }
    };
    let fix = GpsFix {
        lat: pick(ID_GPS_LAT, ID_LAT),
        lon: pick(ID_GPS_LON, ID_LON),
        alt_msl: pick(ID_GPS_ALT, ID_ALT_MSL),
        fix_type: if ag.is_valid(ID_FIX) {
            ag.value(ID_FIX).clamp(0.0, 6.0) as u8
        } else {
            0
        },
        sats: if ag.is_valid(ID_SATS) {
            ag.value(ID_SATS).clamp(0.0, 99.0) as u8
        } else {
            0
        },
        speed: if ag.is_valid(ID_VEL) {
            f64::from(ag.value(ID_VEL).max(0.0))
        } else {
            0.0
        },
        cog: if ag.is_valid(ID_COG) {
            f64::from(ag.value(ID_COG))
        } else {
            0.0
        },
    };
    usable(&fix).then_some(fix)
}

/// 启动 NMEA 后台任务。
///
/// 用 100 ms 的固定 tick + 按 `rate_hz` 判断到点，而不是按 rate 重建 interval：
/// 这样前端改频率立即生效，且无需重启任务。只在 `enabled && target.is_some()`
/// 时构造并发送报文；没有有效定位时 `frame()` 返回空串，不推假坐标。
pub fn spawn_nmea_task(
    hub: std::sync::Arc<crate::hub::Hub>,
    state: std::sync::Arc<std::sync::Mutex<NmeaState>>,
) {
    tokio::spawn(async move {
        let socket = match tokio::net::UdpSocket::bind("0.0.0.0:0").await {
            Ok(s) => s,
            Err(e) => {
                let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                g.last_error = Some(i18n::tr!("be.srv_http.nmea.udp_bind_failed", "error" => e));
                warn!(error = %e, "NMEA output task failed to bind the UDP socket");
                return;
            }
        };
        let mut ticker = tokio::time::interval(std::time::Duration::from_millis(100));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await; // 跳过首帧，避免启动瞬间就发
        let mut last_send = std::time::Instant::now();

        loop {
            ticker.tick().await;
            let (enabled, target, rate_hz) = {
                let g = state.lock().unwrap_or_else(|e| e.into_inner());
                (g.enabled, g.target, g.rate_hz)
            };
            if !enabled || target.is_none() {
                continue;
            }
            let period = std::time::Duration::from_millis(1000 / u64::from(rate_hz.clamp(1, 10)));
            if last_send.elapsed() < period {
                continue;
            }
            last_send = std::time::Instant::now();

            let fix = hub.with_aggregator(fix_from_aggregator).await;
            let payload = match fix {
                Some(f) => frame(&f, now_unix_secs()),
                None => String::new(),
            };
            if payload.is_empty() {
                continue;
            }
            let target = target.unwrap();
            match tokio::time::timeout(
                std::time::Duration::from_millis(250),
                socket.send_to(payload.as_bytes(), target),
            )
            .await
            {
                Ok(Ok(_)) => {
                    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                    g.last_sent = Some(std::time::Instant::now());
                    g.sent_frames = g.sent_frames.saturating_add(1);
                    g.last_error = None;
                }
                Ok(Err(e)) => {
                    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                    g.last_error =
                        Some(i18n::tr!("be.srv_http.nmea.udp_send_failed", "error" => e));
                }
                Err(_) => {
                    let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
                    g.last_error = Some(i18n::tr!("be.srv_http.nmea.udp_send_timeout"));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix() -> GpsFix {
        GpsFix {
            lat: 37.123456,
            lon: -114.098765,
            alt_msl: 531.5,
            fix_type: 3,
            sats: 12,
            speed: 15.0,
            cog: 271.5,
        }
    }

    #[test]
    fn checksum_matches_reference() {
        // $GPGGA,... 的经典自测：对 "GPGGA" 的 XOR = 0x50 ^ 0x47 ^ 0x50 ^ 0x47 ^ 0x41 = 0x59?
        // 用逐字符手算校验实现本身：'G'^'P'^'G'^'G'^'A'
        let body = "GPGGA";
        let expect = b'G' ^ b'P' ^ b'G' ^ b'G' ^ b'A';
        assert_eq!(checksum(body), expect);
        let s = sentence(body);
        assert!(s.starts_with("$GPGGA*"));
        assert!(s.ends_with("\r\n"));
        let hex = &s[7..9];
        assert_eq!(u8::from_str_radix(hex, 16).unwrap(), expect);
    }

    #[test]
    fn deg_to_ddmm_and_hemisphere() {
        let (lat, ns) = deg_to_ddmm(37.123456, 'N', 'S').unwrap();
        assert_eq!((lat.as_str(), ns), ("3707.4074", 'N'));
        let (lon, ew) = deg_to_ddmm(-114.098765, 'E', 'W').unwrap();
        assert_eq!((lon.as_str(), ew), ("11405.9259", 'W'));
        // 南纬 / 东经
        let (lat, ns) = deg_to_ddmm(-22.5, 'N', 'S').unwrap();
        assert_eq!((lat.as_str(), ns), ("2230.0000", 'S'));
        let (lon, ew) = deg_to_ddmm(151.25, 'E', 'W').unwrap();
        assert_eq!((lon.as_str(), ew), ("15115.0000", 'E'));
    }

    #[test]
    fn deg_to_ddmm_rejects_invalid() {
        assert!(deg_to_ddmm(f64::NAN, 'N', 'S').is_none());
        assert!(deg_to_ddmm(f64::INFINITY, 'N', 'S').is_none());
    }

    #[test]
    fn utc_parts_matches_known_dates() {
        // 1970-01-01 00:00:00 UTC
        assert_eq!(utc_parts(0), (0, 0, 0, 1, 1, 1970));
        // 2026-12-21 07:33:02 UTC（北京时间 15:33）
        assert_eq!(utc_parts(1_797_838_382), (7, 33, 2, 21, 12, 2026));
        // 2024-02-29（闰日）
        assert_eq!(utc_parts(1_709_164_800), (0, 0, 0, 29, 2, 2024));
    }

    #[test]
    fn gga_contains_expected_fields() {
        let s = gga(&fix(), utc_parts(0).0 as i64).unwrap();
        assert!(s.starts_with("$GPGGA,"));
        assert!(s.contains(",3707.4074,N,11405.9259,W,1,12,"));
        assert!(s.contains(",531.5,M,,M,,"));
        // 校验和必须能被反算出来
        let body = &s[1..s.find('*').unwrap()];
        let cs = u8::from_str_radix(&s[s.find('*').unwrap() + 1..s.len() - 2], 16).unwrap();
        assert_eq!(cs, checksum(body));
    }

    #[test]
    fn rmc_contains_expected_fields() {
        let s = rmc(&fix(), 0).unwrap();
        assert!(s.starts_with("$GPRMC,"));
        assert!(s.contains(",A,3707.4074,N,11405.9259,W,"));
        // 15 m/s ≈ 29.2 knots；末段是 mode A + 校验和
        assert!(s.contains(",29.2,271.5,010170,"));
        assert!(s.contains(",A*"));
        let body = &s[1..s.find('*').unwrap()];
        let cs = u8::from_str_radix(&s[s.find('*').unwrap() + 1..s.len() - 2], 16).unwrap();
        assert_eq!(cs, checksum(body));
    }

    #[test]
    fn no_fix_or_zero_coord_emits_nothing() {
        let mut f = fix();
        f.fix_type = 1;
        assert_eq!(frame(&f, 0), "");
        f.fix_type = 3;
        f.lat = 0.0;
        f.lon = 0.0;
        assert_eq!(frame(&f, 0), "");
        f.lat = 91.0;
        assert_eq!(frame(&f, 0), "");
    }

    #[test]
    fn rtk_quality_mapping() {
        let mut f = fix();
        f.fix_type = 6;
        assert!(gga(&f, 0).unwrap().contains(",4,12,"));
        f.fix_type = 5;
        assert!(gga(&f, 0).unwrap().contains(",5,12,"));
        f.fix_type = 4;
        assert!(gga(&f, 0).unwrap().contains(",2,12,"));
    }

    #[test]
    fn frame_is_two_lines() {
        let f = frame(&fix(), 0);
        assert_eq!(f.lines().count(), 2);
        assert!(f.lines().all(|l| l.starts_with("$GP")));
    }

    #[test]
    fn parse_target_rejects_multicast_and_zero_port() {
        let a = parse_target("127.0.0.1:14560").unwrap();
        assert_eq!(a.to_string(), "127.0.0.1:14560");
        assert!(parse_target("224.0.0.1:14560").is_err());
        assert!(parse_target("127.0.0.1:0").is_err());
        assert!(parse_target("not-an-address").is_err());
        assert!(parse_target("   ").is_err());
    }
}
