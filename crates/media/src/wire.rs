//! `/video/ws` 的二进制帧：16 字节头 + 载荷（见 `proto/video.md`）。
//!
//! ```text
//! [0..2]  magic 'D','V'
//! [2]     version = 1
//! [3]     kind: 1 = config（视频）, 2 = frame（视频）, 3 = audio（G.711）
//! [4]     flags: frame 时 bit0 = keyframe；audio 时 bit0 = 0 表示 PCMU / 1 表示 PCMA；
//!                其余位保留为 0（config 恒为 0）
//! [5..8]  reserved = 0
//! [8..16] timestamp_us: u64 little-endian（config 为 0；audio 为 8 kHz RTP 时间戳换算的微秒）
//! ```
//!
//! config 载荷：`u16 LE codec_len + codec(UTF-8/ASCII) + u16 LE desc_len + description(avcC/hvcC)`。
//! frame 载荷：AVCC 访问单元（每个 NAL 前 4 字节大端长度）。
//! audio 载荷：G.711 编码字节流（每个字节一个 8 kHz 采样）。

pub const MAGIC: [u8; 2] = *b"DV";
pub const VERSION: u8 = 1;
pub const HEADER_LEN: usize = 16;
pub const KIND_CONFIG: u8 = 1;
pub const KIND_FRAME: u8 = 2;
pub const KIND_AUDIO: u8 = 3;
pub const FLAG_KEYFRAME: u8 = 0x01;
/// audio flags bit0 = 1 表示 PCMA（A-law）；0 表示 PCMU（μ-law）。
pub const FLAG_AUDIO_PCMA: u8 = 0x01;

/// 8 kHz RTP 时间戳 → 微秒（四舍五入）。
pub fn audio_timestamp_to_us(timestamp: u32) -> u64 {
    // ts / 8000 s = ts * 1000000 / 8000 us = ts * 125 us
    (timestamp as u64) * 125
}

/// 解析后的 16 字节头。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub kind: u8,
    pub flags: u8,
    pub timestamp_us: u64,
}

impl Header {
    pub fn is_keyframe(&self) -> bool {
        self.kind == KIND_FRAME && (self.flags & FLAG_KEYFRAME) != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    TooShort,
    BadMagic,
    BadVersion(u8),
    BadKind(u8),
    /// 长度字段与缓冲区不匹配（或超出 u16/u32 可表示范围）。
    BadLength,
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WireError::TooShort => {
                write!(f, "{}", i18n::tr!("be.mission_misc.wire.too_short"))
            }
            WireError::BadMagic => {
                write!(f, "{}", i18n::tr!("be.mission_misc.wire.bad_magic"))
            }
            WireError::BadVersion(v) => {
                write!(
                    f,
                    "{}",
                    i18n::tr!("be.mission_misc.wire.bad_version", "v" => v)
                )
            }
            WireError::BadKind(k) => {
                write!(
                    f,
                    "{}",
                    i18n::tr!("be.mission_misc.wire.bad_kind", "k" => k)
                )
            }
            WireError::BadLength => {
                write!(f, "{}", i18n::tr!("be.mission_misc.wire.bad_length"))
            }
        }
    }
}

impl std::error::Error for WireError {}

/// 写 16 字节头。
pub fn encode_header(kind: u8, flags: u8, timestamp_us: u64) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[0] = MAGIC[0];
    h[1] = MAGIC[1];
    h[2] = VERSION;
    h[3] = kind;
    h[4] = flags;
    // [5..8] 保持 0
    h[8..16].copy_from_slice(&timestamp_us.to_le_bytes());
    h
}

/// 编码一帧 config。`codec` 如 `avc1.42E01F`，`description` 为 avcC 字节。
pub fn encode_config(codec: &str, description: &[u8]) -> Result<Vec<u8>, WireError> {
    if codec.is_empty() || codec.len() > u16::MAX as usize || description.len() > u16::MAX as usize
    {
        return Err(WireError::BadLength);
    }
    let mut v = Vec::with_capacity(HEADER_LEN + 4 + codec.len() + description.len());
    v.extend_from_slice(&encode_header(KIND_CONFIG, 0, 0));
    v.extend_from_slice(&(codec.len() as u16).to_le_bytes());
    v.extend_from_slice(codec.as_bytes());
    v.extend_from_slice(&(description.len() as u16).to_le_bytes());
    v.extend_from_slice(description);
    Ok(v)
}

/// 编码一帧 frame。`avcc` 是已经带好 4 字节长度前缀的访问单元载荷。
pub fn encode_frame(timestamp_us: u64, keyframe: bool, avcc: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(HEADER_LEN + avcc.len());
    let flags = if keyframe { FLAG_KEYFRAME } else { 0 };
    v.extend_from_slice(&encode_header(KIND_FRAME, flags, timestamp_us));
    v.extend_from_slice(avcc);
    v
}

/// 编码一帧 audio。`payload` 是 G.711 编码字节流（PCMU 或 PCMA）。
pub fn encode_audio(timestamp_us: u64, pcma: bool, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(HEADER_LEN + payload.len());
    let flags = if pcma { FLAG_AUDIO_PCMA } else { 0 };
    v.extend_from_slice(&encode_header(KIND_AUDIO, flags, timestamp_us));
    v.extend_from_slice(payload);
    v
}

/// 解析 audio 帧，返回 (头, G.711 载荷, 是否 PCMA)。
pub fn parse_audio(bytes: &[u8]) -> Result<(Header, &[u8], bool), WireError> {
    let h = parse_header(bytes)?;
    if h.kind != KIND_AUDIO {
        return Err(WireError::BadKind(h.kind));
    }
    if bytes.len() == HEADER_LEN {
        return Err(WireError::BadLength);
    }
    Ok((h, &bytes[HEADER_LEN..], (h.flags & FLAG_AUDIO_PCMA) != 0))
}

/// 解析头部并只做基本校验（不解释载荷）。
pub fn parse_header(bytes: &[u8]) -> Result<Header, WireError> {
    if bytes.len() < HEADER_LEN {
        return Err(WireError::TooShort);
    }
    if bytes[0] != MAGIC[0] || bytes[1] != MAGIC[1] {
        return Err(WireError::BadMagic);
    }
    if bytes[2] != VERSION {
        return Err(WireError::BadVersion(bytes[2]));
    }
    if bytes[3] != KIND_CONFIG && bytes[3] != KIND_FRAME && bytes[3] != KIND_AUDIO {
        return Err(WireError::BadKind(bytes[3]));
    }
    let timestamp_us = u64::from_le_bytes([
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
    ]);
    Ok(Header {
        kind: bytes[3],
        flags: bytes[4],
        timestamp_us,
    })
}

/// 解析 config 帧，返回 (头, codec, avcC 描述)。
pub fn parse_config(bytes: &[u8]) -> Result<(Header, String, Vec<u8>), WireError> {
    let h = parse_header(bytes)?;
    if h.kind != KIND_CONFIG {
        return Err(WireError::BadKind(h.kind));
    }
    let body = &bytes[HEADER_LEN..];
    if body.len() < 2 {
        return Err(WireError::BadLength);
    }
    let codec_len = u16::from_le_bytes([body[0], body[1]]) as usize;
    let mut off = 2;
    if body.len() < off + codec_len + 2 {
        return Err(WireError::BadLength);
    }
    let codec =
        String::from_utf8(body[off..off + codec_len].to_vec()).map_err(|_| WireError::BadLength)?;
    off += codec_len;
    let desc_len = u16::from_le_bytes([body[off], body[off + 1]]) as usize;
    off += 2;
    if body.len() != off + desc_len {
        return Err(WireError::BadLength);
    }
    Ok((h, codec, body[off..].to_vec()))
}

/// 解析 frame 帧，返回 (头, AVCC 载荷)。载荷不做长度前缀遍历（见 [`parse_avcc_sample`]）。
pub fn parse_frame(bytes: &[u8]) -> Result<(Header, &[u8]), WireError> {
    let h = parse_header(bytes)?;
    if h.kind != KIND_FRAME {
        return Err(WireError::BadKind(h.kind));
    }
    Ok((h, &bytes[HEADER_LEN..]))
}

/// 把一组 NAL（不含长度前缀）打包成 AVCC 访问单元：每个 NAL 前加 4 字节大端长度。
pub fn build_avcc_sample(nalus: &[Vec<u8>]) -> Result<Vec<u8>, WireError> {
    let mut total = 0usize;
    for n in nalus {
        if n.is_empty() || n.len() > u32::MAX as usize {
            return Err(WireError::BadLength);
        }
        total = total.checked_add(4 + n.len()).ok_or(WireError::BadLength)?;
    }
    let mut out = Vec::with_capacity(total);
    for n in nalus {
        out.extend_from_slice(&(n.len() as u32).to_be_bytes());
        out.extend_from_slice(n);
    }
    Ok(out)
}

/// 校验并拆分 AVCC 载荷，返回每个 NAL 的切片（含 NAL 头）。长度越界/为 0/尾部有残留都算非法。
pub fn parse_avcc_sample(mut buf: &[u8]) -> Result<Vec<&[u8]>, WireError> {
    let mut out = Vec::new();
    while !buf.is_empty() {
        if buf.len() < 4 {
            return Err(WireError::BadLength);
        }
        let n = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        buf = &buf[4..];
        if n == 0 || n > buf.len() {
            return Err(WireError::BadLength);
        }
        out.push(&buf[..n]);
        buf = &buf[n..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODEC: &str = "avc1.42E01F";
    const AVCC: &[u8] = &[
        1, 0x42, 0xE0, 0x1F, 0xFF, 0xE1, 0, 2, 0x67, 0x42, 1, 0, 1, 0x68,
    ];

    #[test]
    fn header_field_offsets_and_endianness() {
        let h = encode_header(KIND_FRAME, FLAG_KEYFRAME, 0x0102_0304_0506_0708);
        assert_eq!(&h[0..2], b"DV");
        assert_eq!(h[2], 1);
        assert_eq!(h[3], 2);
        assert_eq!(h[4], 1);
        assert_eq!(&h[5..8], &[0, 0, 0]);
        assert_eq!(&h[8..16], &[0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01]);
        let c = encode_header(KIND_CONFIG, 0, 0);
        assert_eq!(c[3], 1);
        assert_eq!(c[4], 0);
        assert_eq!(&c[8..16], &[0; 8]);
    }

    #[test]
    fn config_wire_layout_is_exact() {
        let wire = encode_config(CODEC, AVCC).unwrap();
        assert_eq!(wire.len(), 16 + 2 + CODEC.len() + 2 + AVCC.len());
        assert_eq!(&wire[0..4], &[b'D', b'V', 1, 1]);
        assert_eq!(&wire[4..16], &[0u8; 12]);
        assert_eq!(
            u16::from_le_bytes([wire[16], wire[17]]) as usize,
            CODEC.len()
        );
        assert_eq!(&wire[18..18 + CODEC.len()], CODEC.as_bytes());
        let p = 18 + CODEC.len();
        assert_eq!(
            u16::from_le_bytes([wire[p], wire[p + 1]]) as usize,
            AVCC.len()
        );
        assert_eq!(&wire[p + 2..], AVCC);
        let (h, codec, desc) = parse_config(&wire).unwrap();
        assert_eq!(h.kind, KIND_CONFIG);
        assert_eq!(h.flags, 0);
        assert_eq!(h.timestamp_us, 0);
        assert_eq!(codec, CODEC);
        assert_eq!(desc, AVCC);
    }

    #[test]
    fn frame_wire_layout_and_keyframe_flag() {
        let sample = build_avcc_sample(&[vec![0x65, 0x88, 0x01], vec![0x41, 0xBB]]).unwrap();
        assert_eq!(
            sample,
            vec![0, 0, 0, 3, 0x65, 0x88, 0x01, 0, 0, 0, 2, 0x41, 0xBB]
        );
        let wire = encode_frame(123_456, true, &sample);
        assert_eq!(&wire[0..4], &[b'D', b'V', 1, 2]);
        assert_eq!(wire[4], 0x01);
        assert_eq!(&wire[5..8], &[0, 0, 0]);
        assert_eq!(u64::from_le_bytes(wire[8..16].try_into().unwrap()), 123_456);
        assert_eq!(&wire[16..], &sample[..]);
        let (h, payload) = parse_frame(&wire).unwrap();
        assert!(h.is_keyframe());
        assert_eq!(h.timestamp_us, 123_456);
        assert_eq!(payload, &sample[..]);
        let delta = encode_frame(7, false, &sample);
        assert_eq!(delta[4], 0);
        assert!(!parse_header(&delta).unwrap().is_keyframe());
    }

    #[test]
    fn avcc_sample_roundtrip_and_validation() {
        let nalus = vec![vec![0x65, 1, 2, 3], vec![0x41, 9]];
        let sample = build_avcc_sample(&nalus).unwrap();
        assert_eq!(
            parse_avcc_sample(&sample).unwrap(),
            vec![&nalus[0][..], &nalus[1][..]]
        );
        assert_eq!(parse_avcc_sample(&[]).unwrap(), Vec::<&[u8]>::new());
        // 长度越界
        assert_eq!(
            parse_avcc_sample(&[0, 0, 0, 9, 1, 2]),
            Err(WireError::BadLength)
        );
        // 长度为 0
        assert_eq!(parse_avcc_sample(&[0, 0, 0, 0]), Err(WireError::BadLength));
        // 尾部不足 4 字节
        assert_eq!(parse_avcc_sample(&[0, 0, 1]), Err(WireError::BadLength));
        // 尾部多出残留字节
        let mut trailing = sample.clone();
        trailing.extend_from_slice(&[0, 0]);
        assert_eq!(parse_avcc_sample(&trailing), Err(WireError::BadLength));
        assert_eq!(build_avcc_sample(&[vec![]]), Err(WireError::BadLength));
    }

    #[test]
    fn rejects_bad_header_and_truncated_payloads() {
        assert_eq!(parse_header(&[0u8; 15]), Err(WireError::TooShort));
        let mut wire = encode_frame(1, true, &[1, 2]);
        wire[1] = b'X';
        assert_eq!(parse_header(&wire), Err(WireError::BadMagic));
        let mut wire = encode_frame(1, true, &[1, 2]);
        wire[2] = 2;
        assert_eq!(parse_header(&wire), Err(WireError::BadVersion(2)));
        let mut wire = encode_frame(1, true, &[1, 2]);
        wire[3] = 9;
        assert_eq!(parse_header(&wire), Err(WireError::BadKind(9)));
        // kind 与解析函数不匹配
        let cfg = encode_config(CODEC, AVCC).unwrap();
        assert_eq!(parse_frame(&cfg), Err(WireError::BadKind(KIND_CONFIG)));
        let frame = encode_frame(1, true, &[1, 2]);
        assert_eq!(parse_config(&frame), Err(WireError::BadKind(KIND_FRAME)));
    }

    #[test]
    fn audio_frame_layout_and_kind() {
        let payload = [0xff, 0x00, 0x80, 0xd5];
        let wire = encode_audio(1_000_000, false, &payload);
        assert_eq!(&wire[0..4], &[b'D', b'V', 1, KIND_AUDIO]);
        assert_eq!(wire[4], 0);
        assert_eq!(
            u64::from_le_bytes(wire[8..16].try_into().unwrap()),
            1_000_000
        );
        let (h, p, pcma) = parse_audio(&wire).unwrap();
        assert!(!pcma);
        assert_eq!(p, &payload);
        assert!(!h.is_keyframe()); // audio 头不会被当成关键帧

        let wire_a = encode_audio(125, true, &payload);
        let (_, _, pcma) = parse_audio(&wire_a).unwrap();
        assert!(pcma);
        assert_eq!(audio_timestamp_to_us(8_000), 1_000_000);
        // audio kind 不能被误当成视频帧/config
        assert_eq!(parse_frame(&wire), Err(WireError::BadKind(KIND_AUDIO)));
        assert_eq!(parse_config(&wire), Err(WireError::BadKind(KIND_AUDIO)));
        // 空 audio 载荷非法
        assert_eq!(
            parse_audio(&encode_audio(0, false, &[])),
            Err(WireError::BadLength)
        );
    }

    #[test]
    fn config_rejects_length_mismatch() {
        let mut wire = encode_config(CODEC, AVCC).unwrap();
        // codec_len 超长
        wire[16..18].copy_from_slice(&999u16.to_le_bytes());
        assert_eq!(parse_config(&wire), Err(WireError::BadLength));
        let mut wire = encode_config(CODEC, AVCC).unwrap();
        // desc_len 与实际不符
        let p = 18 + CODEC.len();
        wire[p..p + 2].copy_from_slice(&(AVCC.len() as u16 + 1).to_le_bytes());
        assert_eq!(parse_config(&wire), Err(WireError::BadLength));
        // 多余尾部字节
        let mut wire = encode_config(CODEC, AVCC).unwrap();
        wire.push(0);
        assert_eq!(parse_config(&wire), Err(WireError::BadLength));
        // encode 侧：空 codec / 超长参数集
        assert_eq!(encode_config("", AVCC), Err(WireError::BadLength));
        let huge = vec![0u8; u16::MAX as usize + 1];
        assert_eq!(encode_config(CODEC, &huge), Err(WireError::BadLength));
        // codec 不是 UTF-8
        let mut bad = encode_config("ab", AVCC).unwrap();
        bad[18] = 0xFF;
        assert_eq!(parse_config(&bad), Err(WireError::BadLength));
    }
}
