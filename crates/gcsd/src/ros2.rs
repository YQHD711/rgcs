//! ROS 2 消息解码：`ros2msg` schema 解析 + CDR 反序列化（Foxglove Bridge 通道）。
//!
//! 只覆盖只读接收：把 Foxglove Bridge 送来的 ROS 2 消息解码成 JSON 值供内置
//! Topic 浏览器 / Raw / Plot 使用。支持基础类型、嵌套消息、定长/变长数组、
//! `builtin_interfaces/Time|Duration`、字符串与宽字符串；对超大数组只保留预览并标记截断，
//! 避免 Image / PointCloud 之类话题把浏览器内存打爆。

use std::collections::HashMap;

use serde_json::{Map, Number, Value, json};

/// 单个数组超过此长度时只保留前 `PREVIEW_ITEMS` 项并标记截断。
pub const MAX_ARRAY_ITEMS: usize = 4096;
pub const PREVIEW_ITEMS: usize = 64;
/// 单条消息嵌套深度上限，防止恶意/自引用 schema 无限递归。
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
enum BaseType {
    Prim(&'static str),
    Named(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ArrayLen {
    Fixed(usize),
    Sequence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    name: String,
    base: BaseType,
    array: Option<ArrayLen>,
}

/// 解析后的 ros2msg schema 集合（主消息 + 依赖消息定义）。
#[derive(Debug, Clone, Default)]
pub struct SchemaSet {
    defs: HashMap<String, Vec<Field>>,
}

fn primitive_name(t: &str) -> Option<&'static str> {
    Some(match t {
        "bool" => "bool",
        "byte" | "uint8" | "char" => "uint8",
        "int8" => "int8",
        "int16" => "int16",
        "uint16" => "uint16",
        "int32" => "int32",
        "uint32" => "uint32",
        "int64" => "int64",
        "uint64" => "uint64",
        "float32" => "float32",
        "float64" => "float64",
        "string" => "string",
        "wstring" => "wstring",
        _ => return None,
    })
}

/// 规范化消息类型名：`pkg/msg/Type` 与 `pkg/Type` 等价；短名 `Header`/`Time`/`Duration` 补全。
pub fn canonical_type(name: &str) -> String {
    let t = name.trim().replace("/msg/", "/");
    match t.as_str() {
        "Header" => "std_msgs/Header".into(),
        "Time" => "builtin_interfaces/Time".into(),
        "Duration" => "builtin_interfaces/Duration".into(),
        _ => t,
    }
}

fn parse_type_token(token: &str) -> Result<(BaseType, Option<ArrayLen>), String> {
    let (base_part, array) = match token.find('[') {
        Some(i) => {
            if !token.ends_with(']') {
                return Err(i18n::tr!("be.gcsd.ros2.invalid_array_type", "token" => token));
            }
            let inside = &token[i + 1..token.len() - 1];
            let arr = if inside.is_empty() || inside.starts_with("<=") {
                ArrayLen::Sequence
            } else {
                ArrayLen::Fixed(inside.parse::<usize>().map_err(
                    |_| i18n::tr!("be.gcsd.ros2.invalid_array_length", "token" => token),
                )?)
            };
            (&token[..i], Some(arr))
        }
        None => (token, None),
    };
    // 去掉 string<=N / bounded sequence 的边界说明
    let base_part = base_part.split("<=").next().unwrap_or(base_part);
    let base = if let Some(p) = primitive_name(base_part) {
        BaseType::Prim(p)
    } else {
        match base_part {
            "time" => BaseType::Named("builtin_interfaces/Time".into()),
            "duration" => BaseType::Named("builtin_interfaces/Duration".into()),
            _ => BaseType::Named(canonical_type(base_part)),
        }
    };
    Ok((base, array))
}

fn parse_fields(text: &str) -> Result<Vec<Field>, String> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        // 常量定义（TYPE NAME=VALUE）不是数据字段；`<=` 是 string / 序列长度上界，不算赋值。
        if line.replace("<=", " ").contains('=') {
            continue;
        }
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.len() < 2 {
            return Err(i18n::tr!("be.gcsd.ros2.invalid_field_definition", "line" => line));
        }
        let (base, array) = parse_type_token(toks[0])?;
        let name = toks.last().copied().unwrap_or("").to_string();
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(i18n::tr!("be.gcsd.ros2.invalid_field_name", "name" => name));
        }
        out.push(Field { name, base, array });
    }
    Ok(out)
}

impl SchemaSet {
    /// 解析 Foxglove bridge `ros2msg` schema（主定义 + `MSG: pkg/msg/Type` 依赖段）。
    pub fn parse(main_name: &str, schema: &str) -> Result<Self, String> {
        let mut set = SchemaSet::default();
        let normalized = schema.replace("\r\n", "\n");
        let mut sections = normalized.split(
            "\n================================================================================\n",
        );
        let main_text = sections.next().unwrap_or("");
        let mut current_name = canonical_type(main_name);
        let mut current_text = main_text.to_string();
        for sec in sections {
            set.defs
                .insert(current_name.clone(), parse_fields(&current_text)?);
            let mut lines = sec.lines();
            let header = lines.next().unwrap_or("").trim();
            let name = header
                .strip_prefix("MSG:")
                .map(str::trim)
                .ok_or_else(|| i18n::tr!("be.gcsd.ros2.missing_msg_header", "header" => header))?;
            current_name = canonical_type(name);
            current_text = lines.collect::<Vec<_>>().join("\n");
        }
        set.defs.insert(current_name, parse_fields(&current_text)?);
        if set.defs.is_empty() {
            return Err(i18n::tr!("be.gcsd.ros2.empty_schema"));
        }
        Ok(set)
    }

    fn fields(&self, ty: &str) -> Option<&Vec<Field>> {
        let c = canonical_type(ty);
        self.defs.get(&c).or_else(|| {
            // 容错：未带包名的依赖（如 `Header`）补 std_msgs
            if !c.contains('/') {
                self.defs.get(&format!("std_msgs/{c}"))
            } else {
                None
            }
        })
    }
}

/// 把 Foxglove channel 的原始载荷转成 JSON。`encoding` 支持 `json`、`cdr`、`ros2`。
pub fn decode_channel(
    encoding: &str,
    schema_encoding: &str,
    schema_name: &str,
    schema: &str,
    payload: &[u8],
) -> Result<Value, String> {
    match encoding {
        "json" => serde_json::from_slice::<Value>(payload)
            .map_err(|e| i18n::tr!("be.gcsd.ros2.json_decode_failed", "error" => e)),
        "cdr" | "ros2" => {
            if matches!(schema_encoding, "ros2idl" | "idl") {
                return Err(i18n::tr!(
                    "be.gcsd.ros2.unsupported_schema_encoding",
                    "schema_encoding" => schema_encoding
                ));
            }
            if schema_encoding != "ros2msg" && !schema_encoding.is_empty() {
                return Err(i18n::tr!(
                    "be.gcsd.ros2.unsupported_schema_encoding",
                    "schema_encoding" => schema_encoding
                ));
            }
            if schema.trim().is_empty() {
                return Err(i18n::tr!("be.gcsd.ros2.missing_cdr_schema"));
            }
            let set = SchemaSet::parse(schema_name, schema)?;
            decode_cdr(&set, schema_name, payload)
        }
        other => Err(i18n::tr!(
            "be.gcsd.ros2.unsupported_message_encoding",
            "encoding" => other
        )),
    }
}

/// 解码一条 CDR 消息（自动识别 4 字节 encapsulation header；无头时按小端裸 CDR 处理）。
pub fn decode_cdr(schema: &SchemaSet, main_type: &str, payload: &[u8]) -> Result<Value, String> {
    let (start, little_endian) = if payload.len() >= 4
        && payload[0] == 0
        && (payload[1] == 1 || payload[1] == 0)
        && payload[2] == 0
        && payload[3] == 0
    {
        (4, payload[1] == 1)
    } else {
        (0, true)
    };
    let mut d = Cdr {
        data: payload,
        base: start,
        pos: start,
        le: little_endian,
        truncated: false,
        depth: 0,
    };
    let v = d.decode_named(schema, &canonical_type(main_type))?;
    Ok(v)
}

struct Cdr<'a> {
    data: &'a [u8],
    base: usize,
    pos: usize,
    le: bool,
    truncated: bool,
    depth: usize,
}

impl<'a> Cdr<'a> {
    fn align(&mut self, n: usize) -> Result<(), String> {
        let rel = self.pos.saturating_sub(self.base);
        let pad = (n - (rel % n)) % n;
        self.pos = self
            .pos
            .checked_add(pad)
            .ok_or_else(|| i18n::tr!("be.gcsd.ros2.offset_overflow"))?;
        if self.pos > self.data.len() {
            return Err(i18n::tr!("be.gcsd.ros2.data_truncated_at_alignment"));
        }
        Ok(())
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| i18n::tr!("be.gcsd.ros2.length_overflow"))?;
        if end > self.data.len() {
            return Err(i18n::tr!(
                "be.gcsd.ros2.data_truncated",
                "need" => n,
                "remaining" => self.data.len().saturating_sub(self.pos)
            ));
        }
        let s = &self.data[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        self.align(2)?;
        let b = self.take(2)?;
        Ok(if self.le {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        })
    }
    fn u32(&mut self) -> Result<u32, String> {
        self.align(4)?;
        let b = self.take(4)?;
        Ok(if self.le {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        })
    }
    fn u64(&mut self) -> Result<u64, String> {
        self.align(8)?;
        let b = self.take(8)?;
        let arr: [u8; 8] = b
            .try_into()
            .map_err(|_| i18n::tr!("be.gcsd.ros2.u64_length_error"))?;
        Ok(if self.le {
            u64::from_le_bytes(arr)
        } else {
            u64::from_be_bytes(arr)
        })
    }
    fn string(&mut self) -> Result<String, String> {
        let len = self.u32()? as usize;
        if len == 0 {
            return Ok(String::new());
        }
        let bytes = self.take(len)?;
        let body = &bytes[..len - 1];
        Ok(String::from_utf8_lossy(body).into_owned())
    }
    fn wstring(&mut self) -> Result<String, String> {
        let len = self.u32()? as usize;
        if len == 0 {
            return Ok(String::new());
        }
        let bytes = self.take(len.saturating_mul(2))?;
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .take(len.saturating_sub(1))
            .map(|c| {
                if self.le {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect();
        Ok(String::from_utf16_lossy(&units))
    }

    fn decode_named(&mut self, schema: &SchemaSet, name: &str) -> Result<Value, String> {
        let canon = canonical_type(name);
        match canon.as_str() {
            "builtin_interfaces/Time" => {
                let sec = self.u32()? as i32;
                let nanosec = self.u32()?;
                return Ok(json!({"sec": sec, "nanosec": nanosec}));
            }
            "builtin_interfaces/Duration" => {
                let sec = self.u32()? as i32;
                let nanosec = self.u32()? as i32;
                return Ok(json!({"sec": sec, "nanosec": nanosec}));
            }
            _ => {}
        }
        if self.depth >= MAX_DEPTH {
            return Err(i18n::tr!("be.gcsd.ros2.nesting_too_deep"));
        }
        let fields = schema
            .fields(&canon)
            .ok_or_else(|| {
                i18n::tr!(
                    "be.gcsd.ros2.missing_message_definition",
                    "message" => canon
                )
            })?
            .clone();
        self.depth += 1;
        let mut map = Map::new();
        for f in fields {
            let v = self.decode_field(schema, &f.base, f.array.as_ref())?;
            map.insert(f.name, v);
        }
        self.depth -= 1;
        Ok(Value::Object(map))
    }

    fn decode_field(
        &mut self,
        schema: &SchemaSet,
        base: &BaseType,
        array: Option<&ArrayLen>,
    ) -> Result<Value, String> {
        let Some(arr) = array else {
            return match base {
                BaseType::Prim(p) => self.decode_primitive(p),
                BaseType::Named(n) => self.decode_named(schema, n),
            };
        };
        let len = match arr {
            ArrayLen::Fixed(n) => *n,
            ArrayLen::Sequence => self.u32()? as usize,
        };
        // 对原始数值数组直接批量读取：大数组只留预览，其余跳过但仍校验边界。
        if let BaseType::Prim(p) = base {
            if matches!(
                *p,
                "bool"
                    | "uint8"
                    | "int8"
                    | "int16"
                    | "uint16"
                    | "int32"
                    | "uint32"
                    | "int64"
                    | "uint64"
                    | "float32"
                    | "float64"
            ) {
                let elem_size = match *p {
                    "bool" | "uint8" | "int8" => 1,
                    "int16" | "uint16" => 2,
                    "int32" | "uint32" | "float32" => 4,
                    _ => 8,
                };
                let align = elem_size.min(8);
                self.align(align)?;
                let total = len
                    .checked_mul(elem_size)
                    .ok_or_else(|| i18n::tr!("be.gcsd.ros2.array_length_overflow"))?;
                let block = self.take(total)?;
                if len > MAX_ARRAY_ITEMS {
                    self.truncated = true;
                    let preview_n = PREVIEW_ITEMS.min(len);
                    let mut preview = Vec::with_capacity(preview_n);
                    for i in 0..preview_n {
                        let s = &block[i * elem_size..(i + 1) * elem_size];
                        preview.push(self.prim_block_value(p, s));
                    }
                    return Ok(json!({
                        "$type": format!("{p}[]"),
                        "$length": len,
                        "$truncated": true,
                        "$preview": preview,
                    }));
                }
                let mut out = Vec::with_capacity(len);
                for i in 0..len {
                    let s = &block[i * elem_size..(i + 1) * elem_size];
                    out.push(self.prim_block_value(p, s));
                }
                return Ok(Value::Array(out));
            }
            if matches!(*p, "string" | "wstring") {
                let mut out = Vec::with_capacity(len.min(MAX_ARRAY_ITEMS));
                for i in 0..len {
                    let s = if *p == "string" {
                        self.string()?
                    } else {
                        self.wstring()?
                    };
                    if i < MAX_ARRAY_ITEMS {
                        out.push(Value::String(s));
                    }
                }
                if len > MAX_ARRAY_ITEMS {
                    self.truncated = true;
                    return Ok(
                        json!({"$type": format!("{p}[]"), "$length": len, "$truncated": true, "$preview": out}),
                    );
                }
                return Ok(Value::Array(out));
            }
        }
        // 嵌套结构数组：逐项解码（超过上限仍必须解码以推进游标，但不构建完整数组）
        let mut out = Vec::with_capacity(len.min(MAX_ARRAY_ITEMS));
        for i in 0..len {
            let v = self.decode_field(schema, base, None)?;
            if i < MAX_ARRAY_ITEMS {
                out.push(v);
            }
        }
        if len > MAX_ARRAY_ITEMS {
            self.truncated = true;
            return Ok(json!({"$length": len, "$truncated": true, "$preview": out}));
        }
        Ok(Value::Array(out))
    }

    fn prim_block_value(&self, p: &str, s: &[u8]) -> Value {
        let le = self.le;
        match p {
            "bool" => Value::Bool(s[0] != 0),
            "uint8" => json!(s[0]),
            "int8" => json!(s[0] as i8),
            "int16" => json!(if le {
                i16::from_le_bytes([s[0], s[1]])
            } else {
                i16::from_be_bytes([s[0], s[1]])
            }),
            "uint16" => json!(if le {
                u16::from_le_bytes([s[0], s[1]])
            } else {
                u16::from_be_bytes([s[0], s[1]])
            }),
            "int32" => json!(if le {
                i32::from_le_bytes([s[0], s[1], s[2], s[3]])
            } else {
                i32::from_be_bytes([s[0], s[1], s[2], s[3]])
            }),
            "uint32" => json!(if le {
                u32::from_le_bytes([s[0], s[1], s[2], s[3]])
            } else {
                u32::from_be_bytes([s[0], s[1], s[2], s[3]])
            }),
            "int64" => {
                let a: [u8; 8] = s.try_into().unwrap_or([0; 8]);
                json!(if le {
                    i64::from_le_bytes(a)
                } else {
                    i64::from_be_bytes(a)
                })
            }
            "uint64" => {
                let a: [u8; 8] = s.try_into().unwrap_or([0; 8]);
                json!(if le {
                    u64::from_le_bytes(a)
                } else {
                    u64::from_be_bytes(a)
                })
            }
            "float32" => {
                let v = f32::from_bits(if le {
                    u32::from_le_bytes([s[0], s[1], s[2], s[3]])
                } else {
                    u32::from_be_bytes([s[0], s[1], s[2], s[3]])
                });
                if v.is_finite() { json!(v) } else { Value::Null }
            }
            "float64" => {
                let a: [u8; 8] = s.try_into().unwrap_or([0; 8]);
                let v = f64::from_bits(if le {
                    u64::from_le_bytes(a)
                } else {
                    u64::from_be_bytes(a)
                });
                if v.is_finite() {
                    Number::from_f64(v)
                        .map(Value::Number)
                        .unwrap_or(Value::Null)
                } else {
                    Value::Null
                }
            }
            _ => Value::Null,
        }
    }

    fn decode_primitive(&mut self, p: &str) -> Result<Value, String> {
        let v = match p {
            "bool" => Value::Bool(self.u8()? != 0),
            "uint8" => json!(self.u8()?),
            "int8" => json!(self.u8()? as i8),
            "int16" => json!(self.u16()? as i16),
            "uint16" => json!(self.u16()?),
            "int32" => json!(self.u32()? as i32),
            "uint32" => json!(self.u32()?),
            "int64" => json!(self.u64()? as i64),
            "uint64" => json!(self.u64()?),
            "float32" => {
                let v = f32::from_bits(self.u32()?);
                if v.is_finite() { json!(v) } else { Value::Null }
            }
            "float64" => {
                let v = f64::from_bits(self.u64()?);
                if v.is_finite() {
                    Number::from_f64(v)
                        .map(Value::Number)
                        .unwrap_or(Value::Null)
                } else {
                    Value::Null
                }
            }
            "string" => Value::String(self.string()?),
            "wstring" => Value::String(self.wstring()?),
            other => {
                return Err(i18n::tr!(
                    "be.gcsd.ros2.unknown_primitive_type",
                    "type" => other
                ));
            }
        };
        Ok(v)
    }
}

/// 解码过程是否遇到大数组截断（调用方也可从 `$truncated` 字段判断）。
pub fn value_truncated(v: &Value) -> bool {
    match v {
        Value::Object(m) => {
            if m.get("$truncated").and_then(Value::as_bool) == Some(true) {
                return true;
            }
            m.values().any(value_truncated)
        }
        Value::Array(a) => a.iter().any(value_truncated),
        _ => false,
    }
}

// ============================================================================
// 富数据视图提取：把常用 ROS 传感器消息的完整载荷（二进制以 base64）交给前端专用视图。
// 与通用 `decode_channel` 分开调用：通用 JSON 树仍用有上限的截断预览，专用视图拿完整数据。
// ============================================================================

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};

/// 单条富数据消息允许的原始二进制字节上限（16 MiB；覆盖常见 1080p rgb8 图像）。
pub const MAX_RICH_BYTES: usize = 16 * 1024 * 1024;
/// LaserScan ranges / intensities 最大点数。
pub const MAX_SCAN_POINTS: usize = 200_000;

/// 解码出的富数据：`kind` 决定前端使用哪个专用视图，`data` 是视图参数。
#[derive(Debug, Clone, PartialEq)]
pub struct RichData {
    pub kind: &'static str,
    pub data: Value,
}

/// 按 schemaName 判断是否有专用视图（规范化 `pkg/msg/Type` 与 `pkg/Type`）。
pub fn rich_kind_for_schema(schema_name: &str) -> Option<&'static str> {
    match canonical_type(schema_name).as_str() {
        "sensor_msgs/Image" => Some("image"),
        "sensor_msgs/CompressedImage" => Some("compressed_image"),
        "nav_msgs/OccupancyGrid" => Some("occupancy_grid"),
        "sensor_msgs/LaserScan" => Some("laser_scan"),
        "sensor_msgs/PointCloud2" => Some("point_cloud2"),
        _ => None,
    }
}

impl<'a> Cdr<'a> {
    fn f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_bits(self.u32()?))
    }
    fn f64(&mut self) -> Result<f64, String> {
        Ok(f64::from_bits(self.u64()?))
    }
    fn skip_std_header(&mut self) -> Result<(), String> {
        let _sec = self.u32()?;
        let _nanosec = self.u32()?;
        let _frame_id = self.string()?;
        Ok(())
    }
    fn read_byte_sequence(&mut self, limit: usize, what: &str) -> Result<Vec<u8>, String> {
        let len = self.u32()? as usize;
        if len > limit {
            return Err(i18n::tr!(
                "be.gcsd.ros2.payload_over_display_limit",
                "what" => what,
                "len" => len,
                "limit" => limit
            ));
        }
        Ok(self.take(len)?.to_vec())
    }
    fn read_f32_sequence(&mut self, limit: usize, what: &str) -> Result<Vec<Option<f32>>, String> {
        let len = self.u32()? as usize;
        if len > limit {
            return Err(i18n::tr!(
                "be.gcsd.ros2.point_count_over_display_limit",
                "what" => what,
                "len" => len,
                "limit" => limit
            ));
        }
        self.align(4)?;
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            let v = self.f32()?;
            out.push(v.is_finite().then_some(v));
        }
        Ok(out)
    }
}

/// 提取富数据；无专用视图的 schema 返回 `Ok(None)`。仅处理 CDR/ros2 + ros2msg 通道。
pub fn decode_rich(
    schema_name: &str,
    schema_encoding: &str,
    encoding: &str,
    payload: &[u8],
) -> Result<Option<RichData>, String> {
    let Some(kind) = rich_kind_for_schema(schema_name) else {
        return Ok(None);
    };
    if !matches!(encoding, "cdr" | "ros2") || !matches!(schema_encoding, "ros2msg" | "") {
        return Ok(None);
    }
    let (start, le) = cdr_start(payload);
    let mut d = Cdr {
        data: payload,
        base: start,
        pos: start,
        le,
        truncated: false,
        depth: 0,
    };
    let data = match kind {
        "image" => {
            d.skip_std_header()?;
            let height = d.u32()?;
            let width = d.u32()?;
            let encoding = d.string()?;
            let is_bigendian = d.u8()? != 0;
            let step = d.u32()?;
            let bytes = d.read_byte_sequence(MAX_RICH_BYTES, "Image data")?;
            json!({
                "width": width,
                "height": height,
                "encoding": encoding,
                "step": step,
                "isBigendian": is_bigendian,
                "dataBase64": BASE64.encode(bytes),
            })
        }
        "compressed_image" => {
            d.skip_std_header()?;
            let format = d.string()?;
            let bytes = d.read_byte_sequence(MAX_RICH_BYTES, "CompressedImage data")?;
            json!({ "format": format, "dataBase64": BASE64.encode(bytes) })
        }
        "occupancy_grid" => {
            d.skip_std_header()?;
            let _map_sec = d.u32()?;
            let _map_nsec = d.u32()?;
            let resolution = d.f32()?;
            let width = d.u32()?;
            let height = d.u32()?;
            let x = d.f64()?;
            let y = d.f64()?;
            let z = d.f64()?;
            let qx = d.f64()?;
            let qy = d.f64()?;
            let qz = d.f64()?;
            let qw = d.f64()?;
            let bytes = d.read_byte_sequence(MAX_RICH_BYTES, "OccupancyGrid data")?;
            let cells = bytes.len();
            if cells != (width as usize).saturating_mul(height as usize) {
                return Err(i18n::tr!(
                    "be.gcsd.ros2.occupancy_grid_size_mismatch",
                    "cells" => cells,
                    "width" => width,
                    "height" => height
                ));
            }
            json!({
                "width": width,
                "height": height,
                "resolution": if resolution.is_finite() { json!(resolution) } else { Value::Null },
                "origin": { "x": x, "y": y, "z": z, "qx": qx, "qy": qy, "qz": qz, "qw": qw },
                "dataBase64": BASE64.encode(bytes),
            })
        }
        "laser_scan" => {
            d.skip_std_header()?;
            let angle_min = d.f32()?;
            let angle_max = d.f32()?;
            let angle_increment = d.f32()?;
            let time_increment = d.f32()?;
            let scan_time = d.f32()?;
            let range_min = d.f32()?;
            let range_max = d.f32()?;
            let ranges = d.read_f32_sequence(MAX_SCAN_POINTS, "LaserScan ranges")?;
            let intensities = d.read_f32_sequence(MAX_SCAN_POINTS, "LaserScan intensities")?;
            json!({
                "angleMin": angle_min,
                "angleMax": angle_max,
                "angleIncrement": angle_increment,
                "timeIncrement": time_increment,
                "scanTime": scan_time,
                "rangeMin": range_min,
                "rangeMax": range_max,
                "ranges": ranges,
                "intensities": intensities,
            })
        }
        "point_cloud2" => {
            d.skip_std_header()?;
            let height = d.u32()?;
            let width = d.u32()?;
            let nfields = d.u32()? as usize;
            if nfields > 256 {
                return Err(i18n::tr!(
                    "be.gcsd.ros2.pointcloud2_too_many_fields",
                    "fields" => nfields
                ));
            }
            let mut fields = Vec::with_capacity(nfields);
            for _ in 0..nfields {
                let name = d.string()?;
                let offset = d.u32()?;
                let datatype = d.u8()?;
                let count = d.u32()?;
                fields.push(
                    json!({ "name": name, "offset": offset, "datatype": datatype, "count": count }),
                );
            }
            let is_bigendian = d.u8()? != 0;
            let point_step = d.u32()?;
            let row_step = d.u32()?;
            let bytes = d.read_byte_sequence(MAX_RICH_BYTES, "PointCloud2 data")?;
            let is_dense = d.u8()? != 0;
            json!({
                "width": width,
                "height": height,
                "fields": fields,
                "isBigendian": is_bigendian,
                "pointStep": point_step,
                "rowStep": row_step,
                "isDense": is_dense,
                "dataBase64": BASE64.encode(bytes),
            })
        }
        _ => return Ok(None),
    };
    Ok(Some(RichData { kind, data }))
}

fn cdr_start(payload: &[u8]) -> (usize, bool) {
    if payload.len() >= 4
        && payload[0] == 0
        && (payload[1] == 1 || payload[1] == 0)
        && payload[2] == 0
        && payload[3] == 0
    {
        (4, payload[1] == 1)
    } else {
        (0, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn str_msg_payload(s: &str) -> Vec<u8> {
        let mut p = vec![0, 1, 0, 0];
        p.extend_from_slice(&((s.len() + 1) as u32).to_le_bytes());
        p.extend_from_slice(s.as_bytes());
        p.push(0);
        p
    }

    #[test]
    fn decode_std_msgs_string_json() {
        let v = decode_channel(
            "cdr",
            "ros2msg",
            "std_msgs/msg/String",
            "string data",
            &str_msg_payload("hello"),
        )
        .unwrap();
        assert_eq!(v, json!({"data":"hello"}));
    }

    #[test]
    fn decode_json_channel_passthrough() {
        let v = decode_channel("json", "", "/custom", "", br#"{"a":1}"#).unwrap();
        assert_eq!(v, json!({"a":1}));
    }

    #[test]
    fn schema_nested_header_and_alignment() {
        // uint8 flag; 7 pad; float64 x; std_msgs/Header header{stamp{sec,nanosec}, frame_id}
        let sep =
            "================================================================================";
        let schema = format!(
            "uint8 flag\nfloat64 x\nstd_msgs/Header header\nint32[3] arr\n{sep}\nMSG: std_msgs/Header\nbuiltin_interfaces/Time stamp\nstring frame_id\n{sep}\nMSG: builtin_interfaces/Time\nint32 sec\nuint32 nanosec"
        );
        let mut p = vec![0, 1, 0, 0];
        p.push(1); // flag
        p.extend_from_slice(&[0; 7]); // align 8 for float64 x (we are at rel offset 8 after flag+7)
        p.extend_from_slice(&2.5f64.to_le_bytes());
        p.extend_from_slice(&10i32.to_le_bytes()); // sec
        p.extend_from_slice(&20u32.to_le_bytes()); // nanosec
        p.extend_from_slice(&3u32.to_le_bytes()); // "hi\0" length（含结尾 NUL）
        p.extend_from_slice(b"hi\0");
        // arr align 4: current rel = 1+7+8+4+4+4+3 = 31 -> pad 1
        p.push(0);
        for v in [7i32, 8, 9] {
            p.extend_from_slice(&v.to_le_bytes());
        }
        let v = decode_channel("cdr", "ros2msg", "test_msgs/msg/Test", &schema, &p).unwrap();
        assert_eq!(v["flag"], json!(1));
        assert_eq!(v["x"], json!(2.5));
        assert_eq!(v["header"]["stamp"]["sec"], json!(10));
        assert_eq!(v["header"]["frame_id"], json!("hi"));
        assert_eq!(v["arr"], json!([7, 8, 9]));
    }

    #[test]
    fn big_uint8_array_is_truncated_but_consumed() {
        let schema = "uint8[] data\nuint8 tail";
        let mut p = vec![0, 1, 0, 0];
        p.extend_from_slice(&5000u32.to_le_bytes());
        p.extend_from_slice(&vec![7u8; 5000]);
        p.push(9);
        let v = decode_cdr(
            &SchemaSet::parse("test_msgs/msg/Big", schema).unwrap(),
            "test_msgs/msg/Big",
            &p,
        )
        .unwrap();
        assert_eq!(v["data"]["$length"], json!(5000));
        assert_eq!(v["data"]["$truncated"], json!(true));
        assert_eq!(
            v["data"]["$preview"].as_array().unwrap().len(),
            PREVIEW_ITEMS
        );
        assert_eq!(v["tail"], json!(9));
        assert!(value_truncated(&v));
    }

    #[test]
    fn truncated_payload_is_error_not_panic() {
        let schema = "string data";
        let err = decode_channel(
            "cdr",
            "ros2msg",
            "std_msgs/String",
            schema,
            &[0, 1, 0, 0, 5, 0, 0, 0, b'a'],
        )
        .unwrap_err();
        assert!(
            err.contains(&i18n::tr!(
                "be.gcsd.ros2.data_truncated",
                "need" => 5,
                "remaining" => 1
            )),
            "{err}"
        );
    }

    #[test]
    fn ros2idl_is_reported_unsupported() {
        let err = decode_channel("cdr", "ros2idl", "x", "module x {};", &[]).unwrap_err();
        assert!(err.contains("ros2idl"));
    }

    #[test]
    fn bounded_string_field_is_not_treated_as_constant() {
        let set = SchemaSet::parse("a/msg/B", "string<=12 label\nstring data").unwrap();
        let fields = set.fields("a/B").unwrap();
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].name, "label");
    }

    #[test]
    fn missing_type_and_constant_handling() {
        let s = SchemaSet::parse("a/msg/B", "uint8 FOO=1\nuint8 x\nmissing/Type m").unwrap();
        assert_eq!(s.fields("a/B").unwrap().len(), 2);
        let err = decode_cdr(&s, "a/msg/B", &[0, 1, 0, 0, 2, 0, 0, 0]).unwrap_err();
        assert!(err.contains("missing/Type"), "{err}");
    }

    fn pad4(p: &mut Vec<u8>) {
        while (p.len() - 4) % 4 != 0 {
            p.push(0);
        }
    }
    fn put_u32(p: &mut Vec<u8>, v: u32) {
        pad4(p);
        p.extend_from_slice(&v.to_le_bytes());
    }
    fn put_f32(p: &mut Vec<u8>, v: f32) {
        pad4(p);
        p.extend_from_slice(&v.to_le_bytes());
    }
    fn put_str(p: &mut Vec<u8>, s: &str) {
        put_u32(p, (s.len() + 1) as u32);
        p.extend_from_slice(s.as_bytes());
        p.push(0);
    }
    fn put_empty_header(p: &mut Vec<u8>) {
        put_u32(p, 0);
        put_u32(p, 0);
        put_str(p, "");
    }

    #[test]
    fn rich_kind_for_schema_maps_common_sensor_msgs() {
        assert_eq!(rich_kind_for_schema("sensor_msgs/msg/Image"), Some("image"));
        assert_eq!(
            rich_kind_for_schema("sensor_msgs/CompressedImage"),
            Some("compressed_image")
        );
        assert_eq!(
            rich_kind_for_schema("nav_msgs/msg/OccupancyGrid"),
            Some("occupancy_grid")
        );
        assert_eq!(
            rich_kind_for_schema("sensor_msgs/LaserScan"),
            Some("laser_scan")
        );
        assert_eq!(
            rich_kind_for_schema("sensor_msgs/msg/PointCloud2"),
            Some("point_cloud2")
        );
        assert_eq!(rich_kind_for_schema("std_msgs/msg/String"), None);
    }

    #[test]
    fn extract_image_rich_keeps_full_pixels_base64() {
        let mut p = vec![0, 1, 0, 0];
        put_empty_header(&mut p);
        put_u32(&mut p, 2); // height
        put_u32(&mut p, 3); // width
        put_str(&mut p, "rgb8");
        p.push(0); // is_bigendian
        put_u32(&mut p, 9); // step
        let pixels: Vec<u8> = (0..18).collect();
        put_u32(&mut p, 18);
        p.extend_from_slice(&pixels);
        let rich = decode_rich("sensor_msgs/msg/Image", "ros2msg", "cdr", &p)
            .unwrap()
            .unwrap();
        assert_eq!(rich.kind, "image");
        assert_eq!(rich.data["width"], 3);
        assert_eq!(rich.data["height"], 2);
        assert_eq!(rich.data["encoding"], "rgb8");
        assert_eq!(rich.data["step"], 9);
        assert_eq!(rich.data["isBigendian"], false);
        let bytes = BASE64
            .decode(rich.data["dataBase64"].as_str().unwrap())
            .unwrap();
        assert_eq!(bytes, pixels);
    }

    #[test]
    fn extract_laser_scan_rich_keeps_ranges_and_nan_as_null() {
        let mut p = vec![0, 1, 0, 0];
        put_empty_header(&mut p);
        for v in [-1.0f32, 1.0, 0.5, 0.001, 0.1, 0.05, 10.0] {
            put_f32(&mut p, v);
        }
        put_u32(&mut p, 4);
        for v in [1.0f32, f32::NAN, 2.5, 3.0] {
            put_f32(&mut p, v);
        }
        put_u32(&mut p, 3);
        for v in [10.0f32, 20.0, 30.0] {
            put_f32(&mut p, v);
        }
        let rich = decode_rich("sensor_msgs/LaserScan", "ros2msg", "cdr", &p)
            .unwrap()
            .unwrap();
        assert_eq!(rich.kind, "laser_scan");
        assert_eq!(rich.data["ranges"], json!([1.0, null, 2.5, 3.0]));
        assert_eq!(rich.data["intensities"], json!([10.0, 20.0, 30.0]));
        assert_eq!(rich.data["angleIncrement"], 0.5);
    }

    #[test]
    fn extract_rich_reports_oversize_payload_instead_of_huge_json() {
        let mut p = vec![0, 1, 0, 0];
        put_empty_header(&mut p);
        put_u32(&mut p, 1);
        put_u32(&mut p, 1);
        put_str(&mut p, "rgb8");
        p.push(0);
        put_u32(&mut p, 3);
        put_u32(&mut p, (MAX_RICH_BYTES + 1) as u32);
        let err = decode_rich("sensor_msgs/msg/Image", "ros2msg", "cdr", &p).unwrap_err();
        assert!(
            err.contains(&i18n::tr!(
                "be.gcsd.ros2.payload_over_display_limit",
                "what" => "Image data",
                "len" => MAX_RICH_BYTES + 1,
                "limit" => MAX_RICH_BYTES
            )),
            "{err}"
        );
    }

    #[test]
    fn extract_rich_skips_unknown_or_json_channels() {
        assert!(
            decode_rich("std_msgs/msg/String", "ros2msg", "cdr", &[])
                .unwrap()
                .is_none()
        );
        assert!(
            decode_rich("sensor_msgs/msg/Image", "", "json", &[])
                .unwrap()
                .is_none()
        );
    }
}
