//! H.264（RFC 6184）RTP depacketizer 与访问单元（AU）重组。
//!
//! 输入是 [`RtpPacket`] 的载荷（RTP 固定头已剥掉），输出是完整的访问单元：
//!
//! * 单个 NAL（type 1..=23，含 IDR 5）：直接进入当前 AU；
//! * STAP-A（24）：一个包里聚合多个 NAL，逐个拆开；
//! * FU-A（28）：分片按 start/end 重组成一个 NAL；
//! * SPS(7) / PPS(8)：被捕获为配置，**不进入** AU 的 NAL 列表；
//! * 其他非 VCL NAL（SEI 6、AUD 9 等）被忽略。
//!
//! ## 完整性规则（宁可不送，也不送坏帧）
//!
//! * 序列号正向跳变 = 丢包（负向跳变视为迟到/重复，直接忽略）；
//! * 丢包、FU-A 缺起始片/中途被其他 NAL 打断、STAP-A 长度畸形 → 当前 AU 作废，
//!   并且**丢弃后续所有非 IDR 帧**，直到一个完整的 IDR 访问单元到达；
//! * AU 边界 = marker 置位，或 RTP 时间戳变化（上一帧收尾）；
//! * 还没拿到 SPS+PPS 时不会产出任何 AU；第一次产出帧前必须先经历过 IDR。

use crate::rtp::RtpPacket;

pub const NAL_IDR: u8 = 5;
pub const NAL_SPS: u8 = 7;
pub const NAL_PPS: u8 = 8;
pub const NAL_STAP_A: u8 = 24;
pub const NAL_FU_A: u8 = 28;
/// H.264 RTP 时钟频率：90 kHz。
pub const RTP_CLOCK_HZ: u32 = 90_000;

/// 90 kHz RTP 时间戳 → 微秒（四舍五入到最近的微秒，用 u64 防溢出）。
pub fn timestamp_to_us(timestamp: u32) -> u64 {
    // ts / 90000 s = ts * 1_000_000 / 90000 us = ts * 100 / 9 us
    ((timestamp as u64) * 100 + 4) / 9
}

/// 一个完整的、可解码的 H.264 访问单元。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
    pub rtp_timestamp: u32,
    /// 由 90 kHz RTP 时间戳换算的微秒。
    pub timestamp_us: u64,
    /// AU 中含 IDR slice（NAL type 5）。
    pub keyframe: bool,
    /// 仅 VCL NAL（1..=5），每个都是含 NAL 头的完整 NAL 单元；不含 SPS/PPS。
    pub nalus: Vec<Vec<u8>>,
}

/// 运行中捕获到的参数集（原始 NAL，含 1 字节 NAL 头）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawConfig {
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
}

/// 一次 [`H264Assembler::push`] 的产物。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssemblerOutput {
    /// SPS/PPS 首次到齐或内容发生变化 → 调用方应先（重新）广播 config 帧再发帧。
    pub config_updated: bool,
    /// 本次调用内收尾的完整 AU（时间戳变化或 marker 触发）。
    pub units: Vec<AccessUnit>,
}

/// H.264 over RTP 重组器。一个 RTP 会话对应一个实例。
#[derive(Debug)]
pub struct H264Assembler {
    next_seq: Option<u16>,
    /// 丢过包/丢过帧后为 true：只放行含 IDR 的 AU，直到恢复。
    await_idr: bool,
    /// 当前 AU 已确认不完整（FU 被打断、STAP 畸形、丢包等）。
    broken: bool,
    cur_ts: Option<u32>,
    cur_nalus: Vec<Vec<u8>>,
    cur_has_idr: bool,
    /// 正在重组的 FU-A（已含重建的 NAL 头）。
    fu: Option<Vec<u8>>,
    /// 正在吞掉一个没有起始片的 FU-A 的剩余分片。
    drop_fu: bool,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    config_dirty: bool,
}

impl Default for H264Assembler {
    fn default() -> Self {
        Self::new()
    }
}

impl H264Assembler {
    pub fn new() -> Self {
        Self {
            next_seq: None,
            // 从 IDR 开始，避免中途加入时把 delta 帧喂给还没配置的解码器。
            await_idr: true,
            broken: false,
            cur_ts: None,
            cur_nalus: Vec::new(),
            cur_has_idr: false,
            fu: None,
            drop_fu: false,
            sps: None,
            pps: None,
            config_dirty: false,
        }
    }

    /// 当前捕获到的 SPS+PPS；缺任意一个返回 None。
    pub fn config(&self) -> Option<RawConfig> {
        match (&self.sps, &self.pps) {
            (Some(sps), Some(pps)) => Some(RawConfig {
                sps: sps.clone(),
                pps: pps.clone(),
            }),
            _ => None,
        }
    }

    /// 是否正在等待 IDR（丢了帧或还没出过帧）。
    pub fn awaiting_idr(&self) -> bool {
        self.await_idr
    }

    /// 外部发现流异常（RTP 头解析失败、RTP 负载类型异常、时间戳跳变等）时调用：
    /// 丢弃当前 AU，并等待下一个 IDR。
    pub fn mark_loss(&mut self) {
        self.broken = true;
        self.await_idr = true;
        self.fu = None;
        self.drop_fu = false;
        self.cur_nalus.clear();
        self.cur_has_idr = false;
        self.cur_ts = None;
    }

    /// 喂入一个 RTP 包。
    pub fn push(&mut self, pkt: &RtpPacket<'_>) -> AssemblerOutput {
        let mut out = AssemblerOutput::default();
        let seq = pkt.seq;
        if let Some(expected) = self.next_seq {
            if seq != expected {
                let diff = seq.wrapping_sub(expected) as i16;
                if diff < 0 {
                    // 迟到或重复的包：不触发丢包判定，直接忽略。
                    return out;
                }
                // 正向缺口 = 丢包：当前 AU 作废，等待下一个 IDR。
                self.mark_loss();
            }
        }
        self.next_seq = Some(seq.wrapping_add(1));

        if let Some(cur) = self.cur_ts {
            if cur != pkt.timestamp {
                // 时间戳变化也界定 AU 结束（上一帧可能没收到 marker）。
                self.finish_au(&mut out);
            }
        }
        if self.cur_ts.is_none() {
            self.cur_ts = Some(pkt.timestamp);
        }
        self.ingest_payload(pkt.payload);
        if self.config_dirty && self.sps.is_some() && self.pps.is_some() {
            self.config_dirty = false;
            out.config_updated = true;
        }
        if pkt.marker {
            self.finish_au(&mut out);
        }
        out
    }

    /// 收尾当前 AU：完整就产出（必要时要求 IDR），不完整就整帧丢弃。
    fn finish_au(&mut self, out: &mut AssemblerOutput) {
        let ts = self.cur_ts.take();
        let nalus = std::mem::take(&mut self.cur_nalus);
        let has_idr = std::mem::take(&mut self.cur_has_idr);
        // FU-A 还没收到结束片就碰到了 AU 边界 → 不完整。
        let fu_open = self.fu.take().is_some();
        self.drop_fu = false;
        if self.broken || fu_open {
            self.broken = false;
            self.await_idr = true;
            return;
        }
        if nalus.is_empty() {
            return;
        }
        if self.await_idr {
            // 只接受完整的 IDR 作为恢复点；没有参数集时它也没法解码，继续等。
            if !has_idr || self.sps.is_none() || self.pps.is_none() {
                return;
            }
            self.await_idr = false;
        }
        let Some(ts) = ts else { return };
        out.units.push(AccessUnit {
            rtp_timestamp: ts,
            timestamp_us: timestamp_to_us(ts),
            keyframe: has_idr,
            nalus,
        });
    }

    /// 如果有一个没结束的 FU-A，或正处于吞分片状态，则把当前 AU 标坏。
    fn abort_open_fu(&mut self) {
        if self.fu.take().is_some() || self.drop_fu {
            self.broken = true;
        }
        self.drop_fu = false;
    }

    fn ingest_payload(&mut self, payload: &[u8]) {
        let Some(&first) = payload.first() else {
            // 空载荷（padding only）没有意义，但不破坏已有状态。
            return;
        };
        let nal_type = first & 0x1f;
        match nal_type {
            1..=23 => {
                self.abort_open_fu();
                self.on_nal(payload);
            }
            NAL_STAP_A => {
                self.abort_open_fu();
                self.parse_stap_a(payload);
            }
            NAL_FU_A => self.parse_fu_a(payload),
            // 剩下能走到这里的只有 0 / STAP-B(25) / MTAP(26,27) / FU-B(29) / 保留类型：
            // 不支持的打包模式或非法类型，当前帧不可信，按流异常处理。
            // （SEI(6)、AUD(9) 等非 VCL NAL 已在 1..=23 分支里被 on_nal 忽略。）
            _ => self.mark_loss(),
        }
    }

    fn parse_stap_a(&mut self, payload: &[u8]) {
        let mut off = 1;
        while off < payload.len() {
            if off + 2 > payload.len() {
                self.broken = true;
                return;
            }
            let n = u16::from_be_bytes([payload[off], payload[off + 1]]) as usize;
            off += 2;
            if n == 0 || off + n > payload.len() {
                // 聚合包被截断：整个 AU 作废。
                self.broken = true;
                return;
            }
            let nalu = &payload[off..off + n];
            off += n;
            let ty = nalu[0] & 0x1f;
            if (1..=23).contains(&ty) {
                self.on_nal(nalu);
            }
        }
    }

    fn parse_fu_a(&mut self, payload: &[u8]) {
        if payload.len() < 2 {
            self.broken = true;
            self.fu = None;
            return;
        }
        let fu_header = payload[1];
        let start = fu_header & 0x80 != 0;
        let end = fu_header & 0x40 != 0;
        let ty = fu_header & 0x1f;
        let frag = &payload[2..];
        if !(1..=23).contains(&ty) {
            // FU-A 不能承载聚合包或非法类型。
            self.broken = true;
            self.fu = None;
            self.drop_fu = false;
            return;
        }
        // 重建 NAL 头：F 与 NRI 取自 FU indicator，type 取自 FU header。
        let header = (payload[0] & 0xe0) | ty;
        if start {
            if self.fu.take().is_some() {
                // 上一分片还没结束就来了新起始片。
                self.broken = true;
            }
            self.drop_fu = false;
            let mut buf = Vec::with_capacity(frag.len() + 1);
            buf.push(header);
            buf.extend_from_slice(frag);
            if end {
                self.on_nal(&buf);
            } else {
                self.fu = Some(buf);
            }
        } else if self.drop_fu {
            if end {
                self.drop_fu = false;
            }
        } else if let Some(buf) = self.fu.as_mut() {
            buf.extend_from_slice(frag);
            if end {
                let buf = self.fu.take().unwrap_or_default();
                self.on_nal(&buf);
            }
        } else {
            // 没有起始片的续片：整帧作废；把这一串剩余分片吞掉。
            self.broken = true;
            if !end {
                self.drop_fu = true;
            }
        }
    }

    fn on_nal(&mut self, nalu: &[u8]) {
        let Some(&h) = nalu.first() else {
            self.broken = true;
            return;
        };
        match h & 0x1f {
            NAL_SPS if self.sps.as_deref() != Some(nalu) => {
                self.sps = Some(nalu.to_vec());
                self.config_dirty = true;
            }
            NAL_PPS if self.pps.as_deref() != Some(nalu) => {
                self.pps = Some(nalu.to_vec());
                self.config_dirty = true;
            }
            ty @ 1..=5 => {
                if ty == NAL_IDR {
                    self.cur_has_idr = true;
                }
                self.cur_nalus.push(nalu.to_vec());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: &[u8] = &[0x67, 0x42, 0xE0, 0x1F, 0xAA, 0xBB];
    const PPS: &[u8] = &[0x68, 0xCE, 0x3C, 0x80];

    fn pkt(seq: u16, ts: u32, marker: bool, payload: &[u8]) -> RtpPacket<'_> {
        RtpPacket {
            marker,
            payload_type: 96,
            seq,
            timestamp: ts,
            ssrc: 1,
            payload,
            padding_len: 0,
        }
    }

    /// 把 NAL 切成 FU-A 分片载荷（每个分片带上 FU indicator + FU header）。
    fn fu_fragments(nal: &[u8], frag_size: usize) -> Vec<Vec<u8>> {
        let indicator = (nal[0] & 0xe0) | NAL_FU_A;
        let ty = nal[0] & 0x1f;
        let body = &nal[1..];
        let chunks: Vec<&[u8]> = body.chunks(frag_size).collect();
        let mut out = Vec::new();
        for (i, c) in chunks.iter().enumerate() {
            let mut h = ty;
            if i == 0 {
                h |= 0x80;
            }
            if i + 1 == chunks.len() {
                h |= 0x40;
            }
            let mut v = vec![indicator, h];
            v.extend_from_slice(c);
            out.push(v);
        }
        out
    }

    fn stap_a(nalus: &[&[u8]]) -> Vec<u8> {
        let mut v = vec![0x78]; // F=0 NRI=3 type=24
        for n in nalus {
            v.extend_from_slice(&(n.len() as u16).to_be_bytes());
            v.extend_from_slice(n);
        }
        v
    }

    /// 推入 SPS/PPS/IDR 作为起点，返回 IDR 的 AU。
    fn prime(a: &mut H264Assembler) -> AccessUnit {
        let mut seq = 0u16;
        let o = a.push(&pkt(seq, 1000, false, SPS));
        assert!(!o.config_updated, "SPS alone cannot produce a config");
        seq += 1;
        let o = a.push(&pkt(seq, 1000, false, PPS));
        assert!(
            o.config_updated,
            "SPS+PPS together should report a config update"
        );
        seq += 1;
        let idr = [0x65u8, 0x88, 0x84, 0x00, 0x11];
        let o = a.push(&pkt(seq, 1000, true, &idr));
        assert_eq!(o.units.len(), 1);
        assert!(o.units[0].keyframe);
        o.units[0].clone()
    }

    #[test]
    fn timestamp_conversion_is_exact_at_known_points() {
        assert_eq!(timestamp_to_us(0), 0);
        assert_eq!(timestamp_to_us(RTP_CLOCK_HZ), 1_000_000);
        assert_eq!(timestamp_to_us(9), 100);
        assert_eq!(timestamp_to_us(1), 11);
        assert_eq!(timestamp_to_us(u32::MAX), 47_721_858_833);
    }

    #[test]
    fn single_nal_captures_sps_pps_and_emits_idr_then_delta() {
        let mut a = H264Assembler::new();
        let idr = [0x65u8, 0x88, 0x84, 0x21];
        let o = a.push(&pkt(10, 3000, false, SPS));
        assert!(!o.config_updated);
        assert!(o.units.is_empty());
        let o = a.push(&pkt(11, 3000, false, PPS));
        assert!(o.config_updated);
        let o = a.push(&pkt(12, 3000, true, &idr));
        assert_eq!(o.units.len(), 1);
        let u = &o.units[0];
        assert!(u.keyframe);
        assert_eq!(u.rtp_timestamp, 3000);
        assert_eq!(u.timestamp_us, timestamp_to_us(3000));
        assert_eq!(
            u.nalus,
            vec![idr.to_vec()],
            "the AU holds only the slice, not SPS/PPS"
        );
        assert!(!a.awaiting_idr());
        let cfg = a.config().unwrap();
        assert_eq!(cfg.sps, SPS);
        assert_eq!(cfg.pps, PPS);

        // 后续 delta 帧（type 1，NRI=2）
        let delta = [0x41u8, 0x9A, 0x00];
        let o = a.push(&pkt(13, 5000, true, &delta));
        assert!(!o.config_updated);
        assert_eq!(o.units.len(), 1);
        assert!(!o.units[0].keyframe);
        assert_eq!(o.units[0].nalus, vec![delta.to_vec()]);
        assert_eq!(o.units[0].rtp_timestamp, 5000);
    }

    #[test]
    fn before_first_idr_delta_frames_are_dropped() {
        let mut a = H264Assembler::new();
        a.push(&pkt(0, 100, false, SPS));
        a.push(&pkt(1, 100, false, PPS));
        let o = a.push(&pkt(2, 200, true, &[0x41, 0x01, 0x02]));
        assert!(
            o.units.is_empty(),
            "joining mid-stream must wait for a keyframe"
        );
        let o = a.push(&pkt(3, 300, true, &[0x65, 0x01]));
        assert_eq!(o.units.len(), 1);
        assert!(o.units[0].keyframe);
    }

    #[test]
    fn stap_a_splits_aggregated_nals_and_captures_parameter_sets() {
        let mut a = H264Assembler::new();
        let idr = [0x65u8, 0x88, 0x01, 0x02, 0x03];
        let payload = stap_a(&[SPS, PPS, &idr]);
        let o = a.push(&pkt(1, 9000, true, &payload));
        assert!(o.config_updated);
        assert_eq!(o.units.len(), 1);
        assert!(o.units[0].keyframe);
        assert_eq!(o.units[0].nalus, vec![idr.to_vec()]);
        assert_eq!(a.config().unwrap().sps, SPS);

        // 同一 AU 内两个 slice 的 STAP-A（无 IDR → 已被 prime 过所以应放行）
        let s1 = [0x41u8, 0xAA];
        let s2 = [0x41u8, 0xBB, 0xCC];
        let o = a.push(&pkt(2, 12000, true, &stap_a(&[&s1, &s2])));
        assert_eq!(o.units[0].nalus, vec![s1.to_vec(), s2.to_vec()]);
        assert!(!o.units[0].keyframe);
    }

    #[test]
    fn truncated_stap_a_drops_the_access_unit() {
        let mut a = H264Assembler::new();
        prime(&mut a);
        // 声明长度 50，但实际只有 3 字节
        let bad = [0x78u8, 0x00, 0x32, 0x41, 0x01, 0x02];
        let o = a.push(&pkt(3, 4000, true, &bad));
        assert!(o.units.is_empty());
        assert!(a.awaiting_idr());
        // 下一个 delta 也不能放行
        let o = a.push(&pkt(4, 5000, true, &[0x41, 0x01]));
        assert!(o.units.is_empty());
        // 下一个完整 IDR 恢复
        let o = a.push(&pkt(5, 6000, true, &[0x65, 0x01]));
        assert_eq!(o.units.len(), 1);
        assert!(o.units[0].keyframe);
    }

    #[test]
    fn fu_a_reassembles_idr_across_fragments() {
        let mut a = H264Assembler::new();
        a.push(&pkt(0, 1000, false, SPS));
        a.push(&pkt(1, 1000, false, PPS));
        let idr: Vec<u8> = (0..200u32)
            .map(|i| if i == 0 { 0x65 } else { i as u8 })
            .collect();
        let frags = fu_fragments(&idr, 50);
        assert_eq!(frags.len(), 4);
        for (seq, (i, f)) in (2u16..).zip(frags.iter().enumerate()) {
            let last = i + 1 == frags.len();
            let o = a.push(&pkt(seq, 3000, last, f));
            if !last {
                assert!(o.units.is_empty(), "no frame before FU-A is complete");
            } else {
                assert_eq!(o.units.len(), 1);
                let u = &o.units[0];
                assert!(u.keyframe);
                assert_eq!(u.nalus.len(), 1);
                assert_eq!(
                    u.nalus[0], idr,
                    "the reassembled NAL must equal the original NAL (including the rebuilt header)"
                );
            }
        }
    }

    #[test]
    fn fu_a_preserves_f_and_nri_bits_in_reconstructed_header() {
        let mut a = H264Assembler::new();
        prime(&mut a);
        // NRI=2, type=1（delta）的 FU-A，两片。indicator = (NRI<<5)|28 = 0x5C，
        // 重建后的 NAL 头应为 (indicator & 0xE0) | type = 0x41。
        let start = [0x5Cu8, 0x80 | 0x01, 0xAA, 0xBB];
        let end = [0x5Cu8, 0x40 | 0x01, 0xCC];
        let o = a.push(&pkt(3, 4000, false, &start));
        assert!(o.units.is_empty());
        let o = a.push(&pkt(4, 4000, true, &end));
        assert_eq!(o.units.len(), 1);
        assert_eq!(o.units[0].nalus, vec![vec![0x41, 0xAA, 0xBB, 0xCC]]);
        assert!(!o.units[0].keyframe);
    }

    #[test]
    fn fu_a_single_fragment_with_start_and_end_works() {
        let mut a = H264Assembler::new();
        prime(&mut a);
        let o = a.push(&pkt(3, 4000, true, &[0x5C, 0xC0 | 0x01, 0x77]));
        assert_eq!(o.units[0].nalus, vec![vec![0x41, 0x77]]);
    }

    #[test]
    fn orphan_fu_a_continuation_and_interrupted_fu_are_dropped() {
        let mut a = H264Assembler::new();
        prime(&mut a);
        // prime 用了 seq 0,1,2；下一个是 3
        // 1) 没有起始片的续片
        let o = a.push(&pkt(3, 4000, false, &[0x5C, 0x01, 0x11]));
        assert!(o.units.is_empty());
        let o = a.push(&pkt(4, 4000, true, &[0x5C, 0x41, 0x22])); // 结束片
        assert!(
            o.units.is_empty(),
            "an orphan continuation fragment cannot produce a frame"
        );
        assert!(a.awaiting_idr());
        // 恢复
        let o = a.push(&pkt(5, 5000, true, &[0x65, 0x01]));
        assert_eq!(o.units.len(), 1);
        // 2) FU-A 起始片后，未结束就来了普通 NAL → 整帧作废
        let o = a.push(&pkt(6, 6000, false, &[0x5C, 0x80 | 0x01, 0x11]));
        assert!(o.units.is_empty());
        let o = a.push(&pkt(7, 6000, true, &[0x41, 0x22]));
        assert!(
            o.units.is_empty(),
            "an AU holding an interrupted FU-A cannot be emitted"
        );
        assert!(a.awaiting_idr());
        let o = a.push(&pkt(8, 7000, true, &[0x41, 0x33]));
        assert!(o.units.is_empty());
        let o = a.push(&pkt(9, 8000, true, &[0x65, 0x01]));
        assert_eq!(o.units.len(), 1);
        // 3) FU-A 没收完就碰到 marker → 丢弃
        let o = a.push(&pkt(10, 9000, true, &[0x7C, 0x80 | 0x05, 0x11]));
        assert!(o.units.is_empty());
        assert!(a.awaiting_idr());
    }

    #[test]
    fn sequence_gap_drops_au_and_waits_for_next_idr() {
        let mut a = H264Assembler::new();
        prime(&mut a); // seq 0..=2
        // seq 3 丢失：下一个包直接是 seq 4 的 delta
        let o = a.push(&pkt(4, 4000, true, &[0x41, 0x01]));
        assert!(o.units.is_empty());
        // 后续完整 delta 仍不能放行
        let o = a.push(&pkt(5, 5000, true, &[0x41, 0x02]));
        assert!(o.units.is_empty());
        assert!(a.awaiting_idr());
        // IDR 恢复
        let o = a.push(&pkt(6, 6000, true, &[0x65, 0x03]));
        assert_eq!(o.units.len(), 1);
        assert!(o.units[0].keyframe);
        // 恢复后 delta 正常
        let o = a.push(&pkt(7, 7000, true, &[0x41, 0x04]));
        assert_eq!(o.units.len(), 1);
    }

    #[test]
    fn gap_inside_au_discards_that_au() {
        let mut a = H264Assembler::new();
        prime(&mut a); // seq 0..=2
        // 一个 IDR 分两片：seq 3 收到，seq 4 丢了，seq 5 是结束片
        let o = a.push(&pkt(3, 4000, false, &[0x65, 0x80 | 0x05, 0xAA]));
        assert!(o.units.is_empty());
        let o = a.push(&pkt(5, 4000, true, &[0x65, 0x40 | 0x05, 0xBB]));
        assert!(
            o.units.is_empty(),
            "a truncated IDR cannot be emitted either"
        );
        assert!(a.awaiting_idr());
        let o = a.push(&pkt(6, 5000, true, &[0x65, 0xCC]));
        assert_eq!(o.units.len(), 1);
    }

    #[test]
    fn late_or_duplicate_packet_is_ignored_without_loss() {
        let mut a = H264Assembler::new();
        prime(&mut a); // seq 0..=2 → next=3
        // 重复的 seq 1（迟到）
        let o = a.push(&pkt(1, 1000, false, PPS));
        assert!(!o.config_updated);
        assert!(o.units.is_empty());
        assert!(!a.awaiting_idr());
        // 正常 delta 仍应放行（next 仍是 3）
        let o = a.push(&pkt(3, 4000, true, &[0x41, 0x01]));
        assert_eq!(o.units.len(), 1);
    }

    #[test]
    fn timestamp_change_ends_previous_access_unit_without_marker() {
        let mut a = H264Assembler::new();
        prime(&mut a); // seq 0..=2，ts=1000
        // 同 ts 的第二个 slice，不收 marker
        let o = a.push(&pkt(3, 1000, false, &[0x41, 0x0A]));
        assert!(o.units.is_empty());
        // 下一个包时间戳变了 → 上一个 AU 收尾
        let o = a.push(&pkt(4, 4000, true, &[0x41, 0x0B]));
        assert_eq!(o.units.len(), 2);
        assert_eq!(o.units[0].rtp_timestamp, 1000);
        assert_eq!(o.units[0].nalus, vec![vec![0x41, 0x0A]]);
        assert!(!o.units[0].keyframe);
        assert_eq!(o.units[1].rtp_timestamp, 4000);
    }

    #[test]
    fn timestamp_change_after_marker_starts_a_new_au() {
        let mut a = H264Assembler::new();
        prime(&mut a); // ts=1000 with marker
        let o = a.push(&pkt(3, 4000, false, &[0x41, 0x0A]));
        assert!(o.units.is_empty());
        let o = a.push(&pkt(4, 4000, true, &[0x41, 0x0B]));
        assert_eq!(o.units.len(), 1);
        assert_eq!(o.units[0].nalus, vec![vec![0x41, 0x0A], vec![0x41, 0x0B]]);
    }

    #[test]
    fn sps_pps_update_flags_config_changed_once() {
        let mut a = H264Assembler::new();
        prime(&mut a);
        let sps2 = [0x67u8, 0x64, 0x00, 0x28, 0x01];
        // 新 SPS 一到达（PPS 已有）就报告配置更新：调用方必须在同一 AU 的帧之前重发 config。
        let o = a.push(&pkt(3, 4000, false, &sps2));
        assert!(
            o.config_updated,
            "a new SPS taking effect must report a config update"
        );
        assert!(o.units.is_empty());
        let o = a.push(&pkt(4, 4000, true, &[0x65, 0x01]));
        assert!(!o.config_updated, "config is reported only once");
        assert_eq!(a.config().unwrap().sps, sps2);
        assert!(o.units[0].keyframe);
        // 相同的 SPS/PPS 再来一次不算更新
        let o = a.push(&pkt(5, 5000, false, &sps2));
        let o2 = a.push(&pkt(6, 5000, true, PPS));
        assert!(!o.config_updated && !o2.config_updated);
    }

    #[test]
    fn idr_without_parameter_sets_is_not_emitted() {
        let mut a = H264Assembler::new();
        let o = a.push(&pkt(0, 1000, true, &[0x65, 0x01]));
        assert!(o.units.is_empty());
        // 参数集晚到：仍需等下一个 IDR（旧 IDR 已经丢了，不能拿它当恢复点）
        a.push(&pkt(1, 0, false, SPS));
        a.push(&pkt(2, 0, false, PPS));
        assert!(a.config().is_some());
        let o = a.push(&pkt(3, 2000, true, &[0x41, 0x01]));
        assert!(o.units.is_empty());
        let o = a.push(&pkt(4, 3000, true, &[0x65, 0x02]));
        assert_eq!(o.units.len(), 1);
    }

    #[test]
    fn non_vcl_nalus_are_ignored_and_unsupported_packets_mark_loss() {
        let mut a = H264Assembler::new();
        prime(&mut a); // next seq = 3
        // SEI（type 6）被忽略，不影响 AU
        let o = a.push(&pkt(3, 4000, false, &[0x06, 0x05, 0x01]));
        assert!(o.units.is_empty());
        let o = a.push(&pkt(4, 4000, true, &[0x41, 0x01]));
        assert_eq!(o.units.len(), 1);
        // FU-B（29）不支持 → 丢帧等 IDR
        let o = a.push(&pkt(5, 5000, true, &[0x41, 0x01]));
        assert_eq!(o.units.len(), 1);
        let o = a.push(&pkt(6, 6000, false, &[0x1D, 0x80, 0x01, 0x02])); // type 29
        assert!(o.units.is_empty());
        assert!(a.awaiting_idr());
    }

    #[test]
    fn sequence_numbers_wrap_around() {
        let mut a = H264Assembler::new();
        a.push(&pkt(65534, 1000, false, SPS));
        a.push(&pkt(65535, 1000, false, PPS));
        let o = a.push(&pkt(0, 1000, true, &[0x65, 0x01]));
        assert_eq!(o.units.len(), 1);
        let o = a.push(&pkt(1, 2000, true, &[0x41, 0x02]));
        assert_eq!(o.units.len(), 1);
    }

    #[test]
    fn mark_loss_discards_inflight_au() {
        let mut a = H264Assembler::new();
        prime(&mut a);
        let o = a.push(&pkt(3, 4000, false, &[0x41, 0x01]));
        assert!(o.units.is_empty());
        a.mark_loss();
        assert!(a.awaiting_idr());
        let o = a.push(&pkt(4, 5000, true, &[0x41, 0x02]));
        assert!(o.units.is_empty());
        let o = a.push(&pkt(5, 6000, true, &[0x65, 0x03]));
        assert_eq!(o.units.len(), 1);
    }
}
