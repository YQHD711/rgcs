//! ArduPilot 固件索引（`manifest.json.gz`）。
//!
//! 官方源：`https://firmware.ardupilot.org/manifest.json.gz`（`gcs-resources.rst` 指定）。
//! 它是**全部板子全部版本**的目录，条数在数千级，压缩后 1 MB 上下。
//!
//! 用它解决的问题：
//!
//! * 「我这个板子该刷哪个文件」——不用让用户去网站上翻目录树
//! * `board_id` → 文件名 + URL 的映射（bootloader 报的 board_id 直接能对上）
//! * `USBID` → 串口 VID/PID 的映射（插上 USB 就能猜出是哪块板）
//!
//! 字段名带连字符（`mav-firmware-version`、`git-sha`、`USBID`），而且不同批次
//! 出现的字段不一样 —— 所以这里用 `serde_json::Value` 宽松解析，缺字段给 `None`，
//! **不因为多一个未知字段就整份失败**。

use std::path::Path;

/// 一条固件条目。
#[derive(Debug, Clone)]
pub struct ManifestEntry {
    pub board_id: u32,
    pub url: String,
    pub platform: String,
    pub vehicletype: String,
    pub format: String,
    pub version: String,
    pub version_type: String,
    pub brand_name: String,
    /// `latest` = 1 表示该板子的当前发布版本
    pub latest: bool,
    pub git_sha: String,
    pub usb_ids: Vec<String>,
    pub bootloader_str: Vec<String>,
}

impl ManifestEntry {
    /// 界面用的一行：`Copter 4.5.7 · CubeOrange`
    pub fn label(&self) -> String {
        let mut s = String::new();
        if !self.vehicletype.is_empty() {
            s.push_str(&self.vehicletype);
        }
        if !self.version.is_empty() {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str(&self.version);
        }
        if !self.platform.is_empty() {
            if !s.is_empty() {
                s.push_str(" · ");
            }
            s.push_str(&self.platform);
        }
        s
    }

    pub fn is_apj(&self) -> bool {
        self.format.is_empty() || self.format == "apj"
    }
}

/// 解压后的最大字节数。实测官方 92.2 MB；给一倍余量挡住 zip bomb。
const MAX_UNPACKED: u64 = 256 * 1024 * 1024;

/// 只保留我们真正用到的字段。
///
/// 官方每条还带 `mav-type` / `mav-autopilot` / `mav-firmware-version-*` /
/// `manufacturer` / `features` 等十几列；留着它们会让 92 MB 变成 400 MB。
/// **未知字段 serde 默认忽略**，所以字段增减不会让整份索引解析失败。
#[derive(Debug, serde::Deserialize)]
struct RawEntry {
    board_id: Option<u32>,
    #[serde(default)]
    url: String,
    #[serde(default)]
    platform: String,
    #[serde(default)]
    vehicletype: String,
    #[serde(default)]
    format: String,
    #[serde(default, rename = "mav-firmware-version")]
    version: String,
    #[serde(default, rename = "mav-firmware-version-type")]
    version_type: String,
    #[serde(default)]
    brand_name: String,
    #[serde(default)]
    latest: u32,
    #[serde(default, rename = "git-sha")]
    git_sha: String,
    #[serde(default, rename = "USBID")]
    usbid_upper: Option<Vec<String>>,
    #[serde(default, rename = "usbid")]
    usbid_lower: Option<Vec<String>>,
    #[serde(default)]
    bootloader_str: Vec<String>,
}

#[derive(Debug, serde::Deserialize)]
struct RawWrapped {
    #[serde(default)]
    firmware: Vec<RawEntry>,
    /// 我们自己的落盘缓存用这个键（见 `to_json`）
    #[serde(default)]
    entries: Vec<RawEntry>,
}

/// 按首字节分派：`[` → 数组，`{` → 包裹对象。
fn parse_root<'de, R>(de: &mut serde_json::Deserializer<R>) -> Result<Manifest, String>
where
    R: serde_json::de::Read<'de>,
{
    use serde::Deserialize as _;
    // 用 Deserializer::from_reader 的泛型写法配合「先试对象再试数组」会消费流，
    // 所以这里改成一次性反序列化到 `RawRoot` —— serde 的 untagged 不做中间 Value
    // 缓冲的条件是「字段有区分度」，而两种形态的区分度来自容器类型，因此手写。
    let root: RawRoot =
        RawRoot::deserialize(de).map_err(|e| i18n::tr!("be.fw_log.manifest.bad_json", "e" => e))?;
    let arr = match root {
        RawRoot::Array(v) => v,
        RawRoot::Wrapped(w) => {
            if w.firmware.is_empty() {
                w.entries
            } else {
                w.firmware
            }
        }
    };
    let mut entries = Vec::with_capacity(arr.len());
    for e in arr {
        let Some(board_id) = e.board_id else { continue };
        if e.url.is_empty() {
            continue;
        }
        entries.push(ManifestEntry {
            board_id,
            url: e.url,
            platform: e.platform,
            vehicletype: e.vehicletype,
            format: e.format,
            version: e.version,
            version_type: e.version_type,
            brand_name: e.brand_name,
            latest: e.latest == 1,
            git_sha: e.git_sha,
            usb_ids: e.usbid_upper.or(e.usbid_lower).unwrap_or_default(),
            bootloader_str: e.bootloader_str,
        });
    }
    if entries.is_empty() {
        return Err(i18n::tr!("be.fw_log.manifest.empty"));
    }
    Ok(Manifest {
        entries,
        fetched_unix: now_unix(),
    })
}

/// 根节点的两种形态。手写 Deserialize 避免 untagged 的中间缓冲。
enum RawRoot {
    Array(Vec<RawEntry>),
    Wrapped(RawWrapped),
}

impl<'de> serde::Deserialize<'de> for RawRoot {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = RawRoot;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str(&i18n::tr!("be.fw_log.manifest.expected_root"))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<RawRoot, A::Error> {
                let mut out = Vec::new();
                while let Some(e) = seq.next_element::<RawEntry>()? {
                    out.push(e);
                }
                Ok(RawRoot::Array(out))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<RawRoot, A::Error> {
                use serde::Deserialize as _;
                let w = RawWrapped::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(RawRoot::Wrapped(w))
            }
        }
        d.deserialize_any(V)
    }
}

/// 整份索引。
#[derive(Debug, Clone, Default)]
pub struct Manifest {
    pub entries: Vec<ManifestEntry>,
    /// 解析时间（Unix 秒），界面用来显示「索引有多旧」
    pub fetched_unix: u64,
}

impl Manifest {
    /// 解析解压后的 JSON。
    ///
    /// **流式解析**，不先建 `serde_json::Value`：官方 `manifest.json.gz` 解压后
    /// **92 MB**（实测 2026-12：压缩 2.14 MB → 解压 92.2 MB，20 万+ 行），
    /// 先转 Value 再挑字段的峰值内存是流式的 4–6 倍，在 Orin / 手机上会直接 OOM。
    /// 所以直接反序列化到只含需要字段的结构体（未知字段被 serde 忽略）。
    ///
    /// 根节点两种形态都接受：数组，或 `{"firmware": [...]}`（官方现在是后者）。
    pub fn parse_json(bytes: &[u8]) -> Result<Self, String> {
        let mut de = serde_json::Deserializer::from_slice(bytes);
        parse_root(&mut de)
    }

    /// `.gz` 压缩版（官方发布的形态），解压也走流式。
    pub fn parse_gz(gz: &[u8]) -> Result<Self, String> {
        let mut rd = std::io::BufReader::new(flate2::read::GzDecoder::new(gz));
        // 用 take 兜住 zip bomb：解压上限比实际（92 MB）留一倍余量
        let mut limited = std::io::Read::take(&mut rd, MAX_UNPACKED);
        let mut de = serde_json::Deserializer::from_reader(&mut limited);
        parse_root(&mut de)
    }

    pub fn from_path(p: &Path) -> Result<Self, String> {
        let b = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        if p.extension().and_then(|x| x.to_str()) == Some("gz") {
            Self::parse_gz(&b)
        } else {
            Self::parse_json(&b)
        }
    }

    /// 落盘用的紧凑 JSON（`entries` + `fetched_unix`）。
    ///
    /// 不直接存官方 `manifest.json.gz` 的原因：那是 1 MB 压缩 / 数 MB 解压，
    /// 而我们只用到其中几列。缓存的目的就是下次启动**立刻**能查出板子列表。
    pub fn to_json(&self) -> serde_json::Value {
        let entries: Vec<serde_json::Value> = self
            .entries
            .iter()
            .map(|e| {
                serde_json::json!({
                    "board_id": e.board_id,
                    "url": e.url,
                    "platform": e.platform,
                    "vehicletype": e.vehicletype,
                    "format": e.format,
                    "mav-firmware-version": e.version,
                    "mav-firmware-version-type": e.version_type,
                    "brand_name": e.brand_name,
                    "latest": if e.latest { 1 } else { 0 },
                    "git-sha": e.git_sha,
                    "USBID": e.usb_ids,
                    "bootloader_str": e.bootloader_str,
                })
            })
            .collect();
        serde_json::json!({ "fetched_unix": self.fetched_unix, "entries": entries })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 某块板子的全部条目，`latest` 排前面。
    pub fn by_board(&self, board_id: u32) -> Vec<&ManifestEntry> {
        let mut v: Vec<&ManifestEntry> = self
            .entries
            .iter()
            .filter(|e| e.board_id == board_id && e.is_apj())
            .collect();
        v.sort_by(|a, b| b.latest.cmp(&a.latest).then(b.version.cmp(&a.version)));
        v
    }

    /// 某块板子的当前发布版。
    pub fn latest_for_board(&self, board_id: u32) -> Option<&ManifestEntry> {
        let v = self.by_board(board_id);
        v.into_iter().next()
    }

    /// 按 USB VID:PID 猜板子（`"0x0483/0x5740"`，大小写与 0x 前缀都容忍）。
    pub fn by_usb_id(&self, vid: u16, pid: u16) -> Option<&ManifestEntry> {
        let want = format!("{vid:04x}/{pid:04x}");
        self.entries.iter().filter(|e| e.is_apj()).find(|e| {
            e.usb_ids.iter().any(|s| {
                s.to_ascii_lowercase()
                    .replace("0x", "")
                    .replace(' ', "")
                    .replace(':', "/")
                    == want
            })
        })
    }

    /// 所有机型（Copter / Plane / Rover / Sub / Blimp / AntennaTracker）。
    pub fn vehicles(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .entries
            .iter()
            .map(|e| e.vehicletype.clone())
            .filter(|s| !s.is_empty())
            .collect();
        v.sort();
        v.dedup();
        v
    }

    /// 某机型下所有平台（板子），只保留有 `latest` 的。
    pub fn platforms(&self, vehicle: &str) -> Vec<String> {
        let mut v: Vec<String> = self
            .entries
            .iter()
            .filter(|e| e.vehicletype.eq_ignore_ascii_case(vehicle) && e.latest && e.is_apj())
            .map(|e| e.platform.clone())
            .filter(|s| !s.is_empty())
            .collect();
        v.sort();
        v.dedup();
        v
    }

    /// 指定机型 + 平台的最新固件。
    pub fn latest_for(&self, vehicle: &str, platform: &str) -> Option<&ManifestEntry> {
        let mut v: Vec<&ManifestEntry> = self
            .entries
            .iter()
            .filter(|e| {
                e.vehicletype.eq_ignore_ascii_case(vehicle)
                    && e.platform.eq_ignore_ascii_case(platform)
                    && e.is_apj()
            })
            .collect();
        v.sort_by(|a, b| b.latest.cmp(&a.latest).then(b.version.cmp(&a.version)));
        v.into_iter().next()
    }
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"[
      {"board_id":9,"mav-type":"COPTER","vehicletype":"Copter","format":"apj",
       "url":"https://firmware.ardupilot.org/Copter/stable/CubeOrange/Copter.apj",
       "mav-firmware-version":"4.5.7","platform":"CubeOrange","latest":1,
       "USBID":["0x2DAE/0x1016"],"bootloader_str":["PX4_BOOTLOADER"],"git-sha":"abc12345"},
      {"board_id":9,"mav-type":"COPTER","vehicletype":"Copter","format":"apj",
       "url":"https://firmware.ardupilot.org/Copter/stable-4.4.4/CubeOrange/Copter.apj",
       "mav-firmware-version":"4.4.4","platform":"CubeOrange","latest":0},
      {"board_id":140,"vehicletype":"Plane","format":"apj",
       "url":"https://firmware.ardupilot.org/Plane/stable/MatekF405/Plane.apj",
       "mav-firmware-version":"4.5.7","platform":"MatekF405","latest":1}
    ]"#;

    #[test]
    fn parses_array_form() {
        let m = Manifest::parse_json(SAMPLE.as_bytes()).unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m.entries[0].board_id, 9);
        assert_eq!(m.entries[0].platform, "CubeOrange");
    }

    #[test]
    fn parses_wrapped_form() {
        let wrapped = format!(r#"{{"firmware":{SAMPLE}}}"#);
        let m = Manifest::parse_json(wrapped.as_bytes()).unwrap();
        assert_eq!(m.len(), 3);
    }

    #[test]
    fn latest_is_first_and_versions_sorted() {
        let m = Manifest::parse_json(SAMPLE.as_bytes()).unwrap();
        let v = m.by_board(9);
        assert_eq!(v.len(), 2);
        assert!(v[0].latest, "latest must come first");
        assert_eq!(v[0].version, "4.5.7");
    }

    #[test]
    fn vehicles_and_platforms_are_deduped() {
        let m = Manifest::parse_json(SAMPLE.as_bytes()).unwrap();
        assert_eq!(m.vehicles(), vec!["Copter", "Plane"]);
        assert_eq!(m.platforms("Copter"), vec!["CubeOrange"]);
        // 没有 latest 的条目不该出现在平台列表里
        assert!(m.platforms("Plane").contains(&"MatekF405".to_string()));
    }

    #[test]
    fn usb_id_lookup_normalizes_hex() {
        let m = Manifest::parse_json(SAMPLE.as_bytes()).unwrap();
        let e = m.by_usb_id(0x2DAE, 0x1016).expect("USBID must match");
        assert_eq!(e.board_id, 9);
        assert!(m.by_usb_id(0x1234, 0x5678).is_none());
    }

    #[test]
    fn empty_or_garbage_is_rejected() {
        assert!(Manifest::parse_json(b"[]").is_err());
        assert!(Manifest::parse_json(b"<html>").is_err());
    }
}
