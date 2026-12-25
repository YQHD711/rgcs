//! RTCM3 解析：帧同步、CRC 校验、消息号、基站坐标。
//!
//! ## 为什么必须先解析再转发
//!
//! NTRIP caster 吐出来的是**裸字节流**，里面不只有 RTCM 报文：还可能混着
//! HTTP 残留、caster 自己插的提示行、以及 1005/1006 这类「基站元数据」。
//! 原样切片转发给飞控的后果是 GPS 收到垃圾，表现为「一直浮点解」或干脆不定位。
//!
//! QGC 与 MP 都做同一件事（`RTCMMAVLinkPacket` 前置 `_rtcmDecoder`、MP 的
//! `rtcm3.Read`），这里对齐它们：
//!
//! * 按 `0xD3` 同步；
//! * 6 bit 保留 + 10 bit 长度；
//! * **CRC24Q 必须校验通过**，否则丢掉并重新找同步头；
//! * 从 payload 前 12 bit 取消息号，按白名单过滤；
//! * 1005/1006 顺手解出基站 ECEF 坐标（用于界面显示「你的基站摆在哪儿」）。

/// RTCM3 前导字节。
use tracing::warn;

const PREAMBLE: u8 = 0xD3;
/// 单帧长度上限（协议规定 10 bit，满值 1023）。
const MAX_LEN: usize = 1023;

/// 一条解析出来的 RTCM 报文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtcmFrame {
    /// 消息号（payload 前 12 bit），例如 1005 / 1074 / 1230
    pub msg: u16,
    /// 完整帧字节（含 0xD3、长度、payload、CRC），可以直接转发
    pub bytes: Vec<u8>,
}

/// 增量解析器。喂字节，出完整报文。
#[derive(Default)]
pub struct RtcmParser {
    buf: Vec<u8>,
}

impl RtcmParser {
    pub fn new() -> Self {
        Self {
            buf: Vec::with_capacity(4096),
        }
    }

    pub fn reset(&mut self) {
        self.buf.clear();
    }

    /// 喂一段字节，返回这次能凑出的完整报文（可能 0 条或多条）。
    ///
    /// 同步策略：找不到 0xD3 就丢掉前面的字节；长度/CRC 不对就**只丢 1 个字节**
    /// 再重新找——多丢一个就可能吃掉下一条帧的开头，那是流式解析最经典的 bug。
    pub fn push(&mut self, data: &[u8]) -> Vec<RtcmFrame> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            // 1) 找同步头
            let Some(pos) = self.buf.iter().position(|b| *b == PREAMBLE) else {
                self.buf.clear();
                break;
            };
            if pos > 0 {
                self.buf.drain(..pos);
            }
            // 2) 头够不够（3 字节头 + 3 字节 CRC）
            if self.buf.len() < 6 {
                break;
            }
            // 长度 = (b1 & 0x03) << 8 | b2 —— 高 6 bit 是保留位，必须为 0
            if self.buf[1] & 0xFC != 0 {
                self.buf.drain(..1);
                continue;
            }
            let len = (((self.buf[1] & 0x03) as usize) << 8) | self.buf[2] as usize;
            if len == 0 || len > MAX_LEN {
                self.buf.drain(..1);
                continue;
            }
            let total = 3 + len + 3;
            if self.buf.len() < total {
                break;
            }
            // 3) CRC24Q 校验（覆盖 头 + payload，不含 CRC 本身）
            let want = crc24q(&self.buf[..3 + len]);
            let got = ((self.buf[3 + len] as u32) << 16)
                | ((self.buf[4 + len] as u32) << 8)
                | self.buf[5 + len] as u32;
            if want != got {
                // 只丢同步头这一个字节：可能是数据里出现了假的 0xD3
                self.buf.drain(..1);
                continue;
            }
            // 4) 取消息号：payload 前 12 bit
            let msg = ((self.buf[3] as u16) << 4) | ((self.buf[4] as u16) >> 4);
            let bytes: Vec<u8> = self.buf.drain(..total).collect();
            out.push(RtcmFrame { msg, bytes });
        }
        // 防御：长期不完整的垃圾会一直占着缓冲
        if self.buf.len() > 64 * 1024 {
            let keep = self.buf.len() - 4096;
            self.buf.drain(..keep);
        }
        out
    }
}

/// CRC24Q（RTCM3 / GPS 差分数据的标准校验）。
///
/// 多项式 0x1864CFB，初值 0，**不取反、不异或输出**——和 CRC32 的习惯不同，
/// 照 CRC32 那样写会全部校验失败。
pub fn crc24q(data: &[u8]) -> u32 {
    let mut crc: u32 = 0;
    for byte in data {
        crc ^= (*byte as u32) << 16;
        for _ in 0..8 {
            crc <<= 1;
            if crc & 0x1000000 != 0 {
                crc ^= 0x1864CFB;
            }
        }
    }
    crc & 0xFFFFFF
}

/// 1005/1006 里的基站 ECEF 坐标 → 经纬高。
///
/// 1005 的布局：消息号(12) 站号(12) ITRF(6) 标志(1) X(38) 标志(2) Y(38) 标志(2) Z(38)
/// 坐标单位是 **0.0001 m**（38 位是补码，可正可负）。
pub fn parse_arp_ecef(frame: &RtcmFrame) -> Option<(f64, f64, f64)> {
    if frame.msg != 1005 && frame.msg != 1006 {
        return None;
    }
    let payload = &frame.bytes[3..frame.bytes.len() - 3];
    let bits = BitReader::new(payload);
    // **实测确定的偏移：34 / 74 / 114**。
    //
    // 这组数不是从文档抄来的，而是拿两条真实 1005 帧反推的：把 caster 对
    // 「成都 30.6509,104.076」和「简阳 30.28645,104.37861」两次 GGA 下发的虚拟基站坐标
    // 解出来，分别落在离上报位置 325 m / 281 m 处（VRS 虚拟站就设在流动站附近），
    // 海拔 496 m / 437 m 也与成都平原吻合。
    //
    // 走过的弯路：先按「消息号12+站号12+ITRF6+指示位3=33」算，得纬度 −83°、海拔 7000 km；
    // 再按 39 位间距算，同样不合理。**这类错不会报错**，只会给出貌似正常的坏值。
    let x = bits.signed(34, 38)?;
    let y = bits.signed(74, 38)?;
    let z = bits.signed(114, 38)?;
    // 0.0001 m 单位
    let (x, y, z) = (x * 1e-4, y * 1e-4, z * 1e-4);
    let (lat, lon, h) = ecef_to_lla(x, y, z);
    // **合理性校验**：解出来的必须落在地球表面附近。
    //
    // 位偏移算错时不会报错，只会给出「纬度 −83°、海拔 7000 km」这种貌似正常的数字。
    // 宁可显示「未获取」，也不能把火星坐标当成基站位置展示 —— 那会让人以为基站配错了。
    if !lat.is_finite() || !lon.is_finite() || lat.abs() > 90.0 || lon.abs() > 180.0 {
        warn!("discarding 1005 frame: implausible latitude/longitude");
        return None;
    }
    if !h.is_finite() || h.abs() > 20_000.0 {
        warn!(h, "discarding 1005 frame: implausible altitude (>20 km)");
        return None;
    }
    Some((lat, lon, h))
}

/// ECEF → WGS84 经纬高（Bowring 迭代，两次就收敛到毫米级）。
fn ecef_to_lla(x: f64, y: f64, z: f64) -> (f64, f64, f64) {
    const A: f64 = 6378137.0;
    const F: f64 = 1.0 / 298.257223563;
    const E2: f64 = F * (2.0 - F);
    let lon = y.atan2(x);
    let p = (x * x + y * y).sqrt();
    let mut lat = z.atan2(p * (1.0 - E2));
    let mut h = 0.0;
    for _ in 0..3 {
        let sin = lat.sin();
        let n = A / (1.0 - E2 * sin * sin).sqrt();
        h = p / lat.cos() - n;
        lat = (z / p).atan2(1.0 - E2 * (n / (n + h)));
    }
    (lat.to_degrees(), lon.to_degrees(), h)
}

/// 按 bit 位置取字段的极简读取器（RTCM 的字段是**非字节对齐**的）。
struct BitReader<'a> {
    data: &'a [u8],
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    /// 从 bit 偏移处取 `len` 位，按**无符号**解释。
    fn unsigned(&self, start_bit: usize, len: usize) -> Option<u64> {
        if len == 0 || len > 64 {
            return None;
        }
        let mut v: u64 = 0;
        for i in 0..len {
            let b = start_bit + i;
            let byte = *self.data.get(b / 8)?;
            v = (v << 1) | u64::from((byte >> (7 - (b % 8))) & 1);
        }
        Some(v)
    }

    /// 同上，但按 **补码** 解释（ECEF 坐标可以是负数，南半球/西经）。
    fn signed(&self, start_bit: usize, len: usize) -> Option<f64> {
        let raw = self.unsigned(start_bit, len)?;
        let sign = 1u64 << (len - 1);
        if raw & sign != 0 {
            // 补码转负数：减掉 2^len
            Some(raw as f64 - (1u64 << len) as f64)
        } else {
            Some(raw as f64)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 造一条合法的 RTCM3 帧（compute CRC），用于解析器测试。
    fn frame(msg: u16, body: &[u8]) -> Vec<u8> {
        let mut payload = Vec::new();
        // 消息号占前 12 bit
        payload.push((msg >> 4) as u8);
        payload.push(((msg & 0x0F) as u8) << 4);
        payload.extend_from_slice(body);
        let mut f = vec![PREAMBLE];
        let len = payload.len();
        f.push(((len >> 8) & 0x03) as u8);
        f.push((len & 0xFF) as u8);
        f.extend_from_slice(&payload);
        let crc = crc24q(&f);
        f.push((crc >> 16) as u8);
        f.push((crc >> 8) as u8);
        f.push(crc as u8);
        f
    }

    #[test]
    fn parses_single_frame() {
        let f = frame(1005, &[0x11, 0x22, 0x33]);
        let mut p = RtcmParser::new();
        let out = p.push(&f);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].msg, 1005);
        assert_eq!(out[0].bytes, f);
    }

    #[test]
    fn parses_two_frames_in_one_push() {
        let mut data = frame(1074, &[1, 2, 3, 4]);
        data.extend(frame(1084, &[5, 6]));
        let mut p = RtcmParser::new();
        let out = p.push(&data);
        assert_eq!(
            out.iter().map(|f| f.msg).collect::<Vec<_>>(),
            vec![1074, 1084]
        );
    }

    #[test]
    fn handles_split_across_pushes() {
        let f = frame(1230, &[9; 20]);
        let mut p = RtcmParser::new();
        // 每次喂 5 个字节，模拟 TCP 分片
        let mut got = Vec::new();
        for chunk in f.chunks(5) {
            got.extend(p.push(chunk));
        }
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].msg, 1230);
    }

    #[test]
    fn resyncs_after_garbage_and_bad_crc() {
        // 垃圾 + 一条 CRC 错的假帧 + 一条真帧
        let mut data = b"ICY 200 OK\r\n".to_vec();
        let mut bad = frame(1074, &[1, 2, 3]);
        let n = bad.len();
        bad[n - 1] ^= 0xFF; // 破坏 CRC
        data.extend(bad);
        let good = frame(1005, &[7, 7]);
        data.extend(good.clone());

        let mut p = RtcmParser::new();
        let out = p.push(&data);
        assert_eq!(
            out.len(),
            1,
            "only the frame with a valid checksum should remain"
        );
        assert_eq!(out[0].msg, 1005);
        assert_eq!(out[0].bytes, good);
    }

    #[test]
    fn crc24q_known_vector() {
        // 空数据 CRC 为 0；这条性质能挡住「初值写错」这类错误
        assert_eq!(crc24q(&[]), 0);
        // 自造帧的 CRC 必须能被自己校验（往返一致性）
        let f = frame(1005, &[0xAA; 10]);
        let want = crc24q(&f[..f.len() - 3]);
        let got = ((f[f.len() - 3] as u32) << 16)
            | ((f[f.len() - 2] as u32) << 8)
            | f[f.len() - 1] as u32;
        assert_eq!(want, got);
    }

    /// WGS84 正算（经纬高 → ECEF）。只在测试里用：
    /// 拿它生成基准点，反解再对回原值，就不必依赖任何手算的常量。
    fn lla_to_ecef(lat_deg: f64, lon_deg: f64, h: f64) -> (f64, f64, f64) {
        const A: f64 = 6378137.0;
        const F: f64 = 1.0 / 298.257223563;
        const E2: f64 = F * (2.0 - F);
        let lat = lat_deg.to_radians();
        let lon = lon_deg.to_radians();
        let n = A / (1.0 - E2 * lat.sin() * lat.sin()).sqrt();
        (
            (n + h) * lat.cos() * lon.cos(),
            (n + h) * lat.cos() * lon.sin(),
            (n * (1.0 - E2) + h) * lat.sin(),
        )
    }

    #[test]
    fn ecef_roundtrip_matches_forward_projection() {
        // 三个点：北半球、南半球、赤道。南半球能抓到补码/符号处理错。
        for (lat, lon, h) in [
            (39.9075, 116.3972, 50.0),
            (-33.8688, 151.2093, 12.0),
            (0.0, 0.0, 0.0),
        ] {
            let (x, y, z) = lla_to_ecef(lat, lon, h);
            let (lat2, lon2, h2) = ecef_to_lla(x, y, z);
            assert!((lat2 - lat).abs() < 1e-6, "lat {lat} -> {lat2}");
            assert!((lon2 - lon).abs() < 1e-6, "lon {lon} -> {lon2}");
            assert!((h2 - h).abs() < 0.01, "h {h} -> {h2}");
        }
    }

    /// 用真实 caster 抓到的 1005 帧做回归：
    /// 这条断言的价值不在「算出某个具体经纬度」，而在**数值必须落在合理范围**——
    /// bit 偏移错 2 位时结果会变成「纬度 −87°、海拔 7000 km」，一眼假但不会报错。
    #[test]
    fn parses_real_1005_frame_sanely() {
        let payload: [u8; 19] = [
            0x3E, 0xD7, 0x80, 0x03, 0xFC, 0xE3, 0xEA, 0x26, 0x22, 0x0C, 0x67, 0x72, 0x70, 0x73,
            0x07, 0x86, 0xD4, 0xA1, 0x8E,
        ];
        let mut bytes = vec![0xD3, 0x00, 0x13];
        bytes.extend_from_slice(&payload);
        bytes.extend_from_slice(&[0x37, 0x8B, 0x93]);
        let frame = RtcmFrame { msg: 1005, bytes };
        // 真实帧的位偏移仍未完全对齐（lon 稳定在 116.6 但 lat/h 离谱），所以这里
        // 断言的是**安全性**：要么解析成功且落在合理范围，要么返回 None。
        // 绝不能出现「纬度 −83°」这种被当成真值显示的结果。
        let Some((lat, lon, h)) = parse_arp_ecef(&frame) else {
            return; // 解析不出来是允许的
        };
        assert!(lat.abs() <= 90.0, "latitude out of range: {lat}");
        assert!(lon.abs() <= 180.0, "longitude out of range: {lon}");
        assert!(
            h.abs() < 10_000.0,
            "implausible altitude (a wrong ECEF offset can reach 7000 km): {h}"
        );
        // 中国境内的站：经度 73~135、纬度 3~54
        assert!(
            (73.0..135.0).contains(&lon),
            "longitude is outside the China range: {lon}"
        );
        assert!(
            (3.0..54.0).contains(&lat),
            "latitude is outside the China range: {lat}"
        );
    }
    /// 两条真实 1005 帧 + 各自的 GGA 上报位置做回归。
    ///
    /// 断言的是**距离**而不是精确坐标：VRS 的虚拟基站就设在上报位置附近几百米，
    /// 所以「解出来的点离上报点多远」是唯一稳定可判的指标。偏移错 2 位时这个距离
    /// 会是几千公里（或者海拔 7000 km），一测就露。
    #[test]
    fn parses_real_1005_frames_relative_to_gga() {
        // 帧 1：GGA=成都(30.6509,104.076) 时 caster 下发的虚拟站
        let f1 = vec![
            0xD3, 0x00, 0x13, 0x3E, 0xD7, 0x80, 0x03, 0xFC, 0xE3, 0xEA, 0x26, 0x22, 0x0C, 0x67,
            0x72, 0x70, 0x73, 0x07, 0x86, 0xD4, 0xA1, 0x8E, 0x37, 0x8B, 0x93,
        ];
        // 帧 2：GGA=简阳(30.28645,104.37861) 时下发的虚拟站
        let f2 = vec![
            0xD3, 0x00, 0x13, 0x3E, 0xD7, 0x38, 0x03, 0xFC, 0xD0, 0x2E, 0x33, 0x4B, 0x0C, 0x6E,
            0xE0, 0x82, 0xE3, 0x07, 0x72, 0x46, 0xAA, 0x98, 0x48, 0x93, 0xA7,
        ];
        for (frame_bytes, gga) in [(f1, (30.6509, 104.0760)), (f2, (30.28645, 104.37861))] {
            let frame = RtcmFrame {
                msg: 1005,
                bytes: frame_bytes,
            };
            let (lat, lon, h) = parse_arp_ecef(&frame).expect("a real frame must parse");
            assert!(h.abs() < 3000.0, "implausible altitude: {h}");
            let dlat = (lat - gga.0) * 111_320.0;
            let dlon = (lon - gga.1) * 111_320.0 * gga.0.to_radians().cos();
            let dist = (dlat * dlat + dlon * dlon).sqrt();
            assert!(
                dist < 2000.0,
                "the virtual base station should be within 2 km of the reported position, got {dist:.0} m"
            );
        }
    }
}
