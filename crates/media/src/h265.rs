//! H.265 / HEVC（RFC 7798）RTP depacketizer 与访问单元（AU）重组。
//!
//! 输入是 [`RtpPacket`] 的载荷（RTP 固定头已剥掉），输出是完整的访问单元。
//! HEVC 的 NAL 头是 **2 字节**（H.264 是 1 字节），NAL 类型 = `(header[0] >> 1) & 0x3f`：
//!
//! * 单个 NAL（type 0..=31，含 IDR_W_RADL=19 / IDR_N_LP=20）：直接进入当前 AU；
//! * AP（48）：一个包里聚合多个 NAL（每个前面 2 字节大端长度）；
//! * FU（49）：分片按 start/end 重组，重建 2 字节 NAL 头；
//! * VPS(32) / SPS(33) / PPS(34)：捕获为配置，不进入 AU 的 NAL 列表；
//! * AUD(35) / SEI(39,40) 等非 VCL NAL 被忽略。
//!
//! ## 完整性规则（与 h264 一致：宁可不送，也不送坏帧）
//!
//! * 序列号正向跳变 = 丢包；迟到/重复直接忽略；
//! * 丢包、FU 缺起始片/被其他 NAL 打断、AP 长度畸形 → 当前 AU 作废并等待下一个 IDR；
//! * AU 边界 = marker 置位，或 RTP 时间戳变化；
//! * 还没拿到 VPS+SPS+PPS 时不产出 AU；第一次产出帧前必须经历过 IDR。

use crate::rtp::RtpPacket;

/// HEVC NAL 类型：VPS / SPS / PPS / AUD / AP / FU。
pub const NAL_VPS: u8 = 32;
pub const NAL_SPS: u8 = 33;
pub const NAL_PPS: u8 = 34;
pub const NAL_AP: u8 = 48;
pub const NAL_FU: u8 = 49;
/// IDR_W_RADL / IDR_N_LP：可随机接入的关键帧 slice。
pub const NAL_IDR_W_RADL: u8 = 19;
pub const NAL_IDR_N_LP: u8 = 20;
/// H.265 RTP 时钟频率：90 kHz。
pub const RTP_CLOCK_HZ: u32 = 90_000;

/// 90 kHz RTP 时间戳 → 微秒（复用 h264 的算法，保持一致）。
pub fn timestamp_to_us(timestamp: u32) -> u64 {
    ((timestamp as u64) * 100 + 4) / 9
}

/// NAL 单元类型：2 字节头的第一个字节 `(b0 >> 1) & 0x3f`。
pub fn nal_type(nal: &[u8]) -> Option<u8> {
    if nal.len() < 2 {
        return None;
    }
    Some((nal[0] >> 1) & 0x3f)
}

/// 一个完整的、可解码的 HEVC 访问单元。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
    pub rtp_timestamp: u32,
    pub timestamp_us: u64,
    /// AU 中含 IDR slice（NAL type 19/20）。
    pub keyframe: bool,
    /// 仅 VCL NAL（type 0..=31），每个都是含 2 字节 NAL 头的完整 NAL；不含 VPS/SPS/PPS。
    pub nalus: Vec<Vec<u8>>,
}

/// 运行中捕获到的 VPS/SPS/PPS 参数集。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawHevcConfig {
    pub vps: Vec<u8>,
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
}

/// 一次 [`H265Assembler::push`] 的产物。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssemblerOutput {
    pub config_updated: bool,
    pub units: Vec<AccessUnit>,
}

/// H.265 over RTP 重组器。一个 RTP 会话对应一个实例。
#[derive(Debug)]
pub struct H265Assembler {
    next_seq: Option<u16>,
    await_idr: bool,
    broken: bool,
    cur_ts: Option<u32>,
    cur_nalus: Vec<Vec<u8>>,
    cur_has_idr: bool,
    /// 正在重组的 FU（已含重建的 2 字节 NAL 头）。
    fu: Option<Vec<u8>>,
    drop_fu: bool,
    vps: Option<Vec<u8>>,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    config_dirty: bool,
}

impl Default for H265Assembler {
    fn default() -> Self {
        Self::new()
    }
}

impl H265Assembler {
    pub fn new() -> Self {
        Self {
            next_seq: None,
            await_idr: true,
            broken: false,
            cur_ts: None,
            cur_nalus: Vec::new(),
            cur_has_idr: false,
            fu: None,
            drop_fu: false,
            vps: None,
            sps: None,
            pps: None,
            config_dirty: false,
        }
    }

    /// 当前捕获到的 VPS+SPS+PPS；缺任意一个返回 None。
    pub fn config(&self) -> Option<RawHevcConfig> {
        match (&self.vps, &self.sps, &self.pps) {
            (Some(vps), Some(sps), Some(pps)) => Some(RawHevcConfig {
                vps: vps.clone(),
                sps: sps.clone(),
                pps: pps.clone(),
            }),
            _ => None,
        }
    }

    pub fn awaiting_idr(&self) -> bool {
        self.await_idr
    }

    /// 流异常时调用：丢弃当前 AU 并等待下一个 IDR。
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
                    return out; // 迟到/重复
                }
                self.mark_loss();
            }
        }
        self.next_seq = Some(seq.wrapping_add(1));

        if let Some(cur) = self.cur_ts {
            if cur != pkt.timestamp {
                self.finish_au(&mut out);
            }
        }
        if self.cur_ts.is_none() {
            self.cur_ts = Some(pkt.timestamp);
        }
        self.ingest_payload(pkt.payload);
        if self.config_dirty && self.vps.is_some() && self.sps.is_some() && self.pps.is_some() {
            self.config_dirty = false;
            out.config_updated = true;
        }
        if pkt.marker {
            self.finish_au(&mut out);
        }
        out
    }

    /// 收尾当前 AU：完整才产出（必要时要求 IDR）。
    fn finish_au(&mut self, out: &mut AssemblerOutput) {
        let ts = self.cur_ts.take();
        let nalus = std::mem::take(&mut self.cur_nalus);
        let has_idr = std::mem::take(&mut self.cur_has_idr);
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
            if !has_idr || self.config().is_none() {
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

    /// 消费一个 RTP 载荷（可能包含 AP / FU / 单 NAL / 参数集）。
    fn ingest_payload(&mut self, payload: &[u8]) {
        if payload.len() < 2 {
            self.broken = true;
            return;
        }
        let ty = (payload[0] >> 1) & 0x3f;
        match ty {
            NAL_VPS | NAL_SPS | NAL_PPS => {
                // 参数集更新打断正在进行的 FU：当前 AU 作废。
                if self.fu.is_some() {
                    self.fu = None;
                    self.drop_fu = false;
                    self.broken = true;
                }
                self.store_config(ty, payload);
            }
            NAL_AP => self.ingest_ap(payload),
            NAL_FU => self.ingest_fu(payload),
            0..=31 => {
                if self.drop_fu {
                    return;
                }
                if self.fu.is_some() {
                    // FU 未结束就来了单 NAL：FU 作废，等 IDR。
                    self.fu = None;
                    self.broken = true;
                    return;
                }
                self.push_nal(payload.to_vec(), ty);
            }
            _ => {
                // AUD(35) / SEI(39,40) / 未知非 VCL：忽略，不影响 AU 完整性。
            }
        }
    }

    fn store_config(&mut self, ty: u8, nal: &[u8]) {
        let slot = match ty {
            NAL_VPS => &mut self.vps,
            NAL_SPS => &mut self.sps,
            NAL_PPS => &mut self.pps,
            _ => return,
        };
        if slot.as_deref() != Some(nal) {
            *slot = Some(nal.to_vec());
            self.config_dirty = true;
        }
    }

    /// AP（type 48）：`[2 字节头][u16BE len][nal]...`。
    fn ingest_ap(&mut self, payload: &[u8]) {
        if self.drop_fu {
            return;
        }
        if self.fu.is_some() {
            self.fu = None;
            self.broken = true;
        }
        let mut off = 2;
        while off < payload.len() {
            if off + 2 > payload.len() {
                self.broken = true;
                return;
            }
            let len = u16::from_be_bytes([payload[off], payload[off + 1]]) as usize;
            off += 2;
            if len == 0 || off + len > payload.len() {
                self.broken = true;
                return;
            }
            let nal = &payload[off..off + len];
            off += len;
            if nal.len() < 2 {
                self.broken = true;
                return;
            }
            let ty = (nal[0] >> 1) & 0x3f;
            match ty {
                NAL_VPS | NAL_SPS | NAL_PPS => self.store_config(ty, nal),
                0..=31 => self.push_nal(nal.to_vec(), ty),
                _ => {} // AP 里的 AUD/SEI 忽略
            }
        }
    }

    /// FU（type 49）：第二字节 `S(bit7) E(bit6) type(bits0..4)`。
    fn ingest_fu(&mut self, payload: &[u8]) {
        if payload.len() < 4 {
            self.broken = true;
            return;
        }
        let fu_header = payload[2];
        let start = (fu_header & 0x80) != 0;
        let end = (fu_header & 0x40) != 0;
        let original_type = fu_header & 0x1f;
        if original_type == 0 || original_type > 31 {
            self.broken = true;
            return;
        }
        if self.drop_fu {
            if end {
                self.drop_fu = false;
            }
            return;
        }
        if start {
            // 重建 2 字节 NAL 头：字节 0 把类型换成 original_type（保留 forbidden_zero_bit 与
            // nuh_layer_id 最高位），字节 1（layer id 低位 + temporal_id_plus1）原样保留。
            let header = [(original_type << 1) | (payload[0] & 0x01), payload[1]];
            if self.fu.is_some() {
                self.broken = true;
            }
            let mut nal = Vec::with_capacity(payload.len());
            nal.extend_from_slice(&header);
            nal.extend_from_slice(&payload[3..]);
            self.fu = Some(nal);
        } else {
            let Some(nal) = self.fu.as_mut() else {
                // 没有起始片：吞掉后续分片，直到 end。
                self.drop_fu = !end;
                return;
            };
            if nal.len() > u32::MAX as usize {
                self.broken = true;
                self.fu = None;
                self.drop_fu = !end;
                return;
            }
            nal.extend_from_slice(&payload[3..]);
            if end {
                let nal = self.fu.take().expect("FU is being reassembled");
                self.push_nal(nal, original_type);
            }
        }
    }

    fn push_nal(&mut self, nal: Vec<u8>, ty: u8) {
        if ty == NAL_IDR_W_RADL || ty == NAL_IDR_N_LP {
            self.cur_has_idr = true;
        }
        self.cur_nalus.push(nal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtp::RtpPacket;

    const VPS: &[u8] = &[
        0x40, 0x01, 0x0c, 0xff, 0xff, 0xf8, 0xf8, 0x00, 0x00, 0x0f, 0x01, 0x01, 0x01, 0x80,
    ];
    const SPS: &[u8] = &[
        0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x03, 0x3c, 0xf0,
    ];
    const PPS: &[u8] = &[
        0x44, 0x01, 0xc0, 0xf1, 0xc0, 0x40, 0x00, 0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x00,
        0x78,
    ];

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

    fn seed_config(a: &mut H265Assembler) {
        let out = a.push(&pkt(1, 1000, false, VPS));
        assert!(!out.config_updated);
        a.push(&pkt(2, 1000, false, SPS));
        let out = a.push(&pkt(3, 1000, false, PPS));
        assert!(out.config_updated);
        assert!(a.config().is_some());
    }

    #[test]
    fn nal_type_and_timestamp() {
        assert_eq!(nal_type(&[0x40, 0x01]), Some(32)); // VPS
        assert_eq!(nal_type(&[0x26, 0x01]), Some(19)); // IDR_W_RADL
        assert_eq!(nal_type(&[0x02, 0x01]), Some(1)); // TRAIL_R
        assert_eq!(nal_type(&[0x00]), None);
        assert_eq!(timestamp_to_us(90_000), 1_000_000);
        assert_eq!(timestamp_to_us(1), 11); // 四舍五入 11.11
    }

    #[test]
    fn single_nal_idr_produces_access_unit() {
        let mut a = H265Assembler::new();
        seed_config(&mut a);
        let idr = [0x26, 0x01, 0xaa, 0xbb];
        let out = a.push(&pkt(4, 2000, true, &idr));
        assert!(!out.config_updated);
        assert_eq!(out.units.len(), 1);
        let u = &out.units[0];
        assert!(u.keyframe);
        assert_eq!(u.nalus, vec![idr.to_vec()]);
        assert_eq!(u.timestamp_us, timestamp_to_us(2000));
        assert!(!a.awaiting_idr());
    }

    #[test]
    fn delta_frame_before_idr_is_dropped_after_loss() {
        let mut a = H265Assembler::new();
        seed_config(&mut a);
        // 非 IDR slice
        let out = a.push(&pkt(4, 2000, true, &[0x02, 0x01, 0x11]));
        assert!(
            out.units.is_empty(),
            "a delta frame before any IDR must not be emitted"
        );
        // 丢包 → 标丢失，再送 IDR 恢复
        a.mark_loss();
        let out = a.push(&pkt(6, 3000, false, VPS)); // 参数集不结束 AU
        assert!(out.units.is_empty());
        let out = a.push(&pkt(7, 4000, true, &[0x26, 0x01, 0x99]));
        assert_eq!(out.units.len(), 1);
        assert!(out.units[0].keyframe);
        let _ = out;
    }

    #[test]
    fn fu_reassembles_and_interruption_waits_for_idr() {
        let mut a = H265Assembler::new();
        seed_config(&mut a);
        // FU start: type 49 = 0x62, temporal id 0 => second byte 0x01, fu header start|type19
        let start = [0x62, 0x01, 0x80 | 19, 0xaa, 0xbb];
        let mid = [0x62, 0x01, 19, 0xcc];
        let end = [0x62, 0x01, 0x40 | 19, 0xdd];
        a.push(&pkt(4, 3000, false, &start));
        a.push(&pkt(5, 3000, false, &mid));
        let out = a.push(&pkt(6, 3000, true, &end));
        assert_eq!(out.units.len(), 1);
        let nal = &out.units[0].nalus[0];
        assert_eq!(nal_type(nal), Some(19));
        assert_eq!(&nal[2..], &[0xaa, 0xbb, 0xcc, 0xdd]);
        assert!(out.units[0].keyframe);

        // 被打断的 FU（缺 end）→ 作废，等 IDR
        let mut b = H265Assembler::new();
        seed_config(&mut b);
        b.push(&pkt(4, 3000, false, &start));
        let out = b.push(&pkt(5, 3000, true, &[0x02, 0x01, 0x11]));
        assert!(out.units.is_empty());
        assert!(b.awaiting_idr());
    }

    #[test]
    fn ap_aggregates_parameter_sets_and_slices() {
        let mut a = H265Assembler::new();
        let mut ap = vec![(NAL_AP << 1), 0x01];
        for nal in [VPS, SPS, PPS] {
            ap.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            ap.extend_from_slice(nal);
        }
        let out = a.push(&pkt(1, 1000, false, &ap));
        assert!(out.config_updated);
        assert!(a.config().is_some());
        // 再送 AP 聚合 IDR
        let mut ap2 = vec![(NAL_AP << 1), 0x01];
        ap2.extend_from_slice(&4u16.to_be_bytes());
        ap2.extend_from_slice(&[0x26, 0x01, 0x77, 0x88]);
        let out = a.push(&pkt(2, 2000, true, &ap2));
        assert_eq!(out.units.len(), 1);
        assert_eq!(out.units[0].nalus.len(), 1);
    }

    #[test]
    fn late_and_duplicate_packets_ignored() {
        let mut a = H265Assembler::new();
        seed_config(&mut a);
        a.push(&pkt(10, 100, false, &[0x26, 0x01, 0x01]));
        let out = a.push(&pkt(9, 100, true, &[0x26, 0x01, 0x02])); // 迟到
        assert!(out.units.is_empty());
        let out = a.push(&pkt(10, 100, true, &[0x26, 0x01, 0x03])); // 重复
        assert!(out.units.is_empty());
    }

    #[test]
    fn malformed_fu_without_start_is_swallowed_until_end() {
        let mut a = H265Assembler::new();
        seed_config(&mut a);
        a.push(&pkt(4, 3000, false, &[0x62, 0x01, 19, 0xaa])); // 无 start
        a.push(&pkt(5, 3000, false, &[0x62, 0x01, 19, 0xbb]));
        let out = a.push(&pkt(6, 3000, true, &[0x62, 0x01, 0x40 | 19, 0xcc]));
        assert!(out.units.is_empty());
        // 下一个 IDR 可以恢复
        let out = a.push(&pkt(7, 4000, true, &[0x26, 0x01, 0x99]));
        assert_eq!(out.units.len(), 1);
    }
}
