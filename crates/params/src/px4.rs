//! PX4 `parameters.xml`（**v3 格式**）解析。
//!
//! ## 为什么需要它
//!
//! 我们原本只有 `data/apm.pdef.xml`——**ArduPilot 的参数定义**。
//! 接 PX4 后参数面板没有任何元数据（人类名/单位/范围/枚举全空）。
//!
//! **QGC 也不是从飞控读的**：它用 PX4 官方发布的 `parameters.xml`，
//! 本地缓存在 `<UserData>/ParameterFactMetaData.xml`（实测 951 KB / 2060 个参数 /
//! `parameter_version_minor=15`）。我们做同一件事，只是把文件放进 `data/`。
//!
//! ## 与 pdef 的格式差异
//!
//! ```text
//! pdef (ArduPilot)                 parameters.xml (PX4)
//! <param name= humanName=>         <parameter name= type=>
//!   <field name="Range">x y</>      <range>min max</range>
//!   <field name="Units">m</>        <units>m</units>
//!   <values><value code=>text</>    <values><value code=>text</>（同）
//!   <bitmask><bit code=>text</>     <bitmask><bit code=>text</>（同）
//!   <documentation>…</>             <long_desc>…</long_desc>
//!   （humanName 属性）               <short_desc>…</short_desc>
//! ```
//!
//! 语义一一对应，所以解析后直接塞进同一个 [`ParamMeta`]。
//!
//! ## 版本
//!
//! 文件头有 `parameter_version_major/minor`。**这不是固件版本的全部**——
//! 元数据与固件是分别发布的，可能差一两个小版本。所以：
//!   - 我们不因为版本不完全一致就拒绝使用（那等于没有元数据）
//!   - 但把它报给 UI（`params.meta-source`），让用户知道手上这份是哪一代

use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;

use crate::ParamError;
use crate::meta::{ParamIndex, ParamMeta, ParamRange, UserLevel};

/// 一份 PX4 参数元数据。
pub struct Px4Meta {
    /// 解析出的索引
    pub index: ParamIndex,
    /// 文件里声明的 `parameter_version_major`
    pub major: u32,
    /// 文件里声明的 `parameter_version_minor`
    pub minor: u32,
}

impl Px4Meta {
    /// 人类可读的版本文本，例如 `PX4 1.15`
    pub fn version_label(&self) -> String {
        format!("PX4 {}.{}", self.major, self.minor)
    }
}

/// 从文件加载 PX4 `parameters.xml`。
pub fn load_px4_meta_file(path: impl AsRef<std::path::Path>) -> Result<Px4Meta, ParamError> {
    let path = path.as_ref();
    let xml = std::fs::read_to_string(path).map_err(|e| ParamError::Io {
        path: path.display().to_string(),
        source: e,
    })?;
    parse_px4_meta_str(&xml)
}

/// 从 XML 文本解析（测试友好）。
pub fn parse_px4_meta_str(xml: &str) -> Result<Px4Meta, ParamError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    reader.config_mut().expand_empty_elements = false;

    let mut params: Vec<ParamMeta> = Vec::new();
    let mut major = 0u32;
    let mut minor = 0u32;
    // 当前 <group name="...">
    let mut group = String::new();
    // 当前正在读的 <parameter>
    let mut cur: Option<ParamMeta> = None;
    // 正在读的子元素名（用于决定文本往哪塞）
    let mut field = String::new();
    let mut entry_text = String::new();
    // <values>/<bitmask> 里当前条目的 code
    let mut entry_code = String::new();

    loop {
        match reader.read_event()? {
            Event::Eof => break,
            Event::Start(e) => match e.local_name().as_ref() {
                "group" => group = attr(&e, "name").unwrap_or_default(),
                "parameter" => {
                    let name = attr(&e, "name").unwrap_or_default();
                    if name.is_empty() {
                        cur = None;
                    } else {
                        cur = Some(ParamMeta {
                            name,
                            // PX4 的参数表不分机型段（按机型区分的只有 airframe 元数据，
                            // 那是另一份文件）
                            vehicle: None,
                            group: group.clone(),
                            human_name: String::new(),
                            documentation: String::new(),
                            user_level: UserLevel::Standard,
                            units: None,
                            range: None,
                            increment: None,
                            bitmask: Vec::new(),
                            values: Vec::new(),
                        });
                    }
                }
                "short_desc"
                | "long_desc"
                | "units"
                | "range"
                | "increment"
                | "value"
                | "bit"
                | "parameter_version_major"
                | "parameter_version_minor" => {
                    field = e.local_name().as_ref().to_string();
                    if field == "value" || field == "bit" {
                        entry_code = if field == "bit" {
                            attr(&e, "index").or_else(|| attr(&e, "code"))
                        } else {
                            attr(&e, "code")
                        }
                        .unwrap_or_default();
                        entry_text.clear();
                    }
                }
                _ => {}
            },
            Event::Text(t) => {
                // quick-xml 新版 BytesText::into_inner() 返回 &str（借用输入切片）
                let escaped = t.into_inner().to_string();
                if matches!(field.as_str(), "value" | "bit") {
                    entry_text.push_str(&escaped);
                    continue;
                }
                let txt = quick_xml::escape::unescape(&escaped)
                    .map(|c| c.into_owned())
                    .unwrap_or(escaped)
                    .trim()
                    .to_string();
                if txt.is_empty() {
                    continue;
                }
                match field.as_str() {
                    "parameter_version_major" => major = txt.parse().unwrap_or(0),
                    "parameter_version_minor" => minor = txt.parse().unwrap_or(0),
                    _ => {
                        if let Some(m) = cur.as_mut() {
                            apply_field(m, &field, &entry_code, &txt);
                        }
                    }
                }
            }
            Event::GeneralRef(reference) if matches!(field.as_str(), "value" | "bit") => {
                entry_text.push('&');
                entry_text.push_str(reference.as_ref());
                entry_text.push(';');
            }
            Event::End(e) => match e.local_name().as_ref() {
                "group" => group.clear(),
                "parameter" => {
                    if let Some(m) = cur.take() {
                        params.push(m);
                    }
                }
                "value" | "bit" => {
                    if let Some(m) = cur.as_mut() {
                        let label = quick_xml::escape::unescape(entry_text.trim())
                            .unwrap_or_else(|_| std::borrow::Cow::Borrowed(entry_text.trim()));
                        apply_field(m, &field, &entry_code, &label);
                    }
                    field.clear();
                }
                "short_desc" | "long_desc" | "units" | "range" | "increment" => {
                    field.clear();
                }
                _ => {}
            },
            _ => {}
        }
    }

    Ok(Px4Meta {
        index: ParamIndex::from_params(params),
        major,
        minor,
    })
}

/// 把一段文本塞进对应的字段。
fn apply_field(m: &mut ParamMeta, field: &str, code: &str, text: &str) {
    match field {
        "short_desc" => {
            // short_desc 才是「人类名」的位置（对应 pdef 的 humanName 属性）
            if m.human_name.is_empty() {
                m.human_name = text.to_string();
            }
        }
        "long_desc" => {
            if !m.documentation.is_empty() {
                m.documentation.push('\n');
            }
            m.documentation.push_str(text);
        }
        "units" => m.units = Some(text.to_string()),
        "increment" => m.increment = text.parse().ok(),
        "range" => {
            // PX4 的 range 是「min max」两个数，空格分隔
            let mut it = text.split_whitespace();
            if let (Some(a), Some(b)) = (it.next(), it.next())
                && let (Ok(min), Ok(max)) = (a.parse::<f64>(), b.parse::<f64>())
            {
                m.range = Some(ParamRange { min, max });
            }
        }
        "value" => {
            if let Ok(v) = code.parse::<f64>() {
                m.values.push((v, text.to_string()));
            }
        }
        "bit" => {
            if let Ok(b) = code.parse::<u8>() {
                m.bitmask.push((b, text.to_string()));
            }
        }
        _ => {}
    }
}

/// 读标签属性（反转义后返回）。与 `pdef.rs` 里的同名函数保持同一套做法。
fn attr(e: &BytesStart<'_>, key: &str) -> Option<String> {
    let mut attrs = e.attributes();
    attrs.with_checks(false);
    for a in attrs {
        let Ok(a) = a else { continue };
        if a.key.as_ref() == key {
            return Some(match a.normalized_value(XmlVersion::Implicit1_0) {
                Ok(v) => v.into_owned(),
                Err(_) => a.value.to_string(),
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<parameters>
  <version>3</version>
  <parameter_version_major>1</parameter_version_major>
  <parameter_version_minor>15</parameter_version_minor>
  <group name="BAT">
    <parameter name="BAT1_N_CELLS" default="0" type="INT32">
      <short_desc>Number of cells</short_desc>
      <long_desc>Number of cells in the battery</long_desc>
      <range>0 16</range>
      <increment>1</increment>
    </parameter>
  </group>
  <group name="GF">
    <parameter name="GF_ACTION" default="1" type="INT32">
      <short_desc>Geofence violation action</short_desc>
      <values>
        <value code="0">None</value>
        <value code="1">Warning</value>
        <value code="2">Hold</value>
      </values>
    </parameter>
  </group>
</parameters>"#;

    #[test]
    fn parses_version() {
        let m = parse_px4_meta_str(SAMPLE).unwrap();
        assert_eq!(m.major, 1);
        assert_eq!(m.minor, 15);
        assert_eq!(m.version_label(), "PX4 1.15");
    }

    #[test]
    fn parses_param_basics() {
        let m = parse_px4_meta_str(SAMPLE).unwrap();
        assert_eq!(m.index.len(), 2);
        let p = m.index.get("BAT1_N_CELLS").expect("parameter should exist");
        assert_eq!(p.human_name, "Number of cells");
        assert_eq!(p.group, "BAT");
        assert_eq!(p.range.as_ref().map(|r| (r.min, r.max)), Some((0.0, 16.0)));
        assert_eq!(p.increment, Some(1.0));
    }

    #[test]
    fn parses_enum_values() {
        let m = parse_px4_meta_str(SAMPLE).unwrap();
        let p = m.index.get("GF_ACTION").expect("parameter should exist");
        assert_eq!(p.values.len(), 3);
        assert_eq!(p.values[0].0, 0.0);
        assert_eq!(p.values[1].1, "Warning");
    }

    /// 真机那份文件必须能解析出足够多的参数。
    #[test]
    fn parses_real_px4_file() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/px4-parameters.xml");
        if !std::path::Path::new(path).exists() {
            eprintln!("skipping: {path} does not exist");
            return;
        }
        let m = load_px4_meta_file(path).expect("real metadata should parse");
        assert!(m.index.len() > 1000, "got {}", m.index.len());
        assert!(m.major >= 1);
        assert_eq!(m.index.get("SDLOG_BACKEND").unwrap().bitmask.len(), 2);
        assert_eq!(m.index.get("SDLOG_PROFILE").unwrap().bitmask.len(), 12);
        let mode = &m.index.get("SDLOG_MODE").unwrap().values;
        assert_eq!(mode.len(), 5);
        assert_eq!(mode[3], (3.0, "while manual input AUX1 >30%".into()));
        // 实测这几个必须存在（真机上读到过）
        for name in ["BAT1_N_CELLS", "MPC_XY_P", "GF_ACTION", "MC_ROLLRATE_P"] {
            assert!(m.index.get(name).is_some(), "{name} missing from metadata");
        }
    }
}
