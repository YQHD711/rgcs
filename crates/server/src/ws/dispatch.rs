//! `/ws` 入站控制帧的唯一分发表：坏 JSON 静默、`params.*` 前置、全局鉴权闸门、
//! 以及 96 个 `type` → 域 handler 的路由（原 `client_loop` 的 L1243–L1425 + L1425–L2905）。
//!
//! 顺序即行为：`params.*` 在鉴权闸门之前（其内部自带未鉴权回复，文案与其它帧不同）；
//! 其余帧必须先过闸门（`auth` / `ping` 例外），再进各域 handler。各域 handler 均假定
//! 已经鉴权（`params` 除外）——`serial.list`/`escserial.list` 注释里“不要求 authed”
//! 在原实现中实际也被闸门拦下，这里保持实际行为。

use axum::extract::ws::WebSocket;
use serde_json::Value;
use tracing::debug;

use super::session::{ClientSession, Closed, send_str};
use super::{control, files, logtools, mission, params, peripherals, plan, raw, replay, system};

/// 解析一条客户端文本消息；坏 JSON 静默忽略（原 L1243–L1246）。
pub(super) async fn handle_text(
    sess: &mut ClientSession,
    socket: &mut WebSocket,
    txt: &str,
) -> Result<(), Closed> {
    let Ok(v) = serde_json::from_str::<Value>(txt) else {
        return Ok(());
    };
    handle_value(sess, socket, &v).await
}

/// 已解析 JSON 的分发入口（单独拆出便于后续无 socket 单测）。
pub(super) async fn handle_value(
    sess: &mut ClientSession,
    socket: &mut WebSocket,
    v: &Value,
) -> Result<(), Closed> {
    let ty = v.get("type").and_then(|x| x.as_str()).unwrap_or("");

    // ---- 界面语言同步（D-032）：前端 `lang.set {locale}` 更新本连接的 locale；
    // 后续帧里的后端文案（分析结果/错误消息等）按该语言渲染。鉴权前也接受（只影响文案语言）。
    if ty == "lang.set" {
        let tag = v
            .get("locale")
            .or_else(|| v.get("lang"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let loc = i18n::Locale::from_tag(tag);
        sess.locale = loc;
        // 进程级回退：没有每请求上下文的 gcsd 后台任务（如机载日志下载）也按最近界面语言输出文案。
        i18n::set_global(loc);
        let ack = serde_json::json!({"type":"lang.set","locale":loc.tag()});
        send_str(socket, &ack.to_string()).await?;
        return Ok(());
    }

    // ---- 参数控制帧（proto/params.md，全走 JSON，不进二进制数据面）----
    // 不在这里静默 continue：未鉴权的情况由 params::handle 统一回 auth_failed
    // （否则前端只看到"发了没反应"）。
    if ty.starts_with("params.") {
        return params::handle(sess, socket, v).await;
    }

    // 未鉴权的请求一律明确回 auth_failed，而不是静默忽略。
    // 静默忽略会让前端"发了没反应"，用户分不清是缺 token、版本不匹配、
    // 还是服务端卡住了 —— 这与前面几处"看起来正常其实没做事"是同一类问题。
    if !sess.authed && ty != "auth" && ty != "ping" {
        let out = crate::frames::Frame::Error {
            code: "auth_failed",
            message: Some(
                "需要先发送 auth 帧（{\"type\":\"auth\",\"token\":\"...\"}）".to_string(),
            ),
        };
        send_str(socket, &out.to_text()).await?;
        return Ok(());
    }

    match ty {
        // ---- 连接 / 系统 ----
        "auth" | "ping" | "link.connect" | "link.disconnect" | "link.status" | "signing.get"
        | "signing.verify" | "gnss.get" | "bt.scan" | "serial.list" | "snapshot" => {
            system::handle(sess, socket, v).await
        }

        // ---- 原始消息 ----
        "raw.subscribe" | "raw.unsubscribe" => raw::handle(sess, socket, v).await,

        // ---- 回放时间轴 ----
        "replay.info" | "replay.play" | "replay.pause" | "replay.seek" | "replay.rate" => {
            replay::handle(sess, socket, v).await
        }

        // ---- 飞行控制（安全边界）----
        "manual.control" | "actuator.test" | "guided.goto" | "command.send" => {
            control::handle(sess, socket, v).await
        }

        // ---- 外设 / 旁路 ----
        "osd.get" | "osd.set" | "osd.meta" | "osd.read" | "osd.write" | "console.exec"
        | "console.clear" | "escserial.list" | "escserial.open" | "escserial.close"
        | "escserial.get" | "escserial.request" | "passthrough.get" | "passthrough.open"
        | "passthrough.close" | "passthrough.clear" | "passthrough.send" | "blheli.get"
        | "blheli.open" | "blheli.close" | "blheli.request" | "blheli.px4.get"
        | "blheli.px4.open" | "blheli.px4.close" | "blheli.px4.request" | "ros.configure"
        | "ros.disconnect" | "ros.subscribe" | "ros.get" | "video.configure" | "video.get"
        | "nmea.configure" | "nmea.get" | "tracker.configure" | "tracker.get" => {
            peripherals::handle(sess, socket, v).await
        }

        // ---- 任务纯计算 ----
        "mission.stats"
        | "mission.transform"
        | "mission.follow_terrain"
        | "mission.templates"
        | "mission.template.apply"
        | "mission.export"
        | "mission.import" => mission::handle(sess, socket, v).await,

        // ---- 任务传输 / 集结点 / 围栏 / 机载日志 ----
        "mission.download"
        | "mission.current"
        | "mission.upload"
        | "rally.get"
        | "rally.upload"
        | "rally.clear"
        | "fence.polygon.get"
        | "fence.polygon.set"
        | "fence.polygon.clear"
        | "log.remote.list"
        | "log.remote.download"
        | "log.remote.cancel"
        | "log.remote.erase" => plan::handle(sess, socket, v).await,

        // ---- 文件 / 日志重命名 ----
        "log.rename" | "files.list" | "files.delete" | "files.clean" | "files.rename" => {
            files::handle(sess, socket, v).await
        }

        // ---- 日志分析（两套 cfg 实现都在 logtools::handle 内）----
        "log.list" | "log.delete" | "log.clean" | "log.open" | "log.series" | "log.measure"
        | "log.track" | "log.params" | "log.close" | "log.analysis" | "log.analyze"
        | "log.analyze.cancel" | "log.qgc.list" | "log.qgc.open" => {
            logtools::handle(sess, socket, v).await
        }

        other => {
            debug!(kind = other, "忽略未知控制帧");
            Ok(())
        }
    }
}
