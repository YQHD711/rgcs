//! MAVLink v2 消息签名（GAP 5.10）：会话侧配置、计数器、单调时间戳与水位持久化。
//!
//! 语义以 `mavlink 0.21` 的 `mav2-message-signing` 为准：
//! * 发送：v2 帧置 IFLAG_SIGNED，尾部追加 link_id + 48bit 时间戳（2015-01-01 起的 10µs 计数）+ SHA-256/48 签名；
//! * 接收：用 `SigningData::verify_signature` 校验签名并按 (link_id, sysid, compid) 做流内防重放；
//! * v1 与未签名的 v2 帧都按 `allow_unsigned` 处理。
//!
//! 发送侧不用 `SigningData::sign_message`：它的内部时间戳是私有的、只跟系统时钟走，
//! 跨重启无法保证严格递增。这里用同一个 crate 的公开 `MAVLinkV2MessageRaw` API 自行封签，
//! 时间戳来自共享的 `AtomicU64` 水位（gcsd 负责把水位落到数据目录）。
//! 接收侧仍直接使用 `SigningData::verify_signature`，防重放状态由它维护。

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// MAVLink 签名时间戳的 Unix 基线：2015-01-01T00:00:00Z。
pub const SIG_EPOCH_UNIX_SECS: u64 = 1_420_070_400;
/// 每秒 100000 个时间戳刻度（10 µs）。
pub const TIMESTAMP_TICKS_PER_SEC: u64 = 100_000;

/// 当前时间换算为签名时间戳（10 µs，自 2015-01-01 起）。时钟早于基线时返回 0。
pub fn timestamp_now() -> u64 {
    let micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros())
        .unwrap_or(0);
    let base = u128::from(SIG_EPOCH_UNIX_SECS) * 1_000_000;
    (micros.saturating_sub(base) / 10) as u64
}

/// 取出下一个严格递增的时间戳并写回水位：`next = max(prev + 1, now)`。
///
/// 多线程并发调用时用 CAS 重试，任何两次调用拿到的值都不相同。
/// 只有水位到达 `u64::MAX` 才会失去严格递增性（实际不可能到达）。
pub fn next_timestamp(watermark: &AtomicU64) -> u64 {
    let now = timestamp_now();
    let mut cur = watermark.load(Ordering::Acquire);
    loop {
        let next = cur.saturating_add(1).max(now);
        match watermark.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return next,
            Err(actual) => cur = actual,
        }
    }
}

/// 会话签名配置。默认 `enabled = false`（不签名、不校验，行为与未引入签名前一致）。
#[derive(Debug, Clone, Default)]
pub struct SigningOptions {
    pub enabled: bool,
    /// 32 字节密钥（MAVLink signing secret key）。
    pub key: [u8; 32],
    /// 出站帧的 link id。
    pub link_id: u8,
    /// 是否接收未签名帧（含 MAVLink v1）；`false` = 严格模式，未签名一律拒收。
    pub allow_unsigned: bool,
    /// 已持久化的上一枚时间戳（0 = 无）。会话首帧时间戳保证严格大于它。
    pub min_timestamp: u64,
    /// 共享时间戳水位；每签一帧更新为刚用掉的值。`None` 时会话内部自建。
    pub timestamp: Option<Arc<AtomicU64>>,
}

/// 签名收发计数（会话持有，读数无锁）。
#[derive(Debug, Default)]
pub struct SigningCounters {
    /// 通过校验的签名帧。
    pub rx_signed: AtomicU64,
    /// 接收的未签名帧（v2 未置签名位，或 `allow_unsigned` 下放行的 v1）。
    pub rx_unsigned: AtomicU64,
    /// 签名帧校验失败：错误密钥、篡改、流内重放（时间戳不递增 / 新流过旧）。
    pub rx_bad: AtomicU64,
    /// 被丢弃的帧总数：`rx_bad` + 因未签名被拒的帧。
    pub rx_rejected: AtomicU64,
    /// 本会话已签名写出的帧数。
    pub tx_signed: AtomicU64,
}

impl SigningCounters {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> SigningStats {
        SigningStats {
            rx_signed: self.rx_signed.load(Ordering::Relaxed),
            rx_unsigned: self.rx_unsigned.load(Ordering::Relaxed),
            rx_bad: self.rx_bad.load(Ordering::Relaxed),
            rx_rejected: self.rx_rejected.load(Ordering::Relaxed),
            tx_signed: self.tx_signed.load(Ordering::Relaxed),
        }
    }
}

/// 签名计数快照（给 gcsd 组装 `signing.status`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SigningStats {
    pub rx_signed: u64,
    pub rx_unsigned: u64,
    pub rx_bad: u64,
    pub rx_rejected: u64,
    pub tx_signed: u64,
}

impl SigningStats {
    /// 状态摘要：`disabled` / `signed` / `rejected` / `unsigned` / `waiting`。
    ///
    /// 收到过合法签名帧即 `signed`（同时保留 rx_bad 计数供界面提示）；
    /// 否则只要出现过被拒帧（坏签名或未签名被拒）就是 `rejected`；
    /// 否则收到过放行的未签名帧是 `unsigned`；尚未收到任何帧是 `waiting`。
    pub fn state(&self, enabled: bool) -> &'static str {
        if !enabled {
            return "disabled";
        }
        if self.rx_signed > 0 {
            "signed"
        } else if self.rx_rejected > 0 {
            "rejected"
        } else if self.rx_unsigned > 0 {
            "unsigned"
        } else {
            "waiting"
        }
    }
}

/// 从 `signing-state.json` 读取上次已用时间戳。文件不存在 → 0；损坏 → Err。
pub fn load_signing_timestamp(path: &Path) -> Result<u64, String> {
    let txt = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => {
            return Err(i18n::tr!(
                "be.fw_log.signing.read_timestamp_failed",
                "e" => e
            ));
        }
    };
    parse_signing_state(&txt)
}

fn parse_signing_state(txt: &str) -> Result<u64, String> {
    let t = txt.trim();
    if let Ok(v) = t.parse::<u64>() {
        return Ok(v);
    }
    let key = "\"last_timestamp\"";
    let Some(pos) = t.find(key) else {
        return Err(i18n::tr!("be.fw_log.signing.state_missing_timestamp"));
    };
    let rest = t[pos + key.len()..].trim_start();
    let Some(rest) = rest.strip_prefix(':') else {
        return Err(i18n::tr!("be.fw_log.signing.state_missing_colon"));
    };
    let digits: String = rest
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits
        .parse::<u64>()
        .map_err(|_| i18n::tr!("be.fw_log.signing.state_not_u64"))
}

/// 原子写 `signing-state.json`：先写临时文件再 rename，避免半截文件。
pub fn save_signing_timestamp(path: &Path, ts: u64) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| i18n::tr!("be.fw_log.signing.create_dir_failed", "e" => e))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, format!("{{\"last_timestamp\":{ts}}}\n"))
        .map_err(|e| i18n::tr!("be.fw_log.signing.write_timestamp_tmp_failed", "e" => e))?;
    std::fs::rename(&tmp, path)
        .map_err(|e| i18n::tr!("be.fw_log.signing.replace_timestamp_failed", "e" => e))
}

// ---------------------------------------------------------------------------
// 离线帧验签（供前端「MAVLink 签名」面板的验证器使用）
// ---------------------------------------------------------------------------

/// 单条 MAVLink v2 帧的离线验签结果（只验证 SHA-256/48 是否匹配给定密钥）。
///
/// **不检查** CRC-16、消息是否在方言里定义、时间戳是否过旧/重放：这些是会话/实时链路
/// 的职责；离线工具只看「这条帧的签名是否由该密钥签出、帧内容是否被改动」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameVerification {
    pub signed: bool,
    pub valid: bool,
    pub sysid: u32,
    pub compid: u8,
    pub msgid: u32,
    pub sequence: u8,
    pub payload_len: u8,
    pub incompat_flags: u8,
    pub compat_flags: u8,
    /// 仅签名帧有意义；未签名帧为 0。
    pub link_id: u8,
    /// 48-bit 原始时间戳（2015-01-01 起的 10µs 计数）；未签名帧为 0。
    pub timestamp: u64,
    /// 帧里携带的 6 字节签名；未签名帧为全 0。
    pub signature: [u8; 6],
    /// 用给定密钥重算出的 6 字节签名；未签名帧为全 0。
    pub computed_signature: [u8; 6],
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_hex_allow_ws(text: &str) -> Result<Vec<u8>, String> {
    let raw: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if raw.is_empty() {
        return Err(i18n::tr!("be.fw_log.signing.frame_hex_empty"));
    }
    if raw.len() % 2 != 0 {
        return Err(i18n::tr!(
            "be.fw_log.signing.frame_hex_odd_len",
            "count" => raw.len()
        ));
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    for (i, pair) in raw.chunks_exact(2).enumerate() {
        let hi = hex_nibble(pair[0])
            .ok_or_else(|| i18n::tr!("be.fw_log.signing.frame_hex_bad_nibble", "index" => i + 1))?;
        let lo = hex_nibble(pair[1])
            .ok_or_else(|| i18n::tr!("be.fw_log.signing.frame_hex_bad_nibble", "index" => i + 1))?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

/// 按设置/验证器同一口径解析签名密钥：恰好 64 位十六进制（容忍首尾空白与大小写），拒绝全 0。
pub fn parse_signing_key_hex(text: &str) -> Result<[u8; 32], String> {
    let s = text.trim();
    if s.len() != 64 || !s.bytes().all(|b| hex_nibble(b).is_some()) {
        return Err(i18n::tr!("be.fw_log.signing.key_not_hex64"));
    }
    let bytes = decode_hex_allow_ws(s)?;
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    if key.iter().all(|b| *b == 0) {
        return Err(i18n::tr!("be.fw_log.signing.key_all_zero"));
    }
    Ok(key)
}

/// 验证一条原始 MAVLink v2 帧：要求单帧、长度与头部声明一致；签名帧用给定密钥重算比较。
///
/// 返回 Ok 表示帧结构可解析（未签名帧返回 signed=false, valid=false）；
/// 输入不是十六进制、不是 v2、被截断、含多余字节或 incompat flags 未知时返回 Err。
pub fn verify_v2_frame(bytes: &[u8], key: &[u8; 32]) -> Result<FrameVerification, String> {
    use mavlink::MAVLinkV2MessageRaw;
    use mavlink::consts::MAX_FRAME_SIZE;
    use mavlink::consts::v2::{
        IFLAG_SIGNED, IFLAG_SYSID32, MIN_HEADER_SIZE, SIGNATURE_SIZE, SIGNATURE_VALUE_SIZE,
        SUPPORTED_IFLAGS, SYSID32_EXTRA_HEADER_SIZE,
    };

    let Some(&first) = bytes.first() else {
        return Err(i18n::tr!("be.fw_log.signing.frame_empty"));
    };
    if first == 0xFE {
        return Err(i18n::tr!("be.fw_log.signing.frame_v1_unsupported"));
    }
    if first != 0xFD {
        return Err(i18n::tr!(
            "be.fw_log.signing.frame_bad_stx",
            "first" => format!("{first:02X}")
        ));
    }
    if bytes.len() > MAX_FRAME_SIZE {
        return Err(i18n::tr!(
            "be.fw_log.signing.frame_too_long",
            "len" => bytes.len(),
            "max" => MAX_FRAME_SIZE
        ));
    }
    if bytes.len() < 5 {
        return Err(i18n::tr!(
            "be.fw_log.signing.frame_too_short",
            "len" => bytes.len()
        ));
    }
    let payload_len = usize::from(bytes[1]);
    let incompat_flags = bytes[2];
    if incompat_flags & !SUPPORTED_IFLAGS != 0 {
        return Err(i18n::tr!(
            "be.fw_log.signing.frame_bad_incompat_flags",
            "flags" => format!("{incompat_flags:02X}")
        ));
    }
    let signed = incompat_flags & IFLAG_SIGNED != 0;
    let header_size = MIN_HEADER_SIZE
        + if incompat_flags & IFLAG_SYSID32 != 0 {
            SYSID32_EXTRA_HEADER_SIZE
        } else {
            0
        };
    let expected_len = 1
        + header_size
        + payload_len
        + std::mem::size_of::<u16>()
        + if signed { SIGNATURE_SIZE } else { 0 };
    if bytes.len() < expected_len {
        return Err(i18n::tr!(
            "be.fw_log.signing.frame_truncated",
            "actual" => bytes.len(),
            "expected" => expected_len
        ));
    }
    if bytes.len() > expected_len {
        return Err(i18n::tr!(
            "be.fw_log.signing.frame_trailing_bytes",
            "extra" => bytes.len() - expected_len
        ));
    }

    let mut buf = [0u8; MAX_FRAME_SIZE];
    buf[..bytes.len()].copy_from_slice(bytes);
    let raw = MAVLinkV2MessageRaw::from_bytes_unparsed(buf);
    let mut signature = [0u8; SIGNATURE_VALUE_SIZE];
    let mut computed_signature = [0u8; SIGNATURE_VALUE_SIZE];
    if signed {
        signature.copy_from_slice(raw.signature_value());
        raw.calculate_signature(key, &mut computed_signature);
    }
    Ok(FrameVerification {
        signed,
        valid: signed && signature == computed_signature,
        sysid: raw.system_id(),
        compid: raw.component_id(),
        msgid: raw.message_id(),
        sequence: raw.sequence(),
        payload_len: raw.payload_length(),
        incompat_flags: raw.incompatibility_flags(),
        compat_flags: raw.compatibility_flags(),
        link_id: if signed { raw.signature_link_id() } else { 0 },
        timestamp: if signed { raw.signature_timestamp() } else { 0 },
        signature,
        computed_signature,
    })
}

/// 十六进制字符串入口：帧内容允许空白分隔；密钥规则同 parse_signing_key_hex。
pub fn verify_v2_frame_hex(frame_hex: &str, key_hex: &str) -> Result<FrameVerification, String> {
    let key = parse_signing_key_hex(key_hex)?;
    let bytes = decode_hex_allow_ws(frame_hex)?;
    verify_v2_frame(&bytes, &key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_now_is_reasonable() {
        // 2025-01-01 起的值至少是 10 年 * 1e5 刻度/秒
        let now = timestamp_now();
        assert!(now > 10 * 365 * 24 * 3600 * TIMESTAMP_TICKS_PER_SEC);
    }

    #[test]
    fn next_timestamp_is_strictly_monotonic_under_burst() {
        let wm = AtomicU64::new(0);
        let mut last = 0;
        for _ in 0..5000 {
            let before = timestamp_now();
            let next = next_timestamp(&wm);
            assert!(
                next > last,
                "timestamps must strictly increase: {next} <= {last}"
            );
            // 不能拿调用之后的 timestamp_now() 比较：时钟在两次调用之间前进 1 tick 是正常的。
            assert!(next >= before);
            last = next;
        }
        assert_eq!(wm.load(Ordering::Acquire), last);
    }

    #[test]
    fn next_timestamp_never_goes_below_restored_floor_even_if_clock_rolls_back() {
        let future = timestamp_now() + 10 * TIMESTAMP_TICKS_PER_SEC;
        let wm = AtomicU64::new(future);
        assert_eq!(next_timestamp(&wm), future + 1);
        assert_eq!(next_timestamp(&wm), future + 2);
    }

    #[test]
    fn state_summary() {
        let mut s = SigningStats::default();
        assert_eq!(s.state(false), "disabled");
        assert_eq!(s.state(true), "waiting");
        s.rx_unsigned = 2;
        assert_eq!(s.state(true), "unsigned");
        s.rx_rejected = 1;
        assert_eq!(s.state(true), "rejected");
        s.rx_bad = 1;
        s.rx_signed = 3;
        assert_eq!(s.state(true), "signed");
    }

    #[test]
    fn signing_state_file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("rgcs-signing-{}", std::process::id()));
        let path = dir.join("signing-state.json");
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            load_signing_timestamp(&path).unwrap(),
            0,
            "a missing file counts as 0"
        );
        save_signing_timestamp(&path, 123_456_789).unwrap();
        assert_eq!(load_signing_timestamp(&path).unwrap(), 123_456_789);
        save_signing_timestamp(&path, 123_456_790).unwrap();
        assert_eq!(load_signing_timestamp(&path).unwrap(), 123_456_790);
        std::fs::write(&path, "not json").unwrap();
        assert!(load_signing_timestamp(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_signed_frame(key: [u8; 32]) -> (mavlink::MAVLinkV2MessageRaw, Vec<u8>) {
        use mavlink::dialects::all::*;
        use mavlink::{MAVLinkV2MessageRaw, MavHeader, SigningConfig, SigningData};
        let msg = MavMessage::ATTITUDE(ATTITUDE_DATA {
            time_boot_ms: 12345,
            roll: 0.1,
            pitch: -0.2,
            yaw: 0.3,
            rollspeed: 0.01,
            pitchspeed: 0.02,
            yawspeed: 0.03,
        });
        let header = MavHeader {
            system_id: 1,
            component_id: 1,
            sequence: 7,
        };
        let mut frame = MAVLinkV2MessageRaw::new();
        frame.serialize_message_for_signing(header, &msg);
        let signer = SigningData::from_config(SigningConfig::new(key, 7, true, false));
        signer.sign_message(&mut frame);
        let bytes = frame.raw_bytes().to_vec();
        (frame, bytes)
    }

    #[test]
    fn offline_verify_accepts_signed_frame_and_reports_fields() {
        let key = [0xA5; 32];
        let (frame, bytes) = test_signed_frame(key);
        let res = verify_v2_frame(&bytes, &key).unwrap();
        assert!(res.signed, "should be recognized as a signed frame");
        assert!(res.valid, "verification should pass with the same key");
        assert_eq!(res.sysid, 1);
        assert_eq!(res.compid, 1);
        assert_eq!(res.msgid, 30, "the ATTITUDE message ID");
        assert_eq!(res.sequence, 7);
        assert_eq!(res.payload_len, frame.payload_length());
        assert_eq!(res.incompat_flags & 0x01, 0x01);
        assert_eq!(res.link_id, 7);
        assert_eq!(res.timestamp, frame.signature_timestamp());
        assert_eq!(&res.signature, frame.signature_value());
        assert_eq!(res.signature, res.computed_signature);

        // 错误密钥：结构没问题，但签名不匹配
        let wrong = verify_v2_frame(&bytes, &[0x5A; 32]).unwrap();
        assert!(wrong.signed && !wrong.valid);
        assert_ne!(wrong.signature, wrong.computed_signature);

        // 篡改 payload 或签名任意一处 -> 无效
        let mut tampered = bytes.clone();
        tampered[10] ^= 0x01;
        let t = verify_v2_frame(&tampered, &key).unwrap();
        assert!(
            t.signed && !t.valid,
            "verification must fail after tampering with the payload"
        );
        let mut badsig = bytes.clone();
        *badsig.last_mut().unwrap() ^= 0x01;
        let b = verify_v2_frame(&badsig, &key).unwrap();
        assert!(
            b.signed && !b.valid,
            "verification must fail after tampering with the signature"
        );

        // 十六进制入口：允许空白分隔与大小写；密钥允许首尾空白和大小写
        let hex = bytes
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(" ");
        let key_upper = format!("  {}  ", "A5".repeat(32));
        let via_hex = verify_v2_frame_hex(&hex, &key_upper).unwrap();
        assert_eq!(via_hex, res);
    }

    #[test]
    fn offline_verify_handles_unsigned_and_rejects_malformed_inputs() {
        use mavlink::MavHeader;
        use mavlink::dialects::all::*;
        let key = [0xA5; 32];
        let msg = MavMessage::ATTITUDE(ATTITUDE_DATA {
            time_boot_ms: 1,
            roll: 0.0,
            pitch: 0.0,
            yaw: 0.0,
            rollspeed: 0.0,
            pitchspeed: 0.0,
            yawspeed: 0.0,
        });
        let header = MavHeader {
            system_id: 1,
            component_id: 1,
            sequence: 3,
        };
        let mut unsigned = Vec::new();
        mavlink::write_v2_msg(&mut unsigned, header, &msg).unwrap();
        let u = verify_v2_frame(&unsigned, &key).unwrap();
        assert!(
            !u.signed && !u.valid,
            "an unsigned v2 frame is parseable but not a valid signature"
        );
        assert_eq!(u.msgid, 30);
        assert_eq!(u.signature, [0u8; 6]);
        assert_eq!(u.timestamp, 0);

        let mut v1 = Vec::new();
        mavlink::write_v1_msg(&mut v1, header, &msg).unwrap();
        let err = verify_v2_frame(&v1, &key).unwrap_err();
        assert!(err.contains("v1"), "{err}");

        let (_, signed) = test_signed_frame(key);
        let mut truncated = signed.clone();
        truncated.pop();
        assert!(
            verify_v2_frame(&truncated, &key)
                .unwrap_err()
                .contains(&i18n::tr!(
                    "be.fw_log.signing.frame_truncated",
                    "actual" => signed.len() - 1,
                    "expected" => signed.len()
                ))
        );

        let mut extra = signed.clone();
        extra.push(0);
        let err = verify_v2_frame(&extra, &key).unwrap_err();
        assert!(
            err.contains(&i18n::tr!(
                "be.fw_log.signing.frame_trailing_bytes",
                "extra" => 1
            )),
            "{err}"
        );

        let mut both = signed.clone();
        both.extend_from_slice(&signed);
        assert!(
            verify_v2_frame(&both, &key)
                .unwrap_err()
                .contains(&i18n::tr!(
                    "be.fw_log.signing.frame_trailing_bytes",
                    "extra" => signed.len()
                ))
        );

        let mut bad_stx = signed.clone();
        bad_stx[0] = 0x00;
        assert!(verify_v2_frame(&bad_stx, &key).unwrap_err().contains("STX"));

        let mut bad_flags = signed.clone();
        bad_flags[2] |= 0x04;
        assert!(
            verify_v2_frame(&bad_flags, &key)
                .unwrap_err()
                .contains("incompatibility")
        );

        // 输入/密钥校验
        assert!(
            verify_v2_frame_hex("", &"a5".repeat(32))
                .unwrap_err()
                .contains(&i18n::tr!("be.fw_log.signing.frame_hex_empty"))
        );
        assert!(
            verify_v2_frame_hex("fd0", &"a5".repeat(32))
                .unwrap_err()
                .contains(&i18n::tr!(
                    "be.fw_log.signing.frame_hex_odd_len",
                    "count" => 3
                ))
        );
        assert!(
            verify_v2_frame_hex("zz", &"a5".repeat(32))
                .unwrap_err()
                .contains(&i18n::tr!(
                    "be.fw_log.signing.frame_hex_bad_nibble",
                    "index" => 1
                ))
        );
        assert!(
            parse_signing_key_hex(&"a5".repeat(31)).is_err(),
            "63 hex digits must be rejected"
        );
        assert!(
            parse_signing_key_hex(&"a5".repeat(33)).is_err(),
            "66 hex digits must be rejected"
        );
        assert!(parse_signing_key_hex(&"zz".repeat(32)).is_err());
        assert!(parse_signing_key_hex(&"0x".repeat(32)).is_err());
        assert!(
            parse_signing_key_hex(&"00".repeat(32))
                .unwrap_err()
                .contains(&i18n::tr!("be.fw_log.signing.key_all_zero"))
        );
        assert!(parse_signing_key_hex(&"ab".repeat(32)).is_ok());
    }
}
