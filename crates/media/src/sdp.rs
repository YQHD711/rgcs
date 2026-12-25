//! SDP（RFC 4566）最小解析：只关心「有没有 H.264 视频轨、payload type 是多少、控制 URL 是什么」。

/// 选中的 H.264 视频轨。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct H264Track {
    /// 动态 payload type（rtpmap 里的数字，通常 96..=127）。
    pub payload_type: u8,
    /// RTP 时钟频率（H.264 恒为 90000；rtpmap 里写别的值视为不合法，不选）。
    pub clock_rate: u32,
    /// `a=control:` 值（相对或绝对 URL）；没有则为 None。
    pub control: Option<String>,
    /// 对应 payload type 的 `a=fmtp:` 原文（例如 `packetization-mode=1;profile-level-id=42E01F`）。
    pub fmtp: Option<String>,
    /// 从 fmtp 中解析出的 packetization-mode（缺省按 RFC 6184 为 1 吗？——缺省其实是 0，这里保留原始值供上层判断）。
    pub packetization_mode: Option<u8>,
}

/// 选中的 H.265/HEVC 视频轨。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct H265Track {
    pub payload_type: u8,
    /// H.265 恒为 90000 Hz。
    pub clock_rate: u32,
    pub control: Option<String>,
    /// 对应 payload type 的 `a=fmtp:` 原文。
    pub fmtp: Option<String>,
}

/// 音频编码（只关心可由 Web Audio 解码的 G.711）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    /// PCMU / μ-law（8 kHz，RTP PT 0）。
    Pcmu,
    /// PCMA / A-law（8 kHz，RTP PT 8）。
    Pcma,
}

/// 选中的 G.711 音频轨。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTrack {
    pub payload_type: u8,
    pub codec: AudioCodec,
    pub control: Option<String>,
}

/// SDP 摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SdpInfo {
    /// 第一条可用的 H.264 视频轨。
    pub h264: Option<H264Track>,
    /// 第一条可用的 H.265/HEVC 视频轨（H.264 不可用时的回退）。
    pub h265: Option<H265Track>,
    /// 非 H.264/H.265 的视频编码名（如 `VP8`、`AV1`），用于 unsupported 的说明。
    pub other_video: Vec<String>,
    /// 是否出现过 `m=video` 段。
    pub has_video: bool,
    /// 第一条 G.711 音频轨（PCMU 优先），用于可选的音频通道。
    pub audio: Option<AudioTrack>,
}

struct Section {
    is_video: bool,
    is_audio: bool,
    formats: Vec<String>,
    rtpmap: Vec<(u8, String, u32)>,
    fmtp: Vec<(u8, String)>,
    control: Option<String>,
}

fn parse_rtpmap(value: &str) -> Option<(u8, String, u32)> {
    // 形如 `96 H264/90000` 或 `0 PCMU/8000/1`
    let mut it = value.split_whitespace();
    let pt: u8 = it.next()?.parse().ok()?;
    let enc = it.next()?;
    let mut parts = enc.split('/');
    let name = parts.next()?.to_string();
    let clock: u32 = parts.next()?.parse().ok()?;
    if name.is_empty() {
        return None;
    }
    Some((pt, name, clock))
}

fn parse_fmtp(value: &str) -> Option<(u8, String)> {
    let value = value.trim();
    let (pt, rest) = value.split_once(char::is_whitespace)?;
    let pt: u8 = pt.parse().ok()?;
    Some((pt, rest.trim().to_string()))
}

fn fmtp_param(fmtp: &str, key: &str) -> Option<String> {
    for part in fmtp.split(';') {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=') {
            if k.trim().eq_ignore_ascii_case(key) {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// 解析 SDP 文本，选择第一条 H.264/90000 视频轨（优先 fmtp 里声明 `packetization-mode=1` 的）。
///
/// 规则：只认媒体级属性；`m=video` 行里列出的 payload type 必须与 `a=rtpmap` 对得上。
pub fn parse_sdp(text: &str) -> SdpInfo {
    let mut sections: Vec<Section> = Vec::new();
    let mut cur: Option<Section> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("m=") {
            if let Some(s) = cur.take() {
                sections.push(s);
            }
            let mut it = rest.split_whitespace();
            let media = it.next().unwrap_or("");
            let _port = it.next();
            let _proto = it.next();
            let formats: Vec<String> = it.map(str::to_string).collect();
            cur = Some(Section {
                is_video: media.eq_ignore_ascii_case("video"),
                is_audio: media.eq_ignore_ascii_case("audio"),
                formats,
                rtpmap: Vec::new(),
                fmtp: Vec::new(),
                control: None,
            });
            continue;
        }
        let Some(sec) = cur.as_mut() else {
            continue; // 会话级属性（v=/o=/s=/t=/a=recvonly ...）忽略
        };
        if sec.is_audio {
            if let Some(v) = line.strip_prefix("a=rtpmap:") {
                if let Some(m) = parse_rtpmap(v) {
                    sec.rtpmap.push(m);
                }
            } else if let Some(v) = line.strip_prefix("a=control:") {
                let v = v.trim();
                if !v.is_empty() && sec.control.is_none() {
                    sec.control = Some(v.to_string());
                }
            }
        }
        if sec.is_video {
            if let Some(v) = line.strip_prefix("a=rtpmap:") {
                if let Some(m) = parse_rtpmap(v) {
                    sec.rtpmap.push(m);
                }
            } else if let Some(v) = line.strip_prefix("a=fmtp:") {
                if let Some(m) = parse_fmtp(v) {
                    sec.fmtp.push(m);
                }
            } else if let Some(v) = line.strip_prefix("a=control:") {
                let v = v.trim();
                if !v.is_empty() && sec.control.is_none() {
                    sec.control = Some(v.to_string());
                }
            }
        }
    }
    if let Some(s) = cur.take() {
        sections.push(s);
    }

    let mut info = SdpInfo::default();
    for sec in &sections {
        if !sec.is_video {
            continue;
        }
        info.has_video = true;
        for (pt, name, clock) in &sec.rtpmap {
            if !sec.formats.iter().any(|f| f == &pt.to_string()) {
                continue; // rtpmap 指向的 PT 没在 m= 行里声明
            }
            if name.eq_ignore_ascii_case("H264") {
                if *clock != 90_000 {
                    continue;
                }
                let fmtp = sec
                    .fmtp
                    .iter()
                    .find(|(p, _)| p == pt)
                    .map(|(_, v)| v.clone());
                let packetization_mode = fmtp
                    .as_deref()
                    .and_then(|f| fmtp_param(f, "packetization-mode"))
                    .and_then(|v| v.parse::<u8>().ok());
                let cand = H264Track {
                    payload_type: *pt,
                    clock_rate: *clock,
                    control: sec.control.clone(),
                    fmtp,
                    packetization_mode,
                };
                // packetization-mode=1 优先；否则保留第一个 H.264 候选。
                let better = match &info.h264 {
                    None => true,
                    Some(prev) => {
                        prev.packetization_mode != Some(1) && cand.packetization_mode == Some(1)
                    }
                };
                if better {
                    info.h264 = Some(cand);
                }
            } else if name.eq_ignore_ascii_case("H265") || name.eq_ignore_ascii_case("HEVC") {
                if *clock != 90_000 {
                    continue;
                }
                let fmtp = sec
                    .fmtp
                    .iter()
                    .find(|(p, _)| p == pt)
                    .map(|(_, v)| v.clone());
                if info.h265.is_none() {
                    info.h265 = Some(H265Track {
                        payload_type: *pt,
                        clock_rate: *clock,
                        control: sec.control.clone(),
                        fmtp,
                    });
                }
            } else {
                // 只列视频编码（静态 PT 如 H261 也可能没有 rtpmap，这里只看 rtpmap 声明的）
                let upper = name.to_ascii_uppercase();
                if !info.other_video.contains(&upper) {
                    info.other_video.push(upper);
                }
            }
        }
    }

    // 音频轨：只认 PCMU/PCMA 且时钟 8000（G.711 固定 8 kHz）。PCMU 优先。
    for sec in &sections {
        if !sec.is_audio {
            continue;
        }
        for (pt, name, clock) in &sec.rtpmap {
            if *clock != 8_000 || !sec.formats.iter().any(|f| f == &pt.to_string()) {
                continue;
            }
            let codec = if name.eq_ignore_ascii_case("PCMU") || *pt == 0 {
                AudioCodec::Pcmu
            } else if name.eq_ignore_ascii_case("PCMA") || *pt == 8 {
                AudioCodec::Pcma
            } else {
                continue;
            };
            let better = match &info.audio {
                None => true,
                Some(prev) => prev.codec == AudioCodec::Pcma && codec == AudioCodec::Pcmu,
            };
            if better {
                info.audio = Some(AudioTrack {
                    payload_type: *pt,
                    codec,
                    control: sec.control.clone(),
                });
            }
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    const SDP_CAMERA: &str = "v=0\r\n\
o=- 123456 1 IN IP4 192.168.1.50\r\n\
s=Media Server\r\n\
c=IN IP4 0.0.0.0\r\n\
t=0 0\r\n\
a=control:*\r\n\
m=audio 0 RTP/AVP 97\r\n\
a=rtpmap:97 MPEG4-GENERIC/48000/1\r\n\
a=control:trackID=2\r\n\
m=video 0 RTP/AVP 96\r\n\
a=rtpmap:96 H264/90000\r\n\
a=fmtp:96 packetization-mode=1;profile-level-id=42E01F;sprop-parameter-sets=Z0LAH9oBQBboQAAAAwBAAAAPI8YMqA==,aM48gA==\r\n\
a=control:trackID=1\r\n";

    #[test]
    fn selects_h264_video_track() {
        let info = parse_sdp(SDP_CAMERA);
        assert!(info.has_video);
        let t = info.h264.expect("should detect the H.264 video track");
        assert_eq!(t.payload_type, 96);
        assert_eq!(t.clock_rate, 90_000);
        assert_eq!(t.control.as_deref(), Some("trackID=1"));
        assert_eq!(t.packetization_mode, Some(1));
        assert!(t.fmtp.unwrap().contains("sprop-parameter-sets"));
        assert!(info.other_video.is_empty());
    }

    #[test]
    fn lf_only_and_rtpmap_ordering_do_not_matter() {
        let sdp = "v=0\nm=video 0 RTP/AVP 97 98\na=fmtp:98 packetization-mode=1\na=rtpmap:97 H264/90000\na=rtpmap:98 H264/90000\na=rtpmap:99 H264/90000\na=control:streamid=0\n";
        let info = parse_sdp(sdp);
        // 98 声明 packetization-mode=1，应优先于 97；99 未在 m= 行出现，不参与
        let t = info.h264.as_ref().unwrap();
        assert_eq!(t.payload_type, 98);
        assert_eq!(t.control.as_deref(), Some("streamid=0"));
    }

    #[test]
    fn h265_only_stream_is_selected() {
        let sdp = "v=0\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H265/90000\r\na=fmtp:96 sprop-vps=QAEMAf//AWAAAAMAkAAAAwAAAwBdlZgJ\r\na=control:trackID=0\r\n";
        let info = parse_sdp(sdp);
        assert!(info.h264.is_none());
        assert!(info.has_video);
        let t = info.h265.expect("should detect the H.265 video track");
        assert_eq!(t.payload_type, 96);
        assert_eq!(t.clock_rate, 90_000);
        assert_eq!(t.control.as_deref(), Some("trackID=0"));
        assert!(t.fmtp.unwrap().contains("sprop-vps"));
        assert!(info.other_video.is_empty());
    }

    #[test]
    fn unsupported_case_and_mixed_codecs() {
        let sdp = "m=video 0 RTP/AVP 96 97 98\r\na=rtpmap:96 VP8/90000\r\na=rtpmap:97 h265/90000\r\na=rtpmap:98 h264/90000\r\n";
        let info = parse_sdp(sdp);
        let t = info.h264.unwrap();
        assert_eq!(t.payload_type, 98, "codec names are case-insensitive");
        assert_eq!(t.packetization_mode, None);
        assert_eq!(info.h265.unwrap().payload_type, 97);
        assert_eq!(info.other_video, vec!["VP8".to_string()]);
    }

    #[test]
    fn selects_g711_audio_track_pcmu_preferred() {
        // SDP_CAMERA 里是 MPEG4-GENERIC/48000，不应被当作 G.711
        assert!(parse_sdp(SDP_CAMERA).audio.is_none());
        // PCMA + PCMU 同时存在：选 PCMU
        let sdp = "m=audio 0 RTP/AVP 8 0\r\n\
a=rtpmap:8 PCMA/8000\r\n\
a=rtpmap:0 PCMU/8000\r\n\
a=control:trackID=2\r\n";
        let info = parse_sdp(sdp);
        let a = info.audio.expect("should detect the G.711 audio track");
        assert_eq!(a.payload_type, 0);
        assert_eq!(a.codec, AudioCodec::Pcmu);
        assert_eq!(a.control.as_deref(), Some("trackID=2"));
        // 只有 PCMA 时选 PCMA；非 8k 不认
        let sdp2 = "m=audio 0 RTP/AVP 8\na=rtpmap:8 PCMA/8000\na=control:trackID=3\n";
        let a2 = parse_sdp(sdp2).audio.unwrap();
        assert_eq!(a2.codec, AudioCodec::Pcma);
        assert_eq!(a2.control.as_deref(), Some("trackID=3"));
        let sdp3 = "m=audio 0 RTP/AVP 97\na=rtpmap:97 MPEG4-GENERIC/48000\n";
        assert!(parse_sdp(sdp3).audio.is_none());
    }

    #[test]
    fn audio_only_or_empty_has_no_h264() {
        assert!(!parse_sdp("").has_video);
        assert!(parse_sdp("").h264.is_none());
        let sdp = "m=audio 0 RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n";
        let info = parse_sdp(sdp);
        assert!(!info.has_video);
        assert!(info.h264.is_none());
        assert!(info.other_video.is_empty());
    }

    #[test]
    fn h264_with_wrong_clock_is_not_selected() {
        let sdp = "m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/1000\r\n";
        assert!(parse_sdp(sdp).h264.is_none());
    }

    #[test]
    fn video_section_without_rtpmap_is_not_h264() {
        let sdp = "m=video 0 RTP/AVP 96\r\na=control:trackID=1\r\n";
        let info = parse_sdp(sdp);
        assert!(info.has_video);
        assert!(info.h264.is_none());
    }

    #[test]
    fn fmtp_parameter_lookup() {
        assert_eq!(
            fmtp_param(
                "packetization-mode=1; profile-level-id=42E01F",
                "PACKETIZATION-MODE"
            )
            .as_deref(),
            Some("1")
        );
        assert_eq!(fmtp_param("a=1;b=2", "c"), None);
    }
}
