//! 通用命令通道（proto/command.md）：**只做白名单校验与转发**。
//!
//! 白名单必须在这里（服务端）而不是前端：前端隐藏按钮不算安全措施——
//! 有些 MAV_CMD 会让飞机立刻掉下来。

use serde_json::Value;
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub struct CommandCmd {
    pub id: u64,
    pub command: u16,
    pub params: [f32; 7],
}

pub type CommandTx = mpsc::Sender<CommandCmd>;

/// 允许从浏览器发起的 `MAV_CMD`。不在表里的一律拒绝，**包括看起来无害的**。
///
/// 选这些的理由：都是地面站日常必需动作，且每一条都有明确的"停止条件"——
/// 要么失败时飞机保持当前状态（Arm/Land），要么由飞控自身的模式逻辑兜底（SetMode）。
/// 不包含任何 `NAV_*` 编队/航点命令：那些应该走任务上传，而不是一条条发命令。
pub const ALLOWED: &[u16] = &[
    209,   // DO_MOTOR_TEST      电机测试（拆桨后）
    241,   // PREFLIGHT_CALIBRATION 校准
    42424, // DO_START_MAG_CAL  ArduPilot 罗盘校准
    246,   // PREFLIGHT_REBOOT_SHUTDOWN（参数受限，见 check_extra）
    400,   // COMPONENT_ARM_DISARM 解锁/上锁
    176,   // DO_SET_MODE        切换飞行模式（param1=1, param2=custom_mode）
    179,   // DO_SET_HOME        设置返航点（param1=1 当前位置 / 0 指定坐标）
    34,    // DO_ORBIT           围绕圆心盘旋（GUIDED 引导动作，见 §2.7）
    193,   // DO_PAUSE_CONTINUE  暂停 / 继续任务（见 §2.6）
    300,   // MISSION_START
    21,    // NAV_LAND
    22,    // NAV_TAKEOFF
    203,   // DO_DIGICAM_CONTROL   触发拍照（相机快门）
    205,   // DO_MOUNT_CONTROL     云台角度（pitch/roll/yaw，legacy 云台）
    1000,  // DO_GIMBAL_MANAGER_PITCHYAW 云台 v2 姿态/角速度（PX4 / MAVLink 云台协议）
    195,   // DO_SET_ROI_LOCATION  云台/相机指向指定经纬高（ROI 跟踪）
    206,   // DO_SET_CAM_TRIGG_DIST 按距离自动拍照（含立即触发一次）
    183,   // DO_SET_SERVO         临时设置某个舵机通道的 PWM（执行器测试）
    181,   // DO_SET_RELAY         设置某个 Relay 的通断（执行器测试）
    511,   // SET_MESSAGE_INTERVAL 按条设置某条消息的频率（4.6+ 逐条流控的唯一手段）
    512,   // REQUEST_MESSAGE        让飞控立刻发一条指定消息（按需取样，不改流）
    42429, // ACCELCAL_VEHICLE_POS 加速度计校准确认「这一面摆好了」
    42426, // DO_CANCEL_MAG_CAL   取消 ArduPilot 罗盘校准
    311,   // CONFIGURE_ACTUATOR  PX4 DShot 电调蜂鸣 / 旋向 / 3D 模式（拆桨、未解锁）
];

/// 浮点参数按「整数值」比较。所有校准参数位都是小整数，0.25 的容差足够。
fn near(v: f32, want: f32) -> bool {
    (v - want).abs() < 0.25
}

fn check_extra(command: u16, params: &[f32; 7]) -> Result<(), String> {
    //
    // `SET_MESSAGE_INTERVAL` (511)：param1 = msgid，param2 = interval_us。
    //
    // **放开到任意消息**。这条命令的语义来自 ArduPilot 官方文档
    // （dev/docs/mavlink-requesting-data）：4.6/4.7 之后 `SRx_` / `MAVn_` 那些
    // 参数只是「开机时按组预置」，而**逐条消息控制频率只有这一条路**。
    // 早先这里只放行 IMU 三条（振动分析要用），结果是「消息速率」面板只能看不能改。
    //
    // 仍然限制：
    //   * msgid 必须是 1..=65535 的整数（0 是 INVALID，没有意义）
    //   * 间隔 2500..=10_000_000 微秒 = 0.1..400 Hz。上限 400 是 ArduPilot 的
    //     `cap_message_interval()` 自己就夹到这里，再高只会让我们以为设置成功了；
    //     下限给到 0.1 Hz 是为了允许「几乎不发的低频消息」。
    //   * `-1` = **停发这条消息**（MAVLink 规范）。这是唯一允许的负值。
    //   * `0` 仍然拒绝：部分固件里它表示「恢复默认」而不是「停发」，语义不一致的
    //     东西不该从界面发出去。
    if command == 511 {
        let msgid = params[0];
        if !(1.0..=65535.0).contains(&msgid) || msgid.fract() != 0.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.msg_interval_msgid_range",
                "msgid" => msgid
            ));
        }
        let interval_us = params[1];
        if interval_us != -1.0 && !(2_500.0..=10_000_000.0).contains(&interval_us) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.msg_interval_range",
                "interval_us" => interval_us
            ));
        }
    }
    //
    // `REQUEST_MESSAGE` (512)：param1 = msgid，让飞控**立刻发一条**指定消息，
    // 不改变持续流。这是官方文档列的第四种取数方式（ArduPilot 4.0+），
    // 用来「临时看一眼平时不发的消息」，比为了看一眼就把流速率调上去干净得多。
    if command == 512 {
        let msgid = params[0];
        if !(1.0..=65535.0).contains(&msgid) || msgid.fract() != 0.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.request_message_msgid_range",
                "msgid" => msgid
            ));
        }
    }
    // 重启/关机：只允许"啥也不做"（param1=0）、"重启飞控"（param1=1）、
    // "重启到 bootloader"（param1=3，刷固件必需），不允许关机、不允许重启外设。
    //
    // **param1=3 曾经被当成"关机"拒掉**。那是错的：MAVLink 的定义是
    // 0=无动作 / 1=重启飞控 / 2=关机 / 3=重启并停在 bootloader / 4=关机停在 bootloader。
    // 于是"刷固件"这件事在很长一段时间里只能靠用户手动按 BOOT 键或拔插 USB，
    // 而这条命令本来就能做到（ArduPilot 4.1+ 与 PX4 都支持）。
    // DO_SET_SERVO：param1 = 通道号（ArduPilot 是 1 基），param2 = PWM 微秒。
    // **范围收窄**：只允许 800..2200 —— 超出这个区间电调/舵机会堵转或烧毁，
    // 而地面站没有理由需要发更极端的值（行程两端已经够用）。
    if command == 183 {
        let ch = params[0];
        if !(1.0..=32.0).contains(&ch) || ch.fract() != 0.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.servo_channel_range",
                "ch" => ch
            ));
        }
        let pwm = params[1];
        if !(800.0..=2200.0).contains(&pwm) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.servo_pwm_range",
                "pwm" => pwm
            ));
        }
    }
    // DO_SET_RELAY：param1 = relay 号（ArduPilot 是 0 基），param2 = 0/1
    if command == 181 {
        let n = params[0];
        if !(0.0..=15.0).contains(&n) || n.fract() != 0.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.relay_channel_range",
                "n" => n
            ));
        }
        let on = params[1];
        if on != 0.0 && on != 1.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.relay_state_range",
                "on" => on
            ));
        }
    }
    // 云台角度：pitch/roll/yaw 限在 ±180°，避免把云台拧到机械限位后堵转。
    // param7 = MAV_MOUNT_MODE（0=retract 1=neutral 2=MAVLINK_TARGETING 3=RC_TARGETING ...），
    // 只允许 2（MAVLINK_TARGETING），其余模式依赖遥控输入或预置位，地面站发了也没用。
    if command == 205 {
        let mode = params[6];
        if mode != 2.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.mount_mode_only_mavlink_targeting",
                "mode" => mode
            ));
        }
        let (p, r, y) = (params[0], params[1], params[2]);
        for (name, v) in [("pitch", p), ("roll", r), ("yaw", y)] {
            if !(-180.0..=180.0).contains(&v) {
                return Err(i18n::tr!(
                    "be.srv_ws.command_cmd.mount_angle_range",
                    "name" => name,
                    "v" => v
                ));
            }
        }
    }
    //
    // DO_GIMBAL_MANAGER_PITCHYAW(1000)：云台 v2 姿态（MAVLink common.xml）。
    //   param1 pitch deg(-180..180)，param2 yaw deg(-180..180)，
    //   param3 pitch rate deg/s，param4 yaw rate deg/s，
    //   param5 GIMBAL_MANAGER_FLAGS（位域），param7 云台 device id（0=所有）。
    //
    // **只放行角度模式**：JSON 通道不传 NaN（parse 只接受有限数），而速率模式的
    // "不设置这一轴"必须用 NaN 表达；若把缺省 0 当"不设置"，速率模式会被误发成
    // 0 deg/s（突然停转）。所以要求 param3/param4 = 0，只用角度驱动。
    // flags 用整数位域（1=ROLL_LOCK 2=PITCH_LOCK 4=YAW_LOCK 8=FOLLOW...）：必须
    // 是 0..255 的整数，否则飞控收到小数位域会按整数截断，行为不可预期。
    if command == 1000 {
        let pitch = params[0];
        let yaw = params[1];
        for (name, v) in [("pitch", pitch), ("yaw", yaw)] {
            if !(-180.0..=180.0).contains(&v) {
                return Err(i18n::tr!(
                    "be.srv_ws.command_cmd.gimbal_v2_angle_range",
                    "name" => name,
                    "v" => v
                ));
            }
        }
        if params[2] != 0.0 || params[3] != 0.0 {
            return Err(i18n::tr!("be.srv_ws.command_cmd.gimbal_v2_angle_only"));
        }
        let flags = params[4];
        if flags.fract() != 0.0 || !(0.0..=255.0).contains(&flags) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.gimbal_v2_flags_range",
                "flags" => flags
            ));
        }
        let dev = params[6];
        if dev.fract() != 0.0 || !(0.0..=255.0).contains(&dev) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.gimbal_v2_device_range",
                "dev" => dev
            ));
        }
    }
    //
    // DO_SET_ROI_LOCATION(195)：把云台/相机指向指定经纬高。
    //   param1 = 云台 device id（0=所有），param5/6/7 = 纬度/经度/海拔 MSL。
    // 坐标必须显式给出（同 DO_SET_HOME 的理由），否则缺省 0 会指向几内亚湾。
    if command == 195 {
        let lat = params[4];
        let lon = params[5];
        let alt = params[6];
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.roi_latlon_range",
                "lat" => lat,
                "lon" => lon
            ));
        }
        if !(-500.0..=9000.0).contains(&alt) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.roi_alt_range",
                "alt" => alt
            ));
        }
        let dev = params[0];
        if dev.fract() != 0.0 || !(0.0..=255.0).contains(&dev) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.roi_device_range",
                "dev" => dev
            ));
        }
    }
    //
    // DO_SET_CAM_TRIGG_DIST(206)：按距离自动拍照。
    //   param1 距离 m（0=停止触发），param2 快门积分时间 ms（-1/0=忽略），
    //   param3 立即触发一次（0/1），param4 相机 id（0=所有）。
    if command == 206 {
        let dist = params[0];
        if !dist.is_finite() || !(0.0..=10000.0).contains(&dist) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.cam_trig_dist_range",
                "dist" => dist
            ));
        }
        let shutter = params[1];
        if !(-1.0..=1000.0).contains(&shutter) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.cam_trig_shutter_range",
                "shutter" => shutter
            ));
        }
        let trig = params[2];
        if trig != 0.0 && trig != 1.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.cam_trig_immediate_range",
                "trig" => trig
            ));
        }
        let cam = params[3];
        if cam.fract() != 0.0 || !(0.0..=255.0).contains(&cam) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.cam_id_range",
                "cam" => cam
            ));
        }
    }
    //
    // 切模式：只接受 MAV_MODE_FLAG_CUSTOM_MODE_ENABLED(1)，
    // 且 custom_mode 必须是**两种固件里的一种合法编码**。
    //
    // ## 为什么不能只认 0..27
    //
    // 第一版按 ArduCopter 写的 `0..=27`，接 PX4 后直接卡死：
    // 用户在动作面板点「AUTO.MISSION」，PX4 发来 `0x04040000 = 67371010`，
    // 被拒成「custom_mode 必须在 0..27 的整数范围内」——
    // **界面上所有 PX4 模式按钮全部不可用**。
    //
    // ## 两种编码的形状
    //
    //   ArduPilot  `custom_mode` = 模式编号（0..27）
    //   PX4        `custom_mode` = `sub_mode << 24 | main_mode << 16`
    //              低 16 位恒为 0（那是 union 里的 `reserved`）
    //              main 1..11，sub 0..19
    //
    // 这里**按形状分别校验**，不依赖当前固件号——`check_extra` 拿不到它，
    // 而两套规则互不重叠（PX4 的值都 > 65536，ArduPilot 都 ≤ 27），
    // 所以同时接受不会放宽成「任意值」。
    if command == 176 {
        if params[0] != 1.0 {
            return Err(i18n::tr!("be.srv_ws.command_cmd.set_mode_base_only"));
        }
        let m = params[1];
        if m.fract() != 0.0 || m < 0.0 || m > u32::MAX as f32 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.custom_mode_nonneg_int",
                "m" => m
            ));
        }
        let u = m as u32;
        let is_ardupilot = u <= 27;
        //
        // **PX4 的 DO_SET_MODE 与 HEARTBEAT 不是同一套编码**（真机撞出来的）：
        //   HEARTBEAT.custom_mode  = sub<<24 | main<<16
        //   DO_SET_MODE.param2     = main 数值本身
        //   DO_SET_MODE.param3     = sub 数值本身
        //
        // 我们原来把 HEARTBEAT 的编码原样发回 param2，PX4 解 `>>16` 得到 0，
        // 回 `Unsupported main mode`——连 MANUAL 都切不过去。
        //
        // 真机实测（PX4 1.18）：
        //   param2=1 param3=0 -> result=0 (MANUAL)
        //   param2=3 param3=0 -> result=0 (POSCTL)
        //   param2=4 param3=3 -> result=0 (AUTO.LOITER)
        let px4_main = u;
        let px4_sub = params[2];
        let is_px4 = params[0] == 1.0
            && (1..=11).contains(&px4_main)
            && px4_sub.fract() == 0.0
            && (0.0..=19.0).contains(&px4_sub);
        if !is_ardupilot && !is_px4 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.custom_mode_invalid",
                "m" => m,
                "param3" => params[2]
            ));
        }
    }
    //
    // `ACCELCAL_VEHICLE_POS`(42429)：param1 = 面编号 1..6。
    //
    // 只有校准进行中才有意义，但**地面站无法判断飞控是否在校准**——
    // 那条状态在飞控内部。所以只校验取值范围，越界直接拒（发 7 或 0 没有意义）。
    //
    // 风险很低：飞控不在校准状态时收到这条会直接忽略或回 DENIED，
    // **不会**因此启动校准（启动要显式发 241）。
    if command == 42429 {
        let pos = params[0];
        if !(1.0..=6.0).contains(&pos) || pos.fract() != 0.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.accelcal_face_range",
                "pos" => pos
            ));
        }
    }
    //
    // PREFLIGHT_CALIBRATION(241)：**参数位就是命令本体**，发错一位就是另一件事。
    //
    // 下表逐行照抄 QGC 的 Vehicle::startCalibration()（src/Vehicle/Vehicle.cc）：
    //
    //   param1=1 陀螺        param2=1 罗盘（PX4）     param3=1 气压/空速
    //   param4=1 遥控        param4=2 复制配平
    //   param5=1 加速度计六面 param5=2 水平          param5=4 APM 简单加速度计
    //   param6=2 PX4 空速
    //   param6=1 APM 罗盘电机干扰校准 —— **故意不放行**：
    //     那条要求把油门推到 50~75% 让桨转起来，本地面站不提供这个功能，
    //     放行只会给人一个误触的机会。
    //   param7=1 **ESC 电调校准** —— 同样不放行。
    //
    // ## 为什么必须逐位校验
    //
    // 罗盘校准面板曾经发的是 241 + param7=1 —— 那在 PX4 上是 **ESC 电调校准**，
    // 会让电机转起来；而界面上写的是「罗盘校准」。这类错误在界面上没有任何迹象，
    // 只能在服务端堵死。
    //
    // 全 0 = 「取消正在进行的校准」，合法且必需（PX4 唯一的中止手段）。
    if command == 241 {
        let bits: [u8; 7] = [0, 1, 2, 3, 4, 5, 6].map(|i| {
            let v = params[i];
            if near(v, 1.0) {
                1
            } else if near(v, 2.0) {
                2
            } else if near(v, 4.0) {
                4
            } else {
                0
            }
        });
        let all_zero = params.iter().all(|v| near(*v, 0.0));
        let ok = all_zero
            || matches!(
                bits,
                [1, 0, 0, 0, 0, 0, 0] // 陀螺
                    | [0, 1, 0, 0, 0, 0, 0] // 罗盘（PX4）
                    | [0, 0, 1, 0, 0, 0, 0] // 气压 / 空速
                    | [0, 0, 0, 1, 0, 0, 0] // 遥控
                    | [0, 0, 0, 2, 0, 0, 0] // 复制配平
                    | [0, 0, 0, 0, 1, 0, 0] // 加速度计六面
                    | [0, 0, 0, 0, 2, 0, 0] // 水平
                    | [0, 0, 0, 0, 4, 0, 0] // APM 简单加速度计
                    | [0, 0, 0, 0, 0, 2, 0] // PX4 空速
            );
        if !ok {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.preflight_calibration_invalid",
                "params" => format!("{params:?}")
            ));
        }
    }
    //
    // DO_START_MAG_CAL(42424)：ArduPilot 的罗盘校准入口（QGC 用的就是它）。
    //
    //   param1 = 罗盘位掩码（bit0=罗盘1 … bit2=罗盘3），1..=7
    //   param2 = 失败重试次数，地面站固定 0（不让飞控自己重试）
    //   param3 = 完成后是否保存，1
    //   param4 = 延迟启动 0；param5 = 完成后自动重启 0（由用户决定何时重启）
    if command == 42424 {
        let mask = params[0];
        if !(1.0..=7.0).contains(&mask) || mask.fract() != 0.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.mag_cal_mask_range",
                "mask" => mask
            ));
        }
        if !near(params[1], 0.0) {
            return Err(i18n::tr!("be.srv_ws.command_cmd.mag_cal_retries_zero"));
        }
        if !(near(params[2], 0.0) || near(params[2], 1.0)) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.mag_cal_save_range",
                "value" => params[2]
            ));
        }
        if !near(params[3], 0.0) || !near(params[4], 0.0) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.mag_cal_delay_not_supported"
            ));
        }
    }
    //
    // `CONFIGURE_ACTUATOR`(311)：PX4 DShot 驱动直接处理,对应文档中的
    // `dshot beep1 / reverse / normal / 3D 模式`（驱动会在改旋向/3D 后自动发 SAVE_SETTINGS）。
    //
    //   param1 = ACTUATOR_CONFIGURATION：1=BEEP 2=3D_ON 3=3D_OFF 4=SPIN_DIRECTION1 5=SPIN_DIRECTION2
    //   param5 = ACTUATOR_OUTPUT_FUNCTION：1..16（Motor1..16）或 PX4 内部 101..112（Motor1..12）
    //
    // 其余位保留为 0；参数不合法直接拒绝，避免把 311 误当成别的动作。
    if command == 311 {
        let cfg = params[0];
        if !(1.0..=5.0).contains(&cfg) || cfg.fract() != 0.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.actuator_config_type_range",
                "cfg" => cfg
            ));
        }
        let func = params[4];
        let func_ok = func.fract() == 0.0
            && ((1.0..=16.0).contains(&func) || (101.0..=112.0).contains(&func));
        if !func_ok {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.actuator_output_func_range",
                "func" => func
            ));
        }
        if params[1] != 0.0
            || params[2] != 0.0
            || params[3] != 0.0
            || params[5] != 0.0
            || params[6] != 0.0
        {
            return Err(i18n::tr!("be.srv_ws.command_cmd.actuator_reserved_zero"));
        }
    }
    if command == 246 {
        // 0=无动作 1=重启 3=重启进 bootloader。**2/4 是关机，仍然拒绝**：
        // 关机之后地面站就再也连不上它了，这不是地面站该替人做的决定。
        if params[0] != 0.0 && params[0] != 1.0 && params[0] != 3.0 {
            return Err(i18n::tr!("be.srv_ws.command_cmd.reboot_shutdown_mode"));
        }
        if params[1] != 0.0 || params[2] != 0.0 || params[3] != 0.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.reboot_peripherals_not_allowed"
            ));
        }
    }
    //
    // DO_SET_HOME(179)：param1 = 1 用飞控当前位置（其余参数忽略），
    // 0 = 用指定位置（param5=纬度/param6=经度/param7=海拔 MSL 米）。
    // 参数语义来自 MAVLink common.xml。
    // **飞行中改 home 会让 RTL 落到错误地点**：这里只校验数值范围，
    // 飞行中的限制由 UI 与 gcsd 链路层负责（见 proto/command.md §2.5）。
    if command == 179 {
        let use_current = params[0];
        if use_current != 0.0 && use_current != 1.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.home_mode_range",
                "use_current" => use_current
            ));
        }
        if near(use_current, 0.0) {
            let lat = params[4];
            let lon = params[5];
            let alt = params[6];
            if !(-90.0..=90.0).contains(&lat) {
                return Err(i18n::tr!(
                    "be.srv_ws.command_cmd.home_lat_range",
                    "lat" => lat
                ));
            }
            if !(-180.0..=180.0).contains(&lon) {
                return Err(i18n::tr!(
                    "be.srv_ws.command_cmd.home_lon_range",
                    "lon" => lon
                ));
            }
            // 海拔范围比 GUIDED 的相对高度宽：珠峰 8848 m，死海 -430 m。
            if !(-500.0..=9000.0).contains(&alt) {
                return Err(i18n::tr!(
                    "be.srv_ws.command_cmd.home_alt_range",
                    "alt" => alt
                ));
            }
        }
    }
    //
    // DO_PAUSE_CONTINUE(193)：param1 = 0 暂停 / 1 继续；其余参数保留。
    // 参数语义来自 MAVLink common.xml（MAV_BOOL）。
    if command == 193 {
        let cont = params[0];
        if cont != 0.0 && cont != 1.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.pause_continue_mode",
                "cont" => cont
            ));
        }
        if params[1..].iter().any(|p| *p != 0.0) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.pause_continue_reserved_zero"
            ));
        }
    }
    //
    // DO_ORBIT(34)：围绕圆心盘旋。参数语义来自 MAVLink common.xml：
    //   param1 半径（正=顺时针，负=逆时针；NaN/INT32_MAX=用飞控默认半径）
    //   param2 切向速度 m/s（NaN=用飞控默认）
    //   param3 偏航行为 ORBIT_YAW_BEHAVIOUR 0..5
    //   param4 圈数（0=无限，NaN=用飞控默认）
    //   param5/6/7 圆心 纬度/经度/海拔 MSL（度/度/米；NaN=用当前位置）
    //
    // 我们**不放行 NaN**：parse() 只接受有限数，且地面站发半截参数会让飞控
    // 用默认值，用户看不到「到底是几米半径」。所有必填项都要显式给。
    // 半径下限 5 m 是安全边界：更小的圈会让大多数多旋翼进入自身尾流。
    if command == 34 {
        let radius = params[0];
        if radius == 0.0 || !radius.is_finite() || radius.abs() < 5.0 || radius.abs() > 500.0 {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.orbit_radius_range",
                "radius" => radius
            ));
        }
        let velocity = params[1];
        if !(1.0..=30.0).contains(&velocity) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.orbit_velocity_range",
                "velocity" => velocity
            ));
        }
        let yaw = params[2];
        if yaw.fract() != 0.0 || !(0.0..=5.0).contains(&yaw) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.orbit_yaw_range",
                "yaw" => yaw
            ));
        }
        let orbits = params[3];
        if !(0.0..=100.0).contains(&orbits) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.orbit_count_range",
                "orbits" => orbits
            ));
        }
        let lat = params[4];
        let lon = params[5];
        let alt = params[6];
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.orbit_center_range",
                "lat" => lat,
                "lon" => lon
            ));
        }
        if !(-500.0..=9000.0).contains(&alt) {
            return Err(i18n::tr!(
                "be.srv_ws.command_cmd.orbit_alt_range",
                "alt" => alt
            ));
        }
    }
    Ok(())
}

/// 解析并校验 `command.send`。
pub fn parse(v: &Value) -> Result<(u16, [f32; 7]), String> {
    let command = v
        .get("command")
        .and_then(|x| x.as_u64())
        .ok_or(i18n::tr!("be.srv_ws.command_cmd.missing_command"))? as u16;

    if !ALLOWED.contains(&command) {
        return Err(i18n::tr!(
            "be.srv_ws.command_cmd.command_not_allowed",
            "command" => command
        ));
    }

    let mut params = [0f32; 7];
    for (i, p) in params.iter_mut().enumerate() {
        let key = format!("param{}", i + 1);
        *p = v.get(&key).and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
        if !p.is_finite() {
            return Err(i18n::tr!(
                "be.srv_ws.common.not_finite",
                "field" => key
            ));
        }
    }
    // DO_SET_HOME 指定位置时**必须显式给出坐标**：parse 把缺省 param 填 0，
    // 而 (0,0,0) 本身落在合法范围里——不查字段是否存在，就会把 home 静默设到几内亚湾。
    if command == 179 && params[0] == 0.0 {
        for key in ["param5", "param6", "param7"] {
            if v.get(key).and_then(|x| x.as_f64()).is_none() {
                return Err(i18n::tr!(
                    "be.srv_ws.command_cmd.home_explicit_field",
                    "key" => key
                ));
            }
        }
    }
    // ROI(195) 的坐标字段必须显式给出：缺省 0 会指向 (0,0,0)。
    if command == 195 {
        for key in ["param5", "param6", "param7"] {
            if v.get(key).and_then(|x| x.as_f64()).is_none() {
                return Err(i18n::tr!(
                    "be.srv_ws.command_cmd.roi_explicit_field",
                    "key" => key
                ));
            }
        }
    }
    check_extra(command, &params)?;
    Ok((command, params))
}

#[cfg(test)]
mod tests {
    use super::check_extra;

    fn set_mode(m: f32, sub: f32) -> Result<(), String> {
        check_extra(176, &[1.0, m, sub, 0.0, 0.0, 0.0, 0.0])
    }

    #[test]
    fn configure_actuator_accepts_only_known_configs_and_motor_functions() {
        // BEEP / 3D off / 3D on / spin direction 1 / spin direction 2
        for cfg in [1.0, 2.0, 3.0, 4.0, 5.0] {
            assert!(
                check_extra(311, &[cfg, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0]).is_ok(),
                "valid config {cfg} should pass"
            );
            assert!(
                check_extra(311, &[cfg, 0.0, 0.0, 0.0, 101.0, 0.0, 0.0]).is_ok(),
                "PX4 internal function number 101 should also be accepted"
            );
        }
        assert!(check_extra(311, &[0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0]).is_err());
        assert!(check_extra(311, &[6.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0]).is_err());
        assert!(check_extra(311, &[1.5, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0]).is_err());
        assert!(check_extra(311, &[4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]).is_err());
        assert!(check_extra(311, &[4.0, 0.0, 0.0, 0.0, 17.0, 0.0, 0.0]).is_err());
        assert!(check_extra(311, &[4.0, 0.0, 0.0, 0.0, 8.5, 0.0, 0.0]).is_err());
        assert!(check_extra(311, &[4.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0]).is_err());
        assert!(check_extra(311, &[4.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0]).is_err());
    }

    #[test]
    fn accepts_ardupilot_modes() {
        for m in [0.0, 4.0, 6.0, 27.0] {
            assert!(set_mode(m, 0.0).is_ok(), "ArduPilot mode {m} should pass");
        }
        assert!(
            set_mode(28.0, 0.0).is_err(),
            "28 is outside the ArduPilot range"
        );
    }

    /// 真机实测（PX4 1.18）：param2 = main 数值，param3 = sub 数值。
    #[test]
    fn accepts_px4_modes() {
        assert!(set_mode(1.0, 0.0).is_ok(), "MANUAL");
        assert!(set_mode(3.0, 0.0).is_ok(), "POSCTL");
        assert!(set_mode(4.0, 3.0).is_ok(), "AUTO.LOITER");
        assert!(set_mode(4.0, 4.0).is_ok(), "AUTO.MISSION");
        assert!(set_mode(6.0, 0.0).is_ok(), "OFFBOARD");
    }

    ///
    /// **注意 f32 的精度限制**（这条测试本身就撞上了）。
    ///
    /// `DO_SET_MODE.param2` 是 float32，只有 24 位尾数；而 PX4 的编码要到 bit31。
    /// 好在这不是问题：**合法的 PX4 编码低 16 位恒为 0**，
    /// 所以它的有效位永远不超过 16 位，f32 能精确表示。
    ///
    /// 反过来说：凡是 f32 能精确表示、且低 16 位不为 0 的值，都不是合法 PX4 编码。
    /// 第一版测试用了 `50_593_793 = 0x03040001`——它需要 26 位精度，
    /// 传进来就被舍入成 `0x03040000`（合法值），所以那条断言不成立。
    /// **这恰恰说明了「低 16 位为 0」这个判据是稳健的。**
    #[test]
    fn rejects_malformed_modes() {
        // main 12：超出 PX4 的 1..11，也超出 ArduPilot 的 0..27？不，12 <= 27 —— 但作为
        // ArduPilot 是合法的。所以这条要靠 param3 不平来判：
        assert!(
            set_mode(12.0, 0.0).is_ok(),
            "12 is valid as an ArduPilot mode"
        );
        // sub 越界（20），且 main 不在 ArduPilot 范围
        assert!(set_mode(40.0, 20.0).is_err());
        // 非整数
        assert!(set_mode(4.5, 0.0).is_err());
        // 负数
        assert!(set_mode(-1.0, 0.0).is_err());
        // 越界 main（100 > 27 且 > 11）
        assert!(set_mode(100.0, 0.0).is_err());
    }
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_motor_test() {
        let (c, p) = parse(&json!({"command": 209, "param1": 1, "param7": 0.05})).unwrap();
        assert_eq!(c, 209);
        assert_eq!(p[0], 1.0);
        assert!((p[6] - 0.05).abs() < 1e-6);
    }

    #[test]
    fn rejects_non_whitelisted() {
        // 例如 DO_FLIGHTTERMINATION(185)，绝不能让浏览器发出来
        assert!(parse(&json!({"command": 185})).is_err());
        // 看起来无害的也不行
        assert!(parse(&json!({"command": 178})).is_err());
    }

    /// 拍照是 203；200 是 `DO_CONTROL_VIDEO`（录像），**不在白名单里**。
    ///
    /// 白名单注释曾写成 `200, // DO_DIGICAM_CONTROL`，编号与含义自相矛盾。
    /// 这条测试把两个方向都钉住：203 放行、200 拒绝。
    #[test]
    fn camera_shutter_is_203_not_200() {
        assert!(
            parse(&json!({"command": 203, "param6": 1})).is_ok(),
            "203 = DO_DIGICAM_CONTROL, take a photo"
        );
        assert!(
            parse(&json!({"command": 200})).is_err(),
            "200 = DO_CONTROL_VIDEO (record video) must not be accepted as a photo command"
        );
    }

    #[test]
    fn restricts_reboot_command() {
        // 关机（param1=2 / 4）不允许：关机之后地面站就联系不上它了
        assert!(parse(&json!({"command": 246, "param1": 2})).is_err());
        assert!(parse(&json!({"command": 246, "param1": 4})).is_err());
        // 重启飞控允许
        assert!(parse(&json!({"command": 246, "param1": 1})).is_ok());
        // param1=3 = 重启并停在 bootloader：刷固件必需（proto/firmware.md §4）
        assert!(parse(&json!({"command": 246, "param1": 3})).is_ok());
        // 重启外设不允许
        assert!(parse(&json!({"command": 246, "param1": 1, "param2": 1})).is_err());
    }

    #[test]
    fn rejects_missing_command() {
        assert!(parse(&json!({})).is_err());
    }

    /// 设 Home：param1=1 用当前位置（坐标可省）；param1=0 必须给合法坐标。
    #[test]
    fn set_home_validates_explicit_position() {
        // 用当前位置：只认 param1=1，坐标位即便传了也被飞控忽略
        assert!(parse(&json!({"command": 179, "param1": 1})).is_ok());
        assert!(
            parse(
                &json!({"command": 179, "param1": 0, "param5": 47.4, "param6": 8.5, "param7": 488})
            )
            .is_ok()
        );
        // 指定位置却没给坐标 → 会把 home 设到 (0,0,0)，必须拒绝
        assert!(parse(&json!({"command": 179, "param1": 0})).is_err());
        assert!(
            parse(
                &json!({"command": 179, "param1": 0, "param5": 91.0, "param6": 8.5, "param7": 488})
            )
            .is_err()
        );
        assert!(parse(&json!({"command": 179, "param1": 2})).is_err());
    }

    /// 暂停 / 继续：只有 param1=0/1，其余必须 0。
    #[test]
    fn pause_continue_only_accepts_bool() {
        assert!(parse(&json!({"command": 193, "param1": 0})).is_ok());
        assert!(parse(&json!({"command": 193, "param1": 1})).is_ok());
        assert!(parse(&json!({"command": 193, "param1": 2})).is_err());
        assert!(parse(&json!({"command": 193, "param1": 1, "param2": 1})).is_err());
    }

    /// 环绕：半径/速度/圈数/圆心都必须显式且合法。**半径 0 与 NaN 都不放行**。
    #[test]
    fn orbit_validates_all_parameters() {
        let good = json!({"command": 34, "param1": 30.0, "param2": 5.0, "param3": 0,
                          "param4": 0.0, "param5": 47.4, "param6": 8.5, "param7": 488.0});
        assert!(parse(&good).is_ok());
        // 负半径合法（逆时针）
        let mut ccw = good.clone();
        ccw["param1"] = json!(-30.0);
        assert!(parse(&ccw).is_ok());
        // 半径过小（会进尾流）/ 为 0（飞控默认值，地面站不放行）
        for bad in [0.0, 4.9, 501.0] {
            let mut q = good.clone();
            q["param1"] = json!(bad);
            assert!(parse(&q).is_err(), "radius {bad} should be rejected");
        }
        // 速度越界
        let mut q = good.clone();
        q["param2"] = json!(0.0);
        assert!(parse(&q).is_err());
        // 偏航行为越界 / 非整数
        for bad in [6.0, -1.0, 1.5] {
            let mut q = good.clone();
            q["param3"] = json!(bad);
            assert!(parse(&q).is_err(), "yaw behaviour {bad} should be rejected");
        }
        // 圆心经纬度越界
        let mut q = good.clone();
        q["param5"] = json!(91.0);
        assert!(parse(&q).is_err());
    }

    /// 241 的参数位**逐位**校验：合法的只有 QGC 那几种组合。
    ///
    /// 这组断言是「罗盘校准发出 ESC 电调校准」那次事故的回归钉。
    #[test]
    fn accepts_only_known_calibration_combinations() {
        let cal = |p: serde_json::Value| parse(&serde_json::json!({"command": 241, "param1": p}));
        let _ = cal;
        // 六面加速度计：**两边都是 param5=1**
        assert!(parse(&json!({"command": 241, "param5": 1})).is_ok());
        // 水平（板子偏移）
        assert!(parse(&json!({"command": 241, "param5": 2})).is_ok());
        // APM 简单加速度计
        assert!(parse(&json!({"command": 241, "param5": 4})).is_ok());
        // 陀螺 / 罗盘（PX4）/ 气压
        assert!(parse(&json!({"command": 241, "param1": 1})).is_ok());
        assert!(parse(&json!({"command": 241, "param2": 1})).is_ok());
        assert!(parse(&json!({"command": 241, "param3": 1})).is_ok());
        // PX4 空速
        assert!(parse(&json!({"command": 241, "param6": 2})).is_ok());
        // 全 0 = 取消正在进行的校准
        assert!(
            parse(&json!({"command": 241})).is_ok(),
            "all zeros cancels calibration and must be allowed"
        );
    }

    #[test]
    fn rejects_esc_calibration_and_misplaced_bits() {
        // param7=1 是 ESC 电调校准：曾经被当成「罗盘校准」从界面上发出去
        assert!(parse(&json!({"command": 241, "param7": 1})).is_err());
        // param6=1 是 ArduPilot 的「罗盘电机干扰」，不是加速度计
        assert!(parse(&json!({"command": 241, "param6": 1})).is_err());
        // param5=3 根本不存在
        assert!(parse(&json!({"command": 241, "param5": 3})).is_err());
        // 两个位同时置不是一件事
        assert!(parse(&json!({"command": 241, "param1": 1, "param5": 1})).is_err());
    }

    #[test]
    fn mag_cal_mask_and_save_flags() {
        assert!(parse(&json!({"command": 42424, "param1": 1, "param3": 1})).is_ok());
        assert!(parse(&json!({"command": 42424, "param1": 7, "param3": 1})).is_ok());
        // 掩码 0 = 没有罗盘要校，这条命令没有意义
        assert!(parse(&json!({"command": 42424, "param1": 0, "param3": 1})).is_err());
        assert!(parse(&json!({"command": 42424, "param1": 8})).is_err());
        // 不让飞控自己重试：进度与结果由地面站跟踪
        assert!(parse(&json!({"command": 42424, "param1": 1, "param2": 2})).is_err());
        // 不支持延迟启动 / 自动重启
        assert!(parse(&json!({"command": 42424, "param1": 1, "param4": 1})).is_err());
        // 取消罗盘校准在名单里
        assert!(parse(&json!({"command": 42426})).is_ok());
    }

    #[test]
    fn accelcal_vehicle_pos_range() {
        for pos in 1..=6 {
            assert!(parse(&json!({"command": 42429, "param1": pos})).is_ok());
        }
        assert!(parse(&json!({"command": 42429, "param1": 0})).is_err());
        assert!(parse(&json!({"command": 42429, "param1": 7})).is_err());
    }

    /// 云台 v2 角度模式：pitch/yaw ±180、速率为 0、flags/device 整数。
    #[test]
    fn gimbal_v2_validates_angle_mode() {
        assert!(parse(&json!({"command": 1000, "param1": -30, "param2": 90, "param5": 2})).is_ok());
        // 角度越界
        assert!(parse(&json!({"command": 1000, "param1": -181, "param2": 0})).is_err());
        assert!(parse(&json!({"command": 1000, "param1": 0, "param2": 181})).is_err());
        // 速率模式不支持（JSON 通道无法用 NaN 表达"这一轴不设置"）
        assert!(parse(&json!({"command": 1000, "param1": 0, "param2": 0, "param3": 5})).is_err());
        assert!(parse(&json!({"command": 1000, "param4": -5})).is_err());
        // flags / device 必须是整数位域
        assert!(parse(&json!({"command": 1000, "param5": 2.5})).is_err());
        assert!(parse(&json!({"command": 1000, "param5": 256})).is_err());
        assert!(parse(&json!({"command": 1000, "param7": 1.5})).is_err());
    }

    /// ROI(195) 坐标必须显式给出，不能有缺省 (0,0,0) 的静默指向。
    #[test]
    fn roi_requires_explicit_coordinates() {
        assert!(
            parse(&json!({"command": 195, "param5": 39.9, "param6": 116.3, "param7": 100})).is_ok()
        );
        assert!(
            parse(&json!({"command": 195})).is_err(),
            "missing all coordinates must be rejected"
        );
        assert!(
            parse(&json!({"command": 195, "param5": 39.9, "param6": 116.3})).is_err(),
            "missing altitude"
        );
        assert!(
            parse(&json!({"command": 195, "param5": 91, "param6": 116.3, "param7": 100})).is_err()
        );
        assert!(
            parse(&json!({"command": 195, "param5": 39.9, "param6": 181, "param7": 100})).is_err()
        );
    }

    /// 按距离触发拍照(206)：距离非负、快门 -1..1000、立即触发 0/1、相机 id 整数。
    #[test]
    fn cam_trigg_dist_validates() {
        assert!(parse(&json!({"command": 206, "param1": 30})).is_ok());
        assert!(
            parse(&json!({"command": 206, "param1": 0, "param3": 1})).is_ok(),
            "stop triggering + take a photo immediately"
        );
        assert!(parse(&json!({"command": 206, "param1": -1})).is_err());
        assert!(parse(&json!({"command": 206, "param2": -2})).is_err());
        assert!(parse(&json!({"command": 206, "param3": 2})).is_err());
        assert!(parse(&json!({"command": 206, "param4": 1.5})).is_err());
    }
}
