//! pdef.xml 事件流解析（T1-001）。
//!
//! 文件结构（实测 `data/apm.pdef.xml`，2 841 447 字节，由 ArduPilot 的 param_parse.py 生成）：
//!
//! ```xml
//! <paramfile>
//!   <vehicles>
//!     <parameters name="ArduCopter">            <!-- 机型段：参数名带 "ArduCopter:" 前缀 -->
//!       <param humanName=".." name="ArduCopter:FORMAT_VERSION" documentation=".." user="Advanced">
//!         <field name="Units">Hz</field>
//!         <field name="Range">0 10</field>
//!         <field name="Increment">0.5</field>
//!         <bitmask><bit code="0">text</bit></bitmask>
//!         <values><value code="0">Disabled</value></values>
//!       </param>
//!     </parameters>
//!   </vehicles>
//!   <libraries>
//!     <parameters name="ATC_">                  <!-- 库段：参数名**不带**机型前缀 -->
//!       <param humanName=".." name="ATC_ANG_RLL_P" ...>...</param>
//!     </parameters>
//!   </libraries>
//! </paramfile>
//! ```
//!
//! 关键点：飞控在 PARAM_VALUE 里返回的名字**没有** `ArduCopter:` 前缀，所以这里剥掉，
//! 同时把前缀落进 [`ParamMeta::vehicle`]，保证信息不丢。
//!
//! 解析策略：手写 Reader 状态机（不用 serde derive）。理由：
//! 1. `<param>` 的子元素是"名字当类型的 field 列表 + 两个专用容器"，derive 会写成一堆
//!    `Option<Vec<..>>` 组合，可读性更差；
//! 2. 未知 `<field name="...">`（实测还有 RebootRequired / ReadOnly / Calibration /
//!    Volatile / UnitText）必须被**容忍**而不是报错。
//!
//! 性能：`Reader::from_str` + `read_text` 全程借用输入切片，只在写入 String 字段时分配。

use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::QName;
use quick_xml::reader::Reader;

use crate::ParamError;
use crate::meta::{ParamIndex, ParamMeta, ParamRange, UserLevel};

/// 从文件加载 pdef.xml 并构建索引。
///
/// 耗时口径：读文件 + 解析 + 排序 + 建哈希表在这里一次性完成。
/// gcsd 应在启动时调用一次，然后把 `Arc<ParamIndex>` 共享给 [`crate::ParamService`]。
pub fn load_pdef_file(path: impl AsRef<std::path::Path>) -> Result<ParamIndex, ParamError> {
    let path = path.as_ref();
    let xml = std::fs::read_to_string(path).map_err(|e| ParamError::Io {
        path: path.display().to_string(),
        source: e,
    })?;
    parse_pdef_str(&xml)
}

/// 从 XML 文本解析并构建索引（测试友好，不碰文件系统）。
pub fn parse_pdef_str(xml: &str) -> Result<ParamIndex, ParamError> {
    let mut reader = Reader::from_str(xml);
    // trim_text 只影响 Text 事件；read_text 走 read_to_end 拿原始切片，所以下面自行 trim。
    reader.config_mut().trim_text(true);
    reader.config_mut().expand_empty_elements = false;

    let mut params: Vec<ParamMeta> = Vec::new();
    // 当前所在段是否是 <vehicles>（决定 vehicle 字段的来源）
    let mut in_vehicles = false;
    // 当前 <parameters name="..."> 的分组名
    let mut group = String::new();

    loop {
        match reader.read_event()? {
            Event::Eof => break,
            Event::Start(e) => match e.local_name().as_ref() {
                "vehicles" => in_vehicles = true,
                "libraries" => in_vehicles = false,
                "parameters" => {
                    group = attr(&e, "name").unwrap_or_default();
                }
                "param" => {
                    let mut meta = param_skeleton(&e, &group, in_vehicles);
                    parse_param_body(&mut reader, &mut meta)?;
                    params.push(meta);
                }
                _ => {}
            },
            // <param ... /> 自闭合形态（本机 pdef 里没出现，结构上合法，兜住）
            Event::Empty(e) => {
                if e.local_name().as_ref() == "param" {
                    params.push(param_skeleton(&e, &group, in_vehicles));
                }
            }
            Event::End(e) => match e.local_name().as_ref() {
                "vehicles" => in_vehicles = false,
                "parameters" => group.clear(),
                _ => {}
            },
            _ => {}
        }
    }

    if params.is_empty() {
        return Err(ParamError::Structure(i18n::tr!("be.fw_log.pdef.no_params")));
    }
    Ok(ParamIndex::from_params(params))
}

/// 由 `<param>` 的标签属性构造元数据骨架（子元素留给 [`parse_param_body`]）。
fn param_skeleton(start: &BytesStart<'_>, group: &str, in_vehicles: bool) -> ParamMeta {
    let raw_name = attr(start, "name").unwrap_or_default();
    // 剥掉机型前缀：`ArduCopter:FORMAT_VERSION` -> `FORMAT_VERSION`。
    // 库段参数名不带冒号，此时若在 <vehicles> 段内则用区块名兜底。
    let (name, prefix) = match raw_name.split_once(':') {
        Some((pfx, rest)) => (rest.to_string(), Some(pfx.to_string())),
        None => (raw_name, None),
    };
    let vehicle = if in_vehicles {
        prefix.or_else(|| Some(group.to_string()))
    } else {
        prefix
    };

    ParamMeta {
        name,
        vehicle,
        group: group.to_string(),
        human_name: attr(start, "humanName").unwrap_or_default(),
        documentation: attr(start, "documentation").unwrap_or_default(),
        user_level: UserLevel::from_pdef(&attr(start, "user").unwrap_or_default()),
        units: None,
        range: None,
        increment: None,
        bitmask: Vec::new(),
        values: Vec::new(),
    }
}

/// 读 `<param>` 的子元素直到对应的 `</param>`。
fn parse_param_body(reader: &mut Reader<&[u8]>, meta: &mut ParamMeta) -> Result<(), ParamError> {
    loop {
        match reader.read_event()? {
            Event::Eof => return Ok(()),
            Event::Start(e) => match e.local_name().as_ref() {
                "field" => {
                    let key = attr(&e, "name").unwrap_or_default();
                    let text = read_inner(reader, "field")?;
                    apply_field(meta, &key, &text);
                }
                "bit" => {
                    let code = attr(&e, "code").unwrap_or_default();
                    let text = read_inner(reader, "bit")?;
                    if let Ok(bit) = code.trim().parse::<u8>() {
                        meta.bitmask.push((bit, text));
                    }
                }
                "value" => {
                    let code = attr(&e, "code").unwrap_or_default();
                    let text = read_inner(reader, "value")?;
                    if let Ok(v) = code.trim().parse::<f64>() {
                        meta.values.push((v, text));
                    }
                }
                // 容器元素：内容由上面的分支消费
                "bitmask" | "values" => {}
                _ => {}
            },
            // <values/> 之类的空容器
            Event::Empty(_) => {}
            Event::End(e) if e.local_name().as_ref() == "param" => return Ok(()),
            _ => {}
        }
    }
}

/// 把 `<field name="...">` 归到结构字段；未知 field 名忽略（容忍）。
fn apply_field(meta: &mut ParamMeta, key: &str, text: &str) {
    match key {
        "Units" => {
            if !text.is_empty() {
                meta.units = Some(text.to_string());
            }
        }
        "Range" => {
            // 实测 3162 条 Range 全部是 "min max" 两个数字
            let mut it = text.split_whitespace();
            if let (Some(a), Some(b)) = (it.next(), it.next()) {
                if let (Ok(min), Ok(max)) = (a.parse::<f64>(), b.parse::<f64>()) {
                    meta.range = Some(ParamRange { min, max });
                }
            }
        }
        "Increment" => {
            if let Ok(inc) = text.trim().parse::<f64>() {
                meta.increment = Some(inc);
            }
        }
        // UnitText / RebootRequired / ReadOnly / Calibration / Volatile / Bitmask（冗余摘要）
        // 本阶段不建模。
        _ => {}
    }
}

/// 读子元素的内层文本并反转义（`&quot;` / `&amp;` 等）。
fn read_inner(reader: &mut Reader<&[u8]>, end: &str) -> Result<String, ParamError> {
    let raw = reader.read_text(QName(end))?.into_inner();
    let unescaped = quick_xml::escape::unescape(&raw).map_err(|e| {
        ParamError::Structure(i18n::tr!("be.fw_log.pdef.unescape_failed", "e" => e))
    })?;
    Ok(unescaped.trim().to_string())
}

/// 读标签属性（反转义后返回；属性缺失返回 None）。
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
