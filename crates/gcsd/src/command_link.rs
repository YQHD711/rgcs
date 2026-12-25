//! 通用命令发送（proto/command.md）：发 `COMMAND_LONG`，等 `COMMAND_ACK`。
//!
//! 与参数写入同样的约束：**串行**、**必须等回执**、**超时有限**。
//! 唯一不同的是 `IN_PROGRESS` 不能结束等待——校准类命令可能跑几十秒。

use std::sync::Arc;
use std::time::{Duration, Instant};

use mav_core::MavMessage;
use mav_core::mavlink::dialects::all::*;
use server::hub::Hub;
use tokio::sync::Mutex;
use tracing::{info, warn};

const ACK_TIMEOUT: Duration = Duration::from_secs(5);
/// MAV_RESULT_IN_PROGRESS：校准类命令会先回它，**不能当成结束**。
const RESULT_IN_PROGRESS: u8 = 5;

struct Pending {
    id: u64,
    command: u16,
    sent_at: Instant,
}

pub struct CommandSender {
    inner: Mutex<Option<Pending>>,
    out: tokio::sync::mpsc::Sender<MavMessage>,
    hub: Arc<Hub>,
    sysid: std::sync::atomic::AtomicU8,
    /// 已观察到的 Hub 取消序号。建链时初始化为当前值：建链之前发生的取消
    /// （上一条链路的）不该影响本链路新提交的命令。
    cancel_seen: std::sync::atomic::AtomicU64,
}

impl CommandSender {
    pub fn new(out: tokio::sync::mpsc::Sender<MavMessage>, hub: Arc<Hub>) -> Arc<Self> {
        let cancel_seen = hub.cancel_epoch();
        Arc::new(Self {
            inner: Mutex::new(None),
            out,
            hub,
            sysid: std::sync::atomic::AtomicU8::new(1),
            cancel_seen: std::sync::atomic::AtomicU64::new(cancel_seen),
        })
    }

    pub fn set_sysid(&self, id: u8) {
        self.sysid.store(id, std::sync::atomic::Ordering::Relaxed);
    }

    async fn send(&self, command: u16, params: &[f32; 7]) {
        let Some(cmd) = mav_cmd_of(command) else {
            // 没有映射就不发。发一条「别的命令」比不发危险得多。
            return;
        };
        let d = COMMAND_LONG_DATA {
            param1: params[0],
            param2: params[1],
            param3: params[2],
            param4: params[3],
            param5: params[4],
            param6: params[5],
            param7: params[6],
            command: cmd,
            target_system: self.sysid.load(std::sync::atomic::Ordering::Relaxed),
            target_component: 0,
            ..Default::default()
        };
        let _ = self.out.send(MavMessage::COMMAND_LONG(d)).await;
    }

    pub async fn submit(&self, id: u64, command: u16, params: [f32; 7]) {
        if mav_cmd_of(command).is_none() {
            self.fail(
                id,
                command,
                &i18n::tr!("be.gcsd.command_link.no_mav_cmd_mapping"),
            );
            return;
        }
        {
            let mut g = self.inner.lock().await;
            if let Some(p) = g.as_ref() {
                let busy = p.command;
                drop(g);
                self.fail(
                    id,
                    command,
                    &i18n::tr!(
                        "be.gcsd.command_link.previous_command_pending",
                        "command" => busy
                    ),
                );
                return;
            }
            *g = Some(Pending {
                id,
                command,
                sent_at: Instant::now(),
            });
        }
        info!(id, command, "sending COMMAND_LONG");
        self.send(command, &params).await;
    }

    /// 收到 `COMMAND_ACK`。`IN_PROGRESS` 继续等，其它结果收尾。
    pub async fn on_ack(&self, command: u16, result: u8) {
        if result == RESULT_IN_PROGRESS {
            info!(command, "command in progress (still waiting)");
            return;
        }
        let done = {
            let mut g = self.inner.lock().await;
            match g.as_ref() {
                Some(p) if p.command == command => g.take(),
                _ => None,
            }
        };
        if let Some(p) = done {
            info!(id = p.id, command, result, "command acknowledged");
            self.hub.broadcast_control(
                serde_json::json!({"type":"command.ack","id":p.id,"command":command,"result":result})
                    .to_string(),
            );
        }
    }

    /// 感知 Hub 的取消请求：若取消序号相比上次观察发生变化，取出正在等待 ACK 的
    /// pending 命令并广播 `command.error`（code=cancelled）。
    ///
    /// 返回 true 表示本次观察到了新的取消请求（gcsd 循环据此清空排队命令与 guided 续发）。
    /// 已发出的 `COMMAND_LONG` 无法撤回 —— 只是不再等它的 ACK；随后到达的 ACK 因
    /// pending 已空会被 `on_ack` 忽略（不会广播虚假的 command.ack）。
    pub async fn poll_cancel(&self) -> bool {
        let cur = self.hub.cancel_epoch();
        let prev = self
            .cancel_seen
            .swap(cur, std::sync::atomic::Ordering::SeqCst);
        if cur == prev {
            return false;
        }
        let done = {
            let mut g = self.inner.lock().await;
            g.take()
        };
        if let Some(p) = done {
            info!(
                id = p.id,
                command = p.command,
                "command wait cancelled by cancel_command (a COMMAND_LONG already sent cannot be recalled)"
            );
            self.hub.broadcast_control(
                serde_json::json!({
                    "type": "command.error",
                    "id": p.id,
                    "command": p.command,
                    "code": "cancelled",
                    "message": i18n::tr!("be.gcsd.command_link.cancelled_waiting")
                })
                .to_string(),
            );
        }
        true
    }

    pub async fn tick(&self) {
        // 取消优先于超时：被取消的 pending 不应再报 timeout。
        self.poll_cancel().await;
        let expired = {
            let mut g = self.inner.lock().await;
            match g.as_ref() {
                Some(p) if p.sent_at.elapsed() >= ACK_TIMEOUT => g.take(),
                _ => None,
            }
        };
        if let Some(p) = expired {
            warn!(id = p.id, command = p.command, "command timed out");
            self.fail(
                p.id,
                p.command,
                &i18n::tr!("be.gcsd.command_link.ack_timeout"),
            );
        }
    }

    fn fail(&self, id: u64, command: u16, msg: &str) {
        self.hub.broadcast_control(
            serde_json::json!({"type":"command.error","id":id,"command":command,
             "code":"timeout","message":msg})
            .to_string(),
        );
    }
}

/// `MAV_CMD` → 枚举。**白名单里的每一条都必须在这里出现**。
///
/// `MavCmd` 的未知值不能 transmute（UB），所以只能显式映射。
///
/// ## 这里曾经极危险
///
/// 第一版只有 10 条映射，而白名单有 16 条，漏掉的 6 条**全部落到
/// `MAV_CMD_NAV_WAYPOINT`(21)**。也就是说：
///
///   点「确认这一面」→ 实际发出去的是 21 = 飞向航点
///   点「设置舵机」   → 21
///   点「设置继电器」 → 21
///   调 IMU 消息频率 → 21
///   云台/拍照       → 21
///
/// 校准面板上点一个按钮会让飞机飞走，而界面显示的是「命令 42429 → 已接受」
/// （飞控对 NAV_WAYPOINT 确实回 ACCEPTED）。这条错误**在界面上完全看不出来**。
///
/// 所以现在返回 `Option`：宁可拒绝发送并报错，也不发一条别的命令。
fn mav_cmd_of(v: u16) -> Option<MavCmd> {
    Some(match v {
        21 => MavCmd::MAV_CMD_NAV_LAND,
        22 => MavCmd::MAV_CMD_NAV_TAKEOFF,
        // 34 = DO_ORBIT：GUIDED 引导动作「围绕圆心盘旋」，参数语义见 proto/command.md §2.7。
        34 => MavCmd::MAV_CMD_DO_ORBIT,
        176 => MavCmd::MAV_CMD_DO_SET_MODE,
        179 => MavCmd::MAV_CMD_DO_SET_HOME,
        181 => MavCmd::MAV_CMD_DO_SET_RELAY,
        183 => MavCmd::MAV_CMD_DO_SET_SERVO,
        // 193 = DO_PAUSE_CONTINUE：暂停 / 继续当前任务（param1=0/1）。
        193 => MavCmd::MAV_CMD_DO_PAUSE_CONTINUE,
        // 白名单里的编号**就是 MAVLink 的真实编号**，不做内部重映射。
        // 曾经这里把 200 映射到 DO_DIGICAM_CONTROL（真实值 203，200 是 DO_CONTROL_VIDEO），
        // 行为是对的——mavlink crate 按枚举实际值编码——但白名单、界面文案与线上编号
        // 三处不一致，谁照着文案「统一」一下就会发出另一条命令。
        203 => MavCmd::MAV_CMD_DO_DIGICAM_CONTROL,
        // MAV_CMD_DO_MOUNT_CONTROL 已被 MAVLink 标为 deprecated（2020-01，推荐
        // DO_GIMBAL_MANAGER_PITCHYAW），但白名单 205 必须保留：现场大量老云台
        // 只认这一条，它的 7 个参数位就是老接口本身。这里显式允许而不是静默忽略。
        #[allow(deprecated)]
        205 => MavCmd::MAV_CMD_DO_MOUNT_CONTROL,
        // 云台 v2 / ROI / 按距离触发拍照：编号就是 MAVLink 真实值，见 proto/command.md §2.9。
        195 => MavCmd::MAV_CMD_DO_SET_ROI_LOCATION,
        206 => MavCmd::MAV_CMD_DO_SET_CAM_TRIGG_DIST,
        1000 => MavCmd::MAV_CMD_DO_GIMBAL_MANAGER_PITCHYAW,
        209 => MavCmd::MAV_CMD_DO_MOTOR_TEST,
        241 => MavCmd::MAV_CMD_PREFLIGHT_CALIBRATION,
        246 => MavCmd::MAV_CMD_PREFLIGHT_REBOOT_SHUTDOWN,
        300 => MavCmd::MAV_CMD_MISSION_START,
        // 311 = CONFIGURE_ACTUATOR：PX4 DShot 电调蜂鸣 / 旋向 / 3D 模式（QGC Set Spin Direction 同款）
        311 => MavCmd::MAV_CMD_CONFIGURE_ACTUATOR,
        400 => MavCmd::MAV_CMD_COMPONENT_ARM_DISARM,
        511 => MavCmd::MAV_CMD_SET_MESSAGE_INTERVAL,
        // 512 = REQUEST_MESSAGE：让飞控立刻发一条指定消息（不改持续流）。
        // 漏了这一行时，白名单放行、check_extra 通过，最后落到「没有 MAV_CMD 映射」
        // 的 timeout 分支 —— 界面上是一次静默超时，正是上面那段注释里骂过的那类错误。
        512 => MavCmd::MAV_CMD_REQUEST_MESSAGE,
        42424 => MavCmd::MAV_CMD_DO_START_MAG_CAL,
        42426 => MavCmd::MAV_CMD_DO_CANCEL_MAG_CAL,
        42429 => MavCmd::MAV_CMD_ACCELCAL_VEHICLE_POS,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::mav_cmd_of;

    /// **白名单里的每一条都必须能映射成真正的 MAV_CMD。**
    ///
    /// 这条测试是那次事故的回归钉：白名单 16 条、映射只有 10 条，
    /// 漏掉的 6 条会静默变成 NAV_WAYPOINT(21)。
    #[test]
    fn every_whitelisted_command_has_a_mapping() {
        for &c in server::command_cmd::ALLOWED {
            assert!(
                mav_cmd_of(c).is_some(),
                "whitelisted command {c} has no MAV_CMD mapping"
            );
        }
    }

    /// 引导动作的编号必须映射到同名 MAV_CMD，不能被静默改成别的命令。
    #[test]
    fn guided_actions_map_to_themselves() {
        use mav_core::mavlink::dialects::all::MavCmd;
        assert_eq!(mav_cmd_of(34), Some(MavCmd::MAV_CMD_DO_ORBIT));
        assert_eq!(mav_cmd_of(179), Some(MavCmd::MAV_CMD_DO_SET_HOME));
        assert_eq!(mav_cmd_of(193), Some(MavCmd::MAV_CMD_DO_PAUSE_CONTINUE));
    }

    #[test]
    fn camera_gimbal_v2_commands_map_to_themselves() {
        use mav_core::mavlink::dialects::all::MavCmd;
        assert_eq!(mav_cmd_of(195), Some(MavCmd::MAV_CMD_DO_SET_ROI_LOCATION));
        assert_eq!(mav_cmd_of(206), Some(MavCmd::MAV_CMD_DO_SET_CAM_TRIGG_DIST));
        assert_eq!(
            mav_cmd_of(1000),
            Some(MavCmd::MAV_CMD_DO_GIMBAL_MANAGER_PITCHYAW)
        );
    }

    #[test]
    fn calibration_commands_map_to_themselves() {
        use mav_core::mavlink::dialects::all::MavCmd;
        assert_eq!(mav_cmd_of(241), Some(MavCmd::MAV_CMD_PREFLIGHT_CALIBRATION));
        assert_eq!(mav_cmd_of(42424), Some(MavCmd::MAV_CMD_DO_START_MAG_CAL));
        assert_eq!(mav_cmd_of(42426), Some(MavCmd::MAV_CMD_DO_CANCEL_MAG_CAL));
        assert_eq!(
            mav_cmd_of(42429),
            Some(MavCmd::MAV_CMD_ACCELCAL_VEHICLE_POS)
        );
    }

    #[test]
    fn unknown_command_is_not_mapped_to_a_different_command() {
        // 185 = DO_FLIGHTTERMINATION，绝不能被映射成任何东西
        assert!(mav_cmd_of(185).is_none());
        assert!(mav_cmd_of(0).is_none());
    }

    /// 拍照命令的编号是 **203**，不是 200。
    ///
    /// 200 是 `MAV_CMD_DO_CONTROL_VIDEO`（开始/停止录像），与拍照是两件事。
    /// 白名单的注释曾经写成 `200, // DO_DIGICAM_CONTROL` —— 编号与注释自相矛盾，
    /// 谁照着注释"统一"一下就会让「拍照」按钮变成「录像」。两个方向都要钉住。
    #[test]
    fn digicam_is_203_and_video_is_not_mapped() {
        use mav_core::mavlink::dialects::all::MavCmd;
        assert_eq!(
            mav_cmd_of(203),
            Some(MavCmd::MAV_CMD_DO_DIGICAM_CONTROL),
            "203 is DO_DIGICAM_CONTROL"
        );
        assert!(
            mav_cmd_of(200).is_none(),
            "200 is DO_CONTROL_VIDEO; it is not in the whitelist and must not be mapped"
        );
    }

    #[tokio::test]
    async fn cancel_command_drops_pending_and_ignores_late_ack() {
        use super::CommandSender;
        let hub = server::hub::Hub::new(8);
        let (otx, mut orx) = tokio::sync::mpsc::channel(16);
        let commander = CommandSender::new(otx, hub.clone());
        let mut rx = hub.subscribe_control();

        commander.submit(7, 176, [0.0; 7]).await;
        assert!(
            orx.try_recv().is_ok(),
            "submitting should immediately send one COMMAND_LONG frame"
        );
        assert_eq!(hub.cancel_epoch(), 0);
        hub.request_cancel_command();
        commander.tick().await;
        let got = rx
            .try_recv()
            .expect("cancel should broadcast command.error");
        let v: serde_json::Value = serde_json::from_str(&got).unwrap();
        assert_eq!(v["type"], "command.error");
        assert_eq!(v["code"], "cancelled");
        assert_eq!(v["id"], 7);
        assert_eq!(v["command"], 176);
        assert!(v["message"].as_str().unwrap().contains("COMMAND_LONG"));

        // 迟到的 ACK 不应再产生 command.ack（pending 已清）
        commander.on_ack(176, 0).await;
        assert!(
            rx.try_recv().is_err(),
            "a late ACK for a cancelled command must be ignored"
        );

        // pending 已释放：取消之后的新命令可以正常提交
        commander.submit(8, 179, [0.0; 7]).await;
        assert!(orx.try_recv().is_ok());
        commander.on_ack(179, 0).await;
        let ack = rx
            .try_recv()
            .expect("ACK for the new command is broadcast normally");
        let v: serde_json::Value = serde_json::from_str(&ack).unwrap();
        assert_eq!(v["type"], "command.ack");
        assert_eq!(v["id"], 8);
    }

    #[tokio::test]
    async fn cancel_before_link_is_not_replayed_and_no_pending_is_silent() {
        use super::CommandSender;
        let hub = server::hub::Hub::new(8);
        // 上一条链路遗留的取消请求：新建 CommandSender 时已消费当前 epoch，不该误伤新命令
        hub.request_cancel_command();
        let (otx, _orx) = tokio::sync::mpsc::channel(16);
        let commander = CommandSender::new(otx, hub.clone());
        let mut rx = hub.subscribe_control();
        commander.tick().await;
        assert!(
            rx.try_recv().is_err(),
            "cancel without a pending command must not broadcast command.error"
        );

        commander.submit(9, 179, [0.0; 7]).await;
        commander.tick().await;
        commander.on_ack(179, 0).await;
        let ack = rx
            .try_recv()
            .expect("the new command should receive its ACK normally");
        let v: serde_json::Value = serde_json::from_str(&ack).unwrap();
        assert_eq!(v["id"], 9);

        // tick 之后再次请求取消、但已经没有 pending：只消费 epoch，不广播
        hub.request_cancel_command();
        commander.tick().await;
        assert!(rx.try_recv().is_err());
    }
}
