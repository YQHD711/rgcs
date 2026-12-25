//! APJ 固件容器：`base64(zlib(binary))` 的镜像 + 一份 JSON 元数据。
//!
//! 与 uploader.py 的 `class firmware` 逐项对齐：
//!
//! ```text
//! desc  = json.load(file)
//! image = zlib.decompress(base64.b64decode(desc["image"]))
//! while len(image) % 4: image += 0xFF      # 补齐到 4 字节，CRC 才算得对
//! ```
//!
//! 常见的误判：以为 `image` 是 Intel HEX 文本。不是 —— 早期 APJ 是
//! `"image": "base64 的 hex 字符串"` 的时代早就过去了，现在是压缩二进制。
//! 所以这里解压完就直接拿去写 flash，不需要 hex 记录解析器。
//!
//! 元数据里对刷写真正有用的字段：
//!
//! | 字段 | 用途 |
//! |---|---|
//! | `board_id` | **唯一**的型号校验依据（bootloader 的 GET_DEVICE 也返回它） |
//! | `usbid` / `USBID` | 串口 VID:PID → 猜这块板子 |
//! | `format` | `apj` / `px4` / `bin` |
//! | `summary` / `git-sha` | 界面显示 |
//! | `extf_image` | 外置 flash 上的第二段镜像（目前只报出来，不写） |

use std::io::Read;
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum ApjError {
    #[error("{}", i18n::tr!("be.fw_log.apj.error_json", "detail" => .0))]
    Json(String),
    #[error("{}", i18n::tr!("be.fw_log.apj.error_no_image"))]
    NoImage,
    #[error("{}", i18n::tr!("be.fw_log.apj.error_base64", "detail" => .0))]
    Base64(String),
    #[error("{}", i18n::tr!("be.fw_log.apj.error_inflate", "detail" => .0))]
    Inflate(String),
    #[error("{}", i18n::tr!("be.fw_log.apj.error_empty"))]
    Empty,
    #[error("{}", i18n::tr!("be.fw_log.apj.error_io", "detail" => .0))]
    Io(String),
}

/// 一份解析好的固件。
#[derive(Debug, Clone)]
pub struct Apj {
    /// 原始元数据（保留所有字段，界面按需取）
    pub desc: serde_json::Value,
    /// 解压后的镜像，已补齐到 4 字节
    pub image: Vec<u8>,
    /// 外置 flash 的镜像（可选），同样已补齐
    pub extf_image: Option<Vec<u8>>,
}

fn decode_base64(s: &str) -> Result<Vec<u8>, ApjError> {
    use base64::Engine as _;
    // 有些生成器会把 base64 折行成 76 列，标准引擎不接受换行 —— 先剔掉空白
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(clean.as_bytes())
        .map_err(|e| ApjError::Base64(e.to_string()))
}

fn inflate(z: &[u8]) -> Result<Vec<u8>, ApjError> {
    let mut out = Vec::new();
    // 有上限：坏数据可能解出天文数字（zlib 的压缩比可以到 1000:1）
    const MAX: u64 = 32 * 1024 * 1024;
    let mut d = flate2::read::ZlibDecoder::new(z).take(MAX + 1);
    d.read_to_end(&mut out)
        .map_err(|e| ApjError::Inflate(e.to_string()))?;
    if out.len() as u64 > MAX {
        return Err(ApjError::Inflate(i18n::tr!(
            "be.fw_log.apj.inflate_too_large",
            "max" => MAX
        )));
    }
    Ok(out)
}

fn pad4(mut v: Vec<u8>) -> Vec<u8> {
    while v.len() % 4 != 0 {
        v.push(0xFF);
    }
    v
}

impl Apj {
    /// 从字节解析。`bytes` 是整个 .apj 文件内容。
    pub fn parse(bytes: &[u8]) -> Result<Self, ApjError> {
        let desc: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| {
            ApjError::Json(i18n::tr!(
                "be.fw_log.apj.bad_json_prefix",
                "e" => e,
                "bytes" => format!("{:?}", &bytes[..bytes.len().min(16)])
            ))
        })?;
        let img_b64 = desc
            .get("image")
            .and_then(|v| v.as_str())
            .ok_or(ApjError::NoImage)?;
        let image = pad4(inflate(&decode_base64(img_b64)?)?);
        if image.is_empty() {
            return Err(ApjError::Empty);
        }
        let extf_image = desc
            .get("extf_image")
            .and_then(|v| v.as_str())
            .map(|s| decode_base64(s).and_then(|b| inflate(&b)).map(pad4))
            .transpose()?;
        Ok(Self {
            desc,
            image,
            extf_image,
        })
    }

    pub fn from_path(p: &Path) -> Result<Self, ApjError> {
        let b = std::fs::read(p).map_err(|e| ApjError::Io(format!("{}: {e}", p.display())))?;
        Self::parse(&b)
    }

    pub fn board_id(&self) -> Option<u32> {
        self.desc
            .get("board_id")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
    }

    pub fn str_prop(&self, name: &str) -> Option<&str> {
        self.desc.get(name).and_then(|v| v.as_str())
    }

    /// 容器类型：`apj` / `px4` / `bin`。
    ///
    /// **PX4 的 `.px4` 与 APJ 是同一个形状**：JSON + `image` 里放 base64(zlib(binary))，
    /// 实测（`px4_fmu-v6c_default.px4`）字段是 `magic: "PX4FWv1"` / `board_id` / `image`。
    /// 所以同一份解析器通吃，只靠 `magic` 区分来源 —— 不需要第二套代码。
    pub fn format(&self) -> &str {
        if self.str_prop("format").is_some() {
            return self.str_prop("format").unwrap_or("apj");
        }
        match self.str_prop("magic") {
            Some("PX4FWv1") => "px4",
            _ => "apj",
        }
    }

    /// 元数据里的 USB VID:PID（`USBID` 或 `usbid`，值形如 `"0x0483/0x5740"`）。
    pub fn usb_ids(&self) -> Vec<(u16, u16)> {
        let key = if self.desc.get("USBID").is_some() {
            "USBID"
        } else {
            "usbid"
        };
        let Some(arr) = self.desc.get(key).and_then(|v| v.as_array()) else {
            return Vec::new();
        };
        arr.iter()
            .filter_map(|v| v.as_str())
            .filter_map(|s| {
                let (a, b) = s.split_once('/')?;
                let parse = |x: &str| {
                    let x = x.trim().trim_start_matches("0x").trim_start_matches("0X");
                    u16::from_str_radix(x, 16).ok()
                };
                Some((parse(a)?, parse(b)?))
            })
            .collect()
    }

    /// 人类可读的一行摘要，界面直接显示。
    pub fn summary(&self) -> String {
        let mut s = String::new();
        if let Some(v) = self
            .str_prop("version")
            .or_else(|| self.str_prop("summary"))
        {
            s.push_str(v);
        }
        if let Some(b) = self.board_id() {
            if !s.is_empty() {
                s.push_str(" · ");
            }
            s.push_str(&format!("board_id {b}"));
        }
        if let Some(n) = self.str_prop("git-sha") {
            if !s.is_empty() {
                s.push_str(" · ");
            }
            s.push_str(&n[..n.len().min(8)]);
        }
        if s.is_empty() {
            s.push_str(&i18n::tr!(
                "be.fw_log.apj.size_bytes",
                "bytes" => self.image.len()
            ));
        }
        s
    }

    /// 镜像字节数（补齐后，flash 里实际写入的长度）。
    pub fn image_len(&self) -> usize {
        self.image.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一个最小 APJ：`image` = base64(zlib(0x01 0x02 0x03))
    fn tiny_apj() -> String {
        use flate2::write::ZlibEncoder;
        use std::io::Write as _;
        let mut enc = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&[0x01u8, 0x02, 0x03]).unwrap();
        let z = enc.finish().unwrap();
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&z);
        format!(
            r#"{{"board_id":9,"format":"apj","version":"4.5.0","USBID":["0x1209/0x5741"],"image":"{b64}"}}"#
        )
    }

    #[test]
    fn parses_compressed_image_and_pads_to_word() {
        let a = Apj::parse(tiny_apj().as_bytes()).unwrap();
        assert_eq!(a.board_id(), Some(9));
        // 3 字节 → 补到 4 字节
        assert_eq!(a.image, vec![0x01, 0x02, 0x03, 0xFF]);
        assert_eq!(a.format(), "apj");
        assert_eq!(a.usb_ids(), vec![(0x1209, 0x5741)]);
    }

    #[test]
    fn base64_with_linebreaks_is_accepted() {
        // 折行的 base64：标准引擎会拒绝，这里必须能接住
        let mut txt = tiny_apj();
        let at = txt.find("\"image\":\"").unwrap() + 9;
        // 在值中间插一个 **JSON 转义的** 换行（\n 两个字符）。
        // 直接插裸 0x0A 会让 JSON 本身非法 —— 那就测不到 base64 解码器了。
        txt.insert_str(at + 4, "\\n");
        let a = Apj::parse(txt.as_bytes()).expect("base64 with line breaks must decode");
        assert_eq!(a.image.len(), 4);
    }

    #[test]
    fn missing_image_is_an_error_not_a_panic() {
        let e = Apj::parse(br#"{"board_id":1}"#).unwrap_err();
        assert!(matches!(e, ApjError::NoImage));
    }

    #[test]
    fn html_error_page_is_rejected() {
        let e = Apj::parse(b"<html>404 Not Found</html>").unwrap_err();
        assert!(matches!(e, ApjError::Json(_)));
    }

    #[test]
    fn usbid_lowercase_key_also_works() {
        use flate2::write::ZlibEncoder;
        use std::io::Write as _;
        let mut enc = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&[0xAA; 8]).unwrap();
        let z = enc.finish().unwrap();
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&z);
        let txt = format!(r#"{{"usbid":["0x0483/0x5740"],"image":"{b64}"}}"#);
        let a = Apj::parse(txt.as_bytes()).unwrap();
        assert_eq!(a.usb_ids(), vec![(0x0483, 0x5740)]);
    }
}
