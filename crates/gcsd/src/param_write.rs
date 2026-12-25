//! 参数写入（阶段 2）：校验 → 发 `PARAM_SET` → 等 `PARAM_VALUE` 回执 → 广播结果。
//!
//! 三条铁律（PITFALLS A3）：
//!
//! 1. **串行**：一次只有一个 pending。参数协议是逐条请求-应答，并发写会互相盖掉。
//! 2. **必须等回执**：`PARAM_SET` 发出去不等于写成功。飞控丢了或拒绝都会让界面与实机不一致。
//! 3. **超时重传有限**：3 秒超时、最多 3 次重传，之后判失败并广播，不无限重试。

use std::sync::Arc;
use std::time::{Duration, Instant};

use mav_core::MavMessage;
use mav_core::mavlink::dialects::all::*;
use params::ParamIndex;
use server::hub::Hub;
use tokio::sync::Mutex;
use tracing::{info, warn};

/// 单次写入的超时。SITL 通常 <50 ms 回执；真机数传 1~2 秒。
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
/// 最多重传次数（不含首次发送）。
const MAX_RETRIES: u8 = 3;

struct Pending {
    id: u64,
    name: String,
    value: Option<f64>,
    px4_int32: bool,
    sent_at: Instant,
    retries: u8,
}

pub struct ParamWriter {
    inner: Mutex<Option<Pending>>,
    /// 往 MAVLink 会话里发帧
    out: tokio::sync::mpsc::Sender<MavMessage>,
    hub: Arc<Hub>,
    /// 目标 sysid（从飞控 HEARTBEAT 得来；未知时用 1）
    sysid: std::sync::atomic::AtomicU8,
}

impl ParamWriter {
    pub fn new(out: tokio::sync::mpsc::Sender<MavMessage>, hub: Arc<Hub>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(None),
            out,
            hub,
            sysid: std::sync::atomic::AtomicU8::new(1),
        })
    }

    pub fn set_sysid(&self, sysid: u8) {
        self.sysid
            .store(sysid, std::sync::atomic::Ordering::Relaxed);
    }

    /// 写入前校验。**只校验 pdef 能证明的东西**（PITFALLS D4）：
    /// 没有元数据的参数不做范围校验，只要求"是有限数"。
    ///
    /// ## pdef 里查不到时**不阻止**
    ///
    /// 第一版是 `let Some(meta) = index.get(name) else { return Err("未知参数") }`。
    /// 接 PX4 后这条直接让写参数整个不可用：
    /// ```text
    /// ack: {status: failed, error: "未知参数 MPC_XY_P"}
    /// ```
    /// 但**读是好的**（能读到 0.7），因为读不查 pdef。
    /// 原因是 `data/apm.pdef.xml` 是 ArduPilot 的参数定义，PX4 的参数一个都不在里面。
    ///
    /// **飞控才是权威**：它不认识这个参数会自己拒绝（PARAM_VALUE 回不来 /
    /// COMMAND_ACK 报错），我们没必要替它拒绝。而 pdef 只在**有**元数据时才用来
    /// 做范围与枚举校验——那部分保留。
    fn validate_name(name: &str) -> Result<(), String> {
        if name.is_empty() || name.len() > 16 || !name.is_ascii() || name.contains('\0') {
            return Err(i18n::tr!("be.gcsd.param_write.invalid_name"));
        }
        Ok(())
    }

    pub fn validate(index: &ParamIndex, name: &str, value: f64) -> Result<(), String> {
        Self::validate_name(name)?;
        if !value.is_finite() || !(value as f32).is_finite() {
            return Err(i18n::tr!("be.gcsd.param_write.value_not_finite"));
        }
        let Some(meta) = index.get(name) else {
            // pdef 里没有这个参数：不做额外校验，交给飞控判断
            return Ok(());
        };
        if meta.bitmask.is_empty()
            && !meta.values.is_empty()
            && !meta
                .values
                .iter()
                .any(|(v, _)| *v == value || (*v as f32) as f64 == value)
        {
            return Err(i18n::tr!(
                "be.gcsd.param_write.value_not_allowed",
                "name" => name,
                "value" => value,
                "allowed" => format!(
                    "{:?}",
                    meta.values.iter().map(|(v, _)| *v).collect::<Vec<_>>()
                )
            ));
        }
        if let Some(range) = &meta.range {
            if !range.contains(value) {
                return Err(i18n::tr!(
                    "be.gcsd.param_write.value_out_of_range",
                    "name" => name,
                    "value" => value,
                    "min" => range.min,
                    "max" => range.max
                ));
            }
        }
        Ok(())
    }

    async fn send_request(&self, name: &str, value: Option<f64>, px4_int32: bool) {
        let Some(value) = value else {
            let read = PARAM_REQUEST_READ_DATA {
                target_system: self.sysid.load(std::sync::atomic::Ordering::Relaxed),
                target_component: 0,
                param_index: -1,
                param_id: name.into(),
            };
            let _ = self.out.send(MavMessage::PARAM_REQUEST_READ(read)).await;
            return;
        };
        // 恰好 16 字节的名称占满字段，不需要终止符。
        let mut data = PARAM_SET_DATA {
            param_id: name.into(),
            param_value: value as f32,
            param_type: MavParamType::MAV_PARAM_TYPE_REAL32,
            target_system: self.sysid.load(std::sync::atomic::Ordering::Relaxed),
            target_component: 0, // 0 = 所有组件
        };
        if px4_int32 {
            data.param_type = MavParamType::MAV_PARAM_TYPE_INT32;
            data.param_value = f32::from_bits(value as i32 as u32);
        }
        let _ = self.out.send(MavMessage::PARAM_SET(data)).await;
    }

    /// 处理一条写入请求。返回 false 表示被校验拒绝（已经广播过失败）。
    pub async fn submit(
        &self,
        index: &ParamIndex,
        id: u64,
        name: String,
        value: Option<f64>,
        px4_int32: bool,
    ) -> bool {
        if let Err(e) = if let Some(value) = value {
            Self::validate(index, &name, value)
        } else {
            Self::validate_name(&name)
        } {
            warn!(id, name = %name, error = %e, "parameter write rejected by validation");
            self.ack_failed(id, &name, value, &e);
            return false;
        }
        if px4_int32
            && value.is_some_and(|value| {
                value.fract() != 0.0 || !(-2147483648.0..2147483648.0).contains(&value)
            })
        {
            self.ack_failed(
                id,
                &name,
                value,
                &i18n::tr!("be.gcsd.param_write.px4_int32_required"),
            );
            return false;
        }

        {
            let mut g = self.inner.lock().await;
            // 先取出名字再释放锁（否则 borrow 会跨过 drop）
            let busy_with = g.as_ref().map(|p| p.name.clone());
            if let Some(prev) = busy_with {
                drop(g);
                let msg = i18n::tr!("be.gcsd.param_write.previous_write_pending", "name" => prev);
                self.ack_failed(id, &name, value, &msg);
                return false;
            }
            *g = Some(Pending {
                id,
                name: name.clone(),
                value,
                px4_int32,
                sent_at: Instant::now(),
                retries: 0,
            });
        }

        self.broadcast(id, server::param_write::status::PENDING, &name, value, None);
        self.send_request(&name, value, px4_int32).await;
        true
    }

    /// 收到 `PARAM_VALUE`。名字匹配 pending 才算回执（飞控会周期性重发所有参数）。
    pub async fn on_value(&self, name: &str, value: f64) {
        let done = {
            let mut g = self.inner.lock().await;
            match g.as_ref() {
                Some(p) if p.name == name => {
                    let p = g.take().expect("just matched");
                    Some(p)
                }
                _ => None,
            }
        };
        if let Some(p) = done {
            info!(id = p.id, name = %p.name, got = value, want = ?p.value, "parameter write acknowledgement");
            let expected = p.value.map(|wanted| {
                if p.px4_int32 {
                    wanted
                } else {
                    f64::from(wanted as f32)
                }
            });
            let mismatch = expected.filter(|wanted| *wanted != value).map(|wanted| {
                i18n::tr!(
                    "be.gcsd.param_write.readback_mismatch",
                    "wanted" => wanted,
                    "value" => value
                )
            });
            let status = if mismatch.is_some() {
                "mismatch"
            } else if p.value.is_none() {
                "read"
            } else {
                server::param_write::status::DONE
            };
            let reply = if p.px4_int32 {
                value
            } else {
                server::params_ws::short_f32(value as f32)
            };
            self.broadcast(p.id, status, &p.name, Some(reply), mismatch.as_deref());
        }
    }

    /// 每秒（或每 100 ms）调用：超时重传。
    pub async fn tick(&self) {
        let action = {
            let mut g = self.inner.lock().await;
            match g.as_mut() {
                Some(p) if p.sent_at.elapsed() >= WRITE_TIMEOUT => {
                    if p.retries >= MAX_RETRIES {
                        let p = g.take().expect("timed out");
                        Some(Err(p))
                    } else {
                        p.retries += 1;
                        p.sent_at = Instant::now();
                        Some(Ok((p.name.clone(), p.value, p.retries, p.px4_int32)))
                    }
                }
                _ => None,
            }
        };
        match action {
            Some(Ok((name, value, retries, px4_int32))) => {
                warn!(name = %name, retries, "write timed out, retrying");
                self.send_request(&name, value, px4_int32).await;
            }
            Some(Err(p)) => {
                warn!(id = p.id, name = %p.name, "write timed out, giving up");
                let msg = i18n::tr!("be.gcsd.param_write.ack_timeout_unknown");
                self.broadcast(p.id, "timeout", &p.name, None, Some(&msg));
            }
            None => {}
        }
    }

    fn ack_failed(&self, id: u64, name: &str, value: Option<f64>, error: &str) {
        self.broadcast(
            id,
            server::param_write::status::FAILED,
            name,
            value,
            Some(error),
        );
    }

    fn broadcast(
        &self,
        id: u64,
        status: &str,
        name: &str,
        value: Option<f64>,
        error: Option<&str>,
    ) {
        let mut frame = serde_json::json!({
            "type": "params.ack",
            "id": id,
            "status": status,
            "name": name,
            "value": value,
        });
        if let Some(e) = error {
            frame["error"] = serde_json::Value::String(e.to_string());
        }
        self.hub.broadcast_control(frame.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> ParamIndex {
        params::parse_pdef_str(
            r#"<paramfile><vehicles><parameters name="T">
                 <param name="T:WITH_RANGE" humanName="r"><field name="Range">0 10</field></param>
                 <param name="T:WITH_VALUES" humanName="v"><values><value code="1">a</value><value code="3">b</value></values></param>
                 <param name="T:BARE" humanName="b"/>
               </parameters></vehicles></paramfile>"#,
        )
        .expect("parse test pdef")
    }

    #[test]
    fn rejects_non_finite() {
        let idx = index();
        assert!(ParamWriter::validate(&idx, "WITH_RANGE", f64::NAN).is_err());
    }

    #[tokio::test]
    async fn sends_all_sixteen_bytes_of_px4_parameter_name() {
        let (out, mut incoming) = tokio::sync::mpsc::channel(4);
        let writer = ParamWriter::new(out, Hub::new(8));
        let name = "BAT_AVRG_CURRENT";
        assert!(
            writer
                .submit(&index(), 1, name.into(), Some(15.0), false)
                .await
        );
        let Some(MavMessage::PARAM_SET(frame)) = incoming.recv().await else {
            panic!("expected PARAM_SET");
        };
        assert_eq!(&frame.param_id[..], name.as_bytes());
        writer.on_value(name, 15.0).await;
        assert!(
            writer
                .submit(
                    &index(),
                    3,
                    "SDLOG_PROFILE".into(),
                    Some(16_777_217.0),
                    true
                )
                .await
        );
        let Some(MavMessage::PARAM_SET(mask)) = incoming.recv().await else {
            panic!("expected integer PARAM_SET");
        };
        assert_eq!(mask.param_type, MavParamType::MAV_PARAM_TYPE_INT32);
        assert_eq!(mask.param_value.to_bits(), 16_777_217);
        writer.on_value("SDLOG_PROFILE", 16_777_217.0).await;
        assert!(
            writer
                .submit(&index(), 4, "SDLOG_PROFILE".into(), None, true)
                .await
        );
        let Some(MavMessage::PARAM_REQUEST_READ(read)) = incoming.recv().await else {
            panic!("expected single parameter read");
        };
        assert_eq!(read.param_index, -1);
        assert_eq!(read.param_id.to_str().unwrap(), "SDLOG_PROFILE");
        assert!(
            !writer
                .submit(&index(), 2, "BAT_AVRG_CURRENT_X".into(), Some(15.0), false)
                .await
        );
    }

    #[tokio::test]
    async fn reports_readback_mismatch_and_timeout_separately() {
        let hub = Hub::new(8);
        let mut replies = hub.subscribe_control();
        let (out, _incoming) = tokio::sync::mpsc::channel(4);
        let writer = ParamWriter::new(out, hub);
        let idx = index();
        assert!(
            writer
                .submit(&idx, 1, "WITH_RANGE".into(), Some(5.0), false)
                .await
        );
        replies.recv().await.unwrap();
        writer.on_value("WITH_RANGE", 4.0).await;
        let mismatch: serde_json::Value =
            serde_json::from_str(&replies.recv().await.unwrap()).unwrap();
        assert_eq!(mismatch["status"], "mismatch");
        assert_eq!(mismatch["value"], 4.0);
        assert!(
            writer
                .submit(&idx, 2, "WITH_RANGE".into(), None, false)
                .await
        );
        replies.recv().await.unwrap();
        {
            let mut inner = writer.inner.lock().await;
            let pending = inner.as_mut().unwrap();
            pending.sent_at -= WRITE_TIMEOUT;
            pending.retries = MAX_RETRIES;
        }
        writer.tick().await;
        let timeout: serde_json::Value =
            serde_json::from_str(&replies.recv().await.unwrap()).unwrap();
        assert_eq!(timeout["status"], "timeout");
        assert!(timeout["value"].is_null());
    }

    ///
    /// **pdef 里没有的参数不再被拒**（真机撞出来的行为变更）。
    ///
    /// 原因：`data/apm.pdef.xml` 是 ArduPilot 的参数定义，**PX4 的参数一个都不在里面**；
    /// 原来这里返回 `未知参数`，接 PX4 后写参数整个不可用（读却是好的，因为读不查 pdef）。
    ///
    /// 现在的约定：**飞控才是权威**——它不认识会自己拒绝；
    /// pdef 只在**有**元数据时用于范围/枚举校验。
    #[test]
    fn allows_param_not_in_pdef() {
        let idx = index();
        assert!(
            ParamWriter::validate(&idx, "MPC_XY_P", 0.71).is_ok(),
            "a PX4 parameter absent from the pdef should pass through to the flight controller"
        );
    }

    #[test]
    fn enforces_range_when_present() {
        let idx = index();
        assert!(
            ParamWriter::validate(&idx, "WITH_RANGE", 10.0).is_ok(),
            "a value inside the range should pass"
        );
        assert!(ParamWriter::validate(&idx, "WITH_RANGE", 10.1).is_err());
    }

    #[test]
    fn enforces_enum_when_present() {
        let idx = index();
        assert!(ParamWriter::validate(&idx, "WITH_VALUES", 1.0).is_ok());
        assert!(
            ParamWriter::validate(&idx, "WITH_VALUES", 2.0).is_err(),
            "a value outside the enum should be rejected"
        );
    }

    #[test]
    fn bare_param_only_checks_finite() {
        let idx = index();
        // PITFALLS D4：没有元数据的参数不做范围校验
        assert!(ParamWriter::validate(&idx, "BARE", 12345.0).is_ok());
    }
}
