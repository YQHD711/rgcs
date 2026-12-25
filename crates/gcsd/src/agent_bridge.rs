//! 把 server 的 Hub 接成 agent::Backend。
//!
//! ## 为什么要缓存
//!
//! agent::Backend 是**同步** trait（工具调用是普通函数，不是 async），
//! 而 Hub 的快照与解锁状态是 async（要拿 tokio Mutex）。在 async 上下文里
//! block_on 会直接死锁，所以这里起一个 100 ms 的后台任务把快照刷新进
//! 普通 Mutex，工具侧只读缓存。
//!
//! 100 ms 的依据：遥测帧本来就是 10 Hz 推的，比这更快的快照没有意义，
//! 而工具是给人提问用的，延迟 100 ms 无感。
//!
//! ## 缓存里**没有**解锁状态
//!
//! 解锁状态是危险动作的判据（电机测试必须在未解锁时、校准/重启不能在解锁时），
//! 它不能有 100 ms 的陈旧窗口 —— 用户刚推油门解锁，模型恰好发出 `actuator.test`，
//! 电机就带着桨转起来。所以它走 Hub 的无锁实时镜像 `armed_now()`，不进缓存。

use agent::Backend;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tuning::Firmware;

struct Cache {
    snap: Mutex<Value>,
    link: Mutex<Value>,
}

pub struct HubBackend {
    hub: Arc<server::hub::Hub>,
    params: Option<params::ParamsHandle>,
    log_dir: PathBuf,
    cache: Arc<Cache>,
}

impl Backend for HubBackend {
    fn snapshot(&self) -> Value {
        self.cache
            .snap
            .lock()
            .map(|v| v.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    fn params(&self) -> Vec<(String, f64)> {
        match &self.params {
            None => Vec::new(),
            Some(h) => h
                .snapshot_values()
                .into_iter()
                .map(|p| (p.name, p.value))
                .collect(),
        }
    }

    /// 从参数名反推固件家族：两家的角速度环 P 参数名互斥。
    fn firmware(&self) -> Firmware {
        let names: Vec<String> = match &self.params {
            None => Vec::new(),
            Some(h) => h.snapshot_values().into_iter().map(|p| p.name).collect(),
        };
        if names.iter().any(|n| n == "ATC_ANG_RLL_P") {
            Firmware::ArduPilot
        } else if names.iter().any(|n| n == "MC_ROLL_P") {
            Firmware::Px4
        } else {
            Firmware::ArduPilot
        }
    }

    fn link_status(&self) -> Value {
        self.cache
            .link
            .lock()
            .map(|v| v.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    /// 白名单与串行约束全在 Hub（command_cmd::ALLOWED）里，这里只转发。
    fn submit_command(&self, command: u16, params: [f32; 7]) -> Result<u64, String> {
        self.hub.submit_command(command, params)
    }

    /// 危险动作的判据：读 Hub 的**实时**无锁镜像，不读缓存（理由见模块文档）。
    fn armed(&self) -> bool {
        self.hub.armed_now()
    }

    fn log_dir(&self) -> PathBuf {
        self.log_dir.clone()
    }

    /// 写参数：Hub 里有串行队列（一次一条在途），这里只转发。
    fn set_param(&self, name: &str, value: f32) -> Result<u64, String> {
        self.hub
            .submit_param_write(name.to_string(), Some(f64::from(value)))
    }

    fn param_meta(&self, name: &str) -> Option<Value> {
        let idx = self.params.as_ref()?.snapshot_meta();
        idx.get(name).map(meta_json)
    }

    fn param_search_meta(&self, q: &str, limit: usize) -> Vec<Value> {
        let Some(idx) = self.params.as_ref().map(|h| h.snapshot_meta()) else {
            return Vec::new();
        };
        idx.search(q, limit).into_iter().map(meta_json).collect()
    }

    fn connect_link(&self, source: &str) -> Result<(), String> {
        self.hub
            .switch_link(source.to_string())
            .map_err(|e| e.to_string())
    }

    fn disconnect_link(&self) -> Result<(), String> {
        self.hub.disconnect_link().map_err(|e| e.to_string())
    }

    fn guided_goto(&self, lat: f64, lon: f64, alt_m: f32) -> Result<u64, String> {
        // 模式校验在 Hub 里（guided_cmd 判定哪些模式接受位置目标）：
        // 非 GUIDED 下飞控会静默忽略，这里不能假装成功。
        self.hub
            .submit_guided(server::guided_cmd::GotoTarget {
                lat_deg: lat,
                lon_deg: lon,
                alt_m,
            })
            .map(|_| 0u64)
    }

    fn actuator(&self, function: f32, value: f32, timeout_s: f32) -> Result<(), String> {
        self.hub
            .submit_actuator(server::actuator_cmd::ActuatorTest {
                function,
                value,
                timeout_s,
            })
    }

    /// P0.1：参数状态。字段含义与默认实现一致，但这里用真实的
    /// stage/received/total/last_values_at_ms/link 判断 live/meta-only/stale。
    fn param_state(&self) -> Value {
        let link = self.link_status();
        let Some(h) = &self.params else {
            return json!({
                "available": false,
                "source": "meta-only",
                "stage": "idle",
                "received": 0,
                "total": 0,
                "values_count": 0,
                "meta_count": 0,
                "last_updated": null,
                "last_updated_age_s": null,
                "complete": false,
                "fetching": false,
                "requires_all": false,
                "fetch_seq": 0,
                "link": link,
                "note": i18n::tr!("be.gcsd.agent_bridge.params_unavailable_note"),
            });
        };
        let p = h.progress();
        let values_count = h.snapshot_values().len();
        let meta_count = h.meta_len();
        let last_ms = h.last_values_at_ms();
        let stage = p.stage_str();
        let complete = p.received > 0 && p.total > 0 && p.received >= p.total && stage == "done";
        // 链路是否在线：`link` 是 100 ms 缓存（这里只做信息展示/参数可信度判断，
        // 危险动作的 armed 判定仍走实时镜像）。断链后缓存会在 ≤100 ms 内变成
        // disconnected/idle；`h.link_down()` 是 pump 退出时立刻置位的同步标记，
        // 两者任一表明不在线都不能把旧值报成 live。
        let link_connected = link.get("phase").and_then(|x| x.as_str()) == Some("connected");
        let link_ok = link_connected && !h.link_down();
        // 来源可信度：没有值 → meta-only；有值但未「本轮完整拉完」→ stale（可能是上一次链路/未完成拉取）；
        // 只有 received>0 && total>0 && received>=total && stage==done **且链路在线** 才是 live。
        // 断链后 stage 会停在上一次的 done（pump 退出不再 set_progress），光看进度会把
        // 上一次链路的值误报成 live —— 必须同时要求 link 在线且未被 mark_link_down。
        let source = if values_count == 0 {
            "meta-only"
        } else if complete && link_ok {
            "live"
        } else {
            "stale"
        };
        let now = now_ms();
        let last_updated = if last_ms > 0 {
            json!(last_ms)
        } else {
            Value::Null
        };
        let last_updated_age_s = if last_ms > 0 {
            let secs = now.saturating_sub(last_ms) as f64 / 1000.0;
            json!((secs * 10.0).round() / 10.0)
        } else {
            Value::Null
        };
        json!({
            "available": true,
            "source": source,
            "stage": stage,
            "received": p.received,
            "total": p.total,
            "values_count": values_count,
            "meta_count": meta_count,
            "last_updated": last_updated,
            "last_updated_age_s": last_updated_age_s,
            "complete": complete,
            "fetching": h.fetching(),
            "requires_all": h.requires_all(),
            "fetch_seq": h.fetch_requests(),
            "link": link,
        })
    }

    /// P0.1：只发 PARAM_REQUEST_LIST（params handle 的 fetch 请求位），不写飞控。
    fn request_params(&self) -> Result<(), String> {
        match &self.params {
            Some(h) => {
                h.request_all();
                Ok(())
            }
            None => Err(i18n::tr!("be.gcsd.agent_bridge.params_unavailable")),
        }
    }

    /// P0.2 安全动作：紧急停止活动执行器测试（无需令牌、不要求未解锁）。
    fn actuator_stop_all(&self) -> Result<Value, String> {
        self.hub.stop_all_actuators()
    }

    /// P0.2 安全动作：请求取消等待 ACK/排队命令/guided 续发。
    fn cancel_command(&self) -> Result<Value, String> {
        if !self.hub.cancel_supported() {
            return Err(i18n::tr!("be.gcsd.agent_bridge.cancel_not_supported"));
        }
        let epoch = self.hub.request_cancel_command();
        Ok(json!({ "cancel_epoch": epoch }))
    }
}

/// 当前 epoch 毫秒（参数状态 last_updated 用）。
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// ParamMeta -> JSON。只挑对模型有用、且不会让它误读的字段：
/// 位掩码与枚举一起给，否则「EK3_ENABLE=5」这种值它没法解释。
fn meta_json(m: &params::ParamMeta) -> Value {
    let range = m.range.map(|r| json!({"min": r.min, "max": r.max}));
    json!({
        "name": m.name,
        "human": m.human_name,
        "doc": m.documentation,
        "unit": m.units,
        "range": range,
        "increment": m.increment,
        "bitmask": m.bitmask.iter().map(|(b, t)| json!({"bit": b, "text": t})).collect::<Vec<_>>(),
        "values": m.values.iter().map(|(v, t)| json!({"v": v, "text": t})).collect::<Vec<_>>(),
    })
}

/// 造一个 agent::Ctx 并启动缓存刷新任务。
///
/// 返回 `(ctx, 缓存刷新任务的 JoinHandle)`：调用方（`gcsd::run`）必须保存这个
/// 句柄并在关停时取消/await —— 缓存任务持 `Arc<Hub>` 与 `Arc<Cache>`，不取消
/// 就永远不会退出（并发快照刷新会一直跑在已结束的 run 之上）。
pub fn make(
    hub: Arc<server::hub::Hub>,
    params: Option<params::ParamsHandle>,
    log_dir: PathBuf,
    data_dir: &std::path::Path,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> (Arc<agent::Ctx>, tokio::task::JoinHandle<()>) {
    let cache = Arc::new(Cache {
        snap: Mutex::new(json!({"link": {"phase": "starting"}})),
        link: Mutex::new(json!({"phase": "starting"})),
    });

    let cache_task = {
        let (hub, cache) = (hub.clone(), cache.clone());
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_millis(100));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                if *shutdown_rx.borrow() {
                    break;
                }
                tokio::select! {
                    biased;
                    // 关停广播：立刻退出，不再刷新（下一次 borrow 检查兜底）。
                    _ = shutdown_rx.changed() => break,
                    _ = tick.tick() => {}
                }
                let snap = hub.snapshot_json().await;
                let link = snap.get("link").cloned().unwrap_or(Value::Null);
                if let Ok(mut g) = cache.snap.lock() {
                    *g = snap;
                }
                if let Ok(mut g) = cache.link.lock() {
                    *g = link;
                }
            }
        })
    };

    let backend = Arc::new(HubBackend {
        hub,
        params,
        log_dir,
        cache,
    });

    (
        Arc::new(agent::Ctx {
            backend,
            // allow_dangerous 默认 false。注意：P0.2 起即使设置面板切到 full，
            // guided.goto / actuator.test / command.send 也始终要求 confirm_token（见 tools.rs）。
            policy: Arc::new(agent::policy::Policy::default()),
            audit: Arc::new(agent::audit::Audit::new(data_dir)),
        }),
        cache_task,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use params::{IncomingParam, ParamStage, ParamType, ParamsHandle, ParamsProgress};

    fn backend_with(params: Option<ParamsHandle>) -> HubBackend {
        HubBackend {
            hub: server::hub::Hub::new(8),
            params,
            log_dir: std::env::temp_dir(),
            cache: Arc::new(Cache {
                snap: Mutex::new(json!({})),
                link: Mutex::new(json!({"phase": "connected"})),
            }),
        }
    }

    fn handle() -> ParamsHandle {
        let pdef = r#"<?xml version="1.0"?>
<paramfile><vehicles><parameters name="ArduCopter">
<param humanName="A" name="ArduCopter:A" documentation="d" user="Standard"><field name="Range">0 5</field></param>
</parameters></vehicles></paramfile>"#;
        let idx = params::parse_pdef_str(pdef).expect("synthetic pdef");
        ParamsHandle::new(Arc::new(idx))
    }

    fn publish(h: &ParamsHandle, name: &str, value: f32) {
        h.publish(IncomingParam {
            name: name.to_string(),
            value,
            param_type: ParamType::Real32,
            index: 0,
            count: 1,
        });
    }

    #[test]
    fn param_state_distinguishes_meta_only_live_and_stale() {
        let b = backend_with(None);
        let st = b.param_state();
        assert_eq!(st["available"], false);
        assert_eq!(st["source"], "meta-only");
        assert_eq!(st["last_updated"], Value::Null);
        assert!(
            st["note"].is_string(),
            "a missing handle should state the reason"
        );
        assert!(
            b.request_params().is_err(),
            "request_params must error without a handle"
        );

        let h = handle();
        let b = backend_with(Some(h.clone()));
        // 只有元数据、没有值 → meta-only
        let st = b.param_state();
        assert_eq!(st["available"], true);
        assert_eq!(st["source"], "meta-only");
        assert_eq!(st["stage"], "idle");
        assert_eq!(st["values_count"], 0);
        assert_eq!(st["complete"], false);
        assert_eq!(st["last_updated"], Value::Null);
        assert_eq!(st["last_updated_age_s"], Value::Null);
        assert_eq!(st["meta_count"], 1);
        assert_eq!(st["link"]["phase"], "connected");

        // 有值 + 本轮收到 1/1 且 stage=done → live
        publish(&h, "A", 1.5);
        h.set_progress(ParamsProgress {
            received: 1,
            total: 1,
            stage: ParamStage::Done,
        });
        let st = b.param_state();
        assert_eq!(st["source"], "live");
        assert_eq!(st["complete"], true);
        assert_eq!(st["stage"], "done");
        assert_eq!(st["received"], 1);
        assert_eq!(st["total"], 1);
        assert_eq!(st["values_count"], 1);
        assert!(st["last_updated"].as_u64().unwrap() > 0);
        assert!(st["last_updated_age_s"].as_f64().unwrap() >= 0.0);
        assert_eq!(st["fetching"], false);
        assert_eq!(st["requires_all"], false);

        // 重连：进度归零但旧值保留 → stale，且 last_updated 保留旧时间
        let last = h.last_values_at_ms();
        h.reset_for_new_link();
        let st = b.param_state();
        assert_eq!(st["source"], "stale");
        assert_eq!(st["complete"], false);
        assert_eq!(st["stage"], "idle");
        assert_eq!(st["values_count"], 1);
        assert_eq!(st["last_updated"].as_u64(), Some(last));

        // request_params 置 fetch 请求位（由 gcsd 循环消费）
        let before = h.fetch_requests();
        b.request_params().expect("should succeed with a handle");
        assert_eq!(h.fetch_requests(), before + 1);
        assert!(
            h.take_fetch_request(),
            "request_params should trigger one full fetch request"
        );
    }

    #[test]
    fn param_state_stale_when_values_present_but_fetch_not_done() {
        let h = handle();
        publish(&h, "A", 1.5);
        // 收到值但 total 还没到齐（stage=fetching）→ stale
        h.set_progress(ParamsProgress {
            received: 1,
            total: 3,
            stage: ParamStage::Listing,
        });
        let b = backend_with(Some(h));
        let st = b.param_state();
        assert_eq!(st["source"], "stale");
        assert_eq!(st["stage"], "fetching");
        assert_eq!(st["fetching"], true);
        assert_eq!(st["complete"], false);
        assert_eq!(st["requires_all"], true);
    }

    /// 断链后 stage 会停在上一次的 done：values>0、complete=true 也不能报 live；
    /// 链路缓存变为 disconnected 或 ParamsHandle::mark_link_down() 任一条件都要归 stale。
    #[test]
    fn param_state_not_live_when_link_disconnected_or_marked_down() {
        let h = handle();
        publish(&h, "A", 1.5);
        h.set_progress(ParamsProgress {
            received: 1,
            total: 1,
            stage: ParamStage::Done,
        });
        let b = backend_with(Some(h.clone()));
        assert_eq!(b.param_state()["source"], "live");

        // 链路缓存先变成 disconnected（hub 状态帧到达后 ≤100 ms），handle 还没 mark：
        // 进度仍是上一轮的 done，但不能再报 live。
        *b.cache.link.lock().unwrap() = json!({"phase": "disconnected"});
        let st = b.param_state();
        assert_eq!(
            st["source"], "stale",
            "must not report live when the link is not connected"
        );
        assert_eq!(
            st["complete"], true,
            "complete is a historical fact and may be retained"
        );
        assert_eq!(st["stage"], "done");
        assert_eq!(st["values_count"], 1);

        // 链路缓存恢复 connected（例如新链路正在 connecting/刚连上但 handle 还没 reset）：
        *b.cache.link.lock().unwrap() = json!({"phase": "connected"});
        assert_eq!(b.param_state()["source"], "live");

        // pump 退出时同步置位的 link_down 立即生效，不必等 100 ms 缓存刷新。
        h.mark_link_down();
        let st = b.param_state();
        assert_eq!(
            st["source"], "stale",
            "after mark_link_down it must not report live even if link still shows connected"
        );
        assert_eq!(st["link"]["phase"], "connected");

        // 新链路 reset 清 link_down，但进度已归零：仍旧 stale，直到本轮重新拉完。
        h.reset_for_new_link();
        assert!(!h.link_down());
        assert_eq!(b.param_state()["source"], "stale");
        publish(&h, "A", 1.5);
        h.set_progress(ParamsProgress {
            received: 1,
            total: 1,
            stage: ParamStage::Done,
        });
        assert_eq!(b.param_state()["source"], "live");
    }

    #[tokio::test]
    async fn stop_all_and_cancel_reflect_link_channels() {
        let b = backend_with(None);
        assert!(
            b.actuator_stop_all().is_err(),
            "must error without an actuator channel"
        );
        assert!(b.cancel_command().is_err(), "must error without a link");

        let (ctx, _crx) = tokio::sync::mpsc::channel::<server::command_cmd::CommandCmd>(4);
        b.hub.set_command(ctx);
        let v = b
            .cancel_command()
            .expect("should succeed with a command channel");
        assert_eq!(v["cancel_epoch"], 1);
        assert_eq!(b.hub.cancel_epoch(), 1);

        let (atx, mut arx) = tokio::sync::mpsc::channel::<server::actuator_cmd::ActuatorTest>(128);
        b.hub.set_actuator(atx);
        b.actuator(1033.0, 0.1, 2.0).expect("submit actuator test");
        let _ = arx.try_recv();
        let v = b
            .actuator_stop_all()
            .expect("should succeed with a channel");
        assert_eq!(v["status"], Value::Null);
        assert_eq!(v["functions"], json!([1033]));
        assert_eq!(v["sent"], 1);
        let frame = arx.try_recv().expect("should receive a stop frame");
        assert!(frame.value.is_nan());
        assert_eq!(frame.timeout_s, 0.0);
    }
}
