//! HEVC 参数集（VPS/SPS/PPS）→ ISO/IEC 14496-15 HEVCDecoderConfigurationRecord（hvcC）
//! 与 WebCodecs 使用的 `hvc1.*` codec 字符串。
//!
//! 只构造规范要求的固定 23 字节头 + 三组参数集数组（VPS/SPS/PPS 各一组、每组 1 个 NAL）。
//! `lengthSizeMinusOne=3`（4 字节长度前缀），与 H.264 的 AVCC 访问单元格式一致。

/// 由 VPS/SPS/PPS 生成的解码器配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HevcInfo {
    /// 如 `hvc1.1.6.L120.B0`（WebCodecs codec 字符串）。
    pub codec: String,
    /// HEVCDecoderConfigurationRecord 字节。
    pub description: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HevcError {
    InvalidVps,
    InvalidSps,
    InvalidPps,
    /// SPS 太短，无法读出 profile_tier_level。
    TooShort,
    TooLarge,
}

impl std::fmt::Display for HevcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HevcError::InvalidVps => {
                write!(f, "{}", i18n::tr!("be.mission_misc.hevc.invalid_vps"))
            }
            HevcError::InvalidSps => {
                write!(f, "{}", i18n::tr!("be.mission_misc.hevc.invalid_sps"))
            }
            HevcError::InvalidPps => {
                write!(f, "{}", i18n::tr!("be.mission_misc.hevc.invalid_pps"))
            }
            HevcError::TooShort => {
                write!(f, "{}", i18n::tr!("be.mission_misc.hevc.too_short"))
            }
            HevcError::TooLarge => {
                write!(f, "{}", i18n::tr!("be.mission_misc.hevc.too_large"))
            }
        }
    }
}

impl std::error::Error for HevcError {}

/// 去防竞争字节（00 00 03 → 00 00），用于从 SPS 读 profile 字段。
fn rbsp_from_ebsp(ebsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ebsp.len());
    let mut i = 0;
    while i < ebsp.len() {
        if i + 2 < ebsp.len() && ebsp[i] == 0 && ebsp[i + 1] == 0 && ebsp[i + 2] == 3 {
            out.push(0);
            out.push(0);
            i += 3;
        } else {
            out.push(ebsp[i]);
            i += 1;
        }
    }
    out
}

/// SPS 里 profile_tier_level 的 12 个关键字节。
#[derive(Debug, Clone, Copy)]
struct Profile {
    /// general_profile_space(2) | general_tier_flag(1) | general_profile_idc(5)。
    head: u8,
    compat: [u8; 4],
    constraint: [u8; 6],
    level: u8,
}

/// 从 SPS 解析 profile_tier_level。
///
/// SPS RBSP（去掉 2 字节 NAL 头后）：首字节 = sps_video_parameter_set_id(4) |
/// sps_max_sub_layers_minus1(3) | sps_temporal_id_nesting_flag(1)，随后紧接
/// profile_tier_level：head(1) + compat(4) + constraint(6) + level(1) = 12 字节。
fn profile(sps: &[u8]) -> Result<Profile, HevcError> {
    if sps.len() < 2 || (sps[0] >> 1) & 0x3f != 33 {
        return Err(HevcError::InvalidSps);
    }
    let rbsp = rbsp_from_ebsp(&sps[2..]);
    // 1 字节 SPS 头字段 + 12 字节 profile_tier_level
    if rbsp.len() < 13 {
        return Err(HevcError::TooShort);
    }
    let mut compat = [0u8; 4];
    let mut constraint = [0u8; 6];
    compat.copy_from_slice(&rbsp[2..6]);
    constraint.copy_from_slice(&rbsp[6..12]);
    Ok(Profile {
        head: rbsp[1],
        compat,
        constraint,
        level: rbsp[12],
    })
}

/// 生成 WebCodecs codec 字符串。
///
/// 格式：`hvc1.<profile_space><profile_idc>.<compat hex>.<tier><level>.B<constraint hex>`
/// （与 Chrome 接受 `hvc1.1.6.L120.B0` 的形式一致）。constraint 的每个非零字节按
/// RFC 6381 以 `B` + 两位十六进制追加；全零输出 `B0`；最多 4 组以免字符串冗长。
pub fn codec_string(sps: &[u8]) -> Result<String, HevcError> {
    let p = profile(sps)?;
    let profile_space = p.head >> 6;
    let prefix = match profile_space {
        0 => "",
        1 => "A",
        2 => "B",
        _ => "C",
    };
    let profile_idc = p.head & 0x1f;
    let tier = if p.head & 0x20 != 0 { 'H' } else { 'L' };
    let compat_hex = format!("{:x}", u32::from_be_bytes(p.compat));
    let mut cstr = String::new();
    if p.constraint.iter().all(|&b| b == 0) {
        cstr.push_str("B0"); // 全零约束：RFC 6381 约定写作 B0
    } else {
        let mut written = 0;
        for &b in &p.constraint {
            if b != 0 {
                cstr.push_str(&format!("B{b:02X}"));
                written += 1;
                if written >= 4 {
                    break;
                }
            }
        }
    }
    Ok(format!(
        "hvc1.{prefix}{profile_idc}.{compat_hex}.{tier}{}.{cstr}",
        p.level
    ))
}

/// 构造 HEVCDecoderConfigurationRecord（固定头 23 字节 + 3 组数组）。
///
/// profile/tier/level 与 constraint 直接取自 SPS 的 profile_tier_level；
/// `min_spatial_segmentation_idc=0`、`parallelismType=0`、`chromaFormat=1`（4:2:0）、
/// `bitDepthLuma/ChromaMinus8=0`、`avgFrameRate=0`、
/// `constantFrameRate=0,numTemporalLayers=1,temporalIdNested=1,lengthSizeMinusOne=3`。
pub fn build_hvcc(vps: &[u8], sps: &[u8], pps: &[u8]) -> Result<Vec<u8>, HevcError> {
    if vps.len() < 2 || (vps[0] >> 1) & 0x3f != 32 {
        return Err(HevcError::InvalidVps);
    }
    let p = profile(sps)?;
    if pps.len() < 2 || (pps[0] >> 1) & 0x3f != 34 {
        return Err(HevcError::InvalidPps);
    }
    if vps.len() > u16::MAX as usize
        || sps.len() > u16::MAX as usize
        || pps.len() > u16::MAX as usize
    {
        return Err(HevcError::TooLarge);
    }

    let mut v = Vec::with_capacity(64 + vps.len() + sps.len() + pps.len());
    v.push(1); // configurationVersion
    v.push(p.head);
    v.extend_from_slice(&p.compat); // general_profile_compatibility_flags
    v.extend_from_slice(&p.constraint); // general_constraint_indicator_flags
    v.push(p.level); // general_level_idc
    v.push(0xf0); // reserved(4)=1111 | min_spatial_segmentation_idc 高 4 位 = 0
    v.push(0x00); // min_spatial_segmentation_idc 低 8 位 = 0
    v.push(0xfc); // reserved(6)=111111 | parallelismType=0
    v.push(0xfd); // reserved(6)=111111 | chromaFormat=1（4:2:0）
    v.push(0xf8); // reserved(5)=11111 | bitDepthLumaMinus8=0
    v.push(0xf8); // reserved(5)=11111 | bitDepthChromaMinus8=0
    v.extend_from_slice(&[0, 0]); // avgFrameRate = 0
    v.push(0x1f); // constantFrameRate=0,numTemporalLayers=1,temporalIdNested=1,lenSize-1=3
    v.push(3); // numOfArrays = VPS/SPS/PPS
    for (nal_type, nal) in [(32u8, vps), (33, sps), (34, pps)] {
        v.push(nal_type); // array_completeness=0,reserved=0,NAL_unit_type
        v.extend_from_slice(&1u16.to_be_bytes()); // numNalus=1
        v.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        v.extend_from_slice(nal);
    }
    Ok(v)
}

/// 一次性生成 codec 字符串 + hvcC。
pub fn build_hevc_info(vps: &[u8], sps: &[u8], pps: &[u8]) -> Result<HevcInfo, HevcError> {
    Ok(HevcInfo {
        codec: codec_string(sps)?,
        description: build_hvcc(vps, sps, pps)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一份结构正确的 SPS：2 字节 NAL 头 + 1 字节 SPS 头字段 + profile_tier_level。
    fn make_sps(head: u8, compat: [u8; 4], constraint: [u8; 6], level: u8) -> Vec<u8> {
        let mut s = vec![0x42, 0x01]; // NAL type 33
        s.push(0x00); // sps_video_parameter_set_id 等 = 0
        s.push(head);
        s.extend_from_slice(&compat);
        s.extend_from_slice(&constraint);
        s.push(level);
        s.extend_from_slice(&[0xaa, 0xbb]); // 后续语法忽略
        s
    }
    const VPS: &[u8] = &[0x40, 0x01, 0x01, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 120];
    const PPS: &[u8] = &[0x44, 0x01, 0xc0, 0x00];

    #[test]
    fn codec_string_format() {
        let sps = make_sps(0x01, [0, 0, 0, 6], [0; 6], 120);
        assert_eq!(codec_string(&sps).unwrap(), "hvc1.1.6.L120.B0");
        // tier=H（head 的 0x20）
        let sps2 = make_sps(0x21, [0, 0, 0, 6], [0; 6], 120);
        assert_eq!(codec_string(&sps2).unwrap(), "hvc1.1.6.H120.B0");
        // profile_space=1 → A 前缀
        let sps3 = make_sps(0x41, [0, 0, 0, 6], [0; 6], 90);
        assert_eq!(codec_string(&sps3).unwrap(), "hvc1.A1.6.L90.B0");
    }

    #[test]
    fn hvcc_layout_is_exact() {
        let sps = make_sps(0x01, [0, 0, 0, 6], [0; 6], 120);
        let hvcc = build_hvcc(VPS, &sps, PPS).unwrap();
        assert_eq!(
            hvcc.len(),
            23 + 3 * (1 + 2 + 2) + VPS.len() + sps.len() + PPS.len()
        );
        assert_eq!(hvcc[0], 1);
        assert_eq!(hvcc[1], 0x01);
        assert_eq!(&hvcc[2..6], &[0, 0, 0, 6]);
        assert_eq!(hvcc[12], 120);
        assert_eq!(hvcc[13], 0xf0);
        assert_eq!(hvcc[15], 0xfc);
        assert_eq!(hvcc[16], 0xfd);
        assert_eq!(hvcc[21], 0x1f);
        assert_eq!(hvcc[22], 3);
        // 第一组数组：VPS
        assert_eq!(hvcc[23], 32);
        assert_eq!(&hvcc[24..26], &[0, 1]);
        assert_eq!(u16::from_be_bytes([hvcc[26], hvcc[27]]) as usize, VPS.len());
        assert_eq!(&hvcc[28..28 + VPS.len()], VPS);
    }

    #[test]
    fn rejects_invalid_parameter_sets() {
        assert_eq!(codec_string(&[]), Err(HevcError::InvalidSps));
        assert_eq!(
            build_hvcc(&[], &make_sps(1, [0; 4], [0; 6], 1), PPS),
            Err(HevcError::InvalidVps)
        );
        assert_eq!(
            build_hvcc(VPS, &make_sps(1, [0; 4], [0; 6], 1), &[]),
            Err(HevcError::InvalidPps)
        );
        let short = [0x42, 0x01, 0x00, 0x01];
        assert_eq!(codec_string(&short), Err(HevcError::TooShort));
    }

    #[test]
    fn build_hevc_info_combines_everything() {
        let sps = make_sps(0x01, [0, 0, 0, 6], [0; 6], 120);
        let info = build_hevc_info(VPS, &sps, PPS).unwrap();
        assert_eq!(info.codec, "hvc1.1.6.L120.B0");
        assert_eq!(info.description, build_hvcc(VPS, &sps, PPS).unwrap());
    }
}
