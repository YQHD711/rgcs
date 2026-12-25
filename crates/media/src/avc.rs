//! H.264 参数集 → ISO/IEC 14496-15 AVCDecoderConfigurationRecord（avcC）、
//! `avc1.PPCCLL` codec 字符串，以及从 SPS 解析显示宽高。

/// 由 SPS/PPS 构造出的解码器配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvcInfo {
    /// 如 `avc1.42E01F`：SPS 去掉 NAL 头后的 profile_idc / constraint flags / level_idc。
    pub codec: String,
    /// AVCDecoderConfigurationRecord 字节（lengthSizeMinusOne=3，含 1 组 SPS、1 组 PPS）。
    pub description: Vec<u8>,
    /// 从 SPS 解析的显示宽高；解析失败时为 0（前端以实际解码帧为准）。
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AvcError {
    /// SPS 太短或 NAL 类型不是 7。
    InvalidSps,
    /// PPS 为空或 NAL 类型不是 8。
    InvalidPps,
    /// 参数集超过 16 bit 长度字段能表达的范围。
    TooLarge,
}

impl std::fmt::Display for AvcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AvcError::InvalidSps => {
                write!(f, "{}", i18n::tr!("be.mission_misc.avc.invalid_sps"))
            }
            AvcError::InvalidPps => {
                write!(f, "{}", i18n::tr!("be.mission_misc.avc.invalid_pps"))
            }
            AvcError::TooLarge => {
                write!(f, "{}", i18n::tr!("be.mission_misc.avc.too_large"))
            }
        }
    }
}

impl std::error::Error for AvcError {}

/// SPS 解析失败的原因（只影响宽高，不影响 config 生成）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpsError {
    InvalidHeader,
    Truncated,
    BadExpGolomb,
    UnsupportedChroma,
    BadDimensions,
}

impl std::fmt::Display for SpsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpsError::InvalidHeader => {
                write!(f, "{}", i18n::tr!("be.mission_misc.avc.sps_invalid_header"))
            }
            SpsError::Truncated => {
                write!(f, "{}", i18n::tr!("be.mission_misc.avc.sps_truncated"))
            }
            SpsError::BadExpGolomb => {
                write!(f, "{}", i18n::tr!("be.mission_misc.avc.sps_bad_exp_golomb"))
            }
            SpsError::UnsupportedChroma => {
                write!(
                    f,
                    "{}",
                    i18n::tr!("be.mission_misc.avc.sps_unsupported_chroma")
                )
            }
            SpsError::BadDimensions => {
                write!(f, "{}", i18n::tr!("be.mission_misc.avc.sps_bad_dimensions"))
            }
        }
    }
}

impl std::error::Error for SpsError {}

/// 由 SPS 生成 codec 字符串：`avc1.` + 三个大写十六进制字节。
///
/// 取样自 SPS（含 NAL 头）的第 1/2/3 字节：profile_idc、profile-compatibility（constraint flags）、level_idc。
pub fn codec_string(sps: &[u8]) -> Result<String, AvcError> {
    if sps.len() < 4 || (sps[0] & 0x1f) != 7 {
        return Err(AvcError::InvalidSps);
    }
    Ok(format!("avc1.{:02X}{:02X}{:02X}", sps[1], sps[2], sps[3]))
}

/// 构造 AVCDecoderConfigurationRecord（avcC）。
///
/// 字节布局：
/// ```text
/// configurationVersion = 1
/// AVCProfileIndication  = sps[1]
/// profile_compatibility = sps[2]
/// AVCLevelIndication    = sps[3]
/// 0xFF                  = 111111b 保留 + lengthSizeMinusOne = 3（4 字节 AVCC 长度前缀）
/// 0xE1                  = 111b 保留 + numOfSequenceParameterSets = 1
/// u16 BE sps_len, sps（含 NAL 头）
/// numOfPictureParameterSets = 1
/// u16 BE pps_len, pps（含 NAL 头）
/// ```
pub fn build_avcc(sps: &[u8], pps: &[u8]) -> Result<Vec<u8>, AvcError> {
    if sps.len() < 4 || (sps[0] & 0x1f) != 7 {
        return Err(AvcError::InvalidSps);
    }
    if pps.is_empty() || (pps[0] & 0x1f) != 8 {
        return Err(AvcError::InvalidPps);
    }
    if sps.len() > u16::MAX as usize || pps.len() > u16::MAX as usize {
        return Err(AvcError::TooLarge);
    }
    let mut v = Vec::with_capacity(11 + sps.len() + pps.len());
    v.push(1);
    v.push(sps[1]);
    v.push(sps[2]);
    v.push(sps[3]);
    v.push(0xFF);
    v.push(0xE1);
    v.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    v.extend_from_slice(sps);
    v.push(1);
    v.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    v.extend_from_slice(pps);
    Ok(v)
}

/// 一次性生成 codec 字符串 + avcC + 宽高（宽高解析失败时填 0）。
pub fn build_avc_info(sps: &[u8], pps: &[u8]) -> Result<AvcInfo, AvcError> {
    let codec = codec_string(sps)?;
    let description = build_avcc(sps, pps)?;
    let (width, height) = parse_sps_dimensions(sps).unwrap_or((0, 0));
    Ok(AvcInfo {
        codec,
        description,
        width,
        height,
    })
}

/// 去掉防竞争字节（emulation prevention bytes：00 00 03 → 00 00）。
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

struct BitReader {
    data: Vec<u8>,
    pos: usize, // bit 位置
}

impl BitReader {
    fn new(data: Vec<u8>) -> Self {
        Self { data, pos: 0 }
    }

    fn bit(&mut self) -> Result<u32, SpsError> {
        let byte = self.pos / 8;
        if byte >= self.data.len() {
            return Err(SpsError::Truncated);
        }
        let shift = 7 - (self.pos % 8);
        self.pos += 1;
        Ok(((self.data[byte] >> shift) & 1) as u32)
    }

    fn bits(&mut self, n: u32) -> Result<u32, SpsError> {
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Ok(v)
    }

    /// 无符号 Exp-Golomb（ue(v)）。
    fn ue(&mut self) -> Result<u32, SpsError> {
        let mut zeros = 0u32;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return Err(SpsError::BadExpGolomb);
            }
        }
        if zeros == 0 {
            return Ok(0);
        }
        let rest = self.bits(zeros)?;
        Ok(((1u64 << zeros) - 1 + rest as u64) as u32)
    }

    /// 有符号 Exp-Golomb（se(v)）。
    fn se(&mut self) -> Result<i32, SpsError> {
        let v = self.ue()? as i64;
        let r = if v % 2 == 1 { (v + 1) / 2 } else { -(v / 2) };
        Ok(r as i32)
    }
}

fn skip_scaling_list(br: &mut BitReader, size: usize) -> Result<(), SpsError> {
    let mut last_scale: i32 = 8;
    let mut next_scale: i32 = 8;
    for _ in 0..size {
        if next_scale != 0 {
            let delta = br.se()?;
            next_scale = (last_scale + delta + 256) % 256;
        }
        last_scale = if next_scale == 0 {
            last_scale
        } else {
            next_scale
        };
    }
    Ok(())
}

/// 从 SPS（原始 NAL，含 1 字节 NAL 头）解析显示宽高（已应用 frame_cropping）。
///
/// 只解析到帧裁剪参数为止；VUI 之后的字段不读。
pub fn parse_sps_dimensions(sps: &[u8]) -> Result<(u16, u16), SpsError> {
    if sps.len() < 4 || (sps[0] & 0x1f) != 7 {
        return Err(SpsError::InvalidHeader);
    }
    let rbsp = rbsp_from_ebsp(&sps[1..]);
    let mut br = BitReader::new(rbsp);
    let profile_idc = br.bits(8)?;
    let _constraint_flags = br.bits(8)?;
    let _level_idc = br.bits(8)?;
    let _seq_parameter_set_id = br.ue()?;

    let mut chroma_format_idc: u32 = 1;
    let mut separate_colour_plane_flag: u32 = 0;
    let high_profile = matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    );
    if high_profile {
        chroma_format_idc = br.ue()?;
        if chroma_format_idc > 3 {
            return Err(SpsError::UnsupportedChroma);
        }
        if chroma_format_idc == 3 {
            separate_colour_plane_flag = br.bit()?;
        }
        let _bit_depth_luma_minus8 = br.ue()?;
        let _bit_depth_chroma_minus8 = br.ue()?;
        let _qpprime_y_zero_transform_bypass_flag = br.bit()?;
        let seq_scaling_matrix_present_flag = br.bit()?;
        if seq_scaling_matrix_present_flag == 1 {
            let count = if chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..count {
                let present = br.bit()?;
                if present == 1 {
                    skip_scaling_list(&mut br, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }

    let _log2_max_frame_num_minus4 = br.ue()?;
    let pic_order_cnt_type = br.ue()?;
    if pic_order_cnt_type == 0 {
        let _log2_max_pic_order_cnt_lsb_minus4 = br.ue()?;
    } else if pic_order_cnt_type == 1 {
        let _delta_pic_order_always_zero_flag = br.bit()?;
        let _offset_for_non_ref_pic = br.se()?;
        let _offset_for_top_to_bottom_field = br.se()?;
        let n = br.ue()?;
        if n > 255 {
            return Err(SpsError::BadExpGolomb);
        }
        for _ in 0..n {
            let _offset = br.se()?;
        }
    }
    let _max_num_ref_frames = br.ue()?;
    let _gaps_in_frame_num_value_allowed_flag = br.bit()?;
    let pic_width_in_mbs_minus1 = br.ue()?;
    let pic_height_in_map_units_minus1 = br.ue()?;
    let frame_mbs_only_flag = br.bit()?;
    if frame_mbs_only_flag == 0 {
        let _mb_adaptive_frame_field_flag = br.bit()?;
    }
    let _direct_8x8_inference_flag = br.bit()?;
    let frame_cropping_flag = br.bit()?;
    let (mut crop_left, mut crop_right, mut crop_top, mut crop_bottom) = (0u32, 0u32, 0u32, 0u32);
    if frame_cropping_flag == 1 {
        crop_left = br.ue()?;
        crop_right = br.ue()?;
        crop_top = br.ue()?;
        crop_bottom = br.ue()?;
    }

    let pic_width_in_mbs = pic_width_in_mbs_minus1 as u64 + 1;
    let pic_height_in_map_units = pic_height_in_map_units_minus1 as u64 + 1;
    let frame_mbs_only = frame_mbs_only_flag as u64;
    let frame_height_in_mbs = (2 - frame_mbs_only) * pic_height_in_map_units;
    let chroma_array_type = if separate_colour_plane_flag == 1 {
        0
    } else {
        chroma_format_idc
    };
    let (sub_width_c, sub_height_c): (u64, u64) = match chroma_array_type {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    let crop_unit_x = if chroma_array_type == 0 {
        1
    } else {
        sub_width_c
    };
    let crop_unit_y = if chroma_array_type == 0 {
        2 - frame_mbs_only
    } else {
        sub_height_c * (2 - frame_mbs_only)
    };
    let crop_x = (crop_left as u64 + crop_right as u64) * crop_unit_x;
    let crop_y = (crop_top as u64 + crop_bottom as u64) * crop_unit_y;
    let width = pic_width_in_mbs * 16;
    let height = frame_height_in_mbs * 16;
    if crop_y >= height || crop_x >= width {
        return Err(SpsError::BadDimensions);
    }
    let width = width - crop_x;
    let height = height - crop_y;
    if width == 0 || height == 0 || width > u16::MAX as u64 || height > u16::MAX as u64 {
        return Err(SpsError::BadDimensions);
    }
    Ok((width as u16, height as u16))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: &[u8] = &[0x67, 0x42, 0xE0, 0x1F, 0xAA, 0xBB, 0xCC];
    const PPS: &[u8] = &[0x68, 0xCE, 0x3C, 0x80];

    #[test]
    fn codec_string_uses_profile_compat_level() {
        assert_eq!(codec_string(SPS).unwrap(), "avc1.42E01F");
        // 高位十六进制必须大写、每字节两位
        let sps = [0x67, 0x64, 0x00, 0x28];
        assert_eq!(codec_string(&sps).unwrap(), "avc1.640028");
        let sps = [0x67, 0x4D, 0x40, 0x1E];
        assert_eq!(codec_string(&sps).unwrap(), "avc1.4D401E");
    }

    #[test]
    fn codec_string_rejects_bad_sps() {
        assert_eq!(codec_string(&[]), Err(AvcError::InvalidSps));
        assert_eq!(codec_string(&[0x67, 0x42, 0xE0]), Err(AvcError::InvalidSps));
        // NAL 类型不是 7
        assert_eq!(
            codec_string(&[0x68, 0x42, 0xE0, 0x1F]),
            Err(AvcError::InvalidSps)
        );
    }

    #[test]
    fn avcc_layout_is_exact() {
        let avcc = build_avcc(SPS, PPS).unwrap();
        let expected: Vec<u8> = vec![
            0x01, // configurationVersion
            0x42, // AVCProfileIndication
            0xE0, // profile_compatibility
            0x1F, // AVCLevelIndication
            0xFF, // reserved(6) | lengthSizeMinusOne = 3
            0xE1, // reserved(3) | numOfSequenceParameterSets = 1
            0x00, 0x07, // sps length (u16 BE)
            0x67, 0x42, 0xE0, 0x1F, 0xAA, 0xBB, 0xCC, 0x01, // numOfPictureParameterSets
            0x00, 0x04, // pps length
            0x68, 0xCE, 0x3C, 0x80,
        ];
        assert_eq!(avcc, expected);
        assert_eq!(avcc.len(), 11 + SPS.len() + PPS.len());
        assert_eq!(avcc[4] & 0x03, 3, "lengthSizeMinusOne must be 3");
        assert_eq!(avcc[5] & 0x1f, 1);
    }

    #[test]
    fn avcc_rejects_invalid_inputs() {
        assert_eq!(build_avcc(&[], PPS), Err(AvcError::InvalidSps));
        assert_eq!(build_avcc(SPS, &[]), Err(AvcError::InvalidPps));
        assert_eq!(build_avcc(SPS, &[0x67, 1, 2]), Err(AvcError::InvalidPps));
        let huge = vec![0x67u8; u16::MAX as usize + 1];
        assert_eq!(build_avcc(&huge, PPS), Err(AvcError::TooLarge));
    }

    // ---- 用比特写入器手工构造 SPS，验证宽高解析 ----
    struct BitWriter {
        bits: Vec<u8>,
    }
    impl BitWriter {
        fn new() -> Self {
            Self { bits: Vec::new() }
        }
        fn bit(&mut self, b: u32) {
            self.bits.push((b & 1) as u8);
        }
        fn bits(&mut self, v: u32, n: u32) {
            for i in (0..n).rev() {
                self.bit((v >> i) & 1);
            }
        }
        fn ue(&mut self, v: u32) {
            let x = v + 1;
            let len = 32 - x.leading_zeros();
            for _ in 0..len - 1 {
                self.bit(0);
            }
            self.bits(x, len);
        }
        fn se(&mut self, v: i32) {
            let code = if v > 0 {
                (2 * v - 1) as u32
            } else {
                (-2 * v) as u32
            };
            self.ue(code);
        }
        /// 追加 rbsp_trailing_bits 并输出字节。
        fn finish(mut self) -> Vec<u8> {
            self.bit(1);
            while self.bits.len() % 8 != 0 {
                self.bit(0);
            }
            self.bits
                .chunks(8)
                .map(|c| c.iter().fold(0u8, |acc, b| (acc << 1) | b))
                .collect()
        }
    }

    /// 插入防竞争字节（00 00 00/01/02/03 → 00 00 03 后接原字节）。
    fn to_ebsp(rbsp: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut zeros = 0;
        for &b in rbsp {
            if zeros >= 2 && b <= 3 {
                out.push(3);
                zeros = 0;
            }
            out.push(b);
            if b == 0 {
                zeros += 1;
            } else {
                zeros = 0;
            }
        }
        out
    }

    /// 构造一段 SPS：高档次（profile=100）可选高档次语法元素。
    fn make_sps(
        profile: u8,
        width_mbs_minus1: u32,
        height_map_minus1: u32,
        frame_mbs_only: u32,
        crop: Option<(u32, u32, u32, u32)>,
    ) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.bits(profile as u32, 8);
        w.bits(0, 8);
        w.bits(31, 8);
        w.ue(0); // seq_parameter_set_id
        if profile == 100 {
            w.ue(1); // chroma_format_idc = 4:2:0
            w.ue(0); // bit_depth_luma_minus8
            w.ue(0); // bit_depth_chroma_minus8
            w.bit(0); // qpprime_y_zero_transform_bypass_flag
            w.bit(0); // seq_scaling_matrix_present_flag
        }
        w.ue(0); // log2_max_frame_num_minus4
        w.ue(1); // pic_order_cnt_type = 1（顺带覆盖 se(v) 分支）
        w.bit(0); // delta_pic_order_always_zero_flag
        w.se(-2); // offset_for_non_ref_pic
        w.se(3); // offset_for_top_to_bottom_field
        w.ue(2); // num_ref_frames_in_pic_order_cnt_cycle
        w.se(-1);
        w.se(5);
        w.ue(4); // max_num_ref_frames
        w.bit(0); // gaps_in_frame_num_value_allowed_flag
        w.ue(width_mbs_minus1);
        w.ue(height_map_minus1);
        w.bit(frame_mbs_only);
        if frame_mbs_only == 0 {
            w.bit(0); // mb_adaptive_frame_field_flag
        }
        w.bit(1); // direct_8x8_inference_flag
        match crop {
            Some((l, r, t, b)) => {
                w.bit(1);
                w.ue(l);
                w.ue(r);
                w.ue(t);
                w.ue(b);
            }
            None => w.bit(0),
        }
        let mut nal = vec![0x67];
        nal.extend_from_slice(&to_ebsp(&w.finish()));
        nal
    }

    #[test]
    fn sps_dimensions_640x360_with_bottom_crop() {
        // 640/16 = 40 → minus1 = 39；368 = 23 个 map unit → minus1 = 22；裁掉底部 4 行宏块单位
        let sps = make_sps(66, 39, 22, 1, Some((0, 0, 0, 4)));
        assert_eq!(parse_sps_dimensions(&sps), Ok((640, 360)));
    }

    #[test]
    fn sps_dimensions_1280x720_without_crop() {
        let sps = make_sps(66, 79, 44, 1, None);
        assert_eq!(parse_sps_dimensions(&sps), Ok((1280, 720)));
    }

    #[test]
    fn sps_dimensions_high_profile_1920x1080() {
        // 68 map units = 1088 像素，裁掉 4 个单位 × 2 = 8 → 1080
        let sps = make_sps(100, 119, 67, 1, Some((0, 0, 0, 4)));
        assert_eq!(parse_sps_dimensions(&sps), Ok((1920, 1080)));
    }

    #[test]
    fn rbsp_unescape_strips_emulation_prevention_bytes() {
        assert_eq!(
            rbsp_from_ebsp(&[0x00, 0x00, 0x03, 0x01, 0x00, 0x00, 0x03, 0x00, 0xAB]),
            vec![0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xAB]
        );
        // 不足三字节的尾巴原样保留
        assert_eq!(rbsp_from_ebsp(&[0x11, 0x00, 0x00]), vec![0x11, 0x00, 0x00]);
        // 由 to_ebsp 编码的样本再经解析器去转义，宽高仍然正确
        let sps = make_sps(66, 15, 14, 1, None); // 256 x 240
        assert_eq!(sps[1..], to_ebsp(&rbsp_from_ebsp(&sps[1..]))[..]);
        assert_eq!(parse_sps_dimensions(&sps), Ok((256, 240)));
    }

    #[test]
    fn sps_dimensions_reject_bad_input() {
        assert_eq!(parse_sps_dimensions(&[]), Err(SpsError::InvalidHeader));
        assert_eq!(
            parse_sps_dimensions(&[0x68, 0x42, 0xE0, 0x1F]),
            Err(SpsError::InvalidHeader)
        );
        // 位流只剩 0x00：读 Exp-Golomb 时必然截断
        assert_eq!(
            parse_sps_dimensions(&[0x67, 0x42, 0xE0, 0x1F, 0x00]),
            Err(SpsError::Truncated)
        );
    }

    #[test]
    fn build_avc_info_combines_everything_and_tolerates_bad_sps_dims() {
        let sps = make_sps(66, 39, 22, 1, Some((0, 0, 0, 4)));
        let info = build_avc_info(&sps, PPS).unwrap();
        assert_eq!(info.codec, "avc1.42001F");
        assert_eq!(info.width, 640);
        assert_eq!(info.height, 360);
        assert_eq!(info.description, build_avcc(&sps, PPS).unwrap());
        // 宽高解析不了不影响 config 生成，只是填 0
        let odd = [0x67, 0x42, 0xE0, 0x1F];
        let info = build_avc_info(&odd, PPS).unwrap();
        assert_eq!(info.codec, "avc1.42E01F");
        assert_eq!((info.width, info.height), (0, 0));
    }
}
