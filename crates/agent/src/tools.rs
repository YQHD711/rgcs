//! 工具实现。
//!
//! 每个工具只做一件事：把某个 crate 的确定性输出转成 JSON。
//! **这里不写业务判据** —— 判据在 logparse::analysis / tuning::analyze /
//! server::command_cmd，复制一份就会漂移。

use crate::{Ctx, Level, ToolResult, policy::Policy};
use serde_json::{Value, json};
use std::path::PathBuf;
use tuning::{Firmware, LogSlices};

/// 工具 -> 权限级。未列出的工具一律按 Dangerous 处理（失败即关闭）。
pub fn level_of(name: &str) -> Level {
    match name {
        "state.snapshot" | "link.status" | "vehicle.info" | "log.list" | "log.brief"
        | "log.series" | "tuning.analyze" | "param.search" | "param.get" | "compat.check"
        | "param.sync" | "param.progress" | "actuator.stop_all" | "cancel_command" => Level::Read,
        // 原生分析工具：15 个全部只读，不写飞控（判据在 logtools，这里只是分类）。
        n if crate::analysis::TOOL_IDS
            .iter()
            .any(|id| crate::analysis::mcp_name(id) == n) =>
        {
            Level::Read
        }
        "param.set" | "link.connect" | "link.disconnect" => Level::Write,
        // 会动执行器 / 让飞机移动 / 触发飞控动作
        "command.send" | "guided.goto" | "actuator.test" => Level::Dangerous,
        _ => Level::Dangerous,
    }
}

pub fn dispatch(ctx: &Ctx, name: &str, args: &Value) -> ToolResult {
    match name {
        "state.snapshot" => ToolResult::ok(&ctx.backend.snapshot()),
        "link.status" => ToolResult::ok(&ctx.backend.link_status()),
        "vehicle.info" => vehicle_info(ctx),
        "param.search" => param_search(ctx, args),
        "param.get" => param_get(ctx, args),
        "param.progress" => param_progress(ctx),
        "param.sync" => param_sync(ctx, args),
        "compat.check" => crate::compat::run(&*ctx.backend, args),
        "param.set" => param_set(ctx, args),
        "link.connect" => link_connect(ctx, args),
        "link.disconnect" => match ctx.backend.disconnect_link() {
            Ok(()) => ToolResult::ok(&json!({"status":"disconnecting"})),
            Err(e) => ToolResult::err(e),
        },
        "log.list" => log_list(ctx),
        "log.brief" => log_brief(args),
        "log.series" => log_series(args),
        "tuning.analyze" => tuning_analyze(ctx, args),
        "guided.goto" => guided_goto(ctx, args),
        "actuator.test" => actuator_test(ctx, args),
        "actuator.stop_all" => actuator_stop_all(ctx, args),
        "command.send" => command_send(ctx, args),
        "cancel_command" => cancel_command(ctx),
        // 16 个原生分析工具：统一交给 analysis::run，判据只在 logtools 一处。
        n if n.starts_with("analysis.") && crate::analysis::TOOL_IDS.contains(&&n[9..]) => {
            crate::analysis::run(ctx, &n[9..], args)
        }
        other => ToolResult::err(format!("未知工具 {other}")),
    }
}

// ---------------------------------------------------------------- 身份 / 参数

fn vehicle_info(ctx: &Ctx) -> ToolResult {
    let snap = ctx.backend.snapshot();
    match snap.get("vehicle") {
        Some(v) if !v.is_null() => ToolResult::ok(v),
        _ => ToolResult::ok(&json!({
            "available": false,
            "note": "还没收到 AUTOPILOT_VERSION（链路未连接或刚连上）。vehicle.info 每条链路只请求一次。"
        })),
    }
}

fn param_value_state(has_value: bool, source: &str) -> &'static str {
    if !has_value {
        "meta-only"
    } else if source == "live" {
        "live"
    } else {
        "stale"
    }
}

/// 构造一个 is_error=true 但内容是完整 JSON 的结果（P0.1：缺值要明确报错，不能静默成功）。
fn json_error(v: Value) -> ToolResult {
    ToolResult {
        text: serde_json::to_string(&v).unwrap_or_else(|_| "{}".into()),
        is_error: true,
    }
}

fn param_search(ctx: &Ctx, args: &Value) -> ToolResult {
    let Some(q) = args.get("query").and_then(|v| v.as_str()) else {
        return ToolResult::err("缺少参数 query");
    };
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(20)
        .min(100) as usize;

    let state = ctx.backend.param_state();
    let source = state
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or("meta-only")
        .to_string();

    // 元数据优先（带单位与说明）；后端没有元数据时退化成「名字子串 + 当前值」
    let metas = ctx.backend.param_search_meta(q, limit);
    let values: std::collections::HashMap<String, f64> = ctx.backend.params().into_iter().collect();

    let (origin, mut items, note): (&str, Vec<Value>, Option<&str>) = if !metas.is_empty() {
        let items: Vec<Value> = metas
            .into_iter()
            .map(|mut m| {
                let name = m
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string();
                let val = values.get(&name).copied();
                m["value"] = match val {
                    Some(v) => json!(v),
                    None => Value::Null,
                };
                m["value_state"] = json!(param_value_state(val.is_some(), &source));
                m
            })
            .collect();
        ("meta", items, None)
    } else {
        let ql = q.to_lowercase();
        let all = ctx.backend.params();
        let mut hits: Vec<(&String, &f64)> = all
            .iter()
            .map(|(n, v)| (n, v))
            .filter(|(n, _)| n.to_lowercase().contains(&ql))
            .collect();
        hits.truncate(limit);
        let items: Vec<Value> = hits
            .into_iter()
            .map(|(n, v)| {
                json!({
                    "name": n,
                    "value": v,
                    "value_state": param_value_state(true, &source),
                })
            })
            .collect();
        (
            "value-only",
            items,
            Some("没有参数元数据（pdef 未加载）：只有名字与当前值"),
        )
    };
    items.truncate(limit);
    let count = items.len();
    let mut out = json!({
        "count": count,
        "params": items,
        // 原来源字段（meta / value-only）改名保留：顶层 source 现在表示参数值状态（live/meta-only/stale）。
        "origin": origin,
        "meta_source": origin,
        "source": source,
        "stage": state.get("stage").cloned().unwrap_or(Value::Null),
        "received": state.get("received").cloned().unwrap_or(Value::Null),
        "total": state.get("total").cloned().unwrap_or(Value::Null),
        "last_updated": state.get("last_updated").cloned().unwrap_or(Value::Null),
        "last_updated_age_s": state.get("last_updated_age_s").cloned().unwrap_or(Value::Null),
        "state": state,
    });
    if let Some(n) = note {
        out["note"] = json!(n);
    }
    if source != "live" {
        out["warning"] = json!(format!(
            "参数值来源为 {source}（不是 live）：值可能缺失、来自上一次链路或尚未完整拉取；先调用 param.sync 等 stage=done 后再读当前值。搜索与元数据仍可用。"
        ));
    }
    ToolResult::ok(&out)
}

fn param_get(ctx: &Ctx, args: &Value) -> ToolResult {
    let Some(names) = args.get("names").and_then(|v| v.as_array()) else {
        return ToolResult::err("缺少参数 names（字符串数组）");
    };
    let state = ctx.backend.param_state();
    let source = state
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or("meta-only")
        .to_string();
    let all: std::collections::HashMap<String, f64> = ctx.backend.params().into_iter().collect();
    let mut out = Vec::new();
    let mut missing = Vec::new();
    let mut any_value = false;
    let mut any_non_live = false;
    for n in names {
        let Some(name) = n.as_str() else { continue };
        let meta = ctx.backend.param_meta(name);
        let val = all.get(name).copied();
        if meta.is_none() && val.is_none() {
            missing.push(name.to_string());
            continue;
        }
        let mut o = meta.unwrap_or_else(|| json!({ "name": name }));
        o["name"] = json!(name);
        let vs = param_value_state(val.is_some(), &source);
        o["value"] = match val {
            Some(v) => json!(v),
            None => Value::Null,
        };
        o["value_state"] = json!(vs);
        if val.is_some() {
            any_value = true;
        }
        if vs != "live" {
            any_non_live = true;
        }
        out.push(o);
    }

    let found_count = out.len();
    let ready = found_count > 0 && !any_non_live && missing.is_empty() && source == "live";
    let mut result = json!({
        "source": source,
        "ready": ready,
        "stage": state.get("stage").cloned().unwrap_or(Value::Null),
        "received": state.get("received").cloned().unwrap_or(Value::Null),
        "total": state.get("total").cloned().unwrap_or(Value::Null),
        "last_updated": state.get("last_updated").cloned().unwrap_or(Value::Null),
        "last_updated_age_s": state.get("last_updated_age_s").cloned().unwrap_or(Value::Null),
        "complete": state.get("complete").cloned().unwrap_or(Value::Bool(false)),
        "state": state,
        "found": out,
        "missing": missing,
    });

    if found_count == 0 {
        result["hint"] = json!(
            "没有找到任何请求的参数：名称可能拼错，或参数表尚未拉取（先调用 param.sync 等 stage=done，再用 param.progress 查看状态）"
        );
        return json_error(result);
    }
    if !any_value {
        // 全是「只有元数据、没有当前值」——这正是 2026-12-16 实测里 param.get 看起来成功的场景。
        result["hint"] = json!(
            "参数值尚未从飞控拉取：当前只有元数据（value=null，value_state=meta-only）。先调用 param.sync 等 stage=done 后再读；不要用 null 值做判断。"
        );
        return json_error(result);
    }
    if source != "live" {
        result["warning"] = json!(format!(
            "值可能来自上一次链路或未完成拉取（source={source}, stage={}, received={}/{}）：先调用 param.sync 等 stage=done 再读当前值，不要把这当成飞控当前值。",
            state.get("stage").and_then(|v| v.as_str()).unwrap_or("?"),
            state.get("received").and_then(|v| v.as_u64()).unwrap_or(0),
            state.get("total").and_then(|v| v.as_u64()).unwrap_or(0),
        ));
    } else if !ready {
        result["warning"] = json!(
            "部分请求的参数没有当前值（value=null，value_state=meta-only）或缺失（missing）；ready=false。先调用 param.sync 等 stage=done，并确认飞控是否真的有这些参数。"
        );
    }
    ToolResult::ok(&result)
}

fn param_progress(ctx: &Ctx) -> ToolResult {
    let mut state = ctx.backend.param_state();
    let source = state
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or("meta-only")
        .to_string();
    let complete = state
        .get("complete")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let ready = source == "live" && complete;
    state["ready"] = json!(ready);
    if !ready {
        let available = state
            .get("available")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let hint = if !available {
            "参数通道不可用：当前后端没有参数句柄（或离线模式没有参数值），无法读取或拉取参数。"
        } else {
            "参数尚未就绪（没有完整拉取到当前链路的参数值）：调用 param.sync 主动触发全量拉取并等待 stage=done；若一直在 retrying，检查飞控链路。"
        };
        state["hint"] = json!(hint);
    }
    ToolResult::ok(&state)
}

fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn param_sync(ctx: &Ctx, args: &Value) -> ToolResult {
    let timeout_s = match args.get("timeout_s") {
        None | Some(Value::Null) => 15.0f64,
        Some(v) => match v.as_f64() {
            Some(x) if x.is_finite() && (0.5..=60.0).contains(&x) => x,
            _ => {
                return json_error(json!({
                    "ok": false,
                    "code": "bad_params",
                    "error": "bad_params",
                    "message": "timeout_s 必须是 0.5..=60 之间的秒数",
                    "received": args.get("timeout_s").cloned().unwrap_or(Value::Null),
                }));
            }
        },
    };
    let wait = match args.get("wait") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return json_error(json!({
                "ok": false,
                "code": "bad_params",
                "error": "bad_params",
                "message": "wait 必须是布尔值（默认 true）",
            }));
        }
    };

    // 1) 先看通道是否可用;并记下「触发前」的状态/时间戳
    let state0 = ctx.backend.param_state();
    let available = state0
        .get("available")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !available {
        return json_error(json!({
            "ok": false,
            "synced": false,
            "code": "unavailable",
            "error": "参数通道不可用：当前后端没有参数句柄，或没有可拉取参数的链路",
            "state": state0,
            "hint": "确认 gcsd 已加载参数通道且链路已连接（link.status）；离线文件模式不能重新拉取参数。",
        }));
    }
    let prev_updated = state0
        .get("last_updated")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let t0_ms = epoch_ms();

    // 2) 触发全量拉取（只发读取请求，不写飞控）
    if let Err(e) = ctx.backend.request_params() {
        return json_error(json!({
            "ok": false,
            "synced": false,
            "code": "request_failed",
            "error": format!("触发参数拉取失败：{e}"),
            "state": state0,
        }));
    }

    if !wait {
        let state = ctx.backend.param_state();
        let mut out = state;
        if let Some(o) = out.as_object_mut() {
            o.insert("ok".into(), json!(true));
            o.insert("started".into(), json!(true));
            o.insert("synced".into(), json!(false));
            o.insert("wait".into(), json!(false));
            o.insert("timeout_s".into(), json!(timeout_s));
        }
        return ToolResult::ok(&out);
    }

    // 3) 轮询：必须等到「新值」到达（last_updated 前进），不能把旧完成态当成功
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(timeout_s);
    loop {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let state = ctx.backend.param_state();
        let elapsed_ms = epoch_ms().saturating_sub(t0_ms);
        let last = state
            .get("last_updated")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let fresh = if prev_updated > 0 {
            last > prev_updated
        } else {
            // 之前从未有过值：新值的时间戳必须是本次触发前后到达的（允许 500ms 时钟/调度误差）
            last > 0 && last.saturating_add(500) >= t0_ms
        };
        let stage = state
            .get("stage")
            .and_then(|v| v.as_str())
            .unwrap_or("idle");
        let source = state
            .get("source")
            .and_then(|v| v.as_str())
            .unwrap_or("meta-only");
        let received = state.get("received").and_then(|v| v.as_u64()).unwrap_or(0);
        let total = state.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
        let complete =
            source == "live" && received > 0 && total > 0 && received >= total && stage == "done";

        if complete && fresh {
            let mut out = state;
            if let Some(o) = out.as_object_mut() {
                o.insert("ok".into(), json!(true));
                o.insert("synced".into(), json!(true));
                o.insert("elapsed_ms".into(), json!(elapsed_ms));
                o.insert("timeout_s".into(), json!(timeout_s));
            }
            return ToolResult::ok(&out);
        }

        // 1.5 秒后链路明确没连上：提前诚实失败（不必干等满 timeout）
        if elapsed_ms >= 1500 {
            let phase = state
                .get("link")
                .and_then(|l| l.get("phase"))
                .and_then(|p| p.as_str())
                .unwrap_or("")
                .to_string();
            if matches!(phase.as_str(), "disconnected" | "offline" | "idle") {
                let mut out = state;
                if let Some(o) = out.as_object_mut() {
                    o.insert("ok".into(), json!(false));
                    o.insert("synced".into(), json!(false));
                    o.insert("elapsed_ms".into(), json!(elapsed_ms));
                    o.insert("timeout_s".into(), json!(timeout_s));
                    o.insert("code".into(), json!("link_not_connected"));
                    o.insert(
                        "hint".into(),
                        json!(format!(
                            "参数拉取未完成：链路阶段为 {phase}（未连接/已断开），无法从飞控拉取参数。先 link.status / link.connect 检查并恢复链路，再调用 param.sync。"
                        )),
                    );
                }
                return json_error(out);
            }
        }

        if std::time::Instant::now() >= deadline {
            break;
        }
    }

    let state = ctx.backend.param_state();
    let elapsed_ms = epoch_ms().saturating_sub(t0_ms);
    let stage = state
        .get("stage")
        .and_then(|v| v.as_str())
        .unwrap_or("idle")
        .to_string();
    let source = state
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or("meta-only")
        .to_string();
    let received = state.get("received").and_then(|v| v.as_u64()).unwrap_or(0);
    let total = state.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
    let phase = state
        .get("link")
        .and_then(|l| l.get("phase"))
        .and_then(|p| p.as_str())
        .unwrap_or("unknown")
        .to_string();
    let mut out = state;
    if let Some(o) = out.as_object_mut() {
        o.insert("ok".into(), json!(false));
        o.insert("synced".into(), json!(false));
        o.insert("elapsed_ms".into(), json!(elapsed_ms));
        o.insert("timeout_s".into(), json!(timeout_s));
        o.insert(
            "hint".into(),
            json!(format!(
                "参数拉取未完成：{elapsed_ms} ms 内 stage={stage}、received={received}/{total}、source={source}、链路 phase={phase}（检查飞控链路/是否在重试）；可再调 param.sync 或 param.progress。"
            )),
        );
    }
    json_error(out)
}

fn param_set(ctx: &Ctx, args: &Value) -> ToolResult {
    let Some(name) = args.get("name").and_then(|v| v.as_str()) else {
        return ToolResult::err("缺少参数 name");
    };
    let Some(value) = args.get("value").and_then(|v| v.as_f64()) else {
        return ToolResult::err("缺少参数 value");
    };
    match ctx.backend.set_param(name, value as f32) {
        Ok(id) => ToolResult::ok(&json!({
            "status": "queued", "id": id, "name": name, "value": value,
            "next": "写入是异步的：用 param.get 回读确认，飞控说的话才算数"
        })),
        Err(e) => ToolResult::err(e),
    }
}

fn link_connect(ctx: &Ctx, args: &Value) -> ToolResult {
    let Some(src) = args.get("source").and_then(|v| v.as_str()) else {
        return ToolResult::err("缺少参数 source（tcp:/udp:/serial:）");
    };
    match ctx.backend.connect_link(src) {
        Ok(()) => ToolResult::ok(&json!({"status": "connecting", "source": src})),
        Err(e) => ToolResult::err(e),
    }
}

// ---------------------------------------------------------------- 曲线

fn log_series(args: &Value) -> ToolResult {
    let (Some(p), Some(msg), Some(field)) = (
        args.get("path").and_then(|v| v.as_str()),
        args.get("msg").and_then(|v| v.as_str()),
        args.get("field").and_then(|v| v.as_str()),
    ) else {
        return ToolResult::err("需要 path / msg / field 三个参数");
    };
    let path = resolve(p);
    let lf = match logparse::parse_any_file(&path) {
        Ok(l) => l,
        Err(e) => return ToolResult::err(format!("解析失败：{e}")),
    };
    let raw = lf.series(msg, field);
    if raw.is_empty() {
        // 给出候选，省一轮猜名字
        let names: Vec<String> = lf
            .message_counts()
            .into_iter()
            .filter(|(_, c)| *c > 0)
            .map(|(n, _)| n)
            .take(40)
            .collect();
        return ToolResult::err(format!(
            "日志里没有 {msg}.{field}。这份日志有的消息名（前 40 个）：{}",
            names.join(", ")
        ));
    }
    // 用 min() 而不是 first()：飞控重启会让 TimeUS 归零，文件顺序的首条
    // 未必是最小时间戳；用 first() 当基准会得到负的相对时间（被 saturating 成 0），
    // 于是任何 t0>0 的区间都查不到采样（实测踩过）。
    let t0 = raw.iter().map(|p| p.0).min().unwrap_or(0);
    let t0s = args.get("t0").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let t1s = args.get("t1").and_then(|v| v.as_f64()).unwrap_or(f64::MAX);
    let all: Vec<(f64, f64)> = raw
        .into_iter()
        .map(|(t, v)| (t.saturating_sub(t0) as f64 / 1e6, v))
        .collect();
    let t_end = all.iter().map(|p| p.0).fold(0.0f64, f64::max);
    let pts: Vec<(f64, f64)> = all
        .into_iter()
        .filter(|(t, _)| *t >= t0s && *t <= t1s)
        .collect();
    if pts.is_empty() {
        return ToolResult::err(format!(
            "区间 [{t0s}, {t1s}] 内没有采样；{msg}.{field} 实际覆盖 0..{t_end:.1} s"
        ));
    }
    // 降采样到 <=500 点：模型看形状够用，而且上下文不会爆
    let step = (pts.len() / 500).max(1);
    let sampled: Vec<Value> = pts
        .iter()
        .step_by(step)
        .map(|(t, v)| json!([(t * 100.0).round() / 100.0, (v * 1e4).round() / 1e4]))
        .collect();
    ToolResult::ok(&json!({
        "msg": msg, "field": field,
        "n_raw": pts.len(), "step": step,
        "t_unit": "s（相对该消息第一条）", "format": "[t, value]",
        "points": sampled,
    }))
}

// ---------------------------------------------------------------- 危险动作

/// 两步确认的统一实现（P0.2）：
///
/// * 没有 confirm_token → 签发令牌并返回 confirm_required（调用方把它作为结果返回）；
/// * 带 confirm_token → 调用 Policy::consume 校验（工具/参数绑定、一次性、60 秒过期），
///   失败则直接返回错误。
///
/// **任何自主级别（包括 full）都走这条路** —— 这里没有 dangerous_allowed() 分支。
/// 返回 Ok(()) 表示令牌已消费、调用方可以继续做执行前检查与发送。
fn confirm_or_issue(
    ctx: &Ctx,
    tool: &str,
    args: &Value,
    extra: Value,
    message: &str,
) -> Result<(), ToolResult> {
    match args.get("confirm_token") {
        None | Some(Value::Null) => {
            let tok = match ctx.policy.issue(tool, args) {
                Ok(t) => t,
                Err(e) => return Err(ToolResult::err(e)),
            };
            let mut body = json!({
                "status": "confirm_required",
                "confirm_token": tok,
                "ttl_s": 60,
                "requires_confirm": true,
                "message": message,
            });
            if let (Some(dst), Some(src)) = (body.as_object_mut(), extra.as_object()) {
                for (k, v) in src {
                    dst.insert(k.clone(), v.clone());
                }
            }
            Err(ToolResult::ok(&body))
        }
        Some(Value::String(t)) => ctx.policy.consume(t, tool, args).map_err(ToolResult::err),
        Some(_) => Err(ToolResult::err("confirm_token 必须是字符串")),
    }
}

fn guided_goto(ctx: &Ctx, args: &Value) -> ToolResult {
    let (Some(lat), Some(lon), Some(alt)) = (
        args.get("lat").and_then(|v| v.as_f64()),
        args.get("lon").and_then(|v| v.as_f64()),
        args.get("alt_m").and_then(|v| v.as_f64()),
    ) else {
        return ToolResult::err("需要 lat / lon / alt_m");
    };
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return ToolResult::err(format!("经纬度越界：{lat},{lon}"));
    }
    // 危险工具：任何自主级别（含 full）都必须确认令牌，没有绕过分支。
    if let Err(r) = confirm_or_issue(
        ctx,
        "guided.goto",
        args,
        json!({"target": {"lat": lat, "lon": lon, "alt_m": alt}}),
        "飞机会真的移动。任何自主级别（包括 full）都必须两步确认：确认目标坐标与高度后，把 confirm_token 原样带回并附上完全相同的 lat/lon/alt_m。",
    ) {
        return r;
    }
    match ctx.backend.guided_goto(lat, lon, alt as f32) {
        Ok(id) => ToolResult::ok(&json!({"status": "sent", "id": id})),
        Err(e) => ToolResult::err(e),
    }
}

fn actuator_test(ctx: &Ctx, args: &Value) -> ToolResult {
    let (Some(func), Some(val), Some(tmo)) = (
        args.get("function").and_then(|v| v.as_f64()),
        args.get("value").and_then(|v| v.as_f64()),
        args.get("timeout_s").and_then(|v| v.as_f64()),
    ) else {
        return ToolResult::err("需要 function / value / timeout_s");
    };
    if !(1000.0..=1200.0).contains(&func) {
        return ToolResult::err(format!(
            "function 必须在 1000..1200（1000 + 输出功能号），收到 {func}"
        ));
    }
    if !tmo.is_finite() || tmo <= 0.0 || tmo > 10.0 {
        return ToolResult::err(format!("timeout_s 必须在 (0, 10] 秒，收到 {tmo}"));
    }
    // 发令牌之前：已解锁直接拒绝（不给令牌）
    if ctx.backend.armed() {
        return ToolResult::err("已解锁：执行器测试必须在未解锁状态，先上锁");
    }
    // 危险工具：任何自主级别（含 full）都必须确认令牌，没有绕过分支。
    if let Err(r) = confirm_or_issue(
        ctx,
        "actuator.test",
        args,
        json!({"function": func, "value": val, "timeout_s": tmo}),
        "会真的让电机转动。任何自主级别（包括 full）都必须两步确认：确认桨已拆、function 与 value 无误后，把 confirm_token 原样带回并附上完全相同的参数。",
    ) {
        return r;
    }
    // TOCTOU：消费令牌之后、真正发送之前再查一次 armed —— 人可能在确认窗口里解锁了。
    if ctx.backend.armed() {
        return ToolResult::err(
            "已解锁：执行器测试必须在未解锁状态，先上锁（确认令牌已消费，本次未发送；重新上锁后需重新申请令牌）",
        );
    }
    match ctx.backend.actuator(func as f32, val as f32, tmo as f32) {
        Ok(()) => ToolResult::ok(&json!({"status": "sent", "auto_stop_s": tmo})),
        Err(e) => ToolResult::err(e),
    }
}

/// 紧急停止执行器测试（安全动作：无令牌、不要求未解锁，任何状态可调用）。
fn actuator_stop_all(ctx: &Ctx, args: &Value) -> ToolResult {
    let mut extras: Vec<u32> = Vec::new();
    match args.get("functions") {
        None | Some(Value::Null) => {}
        Some(Value::Array(a)) => {
            for x in a {
                let Some(f) = x.as_f64() else {
                    return ToolResult::err("functions 必须是功能号数组（1000 + 输出功能号）");
                };
                if !(1000.0..=1200.0).contains(&f) || f.fract() != 0.0 {
                    return ToolResult::err(format!(
                        "functions 里的功能号必须是 1000..1200 的整数（1000 + 输出功能号），收到 {f}"
                    ));
                }
                extras.push(f as u32);
            }
        }
        Some(_) => return ToolResult::err("functions 必须是数字数组"),
    }

    // 先停 RGCS 记录到的活动执行器测试（Hub 里跟踪的最近非停止值功能号）。
    let active_res = match ctx.backend.actuator_stop_all() {
        Ok(v) => v,
        Err(e) => return ToolResult::err(format!("停止执行器测试失败：{e}")),
    };
    let mut functions: Vec<u32> = active_res
        .get("functions")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_u64().map(|n| n as u32))
                .collect()
        })
        .unwrap_or_default();
    let mut sent = active_res.get("sent").and_then(|v| v.as_u64()).unwrap_or(0) as usize;

    // 可选的额外功能号：复用现有 actuator 通道逐条发停止帧（NaN + 超时 0）。
    let mut failed: Vec<u32> = active_res
        .get("failed_functions")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_u64().map(|n| n as u32))
                .collect()
        })
        .unwrap_or_default();
    for f in extras {
        if functions.contains(&f) {
            continue;
        }
        match ctx.backend.actuator(f as f32, f32::NAN, 0.0) {
            Ok(()) => {
                functions.push(f);
                sent += 1;
            }
            Err(_) => failed.push(f),
        }
    }

    let note = "停止帧（value=NaN、timeout_s=0，QGC 约定）已发出/入队；这不代表物理上已经停转 —— 飞控/电调的超时与行为需人工确认，若电机仍在转请立即断电。执行器测试不在 cancel_command 的取消范围内。";
    if functions.is_empty() {
        let mut out = json!({
            "status": "no_active_tests",
            "functions": [],
            "sent": 0,
            "note": format!("没有通过 RGCS 记录到的活动执行器测试；若电机仍在转请立即断电。{note}"),
        });
        if !failed.is_empty() {
            out["failed_functions"] = json!(failed);
            out["warning"] = json!("部分指定功能号的停止帧发送失败；若电机仍在转请立即断电。");
        }
        return ToolResult::ok(&out);
    }
    let mut out = json!({
        "status": "stop_sent",
        "functions": functions,
        "sent": sent,
        "note": note,
    });
    if !failed.is_empty() {
        out["failed_functions"] = json!(failed);
        out["warning"] = json!("部分指定功能号的停止帧发送失败；若电机仍在转请立即断电。");
    }
    ToolResult::ok(&out)
}

/// 取消等待 ACK 的通用命令 / 排队命令 / guided 续发（安全动作：无令牌、不要求未解锁）。
fn cancel_command(ctx: &Ctx) -> ToolResult {
    match ctx.backend.cancel_command() {
        Ok(v) => {
            // gcsd 的取消检查按 100ms 级 tick 跑：等一个 tick 周期再返回，让取消真正生效。
            std::thread::sleep(std::time::Duration::from_millis(150));
            let mut out = json!({
                "status": "cancel_requested",
                "note": "已请求取消等待 ACK 的通用命令、清空排队中的命令并停止 guided 目标续发。已发到飞控的 COMMAND_LONG 无法撤回（只是不再等它的 ACK / 不再续发）；取消不会自动切模式或悬停，飞控按自身位置保持/超时行为处理。执行器测试请用 actuator.stop_all。",
            });
            if let Some(obj) = v.as_object() {
                for (k, val) in obj {
                    out[k] = val.clone();
                }
            }
            out["status"] = json!("cancel_requested");
            ToolResult::ok(&out)
        }
        Err(e) => ToolResult::err(format!("取消命令失败：{e}")),
    }
}

// ---------------------------------------------------------------- 日志

fn resolve(p: &str) -> PathBuf {
    let pb = PathBuf::from(p);
    if pb.is_absolute() {
        pb
    } else {
        std::env::current_dir().unwrap_or_default().join(pb)
    }
}

fn log_list(ctx: &Ctx) -> ToolResult {
    let dir = ctx.backend.log_dir();
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return ToolResult::err(format!("日志目录不存在：{}", dir.display()));
    };
    let mut items: Vec<Value> = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let ext = p
            .extension()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !matches!(ext.as_str(), "bin" | "tlog" | "ulg" | "mcap") {
            continue;
        }
        let meta = e.metadata().ok();
        items.push(json!({
            "name": name,
            "mb": meta.as_ref().map(|m| (m.len() as f64 / 1_048_576.0 * 100.0).round() / 100.0),
            "path": p.display().to_string(),
        }));
    }
    items.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    ToolResult::ok(&json!({ "dir": dir.display().to_string(), "files": items }))
}

fn log_brief(args: &Value) -> ToolResult {
    let Some(p) = args.get("path").and_then(|v| v.as_str()) else {
        return ToolResult::err("缺少参数 path");
    };
    let path = resolve(p);
    let lf = match logparse::parse_any_file(&path) {
        Ok(l) => l,
        Err(e) => return ToolResult::err(format!("解析失败 {}：{e}", path.display())),
    };
    let b = logparse::brief(&lf, logparse::Budget::default());
    ToolResult::ok(&b.to_json())
}

/// 从日志切出姿态环与角速度环的 setpoint/actual 两对序列。
///
/// 单位与量纲的差异（DataFlash 是度、PX4 是四元数）由 logparse::mapping 负责，
/// 这里只挑字段名。
fn slices_from(lf: &logparse::LogFile, fw: Firmware) -> LogSlices {
    let roll_src = logparse::mapping::MAPPINGS
        .iter()
        .find(|m| m.target == "roll");
    let att_pv = roll_src
        .map(|m| logparse::mapping::series_of(lf, logparse::mapping::sources_for(lf, m)[0]))
        .unwrap_or_default();
    let att_sp = logparse::mapping::roll_setpoint_rad(lf);
    let (rate_sp, rate_pv) = match fw {
        Firmware::ArduPilot => (lf.series("RATE", "RDes"), lf.series("RATE", "R")),
        Firmware::Px4 => (
            lf.series("vehicle_rates_setpoint", "roll"),
            lf.series("vehicle_angular_velocity", "xyz[0]"),
        ),
    };
    let shift = att_sp
        .first()
        .map(|p| p.0)
        .or_else(|| att_pv.first().map(|p| p.0))
        .unwrap_or(0);
    let to_s = |v: Vec<(u64, f64)>| -> Vec<(f64, f64)> {
        v.into_iter()
            .map(|(t, x)| (t.saturating_sub(shift) as f64 / 1e6, x))
            .collect()
    };
    LogSlices {
        att_sp: to_s(att_sp),
        att_pv: to_s(att_pv),
        rate_sp: to_s(rate_sp),
        rate_pv: to_s(rate_pv),
        axis: "roll",
    }
}

fn tuning_analyze(ctx: &Ctx, args: &Value) -> ToolResult {
    let fw = match args.get("firmware").and_then(|v| v.as_str()) {
        Some("px4") => Firmware::Px4,
        Some("ardupilot") => Firmware::ArduPilot,
        _ => ctx.backend.firmware(),
    };
    let live = ctx.backend.params();
    match args.get("log").and_then(|v| v.as_str()) {
        Some(p) => {
            let path = resolve(p);
            let lf = match logparse::parse_any_file(&path) {
                Ok(l) => l,
                Err(e) => return ToolResult::err(format!("解析失败 {}：{e}", path.display())),
            };
            /*
             * 参数优先用实时的，没有就用**日志里的 PARM 快照**。
             *
             * 这条回退很关键：飞后复盘时链路早断了，但日志里带着当时的参数表
             * （DataFlash 的 PARM / ULog 的 P 记录）。没有它，离线分析永远只能
             * 回一句「没有参数」—— 而那正是最需要调参建议的时候。
             */
            let params = if live.is_empty() {
                lf.params.clone()
            } else {
                live
            };
            if params.is_empty() {
                return ToolResult::err(
                    "参数为空：实时的没连上，这份日志里也没有参数快照（PARM / P 记录）",
                );
            }
            let s = slices_from(&lf, fw);
            let mut rep = tuning::analyze(fw, &params, Some(&s));
            if lf.params.len() == params.len() && !params.is_empty() {
                rep.warnings.push(format!(
                    "参数取自日志快照（{} 条），不是实时值",
                    params.len()
                ));
            }
            ToolResult::ok(&rep.to_json())
        }
        None => {
            if live.is_empty() {
                return ToolResult::err(
                    "没有参数：链路未连接或参数还没拉完。可以传 log 参数，用日志里的参数快照离线分析",
                );
            }
            let rep = tuning::analyze(fw, &live, None);
            ToolResult::ok(&rep.to_json())
        }
    }
}

// ---------------------------------------------------------------- 动作

fn command_send(ctx: &Ctx, args: &Value) -> ToolResult {
    let Some(cmd) = args.get("command").and_then(|v| v.as_u64()) else {
        return ToolResult::err("缺少参数 command");
    };
    if cmd > u16::MAX as u64 {
        return ToolResult::err(format!("command 越界（0..=65535），收到 {cmd}"));
    }
    let cmd = cmd as u16;
    let mut p = [0f32; 7];
    for (i, pv) in p.iter_mut().enumerate() {
        if let Some(v) = args.get(format!("param{}", i + 1)).and_then(|v| v.as_f64()) {
            *pv = v as f32;
        }
    }
    // 会驱动电机/校准/重启的命令：未解锁状态是硬前提（发令牌前与消费令牌后各查一次）。
    let motor_cmd = matches!(cmd, 209 | 241 | 42424 | 246);

    // 1) 已解锁时拒绝会改变推力/姿态的命令（最容易被忽略的一步；此时不签发令牌）
    if motor_cmd && ctx.backend.armed() {
        return ToolResult::err(format!(
            "已解锁状态下拒绝执行 {cmd}（电机测试/校准/重启必须在未解锁时）"
        ));
    }

    // 2) 所有 command.send 调用都必须两步确认 —— 任何自主级别（包括 full）都不例外。
    //    不再区分 NEEDS_CONFIRM；该表保留用于提示该命令是否属于高危子集。
    let params: Vec<f64> = p.iter().map(|x| *x as f64).collect();
    if let Err(r) = confirm_or_issue(
        ctx,
        "command.send",
        args,
        json!({
            "command": cmd,
            "params": params,
            "needs_confirm": Policy::needs_confirm(cmd),
            "requires_disarmed": motor_cmd,
        }),
        "这条命令需要人工确认：所有 command.send 调用在任何自主级别（包括 full）下都必须两步确认。把 confirm_token 原样带回，并附上完全相同的 command / param1..7 才能执行。",
    ) {
        return r;
    }

    // 3) 消费令牌后、发送前再查一次 armed（防 TOCTOU：确认窗口里可能被解锁）
    if motor_cmd && ctx.backend.armed() {
        return ToolResult::err(format!(
            "已解锁状态下拒绝执行 {cmd}（电机测试/校准/重启必须在未解锁时；确认令牌已消费，本次未发送，需重新申请令牌）"
        ));
    }

    // 4) 白名单与串行约束由 Backend 负责（它持有 Hub）
    match ctx.backend.submit_command(cmd, p) {
        Ok(id) => ToolResult::ok(&json!({ "status": "queued", "id": id, "command": cmd })),
        Err(e) => ToolResult::err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn tmpdir() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "rgcs-agent-tools-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::create_dir_all(&d);
        d
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    fn meta_only_state() -> Value {
        json!({
            "available": true, "source": "meta-only", "stage": "idle",
            "received": 0, "total": 0, "values_count": 0, "meta_count": 1,
            "last_updated": null, "last_updated_age_s": null,
            "complete": false, "fetching": false, "requires_all": true,
            "fetch_seq": 0, "link": {"phase": "connected"}
        })
    }

    fn stale_state() -> Value {
        json!({
            "available": true, "source": "stale", "stage": "retrying",
            "received": 0, "total": 1, "values_count": 1, "meta_count": 1,
            "last_updated": now_ms().saturating_sub(5000), "last_updated_age_s": 5.0,
            "complete": false, "fetching": true, "requires_all": true,
            "fetch_seq": 1, "link": {"phase": "connected"}
        })
    }

    fn live_state(n: usize, last_updated: u64) -> Value {
        json!({
            "available": true, "source": "live", "stage": "done",
            "received": n, "total": n, "values_count": n, "meta_count": 1,
            "last_updated": if last_updated > 0 { json!(last_updated) } else { Value::Null },
            "last_updated_age_s": 0.1,
            "complete": true, "fetching": false, "requires_all": false,
            "fetch_seq": 1, "link": {"phase": "connected"}
        })
    }

    enum RequestMode {
        Noop,
        Fail(String),
        Arrive {
            delay_ms: u64,
            values: Vec<(String, f64)>,
        },
    }

    struct MockInner {
        values: Mutex<Vec<(String, f64)>>,
        metas: Mutex<Vec<Value>>,
        state: Mutex<Value>,
        armed: AtomicBool,
        /// armed() 被读取的次数（含审计在执行前取的 armed_before 快照）。
        armed_reads: AtomicUsize,
        /// 第 N 次 armed() 读取时返回 true（模拟确认窗口里被解锁的 TOCTOU 竞态）。
        arm_on_call: Mutex<Option<usize>>,
        request_mode: Mutex<RequestMode>,
        request_calls: AtomicUsize,
        actuator_calls: Mutex<Vec<(f32, f32, f32)>>,
        submit_calls: Mutex<Vec<(u16, [f32; 7])>>,
        guided_calls: Mutex<Vec<(f64, f64, f32)>>,
        stop_all_result: Mutex<Result<Value, String>>,
        stop_all_calls: AtomicUsize,
        cancel_result: Mutex<Result<Value, String>>,
        cancel_calls: AtomicUsize,
    }

    #[derive(Clone)]
    struct Mock {
        inner: Arc<MockInner>,
    }

    impl Mock {
        fn new() -> Self {
            Self {
                inner: Arc::new(MockInner {
                    values: Mutex::new(Vec::new()),
                    metas: Mutex::new(Vec::new()),
                    state: Mutex::new(meta_only_state()),
                    armed: AtomicBool::new(false),
                    armed_reads: AtomicUsize::new(0),
                    arm_on_call: Mutex::new(None),
                    request_mode: Mutex::new(RequestMode::Noop),
                    request_calls: AtomicUsize::new(0),
                    actuator_calls: Mutex::new(Vec::new()),
                    submit_calls: Mutex::new(Vec::new()),
                    guided_calls: Mutex::new(Vec::new()),
                    stop_all_result: Mutex::new(Ok(
                        json!({"functions": [], "sent": 0, "note": "没有活动测试"}),
                    )),
                    stop_all_calls: AtomicUsize::new(0),
                    cancel_result: Mutex::new(Ok(json!({"cancel_epoch": 1}))),
                    cancel_calls: AtomicUsize::new(0),
                }),
            }
        }
        fn set_state(&self, v: Value) {
            *self.inner.state.lock().unwrap() = v;
        }
        fn set_values(&self, v: Vec<(String, f64)>) {
            *self.inner.values.lock().unwrap() = v;
        }
        fn set_metas(&self, v: Vec<Value>) {
            *self.inner.metas.lock().unwrap() = v;
        }
        fn set_armed(&self, v: bool) {
            self.inner.armed.store(v, Ordering::SeqCst);
        }
        /// 让第 n 次 armed() 读取返回 true（其余按 set_armed 的值）。
        fn arm_on_call(&self, n: usize) {
            *self.inner.arm_on_call.lock().unwrap() = Some(n);
        }
        fn armed_reads(&self) -> usize {
            self.inner.armed_reads.load(Ordering::SeqCst)
        }
        fn set_mode(&self, m: RequestMode) {
            *self.inner.request_mode.lock().unwrap() = m;
        }
        fn set_stop_all(&self, r: Result<Value, String>) {
            *self.inner.stop_all_result.lock().unwrap() = r;
        }
        fn set_cancel(&self, r: Result<Value, String>) {
            *self.inner.cancel_result.lock().unwrap() = r;
        }
        fn request_calls(&self) -> usize {
            self.inner.request_calls.load(Ordering::SeqCst)
        }
        fn actuator_calls(&self) -> Vec<(f32, f32, f32)> {
            self.inner.actuator_calls.lock().unwrap().clone()
        }
        fn submit_calls(&self) -> Vec<(u16, [f32; 7])> {
            self.inner.submit_calls.lock().unwrap().clone()
        }
        fn guided_calls(&self) -> usize {
            self.inner.guided_calls.lock().unwrap().len()
        }
        fn stop_all_calls(&self) -> usize {
            self.inner.stop_all_calls.load(Ordering::SeqCst)
        }
        fn cancel_calls(&self) -> usize {
            self.inner.cancel_calls.load(Ordering::SeqCst)
        }
    }

    impl crate::Backend for Mock {
        fn snapshot(&self) -> Value {
            json!({})
        }
        fn params(&self) -> Vec<(String, f64)> {
            self.inner.values.lock().unwrap().clone()
        }
        fn firmware(&self) -> Firmware {
            Firmware::ArduPilot
        }
        fn link_status(&self) -> Value {
            self.inner
                .state
                .lock()
                .unwrap()
                .get("link")
                .cloned()
                .unwrap_or_else(|| json!({"phase": "connected"}))
        }
        fn submit_command(&self, c: u16, p: [f32; 7]) -> Result<u64, String> {
            self.inner.submit_calls.lock().unwrap().push((c, p));
            Ok(77)
        }
        fn armed(&self) -> bool {
            let n = self.inner.armed_reads.fetch_add(1, Ordering::SeqCst) + 1;
            if *self.inner.arm_on_call.lock().unwrap() == Some(n) {
                return true;
            }
            self.inner.armed.load(Ordering::SeqCst)
        }
        fn log_dir(&self) -> PathBuf {
            std::env::temp_dir()
        }
        fn param_meta(&self, name: &str) -> Option<Value> {
            self.inner
                .metas
                .lock()
                .unwrap()
                .iter()
                .find(|m| m.get("name").and_then(|n| n.as_str()) == Some(name))
                .cloned()
        }
        fn param_search_meta(&self, q: &str, limit: usize) -> Vec<Value> {
            let ql = q.to_lowercase();
            self.inner
                .metas
                .lock()
                .unwrap()
                .iter()
                .filter(|m| {
                    let n = m
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_lowercase();
                    let h = m
                        .get("human")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_lowercase();
                    n.contains(&ql) || h.contains(&ql)
                })
                .take(limit)
                .cloned()
                .collect()
        }
        fn param_state(&self) -> Value {
            self.inner.state.lock().unwrap().clone()
        }
        fn request_params(&self) -> Result<(), String> {
            self.inner.request_calls.fetch_add(1, Ordering::SeqCst);
            let mode = std::mem::replace(
                &mut *self.inner.request_mode.lock().unwrap(),
                RequestMode::Noop,
            );
            match mode {
                RequestMode::Noop => Ok(()),
                RequestMode::Fail(e) => Err(e),
                RequestMode::Arrive { delay_ms, values } => {
                    let inner = self.inner.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(delay_ms));
                        let n = values.len();
                        *inner.values.lock().unwrap() = values;
                        let last = now_ms();
                        *inner.state.lock().unwrap() = live_state(n, last);
                    });
                    Ok(())
                }
            }
        }
        fn guided_goto(&self, lat: f64, lon: f64, alt_m: f32) -> Result<u64, String> {
            self.inner
                .guided_calls
                .lock()
                .unwrap()
                .push((lat, lon, alt_m));
            Ok(88)
        }
        fn actuator(&self, function: f32, value: f32, timeout_s: f32) -> Result<(), String> {
            self.inner
                .actuator_calls
                .lock()
                .unwrap()
                .push((function, value, timeout_s));
            Ok(())
        }
        fn actuator_stop_all(&self) -> Result<Value, String> {
            self.inner.stop_all_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.stop_all_result.lock().unwrap().clone()
        }
        fn cancel_command(&self) -> Result<Value, String> {
            self.inner.cancel_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.cancel_result.lock().unwrap().clone()
        }
    }

    fn mk(t: &Mock) -> Ctx {
        let dir = tmpdir();
        Ctx {
            backend: Arc::new(t.clone()),
            policy: Arc::new(Policy::default()),
            audit: Arc::new(crate::audit::Audit::new(&dir)),
        }
    }

    fn mk_audit(t: &Mock, dir: &std::path::Path) -> Ctx {
        Ctx {
            backend: Arc::new(t.clone()),
            policy: Arc::new(Policy::default()),
            audit: Arc::new(crate::audit::Audit::new(dir)),
        }
    }

    fn body(r: &ToolResult) -> Value {
        serde_json::from_str(&r.text).unwrap_or_else(|e| panic!("结果不是 JSON: {e}: {}", r.text))
    }

    /// 首次调用必须返回 confirm_required（而非错误），并取回令牌。
    fn confirm(c: &Ctx, name: &str, args: &Value) -> (Value, String) {
        let r = crate::call(c, name, args);
        assert!(
            !r.is_error,
            "{name} 首次应返回 confirm_required 而不是错误: {}",
            r.text
        );
        let b = body(&r);
        assert_eq!(b["status"], "confirm_required", "{name}: {}", r.text);
        let tok = b["confirm_token"]
            .as_str()
            .expect("confirm_token 必须是字符串")
            .to_string();
        (b, tok)
    }

    fn with_token(args: &Value, tok: &str) -> Value {
        let mut a = args.clone();
        a["confirm_token"] = json!(tok);
        a
    }

    // ---------------------------------------------------------------- 参数状态（P0.1）

    #[test]
    fn unknown_tools_are_dangerous() {
        assert_eq!(level_of("nope"), Level::Dangerous);
        assert_eq!(level_of("state.snapshot"), Level::Read);
        assert_eq!(level_of("command.send"), Level::Dangerous);
    }

    #[test]
    fn new_tools_are_read_level() {
        for n in [
            "param.sync",
            "param.progress",
            "actuator.stop_all",
            "cancel_command",
        ] {
            assert_eq!(level_of(n), Level::Read, "{n} 应归 Read（安全动作/只读）");
        }
        for n in ["guided.goto", "actuator.test", "command.send"] {
            assert_eq!(level_of(n), Level::Dangerous, "{n} 仍是 Dangerous");
        }
    }

    #[test]
    fn relative_path_resolves() {
        let p = resolve("data/logs/x.bin");
        assert!(p.is_absolute());
    }

    #[test]
    fn param_get_meta_only_is_error() {
        let t = Mock::new();
        t.set_metas(vec![
            json!({"name": "MPC_XY_VEL_MAX", "human": "水平速度上限", "unit": "m/s"}),
        ]);
        t.set_state(meta_only_state());
        let c = mk(&t);
        let r = crate::call(&c, "param.get", &json!({"names": ["MPC_XY_VEL_MAX"]}));
        assert!(
            r.is_error,
            "只有元数据没有值必须 is_error=true，不能看起来成功: {}",
            r.text
        );
        let b = body(&r);
        assert_eq!(b["source"], "meta-only");
        assert_eq!(b["ready"], false);
        assert_eq!(b["found"][0]["name"], "MPC_XY_VEL_MAX");
        assert_eq!(b["found"][0]["human"], "水平速度上限");
        assert!(b["found"][0]["value"].is_null(), "缺值必须显式 value:null");
        assert_eq!(b["found"][0]["value_state"], "meta-only");
        assert!(
            b["hint"].as_str().unwrap().contains("param.sync"),
            "hint 要指引先 param.sync"
        );
        for k in [
            "stage",
            "received",
            "total",
            "last_updated",
            "state",
            "missing",
        ] {
            assert!(b.get(k).is_some(), "顶层缺字段 {k}");
        }
    }

    #[test]
    fn param_get_stale_values_warn_but_not_error() {
        let t = Mock::new();
        t.set_values(vec![("ATC_ANG_RLL_P".into(), 4.5)]);
        t.set_metas(vec![json!({"name": "ATC_ANG_RLL_P", "unit": "rad/s"})]);
        t.set_state(stale_state());
        let c = mk(&t);
        let r = crate::call(&c, "param.get", &json!({"names": ["ATC_ANG_RLL_P"]}));
        assert!(!r.is_error, "stale 有值时仍正常返回: {}", r.text);
        let b = body(&r);
        assert_eq!(b["source"], "stale");
        assert_eq!(b["ready"], false);
        assert_eq!(b["found"][0]["value"], 4.5);
        assert_eq!(b["found"][0]["value_state"], "stale");
        let w = b["warning"].as_str().expect("stale 必须带 warning");
        assert!(w.contains("param.sync"), "warning 应提示先 param.sync: {w}");
    }

    #[test]
    fn param_get_live_is_ready() {
        let t = Mock::new();
        t.set_values(vec![("ATC_ANG_RLL_P".into(), 4.5)]);
        t.set_metas(vec![json!({"name": "ATC_ANG_RLL_P", "unit": "rad/s"})]);
        t.set_state(live_state(1, now_ms()));
        let c = mk(&t);
        let r = crate::call(&c, "param.get", &json!({"names": ["ATC_ANG_RLL_P"]}));
        assert!(!r.is_error);
        let b = body(&r);
        assert_eq!(b["source"], "live");
        assert_eq!(b["ready"], true);
        assert_eq!(b["found"][0]["value"], 4.5);
        assert_eq!(b["found"][0]["value_state"], "live");
        assert!(b.get("warning").is_none(), "live 且就绪不该有 warning");
        assert!(b.get("hint").is_none());
        assert!(b["last_updated"].as_u64().unwrap() > 0);
    }

    #[test]
    fn param_get_mixed_or_missing_is_not_ready() {
        let t = Mock::new();
        t.set_values(vec![("A".into(), 1.0)]);
        t.set_metas(vec![json!({"name": "A"}), json!({"name": "B"})]);
        t.set_state(live_state(1, now_ms()));
        let c = mk(&t);
        // 部分 live / 部分 meta-only
        let r = crate::call(&c, "param.get", &json!({"names": ["A", "B"]}));
        assert!(!r.is_error, "混合仍返回可读 JSON: {}", r.text);
        let b = body(&r);
        assert_eq!(b["ready"], false);
        assert_eq!(b["found"][0]["value_state"], "live");
        assert!(b["found"][1]["value"].is_null());
        assert_eq!(b["found"][1]["value_state"], "meta-only");
        assert!(
            b["warning"]
                .as_str()
                .is_some_and(|w| w.contains("param.sync"))
        );
        // 有值 + 缺失
        let r = crate::call(&c, "param.get", &json!({"names": ["A", "NOPE"]}));
        assert!(!r.is_error);
        let b = body(&r);
        assert_eq!(b["ready"], false);
        assert_eq!(b["missing"], json!(["NOPE"]));
        assert!(b["warning"].is_string());
    }

    #[test]
    fn param_get_all_missing_is_error() {
        let t = Mock::new();
        t.set_state(live_state(1, now_ms()));
        let c = mk(&t);
        let r = crate::call(&c, "param.get", &json!({"names": ["NOPE"]}));
        assert!(r.is_error);
        let b = body(&r);
        assert_eq!(b["missing"], json!(["NOPE"]));
        assert_eq!(b["found"], json!([]));
        assert!(b["state"].is_object());
        assert!(b["hint"].is_string());
    }

    #[test]
    fn param_search_states_each_item() {
        let t = Mock::new();
        t.set_values(vec![("ATC_ANG_RLL_P".into(), 4.5)]);
        t.set_metas(vec![json!({"name": "ATC_ANG_RLL_P", "human": "roll p"})]);
        t.set_state(live_state(1, now_ms()));
        let c = mk(&t);
        let r = crate::call(&c, "param.search", &json!({"query": "ATC"}));
        assert!(!r.is_error, "{}", r.text);
        let b = body(&r);
        assert_eq!(b["source"], "live");
        assert_eq!(b["stage"], "done");
        assert_eq!(b["received"], 1);
        assert!(b["last_updated"].as_u64().is_some());
        assert_eq!(b["origin"], "meta");
        assert_eq!(b["params"][0]["value"], 4.5);
        assert_eq!(b["params"][0]["value_state"], "live");
        assert!(b["state"].is_object());
        assert!(b.get("warning").is_none());

        // meta-only：保留搜到的元数据，每个条目 value:null + value_state:meta-only，并带 warning
        t.set_values(vec![]);
        t.set_state(meta_only_state());
        let r = crate::call(&c, "param.search", &json!({"query": "ATC"}));
        assert!(!r.is_error, "搜索元数据仍可用: {}", r.text);
        let b = body(&r);
        assert_eq!(b["source"], "meta-only");
        assert!(b["params"][0]["value"].is_null());
        assert_eq!(b["params"][0]["value_state"], "meta-only");
        assert!(
            b["warning"]
                .as_str()
                .is_some_and(|w| w.contains("param.sync"))
        );
    }

    #[test]
    fn param_progress_ready_and_hint() {
        let t = Mock::new();
        let c = mk(&t);
        t.set_state(live_state(2, now_ms()));
        let r = crate::call(&c, "param.progress", &json!({}));
        assert!(!r.is_error);
        let b = body(&r);
        assert_eq!(b["ready"], true);
        assert_eq!(b["source"], "live");
        assert_eq!(b["received"], 2);
        assert!(b.get("hint").is_none());

        t.set_state(meta_only_state());
        let b = body(&crate::call(&c, "param.progress", &json!({})));
        assert_eq!(b["ready"], false);
        assert!(b["hint"].as_str().unwrap().contains("param.sync"));

        let mut unavail = meta_only_state();
        unavail["available"] = json!(false);
        t.set_state(unavail);
        let b = body(&crate::call(&c, "param.progress", &json!({})));
        assert_eq!(b["ready"], false);
        assert!(b["hint"].as_str().unwrap().contains("不可用"));
    }

    #[test]
    fn param_sync_waits_for_new_value_not_old_done_state() {
        let t = Mock::new();
        let old = now_ms().saturating_sub(10_000);
        t.set_values(vec![("A".into(), 1.0)]);
        t.set_state(live_state(1, old));
        t.set_mode(RequestMode::Arrive {
            delay_ms: 150,
            values: vec![("A".into(), 2.0)],
        });
        let c = mk(&t);
        let r = crate::call(&c, "param.sync", &json!({"timeout_s": 2}));
        assert!(!r.is_error, "应等到新值后成功: {}", r.text);
        let b = body(&r);
        assert_eq!(b["ok"], true);
        assert_eq!(b["synced"], true);
        assert_eq!(b["source"], "live");
        assert_eq!(b["stage"], "done");
        assert_eq!(b["values_count"], 1);
        assert!(
            b["elapsed_ms"].as_u64().unwrap() >= 100,
            "必须等新值到达，不能秒回"
        );
        assert!(
            b["last_updated"].as_u64().unwrap() > old,
            "last_updated 必须前进"
        );
        assert_eq!(t.request_calls(), 1);
        assert_eq!(crate::Backend::params(&t), vec![("A".to_string(), 2.0)]);
    }

    #[test]
    fn param_sync_does_not_accept_stale_done_state() {
        let t = Mock::new();
        let old = now_ms().saturating_sub(10_000);
        t.set_values(vec![("A".into(), 1.0)]);
        t.set_state(live_state(1, old));
        t.set_mode(RequestMode::Noop); // 请求发出但飞控没有新值到达
        let c = mk(&t);
        let r = crate::call(&c, "param.sync", &json!({"timeout_s": 0.5}));
        assert!(r.is_error, "旧完成态不能被当成同步成功: {}", r.text);
        let b = body(&r);
        assert_eq!(b["ok"], false);
        assert_eq!(b["synced"], false);
        assert_eq!(b["stage"], "done", "state 如实反映旧完成态");
        assert_eq!(b["source"], "live");
        assert!(b["elapsed_ms"].as_u64().unwrap() >= 450);
        assert!(b["hint"].as_str().unwrap().contains("param.sync"));
        assert_eq!(t.request_calls(), 1);
    }

    #[test]
    fn param_sync_wait_false_returns_started() {
        let t = Mock::new();
        t.set_state(meta_only_state());
        t.set_mode(RequestMode::Noop);
        let c = mk(&t);
        let t0 = std::time::Instant::now();
        let r = crate::call(&c, "param.sync", &json!({"wait": false, "timeout_s": 10}));
        assert!(!r.is_error, "{}", r.text);
        let b = body(&r);
        assert_eq!(b["ok"], true);
        assert_eq!(b["started"], true);
        assert_eq!(b["synced"], false);
        assert_eq!(b["wait"], false);
        assert_eq!(b["request_calls"], Value::Null, "不应出现请求计数字段");
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "wait=false 必须立即返回"
        );
        assert_eq!(t.request_calls(), 1);
    }

    #[test]
    fn param_sync_bad_params_and_unavailable_do_not_trigger() {
        let t = Mock::new();
        t.set_state(meta_only_state());
        let c = mk(&t);
        for bad in [json!(0.1), json!(61), json!("15"), json!(-1)] {
            let r = crate::call(&c, "param.sync", &json!({"timeout_s": bad}));
            assert!(r.is_error);
            let b = body(&r);
            assert_eq!(
                b["code"], "bad_params",
                "非法 timeout_s 应回 bad_params: {}",
                r.text
            );
        }
        let r = crate::call(&c, "param.sync", &json!({"wait": "yes"}));
        assert!(r.is_error);
        assert_eq!(body(&r)["code"], "bad_params");
        assert_eq!(t.request_calls(), 0, "非法参数不得触发拉取");

        let mut unavail = meta_only_state();
        unavail["available"] = json!(false);
        t.set_state(unavail);
        let r = crate::call(&c, "param.sync", &json!({"timeout_s": 2}));
        assert!(r.is_error);
        let b = body(&r);
        assert_eq!(b["code"], "unavailable");
        assert_eq!(b["ok"], false);
        assert_eq!(t.request_calls(), 0, "通道不可用时不应触发");
    }

    #[test]
    fn param_sync_request_failure_is_reported() {
        let t = Mock::new();
        t.set_state(meta_only_state());
        t.set_mode(RequestMode::Fail("boom".into()));
        let c = mk(&t);
        let r = crate::call(&c, "param.sync", &json!({"timeout_s": 2}));
        assert!(r.is_error);
        let b = body(&r);
        assert_eq!(b["ok"], false);
        assert_eq!(b["synced"], false);
        assert_eq!(b["code"], "request_failed");
        assert!(b["error"].as_str().unwrap().contains("boom"));
        assert_eq!(t.request_calls(), 1);
    }

    #[test]
    fn param_sync_fails_early_when_link_explicitly_down() {
        let t = Mock::new();
        let mut st = meta_only_state();
        st["link"] = json!({"phase": "disconnected"});
        t.set_state(st);
        t.set_mode(RequestMode::Noop);
        let c = mk(&t);
        let r = crate::call(&c, "param.sync", &json!({"timeout_s": 10}));
        assert!(r.is_error);
        let b = body(&r);
        assert_eq!(b["ok"], false);
        assert_eq!(b["synced"], false);
        assert_eq!(b["code"], "link_not_connected");
        let elapsed = b["elapsed_ms"].as_u64().unwrap();
        assert!(
            (1400..4000).contains(&elapsed),
            "应在 ~1.5s 后提前失败，实际 {elapsed}ms"
        );
        assert!(b["hint"].as_str().unwrap().contains("链路"));
    }

    // ---------------------------------------------------------------- 危险动作（P0.2）

    #[test]
    fn full_still_requires_confirm_for_all_dangerous_tools() {
        let t = Mock::new();
        t.set_armed(false);
        let c = mk(&t);
        c.policy.set_dangerous_allowed(true); // full

        // guided.goto
        let g = json!({"lat": 47.0, "lon": 8.0, "alt_m": 10.0});
        let (b, gtok) = confirm(&c, "guided.goto", &g);
        assert_eq!(b["requires_confirm"], true);
        assert_eq!(b["target"]["lat"], 47.0);
        assert_eq!(t.guided_calls(), 0, "full 下无令牌也不能发");
        let r = crate::call(&c, "guided.goto", &with_token(&g, &gtok));
        assert!(!r.is_error, "{}", r.text);
        assert_eq!(body(&r)["status"], "sent");
        assert_eq!(t.guided_calls(), 1);

        // actuator.test
        let a = json!({"function": 1033, "value": 0.05, "timeout_s": 2.0});
        let (_b, atok) = confirm(&c, "actuator.test", &a);
        assert!(t.actuator_calls().is_empty(), "full 下无令牌也不能转电机");
        let r = crate::call(&c, "actuator.test", &with_token(&a, &atok));
        assert!(!r.is_error, "{}", r.text);
        assert_eq!(body(&r)["status"], "sent");
        assert_eq!(t.actuator_calls().len(), 1);

        // command.send：即使是非 NEEDS_CONFIRM 的 176（切模式），所有调用都要令牌
        let cmd = json!({"command": 176, "param1": 0});
        let (_b, ctok) = confirm(&c, "command.send", &cmd);
        assert!(t.submit_calls().is_empty(), "full 下无令牌也不能发命令");
        let r = crate::call(&c, "command.send", &with_token(&cmd, &ctok));
        assert!(!r.is_error, "{}", r.text);
        assert_eq!(body(&r)["status"], "queued");
        assert_eq!(t.submit_calls().len(), 1);
        assert_eq!(t.submit_calls()[0].0, 176);
    }

    #[test]
    fn full_does_not_bypass_token_for_previously_unconfirmed_command() {
        // 回归钉：旧实现 NEEDS_CONFIRM && !dangerous_allowed()，full 下 176 直接发送。
        let t = Mock::new();
        let c = mk(&t);
        c.policy.set_dangerous_allowed(true);
        let r = crate::call(&c, "command.send", &json!({"command": 176}));
        assert!(!r.is_error);
        assert_eq!(body(&r)["status"], "confirm_required");
        assert!(t.submit_calls().is_empty());
    }

    #[test]
    fn actuator_refuses_when_armed_before_and_after_token() {
        let t = Mock::new();
        t.set_armed(true);
        let c = mk(&t);
        let a = json!({"function": 1033, "value": 0.05, "timeout_s": 2.0});
        let r = crate::call(&c, "actuator.test", &a);
        assert!(r.is_error, "已解锁必须拒绝");
        assert!(r.text.contains("已解锁"), "{}", r.text);
        assert!(t.actuator_calls().is_empty());
        assert!(!r.text.contains("confirm_token"), "armed 拒绝时不签发令牌");

        // 上锁后正常走两步确认
        t.set_armed(false);
        let (_b, tok) = confirm(&c, "actuator.test", &a);
        assert!(t.actuator_calls().is_empty(), "没有令牌时不能发送");
        let r = crate::call(&c, "actuator.test", &with_token(&a, &tok));
        assert!(!r.is_error, "{}", r.text);
        assert_eq!(body(&r)["status"], "sent");
        assert_eq!(t.actuator_calls().len(), 1);
    }

    #[test]
    fn actuator_rechecks_armed_after_consuming_token() {
        let t = Mock::new();
        t.set_armed(false);
        let c = mk(&t);
        let a = json!({"function": 1033, "value": 0.05, "timeout_s": 2.0});
        let (_b, tok) = confirm(&c, "actuator.test", &a);
        // 确认窗口里人解锁了：让第 5 次 armed() 读取返回 true。
        // 计数：confirm() 时审计快照 1 + 工具前置检查 2；第二次调用 = 审计快照 3 + 前置检查 4 + 消费令牌后的复检 5。
        assert_eq!(
            t.armed_reads(),
            2,
            "confirm 阶段应读两次 armed（审计 + 前置检查）"
        );
        t.arm_on_call(5);
        let r = crate::call(&c, "actuator.test", &with_token(&a, &tok));
        assert!(
            r.is_error,
            "消费令牌后再次检查 armed，已解锁必须拒绝: {}",
            r.text
        );
        assert!(r.text.contains("已解锁"), "{}", r.text);
        assert!(
            r.text.contains("令牌已消费"),
            "应说明令牌已消费、未发送: {}",
            r.text
        );
        assert!(t.actuator_calls().is_empty(), "绝不能发出执行器帧");
        assert_eq!(t.armed_reads(), 5, "发送前必须再读一次 armed");
        // 令牌已消费：重新上锁后不能拿旧令牌重放
        t.set_armed(false);
        let r = crate::call(&c, "actuator.test", &with_token(&a, &tok));
        assert!(r.is_error, "令牌应已被消费: {}", r.text);
        assert!(r.text.contains("无效或已被使用"), "{}", r.text);
        assert!(t.actuator_calls().is_empty());
    }

    #[test]
    fn motor_commands_refuse_when_armed_and_others_need_token_only() {
        let t = Mock::new();
        t.set_armed(true);
        let c = mk(&t);
        for cmd in [209u16, 241, 42424, 246] {
            let r = crate::call(&c, "command.send", &json!({"command": cmd}));
            assert!(r.is_error, "已解锁时命令 {cmd} 必须拒绝");
            assert!(r.text.contains("已解锁"), "{}", r.text);
            assert!(
                !r.text.contains("confirm_token"),
                "armed 拒绝时不该签发令牌"
            );
        }
        assert!(t.submit_calls().is_empty());

        // 已解锁时 176（切模式）不要求 disarmed：仍只要求令牌
        let cmd = json!({"command": 176, "param1": 0});
        let (_b, tok) = confirm(&c, "command.send", &cmd);
        let r = crate::call(&c, "command.send", &with_token(&cmd, &tok));
        assert!(!r.is_error, "{}", r.text);
        assert_eq!(body(&r)["status"], "queued");
        assert_eq!(t.submit_calls().len(), 1);
    }

    #[test]
    fn motor_command_rechecks_armed_after_token() {
        let t = Mock::new();
        t.set_armed(false);
        let c = mk(&t);
        let cmd = json!({"command": 241, "param1": 1});
        let (_b, tok) = confirm(&c, "command.send", &cmd);
        // 计数：confirm() = 审计快照 1 + 前置检查 2；带令牌调用 = 快照 3 + 前置检查 4 + 消费后复检 5。
        assert_eq!(t.armed_reads(), 2);
        t.arm_on_call(5);
        let r = crate::call(&c, "command.send", &with_token(&cmd, &tok));
        assert!(r.is_error, "消费令牌后已解锁必须拒绝: {}", r.text);
        assert!(r.text.contains("已解锁"), "{}", r.text);
        assert!(r.text.contains("令牌已消费"), "{}", r.text);
        assert!(
            t.submit_calls().is_empty(),
            "不能把校准/重启命令发给已解锁飞控"
        );
        assert_eq!(t.armed_reads(), 5, "发送前必须再读一次 armed");
        // 令牌已消费，重新上锁后也不能重放
        t.set_armed(false);
        let r = crate::call(&c, "command.send", &with_token(&cmd, &tok));
        assert!(r.is_error, "{}", r.text);
        assert!(r.text.contains("无效或已被使用"), "{}", r.text);
        assert!(t.submit_calls().is_empty());
    }

    #[test]
    fn confirm_token_is_bound_to_tool_and_args() {
        let t = Mock::new();
        let c = mk(&t);
        let a = json!({"function": 1033, "value": 0.05, "timeout_s": 2.0});
        let (_b, tok) = confirm(&c, "actuator.test", &a);
        // 换参数 -> 作废（且令牌被消费）
        let changed =
            json!({"function": 1033, "value": 0.9, "timeout_s": 2.0, "confirm_token": tok});
        let r = crate::call(&c, "actuator.test", &changed);
        assert!(r.is_error, "参数被改过必须拒绝: {}", r.text);
        assert!(r.text.contains("不匹配"), "{}", r.text);
        assert!(t.actuator_calls().is_empty());

        // 换工具 -> 作废
        let (_b, tok2) = confirm(&c, "actuator.test", &a);
        let g = json!({"lat": 47.0, "lon": 8.0, "alt_m": 10.0, "confirm_token": tok2});
        let r = crate::call(&c, "guided.goto", &g);
        assert!(r.is_error, "令牌是一次批准，不是通用入场券");
        assert!(r.text.contains("不能用于"), "{}", r.text);
        assert_eq!(t.guided_calls(), 0);

        // 成功执行后一次性：旧令牌不能重放
        let (_b, tok3) = confirm(&c, "actuator.test", &a);
        let r = crate::call(&c, "actuator.test", &with_token(&a, &tok3));
        assert!(!r.is_error, "{}", r.text);
        assert_eq!(t.actuator_calls().len(), 1);
        let r = crate::call(&c, "actuator.test", &with_token(&a, &tok3));
        assert!(r.is_error, "{}", r.text);
        assert_eq!(t.actuator_calls().len(), 1, "重放不得再发一次");
    }

    #[test]
    fn stop_all_is_safe_action_without_token_or_disarm() {
        let t = Mock::new();
        t.set_armed(true); // 已解锁也应能急停
        t.set_stop_all(Ok(json!({"functions": [1033, 1034], "sent": 2})));
        let c = mk(&t);
        let r = crate::call(&c, "actuator.stop_all", &json!({}));
        assert!(!r.is_error, "{}", r.text);
        let b = body(&r);
        assert_eq!(b["status"], "stop_sent");
        assert_eq!(b["functions"], json!([1033, 1034]));
        assert_eq!(b["sent"], 2);
        assert!(
            b["note"].as_str().unwrap().contains("断电"),
            "必须提示不代表物理停转"
        );
        assert_eq!(t.stop_all_calls(), 1);
        assert!(
            t.actuator_calls().is_empty(),
            "活动功能号由 stop_all 一次处理，不重复逐条发"
        );
    }

    #[test]
    fn stop_all_extra_functions_send_nan_stop_frames() {
        let t = Mock::new();
        t.set_stop_all(Ok(json!({"functions": [1033], "sent": 1})));
        let c = mk(&t);
        let r = crate::call(&c, "actuator.stop_all", &json!({"functions": [1050, 1033]}));
        assert!(!r.is_error, "{}", r.text);
        let b = body(&r);
        assert_eq!(b["status"], "stop_sent");
        assert_eq!(
            b["functions"],
            json!([1033, 1050]),
            "去重且保留 active + 额外"
        );
        assert_eq!(b["sent"], 2);
        let calls = t.actuator_calls();
        assert_eq!(calls.len(), 1, "1033 已由 active 处理，不重复发");
        assert_eq!(calls[0].0, 1050.0);
        assert!(calls[0].1.is_nan(), "停止帧 value 必须是 NaN（QGC 约定）");
        assert_eq!(calls[0].2, 0.0, "停止帧 timeout_s 必须是 0");
    }

    #[test]
    fn stop_all_no_active_and_unsupported() {
        let t = Mock::new();
        let c = mk(&t);
        let b = body(&crate::call(&c, "actuator.stop_all", &json!({})));
        assert_eq!(b["status"], "no_active_tests");
        assert_eq!(b["functions"], json!([]));
        assert_eq!(b["sent"], 0);
        assert!(b["note"].as_str().unwrap().contains("断电"));

        t.set_stop_all(Err("not_supported：当前没有执行器通道".into()));
        let r = crate::call(&c, "actuator.stop_all", &json!({}));
        assert!(r.is_error, "无通道必须诚实报错，不能假装已停");
        assert!(r.text.contains("not_supported"));

        let r = crate::call(&c, "actuator.stop_all", &json!({"functions": [33]}));
        assert!(r.is_error, "功能号必须 1000..1200");
    }

    #[test]
    fn cancel_command_is_safe_action_and_honest() {
        let t = Mock::new();
        t.set_armed(true);
        t.set_cancel(Ok(json!({"cancel_epoch": 7, "cancel_requested": true})));
        let c = mk(&t);
        let r = crate::call(&c, "cancel_command", &json!({}));
        assert!(!r.is_error, "{}", r.text);
        let b = body(&r);
        assert_eq!(b["status"], "cancel_requested");
        assert_eq!(b["cancel_epoch"], 7);
        let note = b["note"].as_str().unwrap();
        assert!(
            note.contains("无法撤回"),
            "必须诚实说明已发命令无法撤回: {note}"
        );
        assert!(
            note.contains("actuator.stop_all"),
            "要指向执行器停止工具: {note}"
        );
        assert_eq!(t.cancel_calls(), 1);
        assert!(t.submit_calls().is_empty());

        t.set_cancel(Err("not_supported：当前没有活动链路".into()));
        let r = crate::call(&c, "cancel_command", &json!({}));
        assert!(r.is_error, "无链路/不支持必须诚实报错");
        assert!(r.text.contains("not_supported"));
    }

    #[test]
    fn audit_records_confirm_and_execution_with_explicit_fields() {
        let t = Mock::new();
        let dir = tmpdir();
        let c = mk_audit(&t, &dir);
        let a = json!({"function": 1033, "value": 0.05, "timeout_s": 2.0});
        let (_b, tok) = confirm(&c, "actuator.test", &a);
        let r = crate::call(&c, "actuator.test", &with_token(&a, &tok));
        assert!(!r.is_error, "{}", r.text);
        t.set_stop_all(Ok(json!({"functions": [1033], "sent": 1})));
        let r = crate::call(&c, "actuator.stop_all", &json!({}));
        assert!(!r.is_error, "{}", r.text);

        let raw = std::fs::read_to_string(dir.join("agent-audit.jsonl")).expect("应写出审计文件");
        let lines: Vec<Value> = raw
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            lines.len(),
            3,
            "confirm_required 与带令牌执行都要留记录，stop_all 也要"
        );
        for l in &lines {
            assert_eq!(l["who"], "mcp");
            assert!(l["ts"].as_f64().is_some());
            assert!(l["ts_ms"].as_u64().is_some());
            assert!(l["ms"].is_number());
            assert!(l["bytes"].is_number());
            assert_eq!(l["armed_before"], false);
        }
        assert_eq!(lines[0]["level"], "dangerous");
        assert_eq!(lines[1]["level"], "dangerous");
        // actuator.stop_all 是安全动作，level_of 归 Read（但仍按危险动作记录显式字段）
        assert_eq!(lines[2]["level"], "read");
        assert_eq!(lines[0]["tool"], "actuator.test");
        assert_eq!(
            lines[0]["executed"], false,
            "第一次 confirm_required 不算执行"
        );
        assert_eq!(lines[0]["function"], 1033);
        assert_eq!(lines[0]["value"], 0.05);
        assert_eq!(lines[0]["timeout_s"], 2.0);
        assert_eq!(lines[1]["tool"], "actuator.test");
        assert_eq!(
            lines[1]["executed"], true,
            "第二次带令牌真正发送才是 executed=true"
        );
        assert_eq!(lines[1]["function"], 1033);
        assert_eq!(
            lines[1]["args"]["confirm_token"], tok,
            "审计保留原始 args（含令牌）"
        );
        assert_eq!(lines[2]["tool"], "actuator.stop_all");
        assert_eq!(lines[2]["executed"], true);
        assert_eq!(lines[2]["functions"], json!([1033]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_records_command_and_guided_flat_fields() {
        let t = Mock::new();
        let dir = tmpdir();
        let c = mk_audit(&t, &dir);
        let cmd = json!({"command": 400, "param1": 1});
        let (_b, ctok) = confirm(&c, "command.send", &cmd);
        let r = crate::call(&c, "command.send", &with_token(&cmd, &ctok));
        assert!(!r.is_error, "{}", r.text);
        let g = json!({"lat": 47.1, "lon": 8.5, "alt_m": 10.0});
        let (_b, gtok) = confirm(&c, "guided.goto", &g);
        let r = crate::call(&c, "guided.goto", &with_token(&g, &gtok));
        assert!(!r.is_error, "{}", r.text);
        let raw = std::fs::read_to_string(dir.join("agent-audit.jsonl")).unwrap();
        let lines: Vec<Value> = raw
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0]["command"], 400);
        assert_eq!(
            lines[0]["params"],
            json!([1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0])
        );
        assert_eq!(lines[0]["executed"], false);
        assert_eq!(lines[1]["executed"], true);
        assert_eq!(lines[2]["lat"], 47.1);
        assert_eq!(lines[2]["lon"], 8.5);
        assert_eq!(lines[2]["alt_m"], 10.0);
        assert_eq!(lines[2]["executed"], false);
        assert_eq!(lines[3]["executed"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
