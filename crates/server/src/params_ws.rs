//! 参数通道的 JSON 控制帧（契约：`proto/params.md` v1）。
//!
//! 为什么参数不走 `proto/frames.md` 的定长二进制帧：那是给 20–50 Hz 遥测用的；
//! 参数是低频、大体积、带元数据，而且**必须能按需分页**，JSON 控制帧更合适。
//!
//! 本文件只做三件事：
//! 1. 解析客户端帧（[`parse_client_msg`]）；
//! 2. 编码服务端帧（meta / values / progress / error）并**分页**；
//! 3. 把分页结果按帧推给 socket，**每页之间让出**（[`stream_list`] / [`stream_search`]）。
//!
//! 分页大小 200 是契约硬要求（`proto/params.md` §2：每条 ≤ 200 个参数，避免单帧过大）。
//! 5855 条 pdef 元数据 ≈ 1.5 MB JSON，一次性推给 iPad 会明显拖慢首屏。

use axum::extract::ws::{Message, WebSocket};
use params::{ParamIndex, ParamMeta, ParamValue, ParamsHandle, ParamsProgress, PdefCoverage};
use serde_json::{Value, json};

/// 每页元数据条数上限（契约 §2）
pub const META_PER_PAGE: usize = 200;
/// `params.values` 每帧条数（契约没规定，沿用同一节奏，避免单帧过大）
pub const VALUES_PER_CHUNK: usize = 200;
/// 搜索默认返回条数
pub const SEARCH_LIMIT_DEFAULT: usize = 50;
/// 搜索条数上限（客户端传再大也夹到 200）
pub const SEARCH_LIMIT_MAX: usize = 200;
/// 每推这么多页就让出一次更长的 yield（给 axum 写缓冲与其它任务机会）
const YIELD_EVERY_PAGES: usize = 8;

/// 客户端 → 服务端（`proto/params.md` §1）。
#[derive(Debug, Clone, PartialEq)]
pub enum ParamClientMsg {
    /// `params.list`
    List,
    /// `params.search`
    Search { q: String, limit: usize },
    /// `params.set`（阶段 1 一律回 forbidden，这里只解析出来好回错误）
    Set { name: String, value: Option<f64> },
    ///
    /// `params.meta-update`：软件内更新某一份参数元数据。
    ///
    /// `which` 是 `"px4"` 或 `"ardupilot"`。下载在 Rust 侧做（ureq），
    /// **先解析校验再替换**——见 `params::meta_update` 的说明。
    MetaUpdate { kind: params::meta_update::MetaKind },
}

/// 解析失败原因 —— 统一映射成 `params.error` 的 `bad_request`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamMsgError {
    /// `type` 字段缺失
    MissingType,
    /// `params.search` 缺 `q`
    MissingQuery,
    /// `limit` 不是正整数
    BadLimit,
    /// `params.set` 缺 `name`/`value`
    BadSet,
    /// `params.meta-update` 的 `which` 不认识
    BadMetaKind,
}

impl ParamMsgError {
    /// 给客户端的提示文本
    pub fn message(&self) -> String {
        match self {
            ParamMsgError::MissingType => i18n::tr!("be.srv_ws.params_ws.missing_type"),
            ParamMsgError::MissingQuery => i18n::tr!("be.srv_ws.params_ws.missing_query"),
            ParamMsgError::BadLimit => i18n::tr!("be.srv_ws.params_ws.bad_limit"),
            ParamMsgError::BadSet => i18n::tr!("be.srv_ws.params_ws.bad_set"),
            ParamMsgError::BadMetaKind => i18n::tr!("be.srv_ws.params_ws.bad_meta_kind"),
        }
    }
}

/// 解析一条客户端 JSON 帧；不是参数帧时返回 `Ok(None)`（交给调用方按未知帧处理）。
pub fn parse_client_msg(v: &Value) -> Result<Option<ParamClientMsg>, ParamMsgError> {
    let Some(kind) = v.get("type").and_then(|x| x.as_str()) else {
        return Err(ParamMsgError::MissingType);
    };
    let msg = match kind {
        "params.list" => ParamClientMsg::List,
        "params.search" => {
            let q = v
                .get("q")
                .and_then(|x| x.as_str())
                .ok_or(ParamMsgError::MissingQuery)?;
            let limit = match v.get("limit") {
                None | Some(Value::Null) => SEARCH_LIMIT_DEFAULT,
                Some(x) => {
                    // 只接受正整数；浮点（如 200.0）也放过，避免前端 JSON 数字类型抖动
                    let n = x
                        .as_u64()
                        .or_else(|| x.as_f64().filter(|f| *f > 0.0).map(|f| f as u64))
                        .ok_or(ParamMsgError::BadLimit)?;
                    if n == 0 {
                        return Err(ParamMsgError::BadLimit);
                    }
                    (n as usize).min(SEARCH_LIMIT_MAX)
                }
            };
            ParamClientMsg::Search {
                q: q.to_string(),
                limit,
            }
        }
        "params.meta-update" => {
            let which = v
                .get("which")
                .and_then(|x| x.as_str())
                .ok_or(ParamMsgError::BadMetaKind)?;
            let kind =
                params::meta_update::MetaKind::parse(which).ok_or(ParamMsgError::BadMetaKind)?;
            ParamClientMsg::MetaUpdate { kind }
        }
        "params.set" | "params.read" => {
            let name = v
                .get("name")
                .and_then(|x| x.as_str())
                .ok_or(ParamMsgError::BadSet)?;
            let value = if kind == "params.read" {
                None
            } else {
                Some(
                    v.get("value")
                        .and_then(Value::as_f64)
                        .ok_or(ParamMsgError::BadSet)?,
                )
            };
            ParamClientMsg::Set {
                name: name.to_string(),
                value,
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

/// 需要多少页（`total` 条 / 每页 `per_page` 条）。0 条 → 0 页。
pub fn page_count(total: usize, per_page: usize) -> usize {
    let per_page = per_page.max(1);
    total.div_ceil(per_page)
}

/// 单条元数据的 JSON 形态（`proto/params.md` §2 `params.meta.items[]`）。
///
/// 字段缺失的约定：`vehicle` / `range` / `increment` 没有就给 `null`，
/// `units` 没有给空串（契约示例里就是 `""`），数组类字段给空数组。
pub fn meta_item_json(m: &ParamMeta) -> Value {
    json!({
        "name": m.name,
        "vehicle": m.vehicle,
        "human_name": m.human_name,
        "documentation": m.documentation,
        "user": user_str(m),
        "units": m.units.clone().unwrap_or_default(),
        "range": m.range.map(|r| json!([r.min, r.max])),
        "increment": m.increment,
        // TODO(unknown-spec)：契约只给了 "bitmask": [] 的空形态，没定义元素结构。
        // 这里取 {bit, text}；若前端改用别的位置，只改这一个函数。
        "bitmask": m.bitmask.iter().map(|(bit, text)| json!({"bit": bit, "text": text})).collect::<Vec<_>>(),
        // TODO(unknown-spec)：同上，取 {value, text}。
        "values": m.values.iter().map(|(v, text)| json!({"value": v, "text": text})).collect::<Vec<_>>(),
    })
}

fn user_str(m: &ParamMeta) -> String {
    use params::UserLevel;
    match &m.user_level {
        UserLevel::Standard => "Standard".to_string(),
        UserLevel::Advanced => "Advanced".to_string(),
        UserLevel::Mandatory => "Mandatory".to_string(),
        UserLevel::Other(s) => s.clone(),
    }
}

/// `params.meta` 帧（单页）。
pub fn meta_frame(page: usize, pages: usize, items: &[Value]) -> Value {
    json!({"type": "params.meta", "page": page, "pages": pages, "items": items})
}

/// `params.meta` 帧（按索引直接取第 `page` 页）。
pub fn meta_page(index: &ParamIndex, page: usize, per_page: usize) -> Value {
    let per_page = per_page.clamp(1, META_PER_PAGE);
    let pages = page_count(index.len(), per_page);
    let start = page * per_page;
    let mut items = Vec::with_capacity(per_page);
    for i in start..(start + per_page).min(index.len()) {
        if let Some(m) = index.get_at(i) {
            items.push(meta_item_json(m));
        }
    }
    meta_frame(page, pages, &items)
}

/// `params.values` 帧（单块）。
pub fn values_frame(chunk: usize, chunks: usize, items: &[ParamValue]) -> Value {
    json!({
        "type": "params.values",
        "chunk": chunk,
        "chunks": chunks,
        "items": items.iter().map(|v| json!({
            "name": v.name,
            "value": if v.param_type.is_integer() { v.value } else { short_f32(v.value as f32) },
            "type": v.param_type.as_u8(),
            "index": v.index,
            "count": v.count,
        })).collect::<Vec<_>>(),
    })
}

/// f32 的**最短往返表示**，转成 f64 交给 serde_json 输出。
///
/// ## 为什么需要
///
/// 参数值是 MAVLink 的 f32。直接 `json!({ "value": 0.135f32 })` 会先升成 f64，
/// 输出成 `0.13500000536441803` —— 界面上就是一串「魔法数字」，用户点开编辑框
/// 看到的是 `0.13500000536`，而 Mission Planner / QGC 都显示 `0.135`。
///
/// ## 为什么不是简单的 round
///
/// 四舍五入到 7 位会把 `1e-7` 变成 `0`，也会把某些值移出 f32 的可表示范围。
/// Rust 的 `f32` Display 走 Ryu，给的是**最短且能往返**的字符串（`0.135`、`1e-7`），
/// 解析回 f64 之后 serde_json 再输出同一个最短形式 —— 无损，且和飞控里存的 f32 一致。
///
/// 极端值（inf / NaN）原样放过：那种值本来就该让用户看见。
pub fn short_f32(v: f32) -> f64 {
    if !v.is_finite() {
        return f64::from(v);
    }
    format!("{v}").parse::<f64>().unwrap_or(f64::from(v))
}

/// `params.progress` 帧。
pub fn progress_frame(p: &ParamsProgress) -> Value {
    json!({
        "type": "params.progress",
        "received": p.received,
        "total": p.total,
        "stage": p.stage_str(),
    })
}

/// `params.coverage` 帧：pdef 元数据与飞控实际参数表的匹配度。
///
/// # 为什么是独立帧，而不是塞进 `params.progress` 或 `vehicle.info`
///
/// * **不塞进 `vehicle.info`**：那条帧是 `AUTOPILOT_VERSION` 的解码结果，
///   由 gcsd 在收到版本消息时算一次、广播一次并存进 hub（每条链路只请求一次）。
///   而覆盖率依赖的是**异步分批到达的参数表**（`PARAM_VALUE` 流，可能中途重连重来），
///   它每秒都在变。让一个「身份」帧去承载一个「每秒变化的统计」，
///   等于强迫 vehicle.info 变成周期性广播，并且要让纯解码模块 `vehicle_info.rs`
///   持有参数通道的状态——两件都不划算。
/// * **不塞进 `params.progress`**：那条帧的语义是「拉取进度」，前后端都按它做
///   「还要不要继续拉」的判断（见 `ParamsHandle::requires_all`）。把统计口径混进去，
///   将来改统计就得动进度逻辑。
/// * **独立帧 + 搭同一班车**：跟 `params.progress` 一起发（`params.list` 收尾一次、
///   订阅期间 1 Hz 一次），前端 `paramsFeed` 里也放在一起 ingest。
///
/// 字段全是**观测值**，不含任何推断：`fw_count` 是飞控报了多少个参数，
/// `matched` 是其中多少个在 pdef 里能查到元数据。
///
/// `params.meta-source` 帧：当前在用的是哪一份参数表。
///
/// ## 为什么要有这个帧
///
/// 两个固件用**两套完全不同的文件**：
///   ArduPilot  `data/apm.pdef.xml`
///   PX4        `data/px4-parameters.xml`（v3 格式，与 QGC 用的是同一份）
///
/// 用户看到参数面板里没有人类名时，第一反应是「功能坏了」——
/// 实际上是「这份元数据没覆盖这个固件」。把来源与版本摆在界面上，
/// 这个问题就变成「我该更新哪份文件」。
pub fn meta_source_frame(s: &params::MetaSourceInfo) -> Value {
    json!({
        "type": "params.meta-source",
        "label": s.label,
        "version": s.version,
        "count": s.count,
        "path": s.path,
    })
}

pub fn coverage_frame(c: &PdefCoverage) -> Value {
    json!({
        "type": "params.coverage",
        // 飞控视角
        "fw_count": c.fw_count,
        "matched": c.matched,
        "missing_meta": c.missing_meta,
        // pdef 视角
        "pdef_total": c.pdef_total,
        "pdef_stale": c.pdef_stale,
        // matched / fw_count；fw_count == 0 时为 0（此时前端不该显示百分比）
        "ratio": c.ratio,
        // 举例用的名字（各 ≤5 个），让界面能说清「是哪些参数」
        "missing_samples": c.missing_samples,
        "stale_samples": c.stale_samples,
    })
}

/// `params.error` 帧。
pub fn error_frame(code: &str, message: &str) -> Value {
    json!({"type": "params.error", "code": code, "message": message})
}

/// 阶段 1 的 `params.set` 一律回这个（契约 §3.6：不要偷偷实现写入）。
pub fn forbidden_frame() -> Value {
    error_frame("forbidden", &i18n::tr!("be.srv_ws.params_ws.set_forbidden"))
}

async fn send_json(socket: &mut WebSocket, v: &Value) -> Result<(), axum::Error> {
    socket.send(Message::Text(v.to_string().into())).await
}

/// 推全量：先推一条 progress，再分页推 meta，再分块推 values，最后再推一条 progress。
///
/// **每页之间让出**：`yield_now()` 让 axum 把已写的数据真正刷出去，
/// 也给遥测广播分支机会运行 —— 否则 30 页一口气推完会短暂饿死其它 select 分支。
pub async fn stream_list(socket: &mut WebSocket, handle: &ParamsHandle) -> Result<(), axum::Error> {
    send_json(socket, &progress_frame(&handle.progress())).await?;

    let index = handle.snapshot_meta();
    let pages = page_count(index.len(), META_PER_PAGE);
    for page in 0..pages {
        let frame = meta_page(&index, page, META_PER_PAGE);
        send_json(socket, &frame).await?;
        if (page + 1) % YIELD_EVERY_PAGES == 0 {
            tokio::task::yield_now().await;
        }
    }

    let values = handle.snapshot_values();
    let chunks = page_count(values.len(), VALUES_PER_CHUNK).max(1);
    for chunk in 0..chunks {
        let start = chunk * VALUES_PER_CHUNK;
        if start >= values.len() {
            break;
        }
        let end = (start + VALUES_PER_CHUNK).min(values.len());
        let frame = values_frame(chunk, chunks, &values[start..end]);
        send_json(socket, &frame).await?;
        tokio::task::yield_now().await;
    }

    // 覆盖率放在最后：它统计的是「飞控实际参数表」，把 values 先发完，
    // 这一帧里的 fw_count 才和客户端**刚收到的值**是同一批数据的口径。
    // （参数还在陆续到达时这里会是部分统计，随后由 1 Hz 的进度帧持续刷新。）
    send_json(socket, &coverage_frame(&handle.coverage())).await?;

    // 元数据来源（哪一份文件、什么版本、多少条）——见 `meta_source_frame` 的说明
    send_json(socket, &meta_source_frame(&handle.meta_source())).await?;

    send_json(socket, &progress_frame(&handle.progress())).await?;
    Ok(())
}

/// 推搜索结果：**单帧**（limit 已夹到 ≤200，不需要分页）。
pub async fn stream_search(
    socket: &mut WebSocket,
    handle: &ParamsHandle,
    q: &str,
    limit: usize,
) -> Result<(), axum::Error> {
    let limit = limit.clamp(1, SEARCH_LIMIT_MAX);
    let hits = handle.search(q, limit);
    let items: Vec<Value> = hits.iter().map(meta_item_json).collect();
    let frame = meta_frame(0, 1, &items);
    send_json(socket, &frame).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use params::parse_pdef_str;

    fn index_with(n: usize) -> ParamIndex {
        let mut xml =
            String::from("<?xml version=\"1.0\"?><paramfile><libraries><parameters name=\"T_\">");
        for i in 0..n {
            xml.push_str(&format!(
                "<param humanName=\"P {i}\" name=\"T_P{i:04}\" documentation=\"d\" user=\"Standard\"><field name=\"Units\">m</field></param>"
            ));
        }
        xml.push_str("</parameters></libraries></paramfile>");
        parse_pdef_str(&xml).expect("failed to parse synthetic pdef")
    }

    #[test]
    fn parses_list() {
        let v: Value = serde_json::from_str(r#"{"type":"params.list"}"#).unwrap();
        assert_eq!(parse_client_msg(&v).unwrap(), Some(ParamClientMsg::List));
    }

    #[test]
    fn parses_search_with_default_and_clamped_limit() {
        let v: Value = serde_json::from_str(r#"{"type":"params.search","q":"ATC_"}"#).unwrap();
        assert_eq!(
            parse_client_msg(&v).unwrap(),
            Some(ParamClientMsg::Search {
                q: "ATC_".into(),
                limit: SEARCH_LIMIT_DEFAULT
            })
        );

        // 超上限夹到 200
        let v: Value =
            serde_json::from_str(r#"{"type":"params.search","q":"A","limit":9999}"#).unwrap();
        assert_eq!(
            parse_client_msg(&v).unwrap(),
            Some(ParamClientMsg::Search {
                q: "A".into(),
                limit: SEARCH_LIMIT_MAX
            })
        );

        // 浮点数字也接受（前端 JSON 序列化可能给 200.0）
        let v: Value =
            serde_json::from_str(r#"{"type":"params.search","q":"A","limit":200.0}"#).unwrap();
        assert_eq!(
            parse_client_msg(&v).unwrap(),
            Some(ParamClientMsg::Search {
                q: "A".into(),
                limit: 200
            })
        );
    }

    #[test]
    fn rejects_bad_search_frame() {
        let v: Value = serde_json::from_str(r#"{"type":"params.search"}"#).unwrap();
        assert_eq!(parse_client_msg(&v), Err(ParamMsgError::MissingQuery));
        let v: Value =
            serde_json::from_str(r#"{"type":"params.search","q":"A","limit":0}"#).unwrap();
        assert_eq!(parse_client_msg(&v), Err(ParamMsgError::BadLimit));
        let v: Value =
            serde_json::from_str(r#"{"type":"params.search","q":"A","limit":"x"}"#).unwrap();
        assert_eq!(parse_client_msg(&v), Err(ParamMsgError::BadLimit));
    }

    #[test]
    fn parses_set_but_server_still_forbids() {
        let v: Value =
            serde_json::from_str(r#"{"type":"params.set","name":"ATC_RAT_RLL_P","value":0.15}"#)
                .unwrap();
        assert_eq!(
            parse_client_msg(&v).unwrap(),
            Some(ParamClientMsg::Set {
                name: "ATC_RAT_RLL_P".into(),
                value: Some(0.15)
            })
        );
        let f = forbidden_frame();
        assert_eq!(f["type"], "params.error");
        assert_eq!(f["code"], "forbidden");
    }

    #[test]
    fn non_param_frames_are_not_ours() {
        let v: Value = serde_json::from_str(r#"{"type":"ping","t":1}"#).unwrap();
        assert_eq!(parse_client_msg(&v).unwrap(), None);
        let v: Value = serde_json::from_str(r#"{"t":1}"#).unwrap();
        assert!(parse_client_msg(&v).is_err());
    }

    #[test]
    fn page_boundaries() {
        // 0 条：0 页（解析器不接受空 pdef，这里直接测分页函数）
        assert_eq!(page_count(0, META_PER_PAGE), 0);
        assert_eq!(page_count(1, META_PER_PAGE), 1);
        assert_eq!(page_count(199, META_PER_PAGE), 1);
        assert_eq!(page_count(201, META_PER_PAGE), 2);

        // 正好 200 条：1 页，整页填满
        let idx = index_with(200);
        assert_eq!(page_count(idx.len(), META_PER_PAGE), 1);
        let p0 = meta_page(&idx, 0, META_PER_PAGE);
        assert_eq!(p0["pages"], 1);
        assert_eq!(p0["page"], 0);
        assert_eq!(p0["items"].as_array().unwrap().len(), 200);

        // 2001 条：11 页，最后一页 1 条
        let idx = index_with(2001);
        assert_eq!(page_count(idx.len(), META_PER_PAGE), 11);
        let last = meta_page(&idx, 10, META_PER_PAGE);
        assert_eq!(last["pages"], 11);
        assert_eq!(last["items"].as_array().unwrap().len(), 1);
        // 越界页给空 items（不 panic）
        let over = meta_page(&idx, 11, META_PER_PAGE);
        assert_eq!(over["items"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn meta_item_matches_contract_shape() {
        let idx = index_with(1);
        let m = idx.get_at(0).unwrap();
        let v = meta_item_json(m);
        for key in [
            "name",
            "vehicle",
            "human_name",
            "documentation",
            "user",
            "units",
            "range",
            "increment",
            "bitmask",
            "values",
        ] {
            assert!(v.get(key).is_some(), "missing field {key}");
        }
        assert_eq!(v["units"], "m");
        assert_eq!(v["range"], Value::Null);
        assert_eq!(v["increment"], Value::Null);
        assert_eq!(v["vehicle"], Value::Null);
        assert_eq!(v["user"], "Standard");
    }

    /// `params.coverage` 帧的形状（前端 `decode.ts` 的 `ParamsCoverageFrame` 按这个解析）。
    #[test]
    fn coverage_frame_shape() {
        let c = params::PdefCoverage {
            fw_count: 1351,
            matched: 900,
            missing_meta: 451,
            pdef_total: 4691,
            pdef_stale: 3791,
            ratio: 900.0 / 1351.0,
            missing_samples: vec!["PSC_NE_POS_P".into()],
            stale_samples: vec!["WPNAV_SPEED".into()],
        };
        let f = coverage_frame(&c);
        assert_eq!(f["type"], "params.coverage");
        assert_eq!(f["fw_count"], 1351);
        assert_eq!(f["matched"], 900);
        assert_eq!(f["missing_meta"], 451);
        assert_eq!(f["pdef_total"], 4691);
        assert_eq!(f["pdef_stale"], 3791);
        assert!((f["ratio"].as_f64().unwrap() - 900.0 / 1351.0).abs() < 1e-6);
        assert_eq!(f["missing_samples"][0], "PSC_NE_POS_P");
        assert_eq!(f["stale_samples"][0], "WPNAV_SPEED");
    }

    #[test]
    fn values_frame_shape() {
        let v = ParamValue {
            name: "ATC_RAT_RLL_P".into(),
            value: 0.135,
            param_type: params::ParamType::Real32,
            index: 0,
            count: 1370,
        };
        let f = values_frame(0, 1, std::slice::from_ref(&v));
        let item = &f["items"][0];
        assert_eq!(item["name"], "ATC_RAT_RLL_P");
        assert_eq!(item["type"], 9);
        assert_eq!(item["count"], 1370);
        assert!((item["value"].as_f64().unwrap() - 0.135).abs() < 1e-6);
    }

    #[test]
    fn exact_mask_value_and_named_read_survive_json() {
        let name = "SDLOG_PROFILE";
        let value = ParamValue {
            name: name.into(),
            value: 16_777_217.0,
            param_type: params::ParamType::I32,
            index: 5,
            count: 20,
        };
        assert_eq!(
            values_frame(0, 1, &[value])["items"][0]["value"].as_f64(),
            Some(16_777_217.0)
        );
        let req = json!({"type":"params.read","name":name});
        assert_eq!(
            parse_client_msg(&req).unwrap(),
            Some(ParamClientMsg::Set {
                name: name.into(),
                value: None
            })
        );
    }
}
