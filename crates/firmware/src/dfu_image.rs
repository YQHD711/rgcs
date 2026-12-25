//! DFU bootloader 镜像文件：`.bin` 与 Intel HEX `.hex`。
//!
//! 上游 WebTools 的 `parseIntelHex()`（`dfu-util.js`）只处理 data(00) 与
//! extended-linear-address(04) 两类记录，且**忽略校验和**、把扩展地址算出来后又不用于数据
//! 记录（数据总从偏移 0 平铺），再配合 DfuSe 的第一个可写段地址写入。这里按 Intel HEX
//! 规范解析（校验和、02/04 扩展地址、EOF），并保留 HEX 的起始地址：
//!
//! * `.bin` 没有地址信息 → 起始地址用设备第一个可写段（与上游一致）；
//! * `.hex` 的起始地址取自最小的数据绝对地址：在可写 flash 内就用它；
//!   若为 0（某些工具导出的“无基址”HEX）则退回第一个可写段；其它越界地址直接报错，不猜。
//!
//! 与上游的有意差异：校验和错误会拒绝文件（上游静默接受，可能刷入损坏镜像）；
//! 数据记录之间的空洞按 flash 擦除态 `0xFF` 填充，而不是 0。

use std::collections::BTreeMap;
use std::path::Path;

use crate::dfu::DfuError;

/// 允许的最大镜像（bootloader 通常几十 KB；8 MiB 足以覆盖整个 STM32 flash）。
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Bin,
    Hex,
}

impl ImageFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            ImageFormat::Bin => "bin",
            ImageFormat::Hex => "hex",
        }
    }
}

/// 解析后的 Intel HEX 镜像。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HexImage {
    /// 从最小数据地址开始平铺的字节（记录间的空洞填 0xFF）。
    pub bytes: Vec<u8>,
    /// 最小数据地址（写入起始地址）。
    pub start_address: u32,
    /// 实际数据记录里的字节数（不含空洞）。
    pub data_bytes: usize,
}

/// 载入后的镜像。
#[derive(Debug, Clone)]
pub struct FirmwareImage {
    pub bytes: Vec<u8>,
    pub format: ImageFormat,
    /// 仅 HEX 有：文件中数据的最小绝对地址。
    pub start_address: Option<u32>,
    /// 来源文件名（给人看）。
    pub name: String,
}

impl FirmwareImage {
    pub fn len(&self) -> usize {
        self.bytes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// 按扩展名载入 `.bin` / `.hex`。
pub fn load_image(path: &Path) -> Result<FirmwareImage, DfuError> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("firmware")
        .to_string();
    if !path.is_file() {
        return Err(DfuError::Image(i18n::tr!(
            "be.fw_log.dfu_image.file_not_found",
            "path" => path.display()
        )));
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let meta_len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if ext == "bin" {
        if meta_len as usize > MAX_IMAGE_BYTES {
            return Err(DfuError::Image(i18n::tr!(
                "be.fw_log.dfu_image.file_too_large",
                "bytes" => meta_len,
                "max" => MAX_IMAGE_BYTES
            )));
        }
        let bytes = std::fs::read(path).map_err(|e| {
            DfuError::Image(i18n::tr!(
                "be.fw_log.dfu_image.read_file_failed",
                "path" => path.display(),
                "e" => e
            ))
        })?;
        if bytes.is_empty() {
            return Err(DfuError::Image(i18n::tr!(
                "be.fw_log.dfu_image.file_empty",
                "path" => path.display()
            )));
        }
        return Ok(FirmwareImage {
            bytes,
            format: ImageFormat::Bin,
            start_address: None,
            name,
        });
    }
    if ext == "hex" || ext == "ihx" {
        let raw = std::fs::read(path).map_err(|e| {
            DfuError::Image(i18n::tr!(
                "be.fw_log.dfu_image.read_file_failed",
                "path" => path.display(),
                "e" => e
            ))
        })?;
        let text = String::from_utf8_lossy(&raw);
        let parsed = parse_intel_hex(&text).map_err(|e| match e {
            DfuError::Image(m) => DfuError::Image(i18n::tr!(
                "be.fw_log.dfu_image.path_prefix",
                "path" => path.display(),
                "msg" => m
            )),
            other => other,
        })?;
        if parsed.bytes.is_empty() {
            return Err(DfuError::Image(i18n::tr!(
                "be.fw_log.dfu_image.hex_no_data_for_path",
                "path" => path.display()
            )));
        }
        return Ok(FirmwareImage {
            bytes: parsed.bytes,
            format: ImageFormat::Hex,
            start_address: Some(parsed.start_address),
            name,
        });
    }
    Err(DfuError::Image(i18n::tr!(
        "be.fw_log.dfu_image.unsupported_ext",
        "ext" => ext,
        "path" => path.display()
    )))
}

/// 解析 Intel HEX 文本（记录类型 00/01/02/03/04/05；校验和必须正确）。
pub fn parse_intel_hex(text: &str) -> Result<HexImage, DfuError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut base: u32 = 0;
    let mut records: BTreeMap<u32, u8> = BTreeMap::new();
    let mut saw_eof = false;
    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let bad = |msg: &str| {
            DfuError::Image(i18n::tr!(
                "be.fw_log.dfu_image.hex_line_prefix",
                "line" => line_no,
                "msg" => msg
            ))
        };
        let Some(body) = line.strip_prefix(':') else {
            return Err(bad(&i18n::tr!("be.fw_log.dfu_image.hex_not_colon")));
        };
        if body.len() < 10 || body.len() % 2 != 0 {
            return Err(bad(&i18n::tr!("be.fw_log.dfu_image.hex_bad_record_len")));
        }
        let mut bytes = Vec::with_capacity(body.len() / 2);
        for i in (0..body.len()).step_by(2) {
            let pair = &body[i..i + 2];
            let b = u8::from_str_radix(pair, 16).map_err(|_| {
                bad(&i18n::tr!(
                    "be.fw_log.dfu_image.hex_bad_hex_char",
                    "pair" => format!("{pair:?}")
                ))
            })?;
            bytes.push(b);
        }
        let count = bytes[0] as usize;
        if bytes.len() != count + 5 {
            return Err(bad(&i18n::tr!(
                "be.fw_log.dfu_image.hex_byte_count_mismatch",
                "count" => count,
                "actual" => bytes.len()
            )));
        }
        let sum = bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b));
        if sum != 0 {
            return Err(bad(&i18n::tr!(
                "be.fw_log.dfu_image.hex_bad_checksum",
                "sum" => format!("{sum:02x}")
            )));
        }
        let addr = u16::from_be_bytes([bytes[1], bytes[2]]) as u32;
        let rtype = bytes[3];
        let data = &bytes[4..4 + count];
        match rtype {
            0x00 => {
                let abs_base = base as u64 + addr as u64;
                for (i, b) in data.iter().enumerate() {
                    let abs = abs_base + i as u64;
                    if abs > u32::MAX as u64 {
                        return Err(bad(&i18n::tr!("be.fw_log.dfu_image.hex_addr_overflow")));
                    }
                    records.insert(abs as u32, *b);
                }
            }
            0x01 => {
                saw_eof = true;
                break;
            }
            0x02 => {
                if count != 2 {
                    return Err(bad(&i18n::tr!("be.fw_log.dfu_image.hex_ext_seg_len")));
                }
                let v = u16::from_be_bytes([data[0], data[1]]) as u32;
                base = v << 4;
            }
            0x03 => { /* start segment address：与烧录无关 */ }
            0x04 => {
                if count != 2 {
                    return Err(bad(&i18n::tr!("be.fw_log.dfu_image.hex_ext_lin_len")));
                }
                let v = u16::from_be_bytes([data[0], data[1]]) as u32;
                base = v << 16;
            }
            0x05 => { /* start linear address：与烧录无关 */ }
            _ => { /* 未知记录类型：按规范忽略 */ }
        }
    }
    if records.is_empty() {
        return Err(DfuError::Image(if saw_eof {
            i18n::tr!("be.fw_log.dfu_image.hex_only_eof")
        } else {
            i18n::tr!("be.fw_log.dfu_image.hex_no_data_records")
        }));
    }
    let min = *records.keys().next().unwrap();
    let max = *records.keys().next_back().unwrap();
    let span = (max as u64 - min as u64 + 1) as usize;
    if span > MAX_IMAGE_BYTES {
        return Err(DfuError::Image(i18n::tr!(
            "be.fw_log.dfu_image.hex_span_too_large",
            "span" => span,
            "min" => format!("{min:08x}"),
            "max" => format!("{max:08x}"),
            "max_bytes" => MAX_IMAGE_BYTES
        )));
    }
    let mut bytes = vec![0xFFu8; span];
    let data_bytes = records.len();
    for (addr, b) in &records {
        bytes[(*addr - min) as usize] = *b;
    }
    Ok(HexImage {
        bytes,
        start_address: min,
        data_bytes,
    })
}
