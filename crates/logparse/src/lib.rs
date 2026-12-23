//! DataFlash（.bin）飞行日志解析器。
//!
//! ## 这个 crate 负责什么
//!
//! 把 ArduPilot 的 DataFlash 日志（2009 年的老格式，至今未变）解析成
//! 「格式表 + 记录流」，并提供按消息名/字段名取数的最小 API。
//!
//! ## 格式要点（全部经真实样本验证）
//!
//! - 每条记录以 `0xA3 0x95` + 1 字节 type 开头；
//! - type `0x80` 是 FMT：它定义"哪个 type 叫什么名字、多长、字段是什么"；
//! - 数据记录长度**只能**从 FMT 的 length 字段得到，没有别的来源；
//! - 字段类型由格式串字符描述，宽度见 [`FieldKind`]；
//! - FMT 本身也有一条 FMT（"FMT" 定义 "FMT"），所以 FMT 表是自举的。
//!
//! ## 为什么不硬编码字段顺序
//!
//! 同一个消息名（ATT/IMU/GPS/BAT）在不同固件版本里字段会增减，列名大小写
//! 也不统一（ATT 里是 `Roll`，不是 `roll`）。所以一切按 FMT 动态解析，
//! 字段访问走名字查找（大小写不敏感）。
//!
//! ## 实测踩过的坑（用三个真实样本 + ArduPilot 源码核对过）
//!
//! 1. **`Z` 是 `char[64]`**，不是 `char[32]`（`AP_Logger.cpp` 的
//!    `Write_calc_msg_len`）。宽度错 32 字节，整个 FMT 的长度校验就会失败。
//! 2. **`M` 必须支持**（uint8、无缩放）。漏掉它 `MODE` 会整条降级为"只跳过"。
//! 3. **FMTU / PARM / UNIT / MULT 的 type 号不是固定的**。任务书里"0x81=FMTU、
//!    0x82=PARM"只是某一版固件的巧合；`LogStructure.h` 里这几个是**枚举自动
//!    编号**，本例实测 FMTU=0x74、UNIT=0x75、MULT=0x76、PARM=0x20。号段随
//!    固件能力变化而漂移，所以只有 `0x80`（FMT，源码注释写明 must remain #128）
//!    是硬编码常量，其余一律靠 FMT 表。
//! 4. **同一个消息名在不同固件的字段不一样**。三个样本里 ATT 就有两种：
//!    `QffffffB`（8 字段，TimeUS,DesRoll,Roll,DesPitch,Pitch,DesYaw,Yaw,AEKF）
//!    和 `QccccCCCCB`（10 字段，多了 ErrRP/ErrYaw 且用 int16/100 定点）。
//! 5. **列名大小写不统一**：ATT 里是 `Roll`（首字母大写），访问接口因此
//!    大小写不敏感。
//!
//! ## 用法
//!
//! ```no_run
//! use std::path::Path;
//! let log = logparse::parse_file(Path::new("data/logs/sample.bin")).unwrap();
//! println!("ATT 条数 = {}", log.count_of("ATT"));
//! let roll = log.series("ATT", "Roll");
//! println!("第一条 Roll = {:?}", roll.first());
//! ```

pub mod analysis;
pub mod brief;
mod error;
mod format;
pub mod mapping;
pub mod params;
mod parser;
pub mod tlog;
pub mod ulog;
pub mod view;

pub use analysis::{
    Analysis, Check, EventOut, Flight, ModeChange, analyze, autopilot_name, firmware_banner,
};
pub use brief::{BRIEF_VERSION, Brief, Budget, brief};
pub use error::{LogError, Result};
pub use format::{
    FMT_PAYLOAD_LEN, FMT_RECORD_LEN, FieldKind, FieldLayout, FieldValue, Format, HEAD_BYTE1,
    HEAD_BYTE2, HEADER_LEN, TYPE_FMT, parse_value,
};
pub use parser::{
    EventLevel, FileKind, LogFile, Message, ParamSample, ParseStats, TextEvent, parse_bytes,
    parse_file,
};

/// 按魔数识别格式并解析（三种格式共用一条入口）。
///
/// 为什么不看扩展名：用户把 `.bin` 改名成 `.ulg`、或者下载到一半的文件，
/// 扩展名都会撒谎。**魔数不会**：
///
/// * `0xA3 0x95`      —— ArduPilot DataFlash
/// * `ULog` 魔数（7 字节）—— PX4 ULog
/// * 8 字节大端时间戳后接 `0xFD`/`0xFE` —— MAVLink tlog
///
/// 三种都对不上就返回 `NotAnyLog`，而不是猜一个 —— 猜错会解析出"看起来正常
/// 但字段全错"的结果，比报错糟糕得多。
pub fn parse_any_bytes(buf: &[u8]) -> Result<LogFile> {
    if buf.len() >= 2 && buf[0] == HEAD_BYTE1 && buf[1] == HEAD_BYTE2 {
        return parse_bytes(buf);
    }
    if buf.starts_with(ulog::MAGIC) {
        return ulog::parse_bytes(buf);
    }
    if buf.len() > 9 && matches!(buf[8], 0xFD | 0xFE) {
        // 用单趟版本：tlog 动辄几十 MB，两趟转换的峰值内存是文件大小的十几倍
        let lf = tlog::parse_to_logfile(buf);
        if !lf.messages.is_empty() {
            return Ok(lf);
        }
    }
    Err(LogError::NotAnyLog { scanned: buf.len() })
}

/// 从文件解析（自动识别格式），并记录耗时。
pub fn parse_any_file(path: &std::path::Path) -> Result<LogFile> {
    let t0 = std::time::Instant::now();
    let buf = std::fs::read(path).map_err(|source| LogError::Io {
        path: std::path::PathBuf::from(path),
        source,
    })?;
    let mut lf = parse_any_bytes(&buf)?;
    lf.elapsed = Some(t0.elapsed());
    Ok(lf)
}
