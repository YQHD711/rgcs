//! RTSP/1.0 文本消息的解析与定界（纯逻辑，不碰 socket）。

/// 解析后的 RTSP 响应。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtspResponse {
    /// 状态行第一部分，通常是 `RTSP/1.0`。
    pub version: String,
    /// 三位状态码。
    pub status: u16,
    /// 原因短语（可能为空）。
    pub reason: String,
    /// 头部原样（名字保留大小写），按出现顺序排列；同名头可多次出现。
    pub headers: Vec<(String, String)>,
    /// 消息体（按 Content-Length 截取）。
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RtspParseError {
    /// 数据还没收全（头部没有结束标记，或消息体不足 Content-Length）。
    Incomplete,
    /// 状态行或头部格式非法。
    Malformed,
}

impl std::fmt::Display for RtspParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RtspParseError::Incomplete => {
                write!(f, "{}", i18n::tr!("be.mission_misc.rtsp.incomplete"))
            }
            RtspParseError::Malformed => {
                write!(f, "{}", i18n::tr!("be.mission_misc.rtsp.malformed"))
            }
        }
    }
}

impl std::error::Error for RtspParseError {}

/// 在 `buf` 中找头部结束标记 `\r\n\r\n`，返回头部（不含该标记）与消息头总字节数。
fn split_header(buf: &[u8]) -> Option<(&[u8], usize)> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (&buf[..i], i + 4))
}

/// 如果 `buf` 的起始位置是一条**完整**的 RTSP 消息（响应或请求），返回它的总字节数。
///
/// 不含 interleaved 二进制帧（`$` 开头）—— 那由调用方按 4 字节头单独处理。
pub fn rtsp_message_len(buf: &[u8]) -> Option<usize> {
    let (head, head_len) = split_header(buf)?;
    let text = std::str::from_utf8(head).ok()?;
    let mut lines = text.split("\r\n");
    let start = lines.next()?;
    let is_response = start.starts_with("RTSP/") || start.starts_with("rtsp/");
    // 服务器发来的请求（保活期间可能收到）：起始行是 `METHOD URI RTSP/1.0`。
    let is_request = start.split_once(' ').is_some_and(|(m, rest)| {
        !m.is_empty()
            && m.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
            && rest.contains("RTSP/")
    });
    if !is_response && !is_request {
        return None;
    }
    let mut content_length = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().ok()?;
            }
        }
    }
    let total = head_len.checked_add(content_length)?;
    if buf.len() >= total {
        Some(total)
    } else {
        None
    }
}

/// 如果 `buf` 起始位置是一个完整的 interleaved 帧（`$ channel len u16BE data`），返回消耗的字节数。
pub fn interleaved_len(buf: &[u8]) -> Option<usize> {
    if buf.len() < 4 || buf[0] != b'$' {
        return None;
    }
    let payload = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    let total = 4 + payload;
    if buf.len() >= total {
        Some(total)
    } else {
        None
    }
}

/// 解析一条完整的 RTSP 响应；数据不足时返回 [`RtspParseError::Incomplete`]。
pub fn parse_response(raw: &[u8]) -> Result<RtspResponse, RtspParseError> {
    let (head, head_len) = match split_header(raw) {
        Some(v) => v,
        None => {
            // 头部过长仍没有结束标记：当作畸形，避免调用方无限缓存。
            if raw.len() > 64 * 1024 {
                return Err(RtspParseError::Malformed);
            }
            return Err(RtspParseError::Incomplete);
        }
    };
    let text = std::str::from_utf8(head).map_err(|_| RtspParseError::Malformed)?;
    let mut lines = text.split("\r\n");
    let status_line = lines.next().ok_or(RtspParseError::Malformed)?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if !version.starts_with("RTSP/") && !version.starts_with("rtsp/") {
        return Err(RtspParseError::Malformed);
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or(RtspParseError::Malformed)?;
    let reason = parts.next().unwrap_or("").to_string();
    let mut headers = Vec::new();
    let mut content_length: Option<usize> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(RtspParseError::Malformed);
        };
        let name = name.trim();
        if name.is_empty() {
            return Err(RtspParseError::Malformed);
        }
        let value = value.trim().to_string();
        if name.eq_ignore_ascii_case("content-length") {
            content_length = value.parse::<usize>().ok();
        }
        headers.push((name.to_string(), value));
    }
    let len = content_length.unwrap_or(0);
    let end = head_len.checked_add(len).ok_or(RtspParseError::Malformed)?;
    if raw.len() < end {
        return Err(RtspParseError::Incomplete);
    }
    Ok(RtspResponse {
        version: version.to_string(),
        status,
        reason,
        headers,
        body: raw[head_len..end].to_vec(),
    })
}

impl RtspResponse {
    /// 是否 2xx。
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// 第一个同名头（名字大小写不敏感）。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// 所有同名头（`WWW-Authenticate` 可能有多条）。
    pub fn headers(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// `WWW-Authenticate` 是否提供 Basic 方案。
    pub fn offers_basic_auth(&self) -> bool {
        offers_basic_auth(&self.headers("www-authenticate"))
    }

    /// 简短的 `状态码 原因` 文本（不含正文）。
    pub fn summary(&self) -> String {
        if self.reason.is_empty() {
            self.status.to_string()
        } else {
            format!("{} {}", self.status, self.reason)
        }
    }
}

/// `WWW-Authenticate` 值列表里是否包含 Basic challenge。
pub fn offers_basic_auth(values: &[&str]) -> bool {
    values.iter().any(|v| {
        let bytes = v.trim_start().as_bytes();
        bytes.len() >= 5
            && bytes[..5].eq_ignore_ascii_case(b"basic")
            && (bytes.len() == 5 || bytes[5] == b' ' || bytes[5] == b'\t')
    })
}

/// 从 `Session:` 头取会话 id（去掉 `;timeout=...` 之类的参数）。
pub fn parse_session_id(header: &str) -> Option<String> {
    let id = header.split(';').next()?.trim();
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
}

/// 从 `Session:` 头取 `timeout=<秒>`（缺省 None）。
pub fn parse_session_timeout(header: &str) -> Option<u32> {
    for part in header.split(';').skip(1) {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=') {
            if k.trim().eq_ignore_ascii_case("timeout") {
                return v.trim().parse::<u32>().ok();
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESP: &[u8] = b"RTSP/1.0 200 OK\r\nCSeq: 2\r\nContent-Type: application/sdp\r\nContent-Length: 5\r\n\r\nhello";

    #[test]
    fn parses_response_with_body() {
        let r = parse_response(RESP).unwrap();
        assert_eq!(r.version, "RTSP/1.0");
        assert_eq!(r.status, 200);
        assert_eq!(r.reason, "OK");
        assert!(r.is_ok());
        assert_eq!(r.header("cseq"), Some("2"));
        assert_eq!(r.header("CONTENT-TYPE"), Some("application/sdp"));
        assert_eq!(r.body, b"hello");
        assert_eq!(r.summary(), "200 OK");
    }

    #[test]
    fn incomplete_headers_and_body_are_reported() {
        assert_eq!(
            parse_response(b"RTSP/1.0 200 OK\r\nCSeq: 1\r\n"),
            Err(RtspParseError::Incomplete)
        );
        let partial = &RESP[..RESP.len() - 2];
        assert_eq!(parse_response(partial), Err(RtspParseError::Incomplete));
        // 无 Content-Length 时头部结束即完整
        let r = parse_response(b"RTSP/1.0 454 Session Not Found\r\nCSeq: 3\r\n\r\n").unwrap();
        assert_eq!(r.status, 454);
        assert!(r.body.is_empty());
        assert!(!r.is_ok());
    }

    #[test]
    fn malformed_input_is_rejected() {
        assert_eq!(
            parse_response(b"HTTP/1.1 200 OK\r\n\r\n"),
            Err(RtspParseError::Malformed)
        );
        assert_eq!(
            parse_response(b"RTSP/1.0 abc OK\r\n\r\n"),
            Err(RtspParseError::Malformed)
        );
        assert_eq!(
            parse_response(b"RTSP/1.0 200 OK\r\nNoColon\r\n\r\n"),
            Err(RtspParseError::Malformed)
        );
    }

    #[test]
    fn message_len_handles_headers_and_body() {
        assert_eq!(rtsp_message_len(RESP), Some(RESP.len()));
        assert_eq!(rtsp_message_len(&RESP[..10]), None);
        assert_eq!(rtsp_message_len(RESP), Some(RESP.len()));
        // 服务器发来的请求同样定界
        let req = b"OPTIONS rtsp://cam/ RTSP/1.0\r\nCSeq: 1\r\n\r\n";
        assert_eq!(rtsp_message_len(req), Some(req.len()));
        // 非 RTSP 文本不算
        assert_eq!(rtsp_message_len(b"garbage\r\n\r\n"), None);
    }

    #[test]
    fn interleaved_frames_are_length_delimited() {
        let frame = [b'$', 0, 0, 4, 1, 2, 3, 4];
        assert_eq!(interleaved_len(&frame), Some(8));
        assert_eq!(interleaved_len(&frame[..7]), None);
        assert_eq!(interleaved_len(b"RTSP/1.0"), None);
        // 零长帧也合法
        assert_eq!(interleaved_len(&[b'$', 1, 0, 0]), Some(4));
    }

    #[test]
    fn extracts_session_id_and_timeout() {
        assert_eq!(
            parse_session_id("1234567890;timeout=60").as_deref(),
            Some("1234567890")
        );
        assert_eq!(parse_session_id("ABCD").as_deref(), Some("ABCD"));
        assert_eq!(parse_session_id(" ;timeout=60"), None);
        assert_eq!(parse_session_timeout("123;timeout=60"), Some(60));
        assert_eq!(parse_session_timeout("123"), None);
    }

    #[test]
    fn basic_auth_offer_detection() {
        let resp = parse_response(
            b"RTSP/1.0 401 Unauthorized\r\nCSeq: 1\r\nWWW-Authenticate: Digest realm=\"cam\", nonce=\"abc\"\r\nWWW-Authenticate: Basic realm=\"cam\"\r\n\r\n",
        )
        .unwrap();
        assert_eq!(resp.headers("www-authenticate").len(), 2);
        assert!(resp.offers_basic_auth());
    }

    #[test]
    fn digest_only_is_not_basic() {
        let resp = parse_response(b"RTSP/1.0 401 Unauthorized\r\nWWW-Authenticate: Digest realm=\"cam\", nonce=\"abc\"\r\n\r\n").unwrap();
        assert!(!resp.offers_basic_auth());
        assert!(offers_basic_auth(&["Basic realm=\"x\""]));
        assert!(offers_basic_auth(&["basic"]));
        assert!(!offers_basic_auth(&["Basicness"]));
        assert!(!offers_basic_auth(&["Bearer token"]));
    }
}
