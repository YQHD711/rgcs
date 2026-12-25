//! RTP（RFC 3550 §5.1）固定头解析。
//!
//! 只做解析：不验证 SSRC 归属、不处理 RTCP、不解释 payload。

/// 一个解析后的 RTP 包（payload 已去掉 CSRC、扩展头与 padding）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtpPacket<'a> {
    /// marker 位：H.264 里表示「这是访问单元的最后一个 RTP 包」。
    pub marker: bool,
    /// 7 bit payload type。
    pub payload_type: u8,
    /// 16 bit 序列号（用于丢包/乱序检测）。
    pub seq: u16,
    /// 32 bit 时间戳（H.264 为 90 kHz 时钟）。
    pub timestamp: u32,
    pub ssrc: u32,
    /// 去掉固定头、CSRC 列表、扩展头与 padding 之后的载荷。
    pub payload: &'a [u8],
    /// 末尾 padding 的字节数（含最后一个计数字节），无 padding 时为 0。
    pub padding_len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RtpError {
    /// 不足 12 字节固定头。
    TooShort,
    /// version 字段不是 2。
    BadVersion(u8),
    /// padding 位为 1，但最后一个字节不是合法计数（0 或超出载荷范围）。
    BadPadding,
    /// 扩展头声明长度超出包长度。
    BadExtension,
}

impl std::fmt::Display for RtpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RtpError::TooShort => {
                write!(f, "{}", i18n::tr!("be.mission_misc.rtp.too_short"))
            }
            RtpError::BadVersion(v) => {
                write!(
                    f,
                    "{}",
                    i18n::tr!("be.mission_misc.rtp.bad_version", "v" => v)
                )
            }
            RtpError::BadPadding => {
                write!(f, "{}", i18n::tr!("be.mission_misc.rtp.bad_padding"))
            }
            RtpError::BadExtension => {
                write!(f, "{}", i18n::tr!("be.mission_misc.rtp.bad_extension"))
            }
        }
    }
}

impl std::error::Error for RtpError {}

/// 解析一个 RTP 包。`buf` 必须恰好是一个 RTP 包（不含 TCP interleaved 头）。
pub fn parse_rtp(buf: &[u8]) -> Result<RtpPacket<'_>, RtpError> {
    if buf.len() < 12 {
        return Err(RtpError::TooShort);
    }
    let b0 = buf[0];
    let version = b0 >> 6;
    if version != 2 {
        return Err(RtpError::BadVersion(version));
    }
    let padding = b0 & 0x20 != 0;
    let extension = b0 & 0x10 != 0;
    let csrc_count = (b0 & 0x0f) as usize;
    let b1 = buf[1];
    let marker = b1 & 0x80 != 0;
    let payload_type = b1 & 0x7f;
    let seq = u16::from_be_bytes([buf[2], buf[3]]);
    let timestamp = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let ssrc = u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]);
    let mut off = 12 + csrc_count * 4;
    if buf.len() < off {
        return Err(RtpError::TooShort);
    }
    if extension {
        if buf.len() < off + 4 {
            return Err(RtpError::TooShort);
        }
        let words = u16::from_be_bytes([buf[off + 2], buf[off + 3]]) as usize;
        off += 4 + words * 4;
        if buf.len() < off {
            return Err(RtpError::BadExtension);
        }
    }
    let mut end = buf.len();
    let mut padding_len = 0;
    if padding {
        let n = buf[buf.len() - 1] as usize;
        if n == 0 || off + n > end {
            return Err(RtpError::BadPadding);
        }
        end -= n;
        padding_len = n;
    }
    Ok(RtpPacket {
        marker,
        payload_type,
        seq,
        timestamp,
        ssrc,
        payload: &buf[off..end],
        padding_len,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一个最小 RTP 包：V=2，PT=96，seq/ts 指定。
    fn rtp(seq: u16, ts: u32, marker: bool, payload: &[u8]) -> Vec<u8> {
        let mut v = vec![0x80, 96 | if marker { 0x80 } else { 0 }];
        v.extend_from_slice(&seq.to_be_bytes());
        v.extend_from_slice(&ts.to_be_bytes());
        v.extend_from_slice(&0x1122_3344u32.to_be_bytes());
        v.extend_from_slice(payload);
        v
    }

    #[test]
    fn parses_minimal_header() {
        let raw = rtp(0x1234, 0xDEAD_BEEF, true, &[0x65, 1, 2, 3]);
        let p = parse_rtp(&raw).unwrap();
        assert_eq!(p.payload_type, 96);
        assert!(p.marker);
        assert_eq!(p.seq, 0x1234);
        assert_eq!(p.timestamp, 0xDEAD_BEEF);
        assert_eq!(p.ssrc, 0x1122_3344);
        assert_eq!(p.payload, &[0x65, 1, 2, 3]);
        assert_eq!(p.padding_len, 0);
    }

    #[test]
    fn marker_and_payload_type_share_second_byte() {
        let raw = rtp(1, 1, true, &[9]);
        let p = parse_rtp(&raw).unwrap();
        assert!(p.marker);
        assert_eq!(
            p.payload_type, 96,
            "the marker bit must not leak into payload type"
        );
        let raw = rtp(1, 1, false, &[9]);
        let p = parse_rtp(&raw).unwrap();
        assert!(!p.marker);
        assert_eq!(p.payload_type, 96);
    }

    #[test]
    fn skips_csrc_list() {
        let mut raw = vec![0x82, 96, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3];
        raw.extend_from_slice(&[0xAA; 8]); // 两个 CSRC
        raw.extend_from_slice(&[0x65, 0xAB]);
        let p = parse_rtp(&raw).unwrap();
        assert_eq!(p.payload, &[0x65, 0xAB]);
        // 声明了 CSRC 但长度不够
        let short = vec![0x82, 96, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0xAA];
        assert_eq!(parse_rtp(&short), Err(RtpError::TooShort));
    }

    #[test]
    fn skips_extension_header() {
        // X=1，无 CSRC
        let mut raw = vec![0x90, 96, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3];
        raw.extend_from_slice(&[0xBE, 0xDE, 0x00, 0x01]); // profile + 1 word
        raw.extend_from_slice(&[1, 2, 3, 4]); // 扩展内容
        raw.extend_from_slice(&[0x41, 0x99]);
        let p = parse_rtp(&raw).unwrap();
        assert_eq!(p.payload, &[0x41, 0x99]);
        // 扩展长度超出包长
        let mut bad = vec![0x90, 96, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3];
        bad.extend_from_slice(&[0xBE, 0xDE, 0x00, 0x05]);
        bad.extend_from_slice(&[0; 4]);
        assert_eq!(parse_rtp(&bad), Err(RtpError::BadExtension));
        // 扩展头都放不下
        let mut bad2 = vec![0x90, 96, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3];
        bad2.extend_from_slice(&[0xBE, 0xDE]);
        assert_eq!(parse_rtp(&bad2), Err(RtpError::TooShort));
    }

    #[test]
    fn strips_padding() {
        // P=1：载荷 4 字节后跟 3 字节 padding，最后一字节 = 3
        let raw = vec![
            0xA0, 96, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0x41, 0x42, 0x43, 0x44, 0, 0, 3,
        ];
        let p = parse_rtp(&raw).unwrap();
        assert_eq!(p.payload, &[0x41, 0x42, 0x43, 0x44]);
        assert_eq!(p.padding_len, 3);
        // 计数为 0 非法
        let raw = vec![0xA0, 96, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0x41, 0];
        assert_eq!(parse_rtp(&raw), Err(RtpError::BadPadding));
        // 计数超过载荷实际长度
        let raw = vec![0xA0, 96, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0x41, 9];
        assert_eq!(parse_rtp(&raw), Err(RtpError::BadPadding));
    }

    #[test]
    fn rejects_short_and_wrong_version() {
        assert_eq!(parse_rtp(&[]), Err(RtpError::TooShort));
        assert_eq!(parse_rtp(&[0x80; 11]), Err(RtpError::TooShort));
        let mut raw = rtp(1, 1, false, &[]);
        raw[0] = 0x40; // version 1
        assert_eq!(parse_rtp(&raw), Err(RtpError::BadVersion(1)));
        raw[0] = 0x00;
        assert_eq!(parse_rtp(&raw), Err(RtpError::BadVersion(0)));
    }

    #[test]
    fn zero_length_payload_is_valid() {
        let raw = rtp(7, 8, false, &[]);
        let p = parse_rtp(&raw).unwrap();
        assert!(p.payload.is_empty());
    }
}
