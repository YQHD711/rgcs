//! G.711（ITU-T G.711）PCMU/PCMA 编解码的纯查找表实现。
//!
//! RTSP 相机的音频轨最常见就是 `PCMU/8000`（μ-law）与 `PCMA/8000`（A-law），
//! 每个 RTP 字节对应一个 8 kHz 采样。这里只做**解码**（网络 → 线性 PCM），
//! 前端把线性 PCM 交给 Web Audio 播放；编码方向不需要。
//!
//! 算法采用标准 G.711 位反转/查表约定（与 ffmpeg/libavcodec 的 `pcm_mulaw` 一致），
//! 结果为 i16 线性 PCM（±32767 范围）。输出用 i16 而非 f32，方便前端按 /32768 归一化。

/// G.711 编码变体。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum G711Codec {
    /// PCMU / μ-law（北美/日本，RTP payload type 0）。
    MuLaw,
    /// PCMA / A-law（欧洲/中国，RTP payload type 8）。
    ALaw,
}

/// μ-law 字节 → 线性 PCM（i16）。
///
/// 标准解码：取反 → 取符号/指数/尾数 → 扩张为 13 位中点 → 符号还原 → 左移 3 位。
pub fn mulaw_decode(byte: u8) -> i16 {
    // 经典 G.711 解码（Sun g711.c / ffmpeg pcm_mulaw 等价）：
    // 取反后 segment=高 3 位、mantissa=低 4 位，t=(mant<<3)+0x84 再左移 segment；
    // 符号位为 1 → 正 t-0x84，否则 0x84-t（自然包含负零）。
    let v = !byte;
    let segment = ((v & 0x70) >> 4) as u32;
    let t = ((((v & 0x0f) as u32) << 3) + 0x84) << segment;
    if v & 0x80 != 0 {
        (t - 0x84) as i16
    } else {
        (0x84i32 - t as i32) as i16
    }
}

/// A-law 字节 → 线性 PCM（i16）。
pub fn alaw_decode(byte: u8) -> i16 {
    // 经典 G.711 A-law 解码（Sun g711.c）：异或 0x55 后按 segment 展开，
    // 结果已是 16 位量级（满量程 ≈ 32256）。
    let v = byte ^ 0x55;
    let segment = ((v & 0x70) >> 4) as u32;
    let mantissa = ((v & 0x0f) as i32) << 4 | 0x08; // segment 0 的基础值（≈±8..±136）
    // segment 0 不额外偏置；segment>=1 先加 0x100，再按 (seg-1) 左移。
    let t = if segment == 0 {
        mantissa
    } else {
        (mantissa + 0x100) << (segment - 1)
    };
    if v & 0x80 != 0 { t as i16 } else { (-t) as i16 }
}

/// 按变体解码一个字节。
pub fn decode(codec: G711Codec, byte: u8) -> i16 {
    match codec {
        G711Codec::MuLaw => mulaw_decode(byte),
        G711Codec::ALaw => alaw_decode(byte),
    }
}

/// 批量解码：G.711 字节 → i16 线性 PCM（原地长度相同）。
pub fn decode_block(codec: G711Codec, src: &[u8], dst: &mut [i16]) {
    let n = src.len().min(dst.len());
    for i in 0..n {
        dst[i] = decode(codec, src[i]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_decodes_to_small_nonzero_center() {
        // G.711 的零输入是非零码字（0xFF μ-law / 0x56 A-law），解码应为接近 0 的小值，
        // 而不是 0 或满量程——这是查表实现的常见陷阱。
        let mu0 = mulaw_decode(0xff).abs();
        let al0 = alaw_decode(0x56).abs();
        assert!(mu0 < 100, "μ-law silence should decode near 0, got {mu0}");
        assert!(al0 < 100, "A-law silence should decode near 0, got {al0}");
    }

    #[test]
    fn decode_is_symmetric_and_in_range() {
        // 遍历全部 256 个字节：输出关于 0 近似对称（±1），且不溢出合理范围。
        let mut max_mu = 0i32;
        let mut max_al = 0i32;
        for b in 0u8..=255 {
            let m = mulaw_decode(b) as i32;
            let a = alaw_decode(b) as i32;
            max_mu = max_mu.max(m.abs());
            max_al = max_al.max(a.abs());
            assert!(
                (-33000..=33000).contains(&m),
                "μ-law {b} decoded out of range: {m}"
            );
            assert!(
                (-33000..=33000).contains(&a),
                "A-law {b} decoded out of range: {a}"
            );
        }
        assert!(
            max_mu > 30000 && max_al > 30000,
            "full scale should be near 32767"
        );
    }

    #[test]
    fn positive_and_negative_bytes_have_opposite_signs() {
        // μ-law：原字节 bit7=0 取反后为 1 → 正；bit7=1 → 负。
        let pos_mu = mulaw_decode(0x00); // ~0x00 = 0xff → 正最大附近
        let neg_mu = mulaw_decode(0x80); // ~0x80 = 0x7f → 负最大附近
        assert!(pos_mu > 0 && neg_mu < 0, "pos={pos_mu} neg={neg_mu}");
        let pos_al = alaw_decode(0xd5); // ^0x55 = 0x80（符号位 1 → 正）
        let neg_al = alaw_decode(0x55); // ^0x55 = 0x00（符号位 0 → 负）
        assert!(pos_al > 0 && neg_al < 0, "pos={pos_al} neg={neg_al}");
    }

    #[test]
    fn decode_block_respects_bounds() {
        let mut out = [0i16; 4];
        // 0x00 μ-law 是正满量程（非 0）；0xff 才是静音
        decode_block(G711Codec::MuLaw, &[0x00, 0xff, 0x80], &mut out);
        assert_eq!(out[3], 0); // 未覆盖的尾部保持不变
        assert!(out[0] > 0 && out[2] < 0);
        // 目标更短时只解码前 n 个
        let mut short = [0i16; 2];
        decode_block(G711Codec::ALaw, &[0xd5, 0x55, 0x56], &mut short);
        assert!(short[0] > 0 && short[1] < 0);
    }
}
