//! 参数元数据的**软件内更新**：从官方源下载并替换 `data/` 下的两份文件。
//!
//! ## 为什么在 Rust 里做
//!
//! 前端做不了（CORS + 要落盘到 `data/`），而且下载后必须
//! **先解析校验再替换**——解析器在 `crates/params`，本来就在后端。
//!
//! ## 源（2026-12 实测 HTTP HEAD）
//!
//! ```text
//! PX4        https://px4-travis.s3.amazonaws.com/Firmware/master/parameters.xml   200  1.49 MB
//! ArduPilot  https://autotest.ardupilot.org/Parameters/ArduCopter/apm.pdef.xml    200  2.84 MB
//! ```
//!
//! **必须写 ```text 围栏**：缩进 4 空格的 `//!` 块会被 rustdoc 当成 Rust 代码编译，
//! 而这些行是 URL——`expected one of ! or ::, found https`。（本仓库已撞过三次。）
//!
//! **按版本取不到**：`Firmware/v1.18.0/parameters.xml` 等路径全部 404，官方只发布 master。
//! 所以「对齐飞控版本」只能做到「取最新 + 告诉用户当前差几代」，不能精确匹配某个固件版本。
//! ArduPilot 的 pdef 连版本字段都没有，只能比条数。
//!
//! ## 安全：先校验再替换
//!
//! 下载的东西**必须能解析**才落盘，否则一次网络故障就会把可用的元数据换成半截 HTML
//! 错误页（很多 CDN 的错误响应是 200 + HTML）。步骤：
//! ```text
//! 1. 下载到内存（有大小上限）
//! 2. 用真正的解析器解析 —— 解析不过就丢弃，原文件一个字节不动
//! 3. 旧文件改名为 .bak（只留最近一份）
//! 4. 写新文件（写失败则还原备份）
//! ```

use std::path::{Path, PathBuf};

/// 一份可下载的元数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaKind {
    /// `data/px4-parameters.xml`
    Px4,
    /// `data/apm.pdef.xml`
    ArduPilot,
}

impl MetaKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "px4" => Some(MetaKind::Px4),
            "ardupilot" => Some(MetaKind::ArduPilot),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            MetaKind::Px4 => "PX4 parameters.xml",
            MetaKind::ArduPilot => "ArduPilot pdef",
        }
    }

    /// 官方下载地址。
    pub fn url(self) -> &'static str {
        match self {
            MetaKind::Px4 => "https://px4-travis.s3.amazonaws.com/Firmware/master/parameters.xml",
            MetaKind::ArduPilot => {
                "https://autotest.ardupilot.org/Parameters/ArduCopter/apm.pdef.xml"
            }
        }
    }

    /// 落盘路径。
    pub fn path(self, dir: &Path) -> PathBuf {
        match self {
            MetaKind::Px4 => dir.join("px4-parameters.xml"),
            MetaKind::ArduPilot => dir.join("apm.pdef.xml"),
        }
    }
}

/// 下载结果。
#[derive(Debug)]
pub struct UpdateOutcome {
    pub kind: MetaKind,
    /// 下载到的字节数
    pub bytes: usize,
    /// 解析出的参数条数
    pub count: usize,
    /// 版本标签（PX4 有 `PX4 1.15`；ArduPilot 的 pdef 没有版本字段，给空串）
    pub version: String,
    /// 备份文件路径（没有旧文件时不产生）
    pub backup: Option<PathBuf>,
}

/// 一次下载的上限。**必须设**：源给 HTML 错误页时可能是几百 KB 垃圾，也可能被投毒成无限流。
/// 两份真实文件分别是 1.49 MB 与 2.84 MB。
const MAX_BYTES: usize = 16 * 1024 * 1024;

///
/// 下载并替换一份元数据。
///
/// **同步阻塞**（ureq + 文件 IO），调用方要包在 `spawn_blocking` 里。
/// 一次最大几 MB，阻塞几秒可接受，比引 async HTTP 栈省事。
pub fn update(dir: &Path, kind: MetaKind) -> Result<UpdateOutcome, String> {
    let url = kind.url();

    // ---- 1. 下载到内存 ----
    // ureq 3.x 的超时配在 Agent 上（3.0 起 `RequestBuilder::timeout` 被移除）
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(120)))
        .build()
        .into();
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| i18n::tr!("be.fw_log.meta_update.download_failed", "e" => e))?;
    let reader = resp.into_body().into_reader();
    let mut body = Vec::new();
    // 多读 1 字节用来判断「是不是超了」。
    // 注意要 `Read::take` 作用在 reader 上再 read_to_end——
    // 写成 `read_to_end(&mut (&mut reader).take(n))` 会把 Take 当迭代器用。
    let mut limited = std::io::Read::take(reader, MAX_BYTES as u64 + 1);
    std::io::Read::read_to_end(&mut limited, &mut body)
        .map_err(|e| i18n::tr!("be.fw_log.meta_update.read_response_failed", "e" => e))?;
    if body.len() > MAX_BYTES {
        return Err(i18n::tr!(
            "be.fw_log.meta_update.response_too_large",
            "max" => MAX_BYTES
        ));
    }

    // ---- 2. 先解析校验（不过就什么都不动）----
    let text = String::from_utf8(body)
        .map_err(|_| i18n::tr!("be.fw_log.meta_update.response_not_utf8"))?;
    let (count, version) = match kind {
        MetaKind::Px4 => {
            let m = crate::px4::parse_px4_meta_str(&text)
                .map_err(|e| i18n::tr!("be.fw_log.meta_update.bad_px4_meta", "e" => e))?;
            if m.index.is_empty() {
                return Err(i18n::tr!("be.fw_log.meta_update.parsed_zero_params"));
            }
            (m.index.len(), m.version_label())
        }
        MetaKind::ArduPilot => {
            let idx = crate::pdef::parse_pdef_str(&text)
                .map_err(|e| i18n::tr!("be.fw_log.meta_update.bad_pdef", "e" => e))?;
            if idx.is_empty() {
                return Err(i18n::tr!("be.fw_log.meta_update.parsed_zero_params"));
            }
            // pdef 文件头没有版本字段，只能报条数
            (idx.len(), String::new())
        }
    };

    // ---- 3. 备份旧文件 ----
    let target = kind.path(dir);
    let backup = if target.exists() {
        let bak = target.with_extension("xml.bak");
        // 只留最近一份：先删旧的备份
        let _ = std::fs::remove_file(&bak);
        std::fs::rename(&target, &bak)
            .map_err(|e| i18n::tr!("be.fw_log.meta_update.backup_failed", "e" => e))?;
        Some(bak)
    } else {
        None
    };

    // ---- 4. 写新文件（失败则还原）----
    if let Err(e) = std::fs::write(&target, text.as_bytes()) {
        if let Some(bak) = &backup {
            let _ = std::fs::rename(bak, &target);
        }
        return Err(i18n::tr!(
            "be.fw_log.meta_update.write_failed_restored",
            "e" => e
        ));
    }

    Ok(UpdateOutcome {
        kind,
        bytes: text.len(),
        count,
        version,
        backup,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kind() {
        assert_eq!(MetaKind::parse("px4"), Some(MetaKind::Px4));
        assert_eq!(MetaKind::parse("ardupilot"), Some(MetaKind::ArduPilot));
        assert_eq!(MetaKind::parse("nope"), None);
    }

    /// CDN 的错误页是 200 + HTML。解析器必须拒掉，而且**原文件不能被动过**。
    #[test]
    fn html_error_page_is_rejected() {
        let html = "<html><body>503 Service Unavailable</body></html>";
        let parsed = crate::px4::parse_px4_meta_str(html);
        let bad = match parsed {
            Err(_) => true,
            Ok(m) => m.index.is_empty(),
        };
        assert!(bad, "an HTML error page must be treated as unusable");
    }
}
