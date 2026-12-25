//! scurve_tool — ArduPilot S 曲线航点速度规划（对标 WebTools SCurveTool 的原生 Rust 实现）。
//!
//! 原生 Rust 重写：不内嵌 WebTools 的页面、JS、WASM 或资源；只按 GPL-3.0 来源改写算法。
//!
//! ## 来源与许可
//!
//! - 上游页面/包装：GPL-3.0-only，https://github.com/ArduPilot/WebTools ，commit
//!   6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49；参考 SCurveTool/SCurveTool.js、
//!   SCurveTool/index.html（表单 id 与默认值）、SCurveTool/ardupilot/bindings.cpp
//!   （WASM 暴露的调用顺序/1D 曲线采样）、SCurveTool/params.json。
//! - 被编译进 wpnav.wasm 的 ArduPilot 算法：commit
//!   f3836cfae71dd57a998e539b1ee6a6cd647a9227（WebTools modules/ardupilot 子模块），
//!   libraries/AP_Math/SCurve.cpp/.h、libraries/AC_WPNav/AC_WPNav.cpp/.h、
//!   libraries/AP_Math/control.cpp 的 kinematic_limit()，以及
//!   SCurveTool/ardupilot/stubs/AC_AttitudeControl/AC_PosControl.h 的桩语义。
//! - 修改说明：C++/JS 逻辑逐式改写为 f32 Rust（保留 23 段 S 曲线分段、7 段加速度/速度变化/
//!   减速度、raised-cosine jerk、Snap=ΔJerk/dt、三点转弯混合、航点半径判定与 400 Hz 仿真），
//!   未复制任何页面/绘图/资源；输出改为 JSON（抽稀曲线 + 指标 + warnings）。仅实现本工具用到的
//!   直线航段（arc_rad=0）：ARC_WAYPOINT 圆弧段未移植（WebTools 表单也不暴露 arc_rad）。
//!
//! ## 算法要点
//!
//! 1. 运动学限制（AC_WPNav::calc_scurve_jerk_and_snap + SCurve::set_kinematic_limits）：
//!    - jerk_max = min(ATC_RATE_R_MAX, ATC_RATE_P_MAX) 转 rad/s × g；若两者为 0（禁用）则取 WP_JERK，
//!      否则取 min(该值, WP_JERK)。
//!    - snap_max = jerk_max × π / (2 × max(ATC_INPUT_TC, 0.1))；若 ATC_ACC_R/P_MAX>0，再被
//!      min(roll,pitch accel) 转 rad/s² × g 约束；最后 ×0.5（50% 安全余量）。
//!    - 沿航段方向的方向性限速/限加速（kinematic_limit）：斜爬/斜降时取水平/垂直限幅中更紧者。
//!    - WP_SPD_UP 用于上升（NED z 负方向）、WP_SPD_DN 用于下降；WP_ACC_Z 为垂直加速度。
//!    - WP_ACC=0 时按上游回退 2.5 m/s²；WP_ACC_CNR=0 时转角加速度 = 2×WP_ACC。
//! 2. 1D S 曲线（AP_Math/SCurve.cpp 完整移植）：23 段时间轴（1 初始、7 加速、7 速度调整、1 匀速、
//!    7 减速），每 7 段 = raised-cosine 加 jerk（POSITIVE_JERK）/ 常 jerk / raised-cosine 减 jerk；
//!    calculate_path 按 5 种解（0/2/5/7 段）求 tj,t2,t4,t6 与 Jm；get_jerk_accel_vel_pos_at_time
//!    给出解析 (jerk, accel, vel, pos)。速度变化段与减速度段按上游同样方式拼接。
//! 3. 3D 目标轨迹（AC_WPNav::advance_wp_target_along_track 在 WebTools 桩下的行为）：
//!    - 每个 2.5 ms 步：prev_leg 位置（相对上一航点）+ this_leg 1D 位置沿航段投影；
//!      fast waypoint（已预载下一航点）时在减速段做“转弯中点”混合：当转向中点位于航点半径内、
//!      速度低于两段最小限速、水平加速度 < 转角加速度、|垂直加速度| < 垂直限幅时提前启动 next_leg；
//!      下一段已经启动且 next_leg.time ≥ this_leg 剩余时间时判定本段完成。
//!    - 到达判定：fast waypoint 以 S 曲线完成为准；否则要求上一步目标位置距航点 ≤ WP_RADIUS_M。
//!    - 与 WebTools 一致：仿真步长固定 1/400 s、上限 1000 s；到达后按 JS 循环顺序加载
//!      point3/point4 并记录下一段 1D 曲线。PSC_* 整形参数与 ATC_RATE_FF_ENAB 在 WebTools 桩中
//!      不进入 S 曲线（位置控制器是直通桩：pos_error=0、vel_estimate=vel_desired，kP/滤波不影响
//!      轨迹），因此本实现接受并回显这些字段但不改变结果（与真实 WebTools 页面一致，非差异）。
//! 4. 1D 采样：WebTools bindings.cpp 的 get_current_1D_curve(dt)：time_s 用 f32 累加（会产生约
//!    0.02 s/100 s 的累加漂移，是真实参考输出的特征，本实现保留），采样数 = int(time_end/dt)+1
//!    （再含 t=0）→ 实际点数 int(time_end/dt)+2；Snap = (jerk[i]-jerk[i-1])/dt，jerk[0]=snap[0]=0。
//!    3D 采样：t = (i+1)/400 s；3D jerk 为 accel 的后向差分（jerk[0]=0），与 SCurveTool.js 相同。
//!
//! ## 输入参数（params JSON 对象，全部可选；数值可为数字或数字字符串；键名大小写不敏感）
//!
//! 航点（WebTools 表单 id；单位 m；NED 内部 d=-up）：
//! - first_wp_x/y/z（P1 起点，默认 0/0/300）、curr_wp_x/y/z（P2，默认 300/300/150）、
//!   next_wp_x/y/z（P3，默认 70/35/80）、last_wp_x/y/z（P4，默认 100/250/80）。
//!
//! 参数（默认值与 SCurveTool/index.html 一致）：
//! - WP_SPD=10、WP_SPD_UP=2.5、WP_SPD_DN=1.5、WP_RADIUS_M=50、WP_ACC=2.5、WP_ACC_CNR=0、
//!   WP_ACC_Z=1.0、WP_JERK=1.0、ATC_RATE_R_MAX=0、ATC_RATE_P_MAX=0、ATC_ACC_R_MAX=1100、
//!   ATC_ACC_P_MAX=1100、ATC_INPUT_TC=0.15、ATC_RATE_FF_ENAB=1、PSC_JERK_NE=5.0、
//!   PSC_JERK_D=5.0、PSC_NE_POS_P=1.0、PSC_D_ACC_FLTT=0、PSC_D_ACC_FLTE=20。
//!
//! 选项：max_points（2..=2000，默认 2000；每序列最多输出的曲线点数，按索引均匀抽稀含首尾）。
//! 校验：非有限数、WP_SPD<=0、WP_SPD_UP/DN<=0、WP_ACC_Z<=0、WP_JERK<=0、WP_ACC<0、WP_ACC_CNR<0、
//! WP_RADIUS_M<0、ATC_*_MAX<0、ATC_INPUT_TC<0、PSC_NE_POS_P<=0、max_points 越界 → BadParams(中文)。
//! 与上游的“温和夹紧”一致：WP_SPD<0.01 夹到 0.01、WP_RADIUS_M<0.05 夹到 0.05、
//! ATC_INPUT_TC<0.1 按 0.1 计算，均会写 warning；WP_ACC=0→2.5、WP_ACC_CNR=0→2×WP_ACC 写 warning。
//! 不读取日志（SCurveTool 是纯参数型；传了 log 也忽略，log_used=false）。
//!
//! ## 结果 JSON schema（schema=1, kind="scurve_tool"）
//!
//! - schema: 1；kind: "scurve_tool"；log_used: false；model: "ardupilot-wpnav-scurve-rust"
//! - inputs: {waypoints:[{name:"P1".."P4", north_m,east_m,up_m,down_m}×4],
//!   params:{19 个参数的有效输入值（WP_SPD/WP_RADIUS_M 为夹紧前输入值，实际生效见 kinematics）},
//!   dt_s:0.0025, max_sim_time_s:1000, max_points}
//! - kinematics: {wp_speed_mps, wp_radius_m(生效值), snap_max_mps4, jerk_max_mps3,
//!   att_rate_limit_jerk_mps3|null(0 表示未启用角速率限幅), att_accel_limit_snap_mps4|null,
//!   accel_max_mps2(WP_ACC 生效值，0 时回退 2.5；沿轨实际加速度再由 kinematic_limit 按方向约束),
//!   accel_z_mps2(WP_ACC_Z), corner_accel_mps2(WP_ACC_CNR 或 2×WP_ACC), wp_acc_fallback_used,
//!   wp_acc_cnr_fallback_used, jerk_limited_by_attitude, snap_limited_by_attitude}
//! - legs: 3 项（P1→P2、P2→P3、P3→P4）：
//!   {index(1..3), from:[N,E,D], to:[N,E,D], distance_m(3D 弦长),
//!   duration_s(1D S 曲线计划时长 time_end), t0_s(在 3D 轨迹中的起点时刻),
//!   samples_1d(抽稀前 1D 采样数),
//!   peaks:{speed_mps, accel_mps2, jerk_mps3, snap_mps4}（1D 曲线的峰值）,
//!   curve:{t_s, pos_m, vel_mps, accel_mps2, jerk_mps3, snap_mps4}}
//!   curve.t_s 为任务绝对时间（= 该 leg 在 3D 轨迹中的起点 t0_s + 1D 曲线局部时间），与 WebTools
//!   SCurveLog 的 x 轴一致；各数组长度 = min（samples_1d, max_points）且首尾保留。
//! - trajectory（3D 目标轨迹，400 Hz 采样后抽稀，同一组下标）：
//!   {samples, t_s, pos_n_m, pos_e_m, pos_up_m, pos_d_m, vel_n_mps, vel_e_mps, vel_d_mps, vel_mps(模长),
//!   accel_n_mps2, accel_e_mps2, accel_d_mps2, accel_mps2(模长), jerk_mps3(模长, 后向差分),
//!   leg(1..3, 当前航段)}
//! - metrics: {legs:3, legs_completed(3=到达末航点), hit_time_limit, total_time_s,
//!   mission_distance_m(三段航点弦长之和), trajectory_distance_m(3D 采样折线长度),
//!   path_time_sum_s(三段 1D 计划时长之和), peak_speed_mps, peak_accel_mps2, peak_jerk_mps3,
//!   peak_climb_mps, peak_descent_mps, peak_horizontal_speed_mps,
//!   reached_steps:[到达事件所在 3D 采样下标]}, leg_switch_steps:[与 reached_steps 相同]
//! - warnings: [中文提示]；正常输入下数组均为有限数（NaN/Inf 经 r6 序列化为 null 并写 warning）。
//!
//! ## 已知未实现 / 与 WebTools 的差异
//!
//! - ARC_WAYPOINT 圆弧航段（arc_rad≠0）未实现：SCurveTool 页面不暴露该入口，始终按直线航段计算。
//! - set_speed_max / set_origin_speed_max / set_destination_speed_max 调速分支未实现（WebTools 包装只在
//!   初始化时一次性设定参数，运行中不调速；calculate_track 内部 V0=0、Vdest=0 已足够）。
//! - 不输出 3D 轨迹的 Plotly 球体/颜色条等展示层；3D 轨迹的 vel/accel 分量为本工具直接输出（WebTools
//!   只在图表颜色中展示模长）。
//! - 标称“黄金对标”以真实 WebTools 页面（Edge headless + CDP）在同一输入下的 SCurveLog 与 3D 采样为准，
//!   见 crates/logtools/tests/fixtures/scurve_tool/；本实现逐式移植，参考页面实测峰值时长/峰值/采样
//!   与容差在夹具中。WebTools 的 f32 时间累加漂移被有意保留，因此 curve.t_s 末点 ≈ time_end + 漂移。
//! - 当输入导致 S 曲线 calculate_path 无解（如极小航段/极端限幅）时，上游会把该段回退为 0 长度
//!   （WebTools 页面会得到几乎不动的轨迹）；本实现同样回退并写 warning。
//! - 上游 SCurve.cpp 的 solution-5 三次项公式（q/x + x，两个同号立方根）被原样保留；在常规输入下它不
//!   起作用（由 max 项决定），移植时未按数学推导“纠正”，以保持与参考输出一致。

use serde_json::{Map, Value, json};

use crate::{Ctl, ToolError};

const GRAVITY_MSS: f32 = 9.80665;
const WP_SPD_MIN: f32 = 0.01;
const WP_RADIUS_MIN: f32 = 0.05;
const WPNAV_ACCELERATION_MS: f32 = 2.5;
/// WebTools SCurveTool.js 固定以 400 Hz 等价步长运行：const dt = 1/400。
const DT_S: f32 = 1.0 / 400.0;
const DT_S64: f64 = 0.0025;
const SIM_TIME_LIMIT_S: f64 = 1000.0;
const MAX_POINTS: usize = 2000;
const MAX_POINTS_LIMIT: usize = 2000;

// ---------------------------------------------------------------------------
// 小工具（对应 ArduPilot AP_Math 的 is_zero / is_positive / is_negative /
// safe_sqrt / sq；全部 f32，保持与 wasm 中 f32 语义一致）
// ---------------------------------------------------------------------------

#[inline]
fn is_zero(x: f32) -> bool {
    x.abs() <= f32::EPSILON
}

#[inline]
fn is_positive(x: f32) -> bool {
    x >= f32::EPSILON
}

#[inline]
fn is_negative(x: f32) -> bool {
    x <= -f32::EPSILON
}

#[inline]
fn sq(x: f32) -> f32 {
    x * x
}

#[inline]
fn safe_sqrt(x: f32) -> f32 {
    if x >= 0.0 { x.sqrt() } else { 0.0 }
}

#[inline]
fn radians(deg: f32) -> f32 {
    deg * (std::f32::consts::PI / 180.0)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct V3 {
    x: f32,
    y: f32,
    z: f32,
}

impl V3 {
    fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
    fn zero() -> Self {
        Self::default()
    }
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
    fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }
    fn length_squared(self) -> f32 {
        self.x * self.x + self.y * self.y + self.z * self.z
    }
    fn length(self) -> f32 {
        self.length_squared().sqrt()
    }
    /// 对应 Vector3f::normalized()：零向量返回零向量。
    fn normalized(self) -> Self {
        let len = self.length();
        if len > 0.0 {
            self.scale(1.0 / len)
        } else {
            Self::zero()
        }
    }
    fn is_zero_vec(self) -> bool {
        is_zero(self.x) && is_zero(self.y) && is_zero(self.z)
    }
}

// ---------------------------------------------------------------------------
// AP_Math/control.cpp: kinematic_limit（方向性速度/加速度限幅）
// ---------------------------------------------------------------------------

fn kinematic_limit_dir(direction: V3, max_xy: f32, max_z_neg: f32, max_z_pos: f32) -> f32 {
    if is_zero(direction.length_squared()) {
        return 0.0;
    }
    let segment_length_xy = (direction.x * direction.x + direction.y * direction.y).sqrt();
    kinematic_limit(segment_length_xy, direction.z, max_xy, max_z_neg, max_z_pos)
}

fn kinematic_limit(
    mut segment_length_xy: f32,
    mut segment_length_z: f32,
    mut max_xy: f32,
    mut max_z_neg: f32,
    mut max_z_pos: f32,
) -> f32 {
    if is_zero(max_xy) || is_zero(max_z_pos) || is_zero(max_z_neg) {
        return 0.0;
    }
    max_xy = max_xy.abs();
    max_z_pos = max_z_pos.abs();
    max_z_neg = max_z_neg.abs();

    let length = safe_sqrt(sq(segment_length_xy) + sq(segment_length_z));
    if !is_positive(length) {
        return 0.0;
    }
    segment_length_xy /= length;
    segment_length_z /= length;

    if is_zero(segment_length_xy) {
        return if is_positive(segment_length_z) {
            max_z_pos
        } else {
            max_z_neg
        };
    }
    if is_zero(segment_length_z) {
        return max_xy;
    }

    let slope = segment_length_z / segment_length_xy;
    if is_positive(slope) {
        if slope.abs() < max_z_pos / max_xy {
            return max_xy / segment_length_xy;
        }
        return (max_z_pos / segment_length_z).abs();
    }
    if slope.abs() < max_z_neg / max_xy {
        return max_xy / segment_length_xy;
    }
    (max_z_neg / segment_length_z).abs()
}

// ---------------------------------------------------------------------------
// AP_Math/SCurve.cpp — 1D S 曲线（23 段）逐式移植
// ---------------------------------------------------------------------------

const SEG_INIT: usize = 0;
const SEG_ACCEL_END: usize = 7;
const SEG_SPEED_CHANGE_END: usize = 14;
const SEG_DECEL_START: usize = 15;
const SEG_DECEL_END: usize = 22;
const SEGMENTS_MAX: usize = 23;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
enum SegType {
    #[default]
    ConstJerk,
    PosJerk,
    NegJerk,
}

#[derive(Clone, Copy, Debug, Default)]
struct Segment {
    jerk_ref: f32,
    seg_type: SegType,
    end_time: f32,
    end_accel: f32,
    end_vel: f32,
    end_pos: f32,
}

#[derive(Clone, Debug)]
struct SCurve {
    snap_max: f32,
    jerk_max: f32,
    accel_max: f32,
    accel_z_max: f32,
    vel_max: f32,
    time: f32,
    num_segs: usize,
    segment: [Segment; SEGMENTS_MAX],
    seg_delta: V3,
    seg_length: f32,
}

impl Default for SCurve {
    fn default() -> Self {
        Self::new()
    }
}

impl SCurve {
    fn new() -> Self {
        let mut sc = Self {
            snap_max: 0.0,
            jerk_max: 0.0,
            accel_max: 0.0,
            accel_z_max: 0.0,
            vel_max: 0.0,
            time: 0.0,
            num_segs: 0,
            segment: [Segment::default(); SEGMENTS_MAX],
            seg_delta: V3::zero(),
            seg_length: 0.0,
        };
        sc.init();
        sc
    }

    /// SCurve::init()：注意上游不清 accel_z_max（本实现同样保留，供 turn 判定使用）。
    fn init(&mut self) {
        self.snap_max = 0.0;
        self.jerk_max = 0.0;
        self.accel_max = 0.0;
        self.vel_max = 0.0;
        self.time = 0.0;
        self.num_segs = SEG_INIT;
        self.add_segment(0.0, SegType::ConstJerk, 0.0, 0.0, 0.0, 0.0);
        self.seg_delta = V3::zero();
        self.seg_length = 0.0;
    }

    /// SCurve::calculate_track（仅直线航段；WebTools 的 SCurveTool 表单始终 arc_rad=0）。
    #[allow(clippy::too_many_arguments)]
    fn calculate_track(
        &mut self,
        origin: V3,
        destination: V3,
        mut speed_xy: f32,
        speed_up: f32,
        speed_down: f32,
        accel_xy: f32,
        accel_z: f32,
        accel_c: f32,
        snap_maximum: f32,
        jerk_maximum: f32,
    ) {
        self.init();

        speed_xy = speed_xy.abs();
        let speed_up = speed_up.abs();
        let speed_down = speed_down.abs();
        let accel_xy = accel_xy.abs();
        let accel_z = accel_z.abs();
        let _ = accel_c;

        self.seg_delta = destination.sub(origin);
        if self.seg_delta.is_zero_vec() || is_zero(self.seg_delta.length_squared()) {
            self.seg_delta = V3::zero();
            return;
        }

        // arc_rad=0 → 始终走直线分支（上游 calculate_track 的 straight segment 分支）：
        // seg_length = |seg_delta|（3D 弦长；纯垂直航段时水平弦长为 0，仍走直线分支）。
        self.seg_length = self.seg_delta.length();
        if is_zero(self.seg_length) {
            self.seg_delta = V3::zero();
            return;
        }

        self.snap_max = snap_maximum;
        self.jerk_max = jerk_maximum;

        // set_kinematic_limits：沿航段方向取水平/垂直限幅中更紧者。
        let direction = destination.sub(origin);
        let track_speed_max = kinematic_limit_dir(direction, speed_xy, speed_up, speed_down);
        let track_accel_max = kinematic_limit_dir(direction, accel_xy, accel_z, accel_z);
        self.vel_max = track_speed_max;
        self.accel_max = track_accel_max;
        self.accel_z_max = accel_z;

        if !is_positive(self.snap_max)
            || !is_positive(self.jerk_max)
            || !is_positive(self.accel_max)
            || !is_positive(self.vel_max)
        {
            // 上游：INTERNAL_ERROR + 保留零长度路径（num_segs=1）。
            return;
        }

        self.add_segments(self.seg_length);

        if !self.valid() {
            self.init();
        }
    }

    fn time_end(&self) -> f32 {
        if self.num_segs != SEGMENTS_MAX {
            return 0.0;
        }
        self.segment[SEG_DECEL_END].end_time
    }

    fn get_time_remaining(&self) -> f32 {
        if self.num_segs != SEGMENTS_MAX {
            return 0.0;
        }
        self.segment[SEG_DECEL_END].end_time - self.time
    }

    fn finished(&self) -> bool {
        self.time >= self.time_end()
    }

    fn time_accel_end(&self) -> f32 {
        if self.num_segs != SEGMENTS_MAX {
            return 0.0;
        }
        self.segment[SEG_ACCEL_END].end_time
    }

    fn time_decel_start(&self) -> f32 {
        if self.num_segs != SEGMENTS_MAX {
            return 0.0;
        }
        self.segment[SEG_DECEL_START].end_time
    }

    fn advance_time(&mut self, dt: f32) {
        self.time = (self.time + dt).min(self.time_end());
    }

    fn add_segment(
        &mut self,
        end_time: f32,
        seg_type: SegType,
        jerk_ref: f32,
        end_accel: f32,
        end_vel: f32,
        end_pos: f32,
    ) {
        let idx = self.num_segs;
        self.segment[idx] = Segment {
            jerk_ref,
            seg_type,
            end_time,
            end_accel,
            end_vel,
            end_pos,
        };
        self.num_segs += 1;
    }

    fn prev_seg(&self) -> Segment {
        self.segment[self.num_segs - 1]
    }

    /// add_segment_const_jerk：jerk 恒为 J0；tj<=0 时复制上一段（jerk_ref 仍写 J0）。
    fn add_segment_const_jerk(&mut self, tj: f32, j0: f32) {
        if !is_positive(tj) {
            let p = self.prev_seg();
            self.add_segment(
                p.end_time,
                SegType::ConstJerk,
                j0,
                p.end_accel,
                p.end_vel,
                p.end_pos,
            );
            return;
        }
        let p = self.prev_seg();
        let t = p.end_time + tj;
        let a = p.end_accel + j0 * tj;
        let v = p.end_vel + p.end_accel * tj + 0.5 * j0 * sq(tj);
        let pos = p.end_pos
            + p.end_vel * tj
            + 0.5 * p.end_accel * sq(tj)
            + (1.0 / 6.0) * j0 * tj * tj * tj;
        self.add_segment(t, SegType::ConstJerk, j0, a, v, pos);
    }

    /// add_segment_incr_jerk：raised-cosine 递增 jerk。
    fn add_segment_incr_jerk(&mut self, tj: f32, jm: f32) {
        if !is_positive(tj) {
            let p = self.prev_seg();
            self.add_segment(
                p.end_time,
                SegType::ConstJerk,
                0.0,
                p.end_accel,
                p.end_vel,
                p.end_pos,
            );
            return;
        }
        let beta = std::f32::consts::PI / tj;
        let alpha = jm * 0.5;
        let at = alpha * tj;
        let vt = alpha * (sq(tj) * 0.5 - 2.0 / sq(beta));
        let pt = alpha * ((-1.0 / sq(beta)) * tj + (1.0 / 6.0) * tj * tj * tj);
        let p = self.prev_seg();
        let t = p.end_time + tj;
        let a = p.end_accel + at;
        let v = p.end_vel + p.end_accel * tj + vt;
        let pos = p.end_pos + p.end_vel * tj + 0.5 * p.end_accel * sq(tj) + pt;
        self.add_segment(t, SegType::PosJerk, jm, a, v, pos);
    }

    /// add_segment_decr_jerk：raised-cosine 递减 jerk。
    fn add_segment_decr_jerk(&mut self, tj: f32, jm: f32) {
        if !is_positive(tj) {
            let p = self.prev_seg();
            self.add_segment(
                p.end_time,
                SegType::ConstJerk,
                0.0,
                p.end_accel,
                p.end_vel,
                p.end_pos,
            );
            return;
        }
        let beta = std::f32::consts::PI / tj;
        let alpha = jm * 0.5;
        let at = alpha * tj;
        let vt = alpha * (sq(tj) * 0.5 - 2.0 / sq(beta));
        let pt = alpha * ((-1.0 / sq(beta)) * tj + (1.0 / 6.0) * tj * tj * tj);
        let a2t = jm * tj;
        let v2t = jm * sq(tj);
        let p2t = alpha * ((-1.0 / sq(beta)) * 2.0 * tj + (4.0 / 3.0) * tj * tj * tj);
        let p = self.prev_seg();
        let t = p.end_time + tj;
        let a = (p.end_accel - at) + a2t;
        let v = (p.end_vel - vt) + (p.end_accel - at) * tj + v2t;
        let pos =
            (p.end_pos - pt) + (p.end_vel - vt) * tj + 0.5 * (p.end_accel - at) * sq(tj) + p2t;
        self.add_segment(t, SegType::NegJerk, jm, a, v, pos);
    }

    fn add_segments_jerk(&mut self, tj: f32, jm: f32, tcj: f32) {
        self.add_segment_incr_jerk(tj, jm);
        self.add_segment_const_jerk(tcj, jm);
        self.add_segment_decr_jerk(tj, jm);
    }

    /// add_segments(L)：完整 23 段（1 初始 + 7 加速 + 7 速度调整 + 1 匀速 + 7 减速）。
    fn add_segments(&mut self, l: f32) {
        if is_zero(l) {
            return;
        }
        let (jm, tj, t2, t4, t6) = calculate_path(
            self.snap_max,
            self.jerk_max,
            0.0,
            self.accel_max,
            self.vel_max,
            l * 0.5,
        );

        self.add_segments_jerk(tj, jm, t2);
        self.add_segment_const_jerk(t4, 0.0);
        self.add_segments_jerk(tj, -jm, t6);
        self.segment[SEG_ACCEL_END].end_accel = 0.0;

        for _ in 0..7 {
            self.add_segment_const_jerk(0.0, 0.0);
        }

        let last_vel = self.segment[SEG_SPEED_CHANGE_END].end_vel;
        let last_pos = self.segment[SEG_SPEED_CHANGE_END].end_pos;
        let t15 = if last_vel != 0.0 {
            (0.0f32).max((l - 2.0 * last_pos) / last_vel)
        } else {
            0.0
        };
        self.add_segment_const_jerk(t15, 0.0);

        self.add_segments_jerk(tj, -jm, t6);
        self.add_segment_const_jerk(t4, 0.0);
        self.add_segments_jerk(tj, jm, t2);

        self.segment[SEG_DECEL_END].end_accel = 0.0;
        self.segment[SEG_DECEL_END].end_vel = 0.0;
    }

    /// SCurve::valid()：段数/有限性/单调性/末段零加速度检查。
    fn valid(&self) -> bool {
        if self.num_segs != SEGMENTS_MAX {
            return false;
        }
        for i in 0..self.num_segs {
            let s = &self.segment[i];
            if !s.jerk_ref.is_finite()
                || !s.end_time.is_finite()
                || !s.end_accel.is_finite()
                || !s.end_vel.is_finite()
                || is_negative(s.end_vel)
                || !s.end_pos.is_finite()
            {
                return false;
            }
            if i >= 1 {
                let p = &self.segment[i - 1];
                if is_negative(s.end_time - p.end_time) || is_negative(s.end_pos - p.end_pos) {
                    return false;
                }
            }
        }
        is_zero(self.segment[self.num_segs - 1].end_accel)
    }

    /// get_jerk_accel_vel_pos_at_time：解析求 time_now 处的 (jerk, accel, vel, pos)。
    fn get_jerk_accel_vel_pos_at_time(&self, time_now: f32) -> (f32, f32, f32, f32) {
        if self.num_segs != SEGMENTS_MAX {
            return (0.0, 0.0, 0.0, 0.0);
        }
        let mut pnt = self.num_segs;
        for i in 0..self.num_segs {
            if time_now < self.segment[self.num_segs - 1 - i].end_time {
                pnt = self.num_segs - 1 - i;
            }
        }
        let (jtype, jm, tj, t0, a0, v0, p0);
        if pnt == 0 {
            jtype = SegType::ConstJerk;
            jm = 0.0;
            tj = 0.0;
            let s = &self.segment[0];
            t0 = s.end_time;
            a0 = s.end_accel;
            v0 = s.end_vel;
            p0 = s.end_pos;
        } else if pnt == self.num_segs {
            jtype = SegType::ConstJerk;
            jm = 0.0;
            tj = 0.0;
            let s = &self.segment[self.num_segs - 1];
            t0 = s.end_time;
            a0 = s.end_accel;
            v0 = s.end_vel;
            p0 = s.end_pos;
        } else {
            let s = &self.segment[pnt];
            let prev = &self.segment[pnt - 1];
            jtype = s.seg_type;
            jm = s.jerk_ref;
            tj = s.end_time - prev.end_time;
            t0 = prev.end_time;
            a0 = prev.end_accel;
            v0 = prev.end_vel;
            p0 = prev.end_pos;
        }
        let tau = time_now - t0;
        let (jt, at, vt, pt) = match jtype {
            SegType::ConstJerk => calc_javp_const_jerk(tau, jm, a0, v0, p0),
            SegType::PosJerk => calc_javp_incr_jerk(tau, tj, jm, a0, v0, p0),
            SegType::NegJerk => calc_javp_decr_jerk(tau, tj, jm, a0, v0, p0),
        };
        (jt, at, vt, pt.max(0.0))
    }

    /// move_from_pos_vel_accel：推进本段 time 并把相对本段起点的位移/速度/加速度累加到目标。
    fn move_from_pos_vel_accel(&mut self, dt: f32, pos: &mut V3, vel: &mut V3, accel: &mut V3) {
        self.advance_time(dt);
        let (_, a, v, p) = self.get_jerk_accel_vel_pos_at_time(self.time);
        self.project_scurve_onto_track(a, v, p, pos, vel, accel);
    }

    /// move_to_pos_vel_accel：相对本段终点的位移（pos -= seg_delta）。
    fn move_to_pos_vel_accel(&mut self, dt: f32, pos: &mut V3, vel: &mut V3, accel: &mut V3) {
        self.advance_time(dt);
        let (_, a, v, p) = self.get_jerk_accel_vel_pos_at_time(self.time);
        self.project_scurve_onto_track(a, v, p, pos, vel, accel);
        *pos = pos.sub(self.seg_delta);
    }

    /// 不推进 time，按给定时间求相对本段起点的位移并累加。
    fn move_from_time_pos_vel_accel(
        &self,
        time_now: f32,
        pos: &mut V3,
        vel: &mut V3,
        accel: &mut V3,
    ) {
        let (_, a, v, p) = self.get_jerk_accel_vel_pos_at_time(time_now);
        self.project_scurve_onto_track(a, v, p, pos, vel, accel);
    }

    /// 直线航段投影：pos += path_unit * P；vel += path_unit * V；accel += path_unit * A。
    fn project_scurve_onto_track(
        &self,
        a: f32,
        v: f32,
        p: f32,
        pos: &mut V3,
        vel: &mut V3,
        accel: &mut V3,
    ) {
        if is_zero(self.seg_length) {
            return;
        }
        let path_unit = self.seg_delta.normalized();
        *pos = pos.add(path_unit.scale(p));
        *vel = vel.add(path_unit.scale(v));
        *accel = accel.add(path_unit.scale(a));
    }

    /// SCurve::advance_target_along_track：三点转弯混合 / fast waypoint 切换。
    /// 返回 true 表示本航段结束（s_finished）。
    #[allow(clippy::too_many_arguments)]
    fn advance_target_along_track(
        &mut self,
        prev_leg: &mut SCurve,
        next_leg: &mut SCurve,
        wp_radius: f32,
        accel_corner: f32,
        fast_waypoint: bool,
        dt: f32,
        target_pos: &mut V3,
        target_vel: &mut V3,
        target_accel: &mut V3,
    ) -> bool {
        prev_leg.move_to_pos_vel_accel(dt, target_pos, target_vel, target_accel);
        self.move_from_pos_vel_accel(dt, target_pos, target_vel, target_accel);
        let mut s_finished = self.finished();

        let time_to_destination = self.get_time_remaining();
        if fast_waypoint
            && is_zero(next_leg.time)
            && self.time >= self.time_decel_start()
            && self.get_time_remaining() <= next_leg.time_accel_end()
        {
            // 转向中点：this_leg 位置 + next_leg 位置 - this_leg 位移
            let mut turn_pos = self.seg_delta.scale(-1.0);
            let mut turn_vel = V3::zero();
            let mut turn_accel = V3::zero();
            self.move_from_time_pos_vel_accel(
                self.time + time_to_destination * 0.5,
                &mut turn_pos,
                &mut turn_vel,
                &mut turn_accel,
            );
            next_leg.move_from_time_pos_vel_accel(
                time_to_destination * 0.5,
                &mut turn_pos,
                &mut turn_vel,
                &mut turn_accel,
            );
            let speed_min = self.vel_max.min(next_leg.vel_max);
            let accel_z_lim = self.accel_z_max.min(next_leg.accel_z_max);
            let accel_corner_ok = accel_corner > 0.0;
            if turn_pos.length() < wp_radius
                && turn_vel.length() < speed_min
                && (turn_accel.x * turn_accel.x + turn_accel.y * turn_accel.y).sqrt() < accel_corner
                && turn_accel.z.abs() < accel_z_lim
                && accel_corner_ok
            {
                next_leg.move_from_pos_vel_accel(dt, target_pos, target_vel, target_accel);
            }
        } else if !is_zero(next_leg.time) {
            next_leg.move_from_pos_vel_accel(dt, target_pos, target_vel, target_accel);
            if next_leg.time >= self.get_time_remaining() {
                s_finished = true;
            }
        }
        s_finished
    }
}

/// calc_javp_for_segment_const_jerk
fn calc_javp_const_jerk(t: f32, j0: f32, a0: f32, v0: f32, p0: f32) -> (f32, f32, f32, f32) {
    let jt = j0;
    let at = a0 + j0 * t;
    let vt = v0 + a0 * t + 0.5 * j0 * (t * t);
    let pt = p0 + v0 * t + 0.5 * a0 * (t * t) + (1.0 / 6.0) * j0 * (t * t * t);
    (jt, at, vt, pt)
}

/// calc_javp_for_segment_incr_jerk：raised-cosine 递增 jerk。
fn calc_javp_incr_jerk(
    t: f32,
    tj: f32,
    jm: f32,
    a0: f32,
    v0: f32,
    p0: f32,
) -> (f32, f32, f32, f32) {
    if !is_positive(tj) {
        return (0.0, a0, v0, p0);
    }
    let alpha = jm * 0.5;
    let beta = std::f32::consts::PI / tj;
    let jt = alpha * (1.0 - (beta * t).cos());
    let at = a0 + alpha * t - (alpha / beta) * (beta * t).sin();
    let vt = v0 + a0 * t + (alpha * 0.5) * (t * t) + (alpha / (beta * beta)) * (beta * t).cos()
        - alpha / (beta * beta);
    let pt = p0
        + v0 * t
        + 0.5 * a0 * (t * t)
        + (-alpha / (beta * beta)) * t
        + alpha * (t * t * t) / 6.0
        + (alpha / (beta * beta * beta)) * (beta * t).sin();
    (jt, at, vt, pt)
}

/// calc_javp_for_segment_decr_jerk：raised-cosine 递减 jerk。
fn calc_javp_decr_jerk(
    t: f32,
    tj: f32,
    jm: f32,
    a0: f32,
    v0: f32,
    p0: f32,
) -> (f32, f32, f32, f32) {
    if !is_positive(tj) {
        return (0.0, a0, v0, p0);
    }
    let alpha = jm * 0.5;
    let beta = std::f32::consts::PI / tj;
    let at_ = alpha * tj;
    let vt_ = alpha * ((tj * tj) * 0.5 - 2.0 / (beta * beta));
    let pt_ = alpha * ((-1.0 / (beta * beta)) * tj + (1.0 / 6.0) * (tj * tj * tj));
    let w = beta * (t + tj);
    let jt = alpha * (1.0 - w.cos());
    let at = (a0 - at_) + alpha * (t + tj) - (alpha / beta) * w.sin();
    let vt = (v0 - vt_)
        + (a0 - at_) * t
        + 0.5 * alpha * (t + tj) * (t + tj)
        + (alpha / (beta * beta)) * w.cos()
        - alpha / (beta * beta);
    let pt = (p0 - pt_)
        + (v0 - vt_) * t
        + 0.5 * (a0 - at_) * (t * t)
        + (-alpha / (beta * beta)) * (t + tj)
        + (alpha / 6.0) * (t + tj) * (t + tj) * (t + tj)
        + (alpha / (beta * beta * beta)) * w.sin();
    (jt, at, vt, pt)
}

/// SCurve::calculate_path：求 (Jm_out, tj_out, t2_out, t4_out, t6_out)。
/// 返回值顺序与 C++ 输出参数一致；上游的 solution-5 三次项按原式保留（见模块头注释）。
fn calculate_path(
    sm: f32,
    jm_in: f32,
    v0: f32,
    am_in: f32,
    vm: f32,
    l: f32,
) -> (f32, f32, f32, f32, f32) {
    let mut jm_out = 0.0f32;
    let mut tj_out = 0.0f32;
    let mut t2_out = 0.0f32;
    let mut t4_out = 0.0f32;
    let mut t6_out = 0.0f32;

    if !is_positive(sm)
        || !is_positive(jm_in)
        || !is_positive(am_in)
        || !is_positive(vm)
        || !is_positive(l)
    {
        return (jm_out, tj_out, t2_out, t4_out, t6_out);
    }
    if v0 >= vm {
        return (jm_out, tj_out, t2_out, t4_out, t6_out);
    }

    let mut jm = jm_in;
    let mut am = am_in;
    let mut tj = jm * std::f32::consts::PI / (2.0 * sm);
    let at = am
        .min((vm - v0) / (2.0 * tj))
        .min((l + 4.0 * v0 * tj) / (4.0 * sq(tj)));

    if at.abs() < jm * tj {
        if is_zero(v0) {
            // 零初速：收缩 jerk 时间，使加速度/速度/距离刚好可达（solution 0/2）。
            tj = tj
                .min(((l * std::f32::consts::PI) / (8.0 * sm)).powf(1.0 / 4.0))
                .min(((vm * std::f32::consts::PI) / (4.0 * sm)).powf(1.0 / 3.0))
                .min(safe_sqrt((am * std::f32::consts::PI) / (2.0 * sm)));
            jm = 2.0 * sm * tj / std::f32::consts::PI;
            am = jm * tj;
        } else {
            am = at;
            jm = am / tj;
        }
        if vm <= v0 + 2.0 * am * tj || l <= 4.0 * v0 * tj + 4.0 * am * sq(tj) {
            t2_out = 0.0;
            t4_out = 0.0;
            t6_out = 0.0;
        } else {
            t2_out = 0.0;
            t4_out = t4_quadratic(am, jm, v0, vm, l, tj);
            t6_out = 0.0;
        }
    } else if vm < v0 + am * tj + (am * am) / jm
        || l < (1.0 / (jm * jm)) * (am * am * am + am * jm * (v0 * 2.0 + am * tj * 2.0))
            + v0 * tj * 2.0
            + am * (tj * tj)
    {
        // solution 5: t6 t4 t2 = 1 0 1
        let a = jm * jm;
        let tjs = tj * tj;
        let root = safe_sqrt((v0 * -4.0 + vm * 4.0 + jm * tjs) / jm);
        let term_a = jm * (tj + root) * (-0.5);
        let term_b = jm * (tj - root) * (-0.5);

        let q = a * tjs * (1.0 / 9.0) - jm * v0 * (2.0 / 3.0);
        let inside = -a * l * 0.5 + (a * jm) * (tjs * tj) * (8.0 / 27.0)
            - jm * tj * (a * tjs + jm * v0 * 2.0) * (1.0 / 3.0)
            + a * v0 * tj;
        let disc = safe_sqrt(sq(inside) - q * q * q);
        let xbase = disc + a * l * 0.5 - (a * jm) * (tjs * tj) * (8.0 / 27.0)
            + jm * tj * (a * tjs + jm * v0 * 2.0) * (1.0 / 3.0)
            - a * v0 * tj;
        let x = xbase.powf(1.0 / 3.0);
        let cubic = if x > 0.0 {
            jm * tj * (-2.0 / 3.0) + q / x + x
        } else {
            f32::NAN
        };
        am = am.min(term_a.max(term_b)).min(cubic);
        t2_out = am / jm - tj;
        t4_out = 0.0;
        t6_out = t2_out;
    } else {
        // solution 7: t6 t4 t2 = 1 1 1
        t2_out = am / jm - tj;
        t4_out = t4_quadratic(am, jm, v0, vm, l, tj);
        t6_out = t2_out;
    }
    tj_out = tj;
    jm_out = jm;

    if !jm_out.is_finite()
        || is_negative(jm_out)
        || !tj_out.is_finite()
        || is_negative(tj_out)
        || !t2_out.is_finite()
        || is_negative(t2_out)
        || !t4_out.is_finite()
        || is_negative(t4_out)
        || !t6_out.is_finite()
        || is_negative(t6_out)
    {
        jm_out = 0.0;
        t2_out = 0.0;
        t4_out = 0.0;
        t6_out = 0.0;
    }
    (jm_out, tj_out, t2_out, t4_out, t6_out)
}

/// calculate_path 中 solution 2/7 的 t4 二次方程解（含上游的 MIN/MAX 选择）。
fn t4_quadratic(am: f32, jm: f32, v0: f32, vm: f32, l: f32, tj: f32) -> f32 {
    let a2 = am * am;
    let disc = a2 * a2 * 0.25
        + jm * jm * (v0 * v0)
        + a2 * (jm * jm) * (tj * tj) * 0.25
        + am * (jm * jm) * l * 2.0
        - a2 * jm * v0
        + a2 * am * jm * tj * 0.5
        - am * (jm * jm) * v0 * tj;
    let s = safe_sqrt(disc);
    let base = a2 * (-3.0 / 2.0) - jm * v0 - am * jm * tj * (3.0 / 2.0);
    let r1 = (base + s) / (am * jm);
    let r2 = (base - s) / (am * jm);
    let first = -(v0 - vm + am * tj + a2 / jm) / am;
    first.min(r1.max(r2)).max(0.0)
}

// ---------------------------------------------------------------------------
// 输入解析 / 校验 / 有效运动学参数
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct RawParams {
    wp_spd: f32,
    wp_spd_up: f32,
    wp_spd_dn: f32,
    wp_radius: f32,
    wp_acc: f32,
    wp_acc_cnr: f32,
    wp_acc_z: f32,
    wp_jerk: f32,
    atc_rate_r_max: f32,
    atc_rate_p_max: f32,
    atc_acc_r_max: f32,
    atc_acc_p_max: f32,
    atc_input_tc: f32,
    atc_rate_ff_enab: f32,
    psc_jerk_ne: f32,
    psc_jerk_d: f32,
    psc_ne_pos_p: f32,
    psc_d_acc_fltt: f32,
    psc_d_acc_flte: f32,
}

impl Default for RawParams {
    fn default() -> Self {
        Self {
            wp_spd: 10.0,
            wp_spd_up: 2.5,
            wp_spd_dn: 1.5,
            wp_radius: 50.0,
            wp_acc: 2.5,
            wp_acc_cnr: 0.0,
            wp_acc_z: 1.0,
            wp_jerk: 1.0,
            atc_rate_r_max: 0.0,
            atc_rate_p_max: 0.0,
            atc_acc_r_max: 1100.0,
            atc_acc_p_max: 1100.0,
            atc_input_tc: 0.15,
            atc_rate_ff_enab: 1.0,
            psc_jerk_ne: 5.0,
            psc_jerk_d: 5.0,
            psc_ne_pos_p: 1.0,
            psc_d_acc_fltt: 0.0,
            psc_d_acc_flte: 20.0,
        }
    }
}

#[derive(Clone, Debug)]
struct Inputs {
    /// 4 个航点，NED（m）：x=North, y=East, z=Down（= -Up）。
    wp: [V3; 4],
    raw: RawParams,
    max_points: usize,
}

#[derive(Clone, Debug, Default)]
struct Kinematics {
    wp_speed_mps: f32,
    wp_radius_m: f32,
    snap_max_mps4: f32,
    jerk_max_mps3: f32,
    att_rate_limit_jerk_mps3: Option<f32>,
    att_accel_limit_snap_mps4: Option<f32>,
    accel_max_mps2: f32,
    accel_z_mps2: f32,
    corner_accel_mps2: f32,
    wp_acc_fallback_used: bool,
    wp_acc_cnr_fallback_used: bool,
    jerk_limited_by_attitude: bool,
    snap_limited_by_attitude: bool,
}

fn parse_number(key: &str, v: &Value) -> Result<f32, ToolError> {
    let f: f64 = match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| {
            ToolError::BadParams(i18n::tr!(
                "be.lt_kin.scurve.param_not_valid_number",
                "key" => key
            ))
        })?,
        Value::String(s) => s.trim().parse::<f64>().map_err(|_| {
            ToolError::BadParams(i18n::tr!(
                "be.lt_kin.scurve.param_not_valid_number_detail",
                "key" => key,
                "value" => format!("{s:?}")
            ))
        })?,
        Value::Bool(_) => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.scurve.param_must_be_number_bool_only_ff",
                "key" => key
            )));
        }
        Value::Null => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.common.param_cannot_be_null",
                "key" => key
            )));
        }
        _ => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.scurve.param_must_be_number",
                "key" => key
            )));
        }
    };
    if !f.is_finite() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.param_must_be_finite_number",
            "key" => key
        )));
    }
    let f32v = f as f32;
    if !f32v.is_finite() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.param_value_too_large",
            "key" => key
        )));
    }
    Ok(f32v)
}

fn check_wp_bounds(name: &str, p: V3) -> Result<(), ToolError> {
    if p.x.abs() > 1.0e6 || p.y.abs() > 1.0e6 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.wp_north_east_out_of_range",
            "name" => name
        )));
    }
    // p.z 为 NED Down = -Up；Up 允许 [-100000, 1000000] m。
    let up = -p.z;
    if !(-100_000.0..=1_000_000.0).contains(&up) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.wp_up_out_of_range",
            "name" => name
        )));
    }
    Ok(())
}

fn parse_inputs(params: &Value) -> Result<Inputs, ToolError> {
    let empty = Map::new();
    let obj = match params {
        Value::Object(m) => m,
        Value::Null => &empty,
        _ => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.common.params_must_be_object"
            )));
        }
    };
    let mut map: std::collections::HashMap<String, &Value> = std::collections::HashMap::new();
    for (k, v) in obj {
        map.insert(k.to_ascii_uppercase(), v);
    }
    let get = |key: &str, default: f32| -> Result<f32, ToolError> {
        match map.get(key) {
            None => Ok(default),
            Some(Value::Null) => Ok(default),
            Some(v) => parse_number(key, v),
        }
    };
    let get_switch = |key: &str, default: f32| -> Result<f32, ToolError> {
        match map.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::Bool(b)) => Ok(if *b { 1.0 } else { 0.0 }),
            Some(v) => parse_number(key, v),
        }
    };
    let d = RawParams::default();
    let raw = RawParams {
        wp_spd: get("WP_SPD", d.wp_spd)?,
        wp_spd_up: get("WP_SPD_UP", d.wp_spd_up)?,
        wp_spd_dn: get("WP_SPD_DN", d.wp_spd_dn)?,
        wp_radius: get("WP_RADIUS_M", d.wp_radius)?,
        wp_acc: get("WP_ACC", d.wp_acc)?,
        wp_acc_cnr: get("WP_ACC_CNR", d.wp_acc_cnr)?,
        wp_acc_z: get("WP_ACC_Z", d.wp_acc_z)?,
        wp_jerk: get("WP_JERK", d.wp_jerk)?,
        atc_rate_r_max: get("ATC_RATE_R_MAX", d.atc_rate_r_max)?,
        atc_rate_p_max: get("ATC_RATE_P_MAX", d.atc_rate_p_max)?,
        atc_acc_r_max: get("ATC_ACC_R_MAX", d.atc_acc_r_max)?,
        atc_acc_p_max: get("ATC_ACC_P_MAX", d.atc_acc_p_max)?,
        atc_input_tc: get("ATC_INPUT_TC", d.atc_input_tc)?,
        atc_rate_ff_enab: get_switch("ATC_RATE_FF_ENAB", d.atc_rate_ff_enab)?,
        psc_jerk_ne: get("PSC_JERK_NE", d.psc_jerk_ne)?,
        psc_jerk_d: get("PSC_JERK_D", d.psc_jerk_d)?,
        psc_ne_pos_p: get("PSC_NE_POS_P", d.psc_ne_pos_p)?,
        psc_d_acc_fltt: get("PSC_D_ACC_FLTT", d.psc_d_acc_fltt)?,
        psc_d_acc_flte: get("PSC_D_ACC_FLTE", d.psc_d_acc_flte)?,
    };

    // 航点：WebTools 表单以 Up 为正，内部 NED Down = -Up。
    let p1u = [
        get("FIRST_WP_X", 0.0)?,
        get("FIRST_WP_Y", 0.0)?,
        get("FIRST_WP_Z", 300.0)?,
    ];
    let p2u = [
        get("CURR_WP_X", 300.0)?,
        get("CURR_WP_Y", 300.0)?,
        get("CURR_WP_Z", 150.0)?,
    ];
    let p3u = [
        get("NEXT_WP_X", 70.0)?,
        get("NEXT_WP_Y", 35.0)?,
        get("NEXT_WP_Z", 80.0)?,
    ];
    let p4u = [
        get("LAST_WP_X", 100.0)?,
        get("LAST_WP_Y", 250.0)?,
        get("LAST_WP_Z", 80.0)?,
    ];
    let wp = [
        V3::new(p1u[0], p1u[1], -p1u[2]),
        V3::new(p2u[0], p2u[1], -p2u[2]),
        V3::new(p3u[0], p3u[1], -p3u[2]),
        V3::new(p4u[0], p4u[1], -p4u[2]),
    ];
    for (i, p) in wp.iter().enumerate() {
        check_wp_bounds(&format!("P{}", i + 1), *p)?;
    }

    let max_points = match map.get("MAX_POINTS") {
        None | Some(Value::Null) => MAX_POINTS,
        Some(v) => {
            let f = match v {
                Value::Number(n) => n.as_f64().ok_or_else(|| {
                    ToolError::BadParams(i18n::tr!("be.lt_kin.scurve.max_points_must_be_integer"))
                })?,
                Value::String(s) => s.trim().parse::<f64>().map_err(|_| {
                    ToolError::BadParams(i18n::tr!("be.lt_kin.scurve.max_points_must_be_integer"))
                })?,
                _ => {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_kin.scurve.max_points_must_be_integer"
                    )));
                }
            };
            if !f.is_finite() || f.fract() != 0.0 || f < 2.0 || f > MAX_POINTS_LIMIT as f64 {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_kin.common.max_points_out_of_range",
                    "max" => MAX_POINTS_LIMIT
                )));
            }
            f as usize
        }
    };

    Ok(Inputs {
        wp,
        raw,
        max_points,
    })
}

fn build_kinematics(raw: &RawParams) -> Result<(Kinematics, Vec<String>), ToolError> {
    let mut warnings: Vec<String> = Vec::new();

    if raw.wp_spd <= 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.wp_spd_must_be_positive"
        )));
    }
    if raw.wp_spd_up <= 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.wp_spd_up_must_be_positive"
        )));
    }
    if raw.wp_spd_dn <= 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.wp_spd_dn_must_be_positive"
        )));
    }
    if raw.wp_acc_z <= 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.wp_acc_z_must_be_positive"
        )));
    }
    if raw.wp_jerk <= 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.wp_jerk_must_be_positive"
        )));
    }
    if raw.wp_acc < 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.wp_acc_cannot_be_negative"
        )));
    }
    if raw.wp_acc_cnr < 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.wp_acc_cnr_cannot_be_negative"
        )));
    }
    if raw.wp_radius < 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.wp_radius_cannot_be_negative"
        )));
    }
    if raw.atc_rate_r_max < 0.0 || raw.atc_rate_p_max < 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.atc_rate_max_cannot_be_negative"
        )));
    }
    if raw.atc_acc_r_max < 0.0 || raw.atc_acc_p_max < 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.atc_acc_max_cannot_be_negative"
        )));
    }
    if raw.atc_input_tc < 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.atc_input_tc_cannot_be_negative"
        )));
    }
    if raw.psc_ne_pos_p <= 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.psc_ne_pos_p_must_be_positive"
        )));
    }
    if raw.psc_jerk_ne < 0.0 || raw.psc_jerk_d < 0.0 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.scurve.psc_jerk_cannot_be_negative"
        )));
    }

    let wp_speed = if raw.wp_spd < WP_SPD_MIN {
        warnings.push(i18n::tr!(
            "be.lt_kin.scurve.wp_spd_below_min",
            "spd" => raw.wp_spd,
            "min" => WP_SPD_MIN
        ));
        WP_SPD_MIN
    } else {
        raw.wp_spd
    };
    let wp_radius = if raw.wp_radius < WP_RADIUS_MIN {
        warnings.push(i18n::tr!(
            "be.lt_kin.scurve.wp_radius_below_min",
            "radius" => raw.wp_radius,
            "min" => WP_RADIUS_MIN
        ));
        WP_RADIUS_MIN
    } else {
        raw.wp_radius
    };

    let (accel, wp_acc_fallback_used) = if raw.wp_acc > 0.0 {
        (raw.wp_acc, false)
    } else {
        warnings.push(i18n::tr!(
            "be.lt_kin.scurve.wp_acc_fallback",
            "accel" => WPNAV_ACCELERATION_MS
        ));
        (WPNAV_ACCELERATION_MS, true)
    };
    let (corner, wp_acc_cnr_fallback_used) = if raw.wp_acc_cnr > 0.0 {
        (raw.wp_acc_cnr, false)
    } else {
        warnings.push(i18n::tr!(
            "be.lt_kin.scurve.wp_acc_cnr_fallback",
            "value" => format!("{:.6}", 2.0 * accel)
        ));
        (2.0 * accel, true)
    };

    let input_tc = raw.atc_input_tc.max(0.1);
    if raw.atc_input_tc < 0.1 {
        warnings.push(i18n::tr!(
            "be.lt_kin.scurve.atc_input_tc_below_min",
            "tc" => raw.atc_input_tc
        ));
    }

    // calc_scurve_jerk_and_snap
    let rate_jerk =
        (radians(raw.atc_rate_r_max) * GRAVITY_MSS).min(radians(raw.atc_rate_p_max) * GRAVITY_MSS);
    let att_rate_limit_jerk_mps3 = if is_zero(rate_jerk) {
        None
    } else {
        Some(rate_jerk)
    };
    let jerk_max_mps3 = match att_rate_limit_jerk_mps3 {
        None => raw.wp_jerk,
        Some(j) => j.min(raw.wp_jerk),
    };
    let jerk_limited_by_attitude = matches!(att_rate_limit_jerk_mps3, Some(j) if j < raw.wp_jerk);
    if jerk_limited_by_attitude {
        warnings.push(i18n::tr!(
            "be.lt_kin.scurve.jerk_limited_by_attitude",
            "jerk" => format!("{:.6}", jerk_max_mps3),
            "wp_jerk" => raw.wp_jerk
        ));
    }
    let mut snap_max = jerk_max_mps3 * std::f32::consts::PI / (2.0 * input_tc);
    let att_snap =
        (radians(raw.atc_acc_r_max) * GRAVITY_MSS).min(radians(raw.atc_acc_p_max) * GRAVITY_MSS);
    let att_accel_limit_snap_mps4 = if is_positive(att_snap) {
        Some(att_snap)
    } else {
        None
    };
    let snap_limited_by_attitude = matches!(att_accel_limit_snap_mps4, Some(s) if s < snap_max);
    if let Some(s) = att_accel_limit_snap_mps4 {
        snap_max = snap_max.min(s);
    }
    snap_max *= 0.5;
    if snap_limited_by_attitude {
        warnings.push(i18n::tr!(
            "be.lt_kin.scurve.snap_limited_by_attitude",
            "limit" => format!("{:.6}", att_snap),
            "after_margin" => format!("{:.6}", snap_max)
        ));
    }

    // 在 WebTools 桩中 PSC_* 与 ATC_RATE_FF_ENAB 不参与 S 曲线/目标轨迹；仅当用户改动默认值时提示。
    let psc_changed = (raw.psc_jerk_ne - 5.0).abs() > 1e-6
        || (raw.psc_jerk_d - 5.0).abs() > 1e-6
        || (raw.psc_ne_pos_p - 1.0).abs() > 1e-6
        || raw.psc_d_acc_fltt.abs() > 1e-6
        || (raw.psc_d_acc_flte - 20.0).abs() > 1e-6;
    if psc_changed {
        warnings.push(i18n::tr!("be.lt_kin.scurve.psc_params_not_used"));
    }
    if (raw.atc_rate_ff_enab - 1.0).abs() > 1e-6 {
        warnings.push(i18n::tr!("be.lt_kin.scurve.atc_rate_ff_enab_not_used"));
    }
    // 未用到的整形参数仍做有限性校验（parse_number 已保证）。
    let _ = (
        raw.psc_jerk_ne,
        raw.psc_jerk_d,
        raw.psc_ne_pos_p,
        raw.psc_d_acc_fltt,
        raw.psc_d_acc_flte,
    );

    Ok((
        Kinematics {
            wp_speed_mps: wp_speed,
            wp_radius_m: wp_radius,
            snap_max_mps4: snap_max,
            jerk_max_mps3,
            att_rate_limit_jerk_mps3,
            att_accel_limit_snap_mps4,
            accel_max_mps2: accel,
            accel_z_mps2: raw.wp_acc_z,
            corner_accel_mps2: corner,
            wp_acc_fallback_used,
            wp_acc_cnr_fallback_used,
            jerk_limited_by_attitude,
            snap_limited_by_attitude,
        },
        warnings,
    ))
}

// ---------------------------------------------------------------------------
// 仿真：AC_WPNav 在 WebTools 桩下的最小状态机（S 曲线 + 三点转弯混合）
// ---------------------------------------------------------------------------

struct Sim {
    this_leg: SCurve,
    prev_leg: SCurve,
    next_leg: SCurve,
    origin: V3,
    destination: V3,
    /// 位置控制器状态（桩：set_pos_vel_accel_NED_m 直通存储）。
    pos: V3,
    vel: V3,
    accel_vec: V3,
    reached: bool,
    fast: bool,
    wp_radius: f32,
    speed: f32,
    speed_up: f32,
    speed_down: f32,
    accel_xy: f32,
    accel_z: f32,
    corner_accel: f32,
    snap_max: f32,
    jerk_max: f32,
}

impl Sim {
    fn new(wp: &[V3; 4], kin: &Kinematics, raw: &RawParams) -> Self {
        Self {
            this_leg: SCurve::new(),
            prev_leg: SCurve::new(),
            next_leg: SCurve::new(),
            origin: wp[0],
            destination: wp[0],
            pos: wp[0],
            vel: V3::zero(),
            accel_vec: V3::zero(),
            reached: true,
            fast: false,
            wp_radius: kin.wp_radius_m,
            speed: kin.wp_speed_mps,
            speed_up: raw.wp_spd_up,
            speed_down: raw.wp_spd_dn,
            accel_xy: kin.accel_max_mps2,
            accel_z: kin.accel_z_mps2,
            corner_accel: kin.corner_accel_mps2,
            snap_max: kin.snap_max_mps4,
            jerk_max: kin.jerk_max_mps3,
        }
    }

    /// AC_WPNav::set_wp_destination_NED_m（本次运行中 is_active() 恒真、reached=true，
    /// 不触发 wp_and_spline_init_m 重初始化；fast_waypoint 时复用预载的 next_leg）。
    fn set_wp_destination(&mut self, dest: V3) {
        self.prev_leg = self.this_leg.clone();
        self.origin = self.destination;
        self.destination = dest;
        if self.fast && !self.next_leg.finished() {
            self.this_leg = self.next_leg.clone();
        } else {
            let mut sc = SCurve::new();
            sc.calculate_track(
                self.origin,
                self.destination,
                self.speed,
                self.speed_up,
                self.speed_down,
                self.accel_xy,
                self.accel_z,
                self.corner_accel,
                self.snap_max,
                self.jerk_max,
            );
            self.this_leg = sc;
        }
        self.next_leg = SCurve::new();
        self.fast = false;
        self.reached = false;
    }

    /// AC_WPNav::set_wp_destination_next_NED_m：预载下一段并置 fast_waypoint=true。
    fn set_wp_destination_next(&mut self, dest: V3) {
        let mut sc = SCurve::new();
        sc.calculate_track(
            self.destination,
            dest,
            self.speed,
            self.speed_up,
            self.speed_down,
            self.accel_xy,
            self.accel_z,
            self.corner_accel,
            self.snap_max,
            self.jerk_max,
        );
        self.next_leg = sc;
        self.fast = true;
    }

    /// AC_WPNav::advance_wp_target_along_track 的桩语义：
    /// track_dt_scalar / vel_dt_scalar 恒为 1（kP×pos_error=0、offset_vel==desired_speed、offset_accel=0），
    /// 因此实际步长即 dt。返回 s_finished。
    fn advance(&mut self, dt: f32) -> bool {
        let prev_pos = self.pos;
        let mut target_pos = self.origin;
        let mut target_vel = V3::zero();
        let mut target_accel = V3::zero();
        let s_finished = self.this_leg.advance_target_along_track(
            &mut self.prev_leg,
            &mut self.next_leg,
            self.wp_radius,
            self.corner_accel,
            self.fast,
            dt,
            &mut target_pos,
            &mut target_vel,
            &mut target_accel,
        );
        // 位置控制器桩：直接把目标写入 desired 状态。
        self.pos = target_pos;
        self.vel = target_vel;
        self.accel_vec = target_accel;

        if !self.reached && s_finished {
            if self.fast {
                self.reached = true;
            } else {
                let d = prev_pos.sub(self.destination);
                if d.length_squared() <= sq(self.wp_radius) {
                    self.reached = true;
                }
            }
        }
        s_finished
    }
}

// ---------------------------------------------------------------------------
// 采样 / 抽稀 / 输出
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct CapturedCurve {
    /// 该 leg 在 3D 轨迹中的起始时刻（s；leg1=0，其余为到达事件所在 3D 采样时刻）。
    start_t: f64,
    duration_s: f32,
    time: Vec<f32>,
    pos: Vec<f32>,
    vel: Vec<f32>,
    accel: Vec<f32>,
    jerk: Vec<f32>,
    snap: Vec<f32>,
    non_finite: bool,
}

/// 对应 bindings.cpp 的 get_current_1D_curve(dt)：f32 累加时间，含 t=0 的 0 值样本。
fn capture_curve(sc: &SCurve, dt: f32, start_t: f64) -> CapturedCurve {
    let time_end = sc.time_end();
    let end_index = (time_end / dt) as i32 + 1;
    let n = (end_index.max(0) + 1) as usize;
    let mut time = Vec::with_capacity(n);
    let mut pos = Vec::with_capacity(n);
    let mut vel = Vec::with_capacity(n);
    let mut accel = Vec::with_capacity(n);
    let mut jerk = Vec::with_capacity(n);
    let mut snap = Vec::with_capacity(n);

    // index 0：全 0（bindings.cpp 显式写入）。
    time.push(0.0);
    pos.push(0.0);
    vel.push(0.0);
    accel.push(0.0);
    jerk.push(0.0);
    snap.push(0.0);

    let mut time_s: f32 = 0.0;
    let mut last_j: f32 = 0.0;
    for _ in 1..=end_index {
        time_s += dt;
        let (j, a, v, p) = sc.get_jerk_accel_vel_pos_at_time(time_s);
        time.push(time_s);
        pos.push(p);
        vel.push(v);
        accel.push(a);
        jerk.push(j);
        snap.push((j - last_j) / dt);
        last_j = j;
    }
    let non_finite = time
        .iter()
        .chain(pos.iter())
        .chain(vel.iter())
        .chain(accel.iter())
        .chain(jerk.iter())
        .chain(snap.iter())
        .any(|x| !x.is_finite());
    CapturedCurve {
        start_t,
        duration_s: time_end,
        time,
        pos,
        vel,
        accel,
        jerk,
        snap,
        non_finite,
    }
}

/// 均匀抽稀下标：n<=max 全取；否则 m=max 个点，含首尾（j*(n-1)/(m-1) 四舍五入）。
fn sample_indices(n: usize, max_points: usize) -> Vec<usize> {
    if n <= max_points {
        return (0..n).collect();
    }
    let m = max_points;
    let mut out = Vec::with_capacity(m);
    for j in 0..m {
        let num = j as u128 * (n - 1) as u128 + ((m - 1) / 2) as u128;
        out.push((num / (m - 1) as u128) as usize);
    }
    out
}

#[inline]
fn r6(x: f64) -> f64 {
    if !x.is_finite() {
        return f64::NAN;
    }
    let v = (x * 1e6).round() / 1e6;
    if v == 0.0 { 0.0 } else { v }
}

#[inline]
fn r6f(x: f32) -> f64 {
    r6(x as f64)
}

fn js_num(x: f32) -> f64 {
    r6(x as f64)
}

#[derive(Clone, Copy)]
struct TrajSample {
    t: f64,
    pos: V3,
    vel: V3,
    accel: V3,
    leg: u8,
}

/// 主入口：SCurveTool（纯参数型；log 被忽略）。
pub fn run(
    log: Option<&logparse::LogFile>,
    params: &Value,
    ctl: &mut Ctl<'_>,
) -> Result<Value, ToolError> {
    let _ = log;
    let inputs = parse_inputs(params)?;
    let (kin, mut warnings) = build_kinematics(&inputs.raw)?;
    ctl.checkpoint()?;
    ctl.report(&i18n::tr!("be.lt_kin.scurve.stage_init_scurve"), 5.0);

    let dt = DT_S;
    let mut sim = Sim::new(&inputs.wp, &kin, &inputs.raw);
    // 与 SCurveTool.js 的初始顺序一致：先 set_wp_destination(P2)、set_wp_destination_next(P3)，
    // 再 add_curve(wp_nav, 0.0, dt) 记录 Leg 1 的 1D 曲线。
    sim.set_wp_destination(inputs.wp[1]);
    sim.set_wp_destination_next(inputs.wp[2]);
    let mut curves: Vec<CapturedCurve> = Vec::with_capacity(3);
    curves.push(capture_curve(&sim.this_leg, dt, 0.0));

    let n_steps = (SIM_TIME_LIMIT_S / DT_S64) as usize;
    let mut traj: Vec<TrajSample> = Vec::new();
    let mut reached_steps: Vec<usize> = Vec::new();
    let mut wp_index: u8 = 2;
    let mut hit_time_limit = true;
    let mut non_finite_traj = 0usize;

    for i in 0..n_steps {
        if i % 1024 == 0 {
            ctl.checkpoint()?;
            ctl.report(
                &i18n::tr!("be.lt_kin.scurve.stage_simulate_3d_trajectory"),
                8.0 + 82.0 * (i as f32 / n_steps as f32),
            );
        }
        sim.advance(dt);
        let t = (i + 1) as f64 * DT_S64;
        if !(sim.pos.x.is_finite()
            && sim.pos.y.is_finite()
            && sim.pos.z.is_finite()
            && sim.vel.x.is_finite()
            && sim.vel.y.is_finite()
            && sim.vel.z.is_finite()
            && sim.accel_vec.x.is_finite()
            && sim.accel_vec.y.is_finite()
            && sim.accel_vec.z.is_finite())
        {
            non_finite_traj += 1;
        }
        traj.push(TrajSample {
            t,
            pos: sim.pos,
            vel: sim.vel,
            accel: sim.accel_vec,
            leg: wp_index - 1,
        });
        if sim.reached {
            reached_steps.push(i);
            if wp_index == 4 {
                hit_time_limit = false;
                break;
            }
            if wp_index == 2 {
                sim.set_wp_destination(inputs.wp[2]);
                sim.set_wp_destination_next(inputs.wp[3]);
                wp_index += 1;
            } else if wp_index == 3 {
                sim.set_wp_destination(inputs.wp[3]);
                sim.set_wp_destination_next(inputs.wp[3]);
                wp_index += 1;
            }
            curves.push(capture_curve(&sim.this_leg, dt, t));
        }
    }
    ctl.checkpoint()?;
    ctl.report(
        &i18n::tr!("be.lt_kin.scurve.stage_collect_curves_metrics"),
        92.0,
    );

    if hit_time_limit {
        warnings.push(i18n::tr!(
            "be.lt_kin.scurve.sim_hit_time_limit",
            "limit" => format!("{:.0}", SIM_TIME_LIMIT_S),
            "reached" => reached_steps.len()
        ));
    }
    if non_finite_traj > 0 {
        warnings.push(i18n::tr!(
            "be.lt_kin.scurve.nonfinite_3d_samples",
            "count" => non_finite_traj
        ));
    }
    for c in &curves {
        if c.non_finite {
            warnings.push(i18n::tr!("be.lt_kin.scurve.nonfinite_1d_curve"));
            break;
        }
    }

    // 每段 1D 曲线位移远小于航段长度 → 上游无有效解（被回退）；给出 warning。
    for (k, c) in curves.iter().enumerate() {
        let from = inputs.wp[k];
        let to = inputs.wp[k + 1];
        let dist = to.sub(from).length();
        let end_pos = c.pos.last().copied().unwrap_or(0.0);
        if dist <= 1e-3 {
            warnings.push(i18n::tr!(
                "be.lt_kin.scurve.leg_zero_length",
                "leg" => k + 1
            ));
        } else if (end_pos / dist) < 0.5 {
            warnings.push(i18n::tr!(
                "be.lt_kin.scurve.leg_1d_curve_fallback",
                "leg" => k + 1,
                "displacement" => format!("{:.3}", end_pos),
                "distance" => format!("{:.3}", dist)
            ));
        }
    }

    // ---------------- legs JSON ----------------
    let mut legs_json: Vec<Value> = Vec::with_capacity(3);
    let mut path_time_sum = 0.0f64;
    let mut mission_distance = 0.0f64;
    for (k, c) in curves.iter().enumerate() {
        let from = inputs.wp[k];
        let to = inputs.wp[k + 1];
        let dist = to.sub(from).length() as f64;
        mission_distance += dist;
        path_time_sum += c.duration_s as f64;

        let n = c.time.len();
        let idx = sample_indices(n, inputs.max_points);
        let mut t_s = Vec::with_capacity(idx.len());
        let mut pos_m = Vec::with_capacity(idx.len());
        let mut vel_m = Vec::with_capacity(idx.len());
        let mut acc_m = Vec::with_capacity(idx.len());
        let mut jerk_m = Vec::with_capacity(idx.len());
        let mut snap_m = Vec::with_capacity(idx.len());
        for &i in &idx {
            t_s.push(r6(c.start_t + c.time[i] as f64));
            pos_m.push(r6f(c.pos[i]));
            vel_m.push(r6f(c.vel[i]));
            acc_m.push(r6f(c.accel[i]));
            jerk_m.push(r6f(c.jerk[i]));
            snap_m.push(r6f(c.snap[i]));
        }
        // 峰值在完整（抽稀前）曲线上求。
        let mut peak_v = 0.0f32;
        let mut peak_a = 0.0f32;
        let mut peak_j = 0.0f32;
        let mut peak_s = 0.0f32;
        for i in 0..n {
            peak_v = peak_v.max(c.vel[i].abs());
            peak_a = peak_a.max(c.accel[i].abs());
            peak_j = peak_j.max(c.jerk[i].abs());
            peak_s = peak_s.max(c.snap[i].abs());
        }
        legs_json.push(json!({
            "index": k + 1,
            "from": [js_num(from.x), js_num(from.y), js_num(from.z)],
            "to": [js_num(to.x), js_num(to.y), js_num(to.z)],
            "distance_m": r6(dist),
            "duration_s": r6f(c.duration_s),
            "t0_s": r6(c.start_t),
            "samples_1d": n,
            "peaks": {
                "speed_mps": r6(peak_v as f64),
                "accel_mps2": r6(peak_a as f64),
                "jerk_mps3": r6(peak_j as f64),
                "snap_mps4": r6(peak_s as f64),
            },
            "curve": {
                "t_s": t_s,
                "pos_m": pos_m,
                "vel_mps": vel_m,
                "accel_mps2": acc_m,
                "jerk_mps3": jerk_m,
                "snap_mps4": snap_m,
            }
        }));
    }

    // ---------------- 3D trajectory JSON ----------------
    let n3 = traj.len();
    let mut jerk_mag: Vec<f64> = Vec::with_capacity(n3);
    jerk_mag.push(0.0);
    for i in 1..n3 {
        let dx = (traj[i].accel.x as f64 - traj[i - 1].accel.x as f64) / DT_S64;
        let dy = (traj[i].accel.y as f64 - traj[i - 1].accel.y as f64) / DT_S64;
        let dz = (traj[i].accel.z as f64 - traj[i - 1].accel.z as f64) / DT_S64;
        jerk_mag.push((dx * dx + dy * dy + dz * dz).sqrt());
    }

    let idx3 = sample_indices(n3, inputs.max_points);
    let mut tr_t = Vec::with_capacity(idx3.len());
    let mut tr_pn = Vec::with_capacity(idx3.len());
    let mut tr_pe = Vec::with_capacity(idx3.len());
    let mut tr_pu = Vec::with_capacity(idx3.len());
    let mut tr_pd = Vec::with_capacity(idx3.len());
    let mut tr_vn = Vec::with_capacity(idx3.len());
    let mut tr_ve = Vec::with_capacity(idx3.len());
    let mut tr_vd = Vec::with_capacity(idx3.len());
    let mut tr_vm = Vec::with_capacity(idx3.len());
    let mut tr_an = Vec::with_capacity(idx3.len());
    let mut tr_ae = Vec::with_capacity(idx3.len());
    let mut tr_ad = Vec::with_capacity(idx3.len());
    let mut tr_am = Vec::with_capacity(idx3.len());
    let mut tr_jm = Vec::with_capacity(idx3.len());
    let mut tr_leg = Vec::with_capacity(idx3.len());
    for &i in &idx3 {
        let s = traj[i];
        let vm = (s.vel.x * s.vel.x + s.vel.y * s.vel.y + s.vel.z * s.vel.z).sqrt();
        let am = (s.accel.x * s.accel.x + s.accel.y * s.accel.y + s.accel.z * s.accel.z).sqrt();
        tr_t.push(r6(s.t));
        tr_pn.push(r6f(s.pos.x));
        tr_pe.push(r6f(s.pos.y));
        tr_pu.push(r6f(-s.pos.z));
        tr_pd.push(r6f(s.pos.z));
        tr_vn.push(r6f(s.vel.x));
        tr_ve.push(r6f(s.vel.y));
        tr_vd.push(r6f(s.vel.z));
        tr_vm.push(r6f(vm));
        tr_an.push(r6f(s.accel.x));
        tr_ae.push(r6f(s.accel.y));
        tr_ad.push(r6f(s.accel.z));
        tr_am.push(r6f(am));
        tr_jm.push(r6(jerk_mag[i]));
        tr_leg.push(s.leg);
    }

    // ---------------- metrics（在完整 3D 采样上求） ----------------
    let mut peak_speed = 0.0f64;
    let mut peak_accel = 0.0f64;
    let mut peak_jerk = 0.0f64;
    let mut peak_climb = 0.0f64;
    let mut peak_descent = 0.0f64;
    let mut peak_horiz = 0.0f64;
    let mut traj_distance = 0.0f64;
    for i in 0..n3 {
        let s = traj[i];
        let vm =
            ((s.vel.x as f64).powi(2) + (s.vel.y as f64).powi(2) + (s.vel.z as f64).powi(2)).sqrt();
        let am =
            ((s.accel.x as f64).powi(2) + (s.accel.y as f64).powi(2) + (s.accel.z as f64).powi(2))
                .sqrt();
        peak_speed = peak_speed.max(vm);
        peak_accel = peak_accel.max(am);
        peak_jerk = peak_jerk.max(jerk_mag[i]);
        peak_climb = peak_climb.max(-(s.vel.z as f64));
        peak_descent = peak_descent.max(s.vel.z as f64);
        peak_horiz = peak_horiz.max(((s.vel.x as f64).powi(2) + (s.vel.y as f64).powi(2)).sqrt());
        if i > 0 {
            let p = traj[i - 1];
            let dx = s.pos.x as f64 - p.pos.x as f64;
            let dy = s.pos.y as f64 - p.pos.y as f64;
            let dz = s.pos.z as f64 - p.pos.z as f64;
            traj_distance += (dx * dx + dy * dy + dz * dz).sqrt();
        }
    }
    let total_time = n3 as f64 * DT_S64;
    let legs_completed = if hit_time_limit {
        reached_steps.len().min(2)
    } else {
        3
    };

    // 输入回显
    let r = &inputs.raw;
    let wp_json: Vec<Value> = inputs
        .wp
        .iter()
        .enumerate()
        .map(|(i, p)| {
            json!({
                "name": format!("P{}", i + 1),
                "north_m": js_num(p.x),
                "east_m": js_num(p.y),
                "up_m": js_num(-p.z),
                "down_m": js_num(p.z),
            })
        })
        .collect();

    let out = json!({
        "schema": 1,
        "kind": "scurve_tool",
        "log_used": false,
        "model": "ardupilot-wpnav-scurve-rust",
        "inputs": {
            "waypoints": wp_json,
            "params": {
                "WP_SPD": js_num(r.wp_spd),
                "WP_SPD_UP": js_num(r.wp_spd_up),
                "WP_SPD_DN": js_num(r.wp_spd_dn),
                "WP_RADIUS_M": js_num(r.wp_radius),
                "WP_ACC": js_num(r.wp_acc),
                "WP_ACC_CNR": js_num(r.wp_acc_cnr),
                "WP_ACC_Z": js_num(r.wp_acc_z),
                "WP_JERK": js_num(r.wp_jerk),
                "ATC_RATE_R_MAX": js_num(r.atc_rate_r_max),
                "ATC_RATE_P_MAX": js_num(r.atc_rate_p_max),
                "ATC_ACC_R_MAX": js_num(r.atc_acc_r_max),
                "ATC_ACC_P_MAX": js_num(r.atc_acc_p_max),
                "ATC_INPUT_TC": js_num(r.atc_input_tc),
                "ATC_RATE_FF_ENAB": js_num(r.atc_rate_ff_enab),
                "PSC_JERK_NE": js_num(r.psc_jerk_ne),
                "PSC_JERK_D": js_num(r.psc_jerk_d),
                "PSC_NE_POS_P": js_num(r.psc_ne_pos_p),
                "PSC_D_ACC_FLTT": js_num(r.psc_d_acc_fltt),
                "PSC_D_ACC_FLTE": js_num(r.psc_d_acc_flte),
            },
            "dt_s": DT_S64,
            "max_sim_time_s": SIM_TIME_LIMIT_S,
            "max_points": inputs.max_points,
        },
        "kinematics": {
            "wp_speed_mps": js_num(kin.wp_speed_mps),
            "wp_radius_m": js_num(kin.wp_radius_m),
            "snap_max_mps4": js_num(kin.snap_max_mps4),
            "jerk_max_mps3": js_num(kin.jerk_max_mps3),
            "att_rate_limit_jerk_mps3": kin.att_rate_limit_jerk_mps3.map(js_num),
            "att_accel_limit_snap_mps4": kin.att_accel_limit_snap_mps4.map(js_num),
            "accel_max_mps2": js_num(kin.accel_max_mps2),
            "accel_z_mps2": js_num(kin.accel_z_mps2),
            "corner_accel_mps2": js_num(kin.corner_accel_mps2),
            "wp_acc_fallback_used": kin.wp_acc_fallback_used,
            "wp_acc_cnr_fallback_used": kin.wp_acc_cnr_fallback_used,
            "jerk_limited_by_attitude": kin.jerk_limited_by_attitude,
            "snap_limited_by_attitude": kin.snap_limited_by_attitude,
        },
        "legs": legs_json,
        "trajectory": {
            "samples": n3,
            "t_s": tr_t,
            "pos_n_m": tr_pn,
            "pos_e_m": tr_pe,
            "pos_up_m": tr_pu,
            "pos_d_m": tr_pd,
            "vel_n_mps": tr_vn,
            "vel_e_mps": tr_ve,
            "vel_d_mps": tr_vd,
            "vel_mps": tr_vm,
            "accel_n_mps2": tr_an,
            "accel_e_mps2": tr_ae,
            "accel_d_mps2": tr_ad,
            "accel_mps2": tr_am,
            "jerk_mps3": tr_jm,
            "leg": tr_leg,
        },
        "metrics": {
            "legs": 3,
            "legs_completed": legs_completed,
            "hit_time_limit": hit_time_limit,
            "total_time_s": r6(total_time),
            "mission_distance_m": r6(mission_distance),
            "trajectory_distance_m": r6(traj_distance),
            "path_time_sum_s": r6(path_time_sum),
            "peak_speed_mps": r6(peak_speed),
            "peak_accel_mps2": r6(peak_accel),
            "peak_jerk_mps3": r6(peak_jerk),
            "peak_climb_mps": r6(peak_climb),
            "peak_descent_mps": r6(peak_descent),
            "peak_horizontal_speed_mps": r6(peak_horiz),
            "reached_steps": reached_steps.clone(),
            "leg_switch_steps": reached_steps,
        },
        "warnings": warnings,
    });
    ctl.report(&i18n::tr!("be.lt_kin.common.stage_done"), 100.0);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn kinematic_limit_picks_tighter_axis() {
        // 纯水平：取水平限幅。
        assert!(approx(
            kinematic_limit_dir(V3::new(1.0, 0.0, 0.0), 10.0, 2.5, 1.5),
            10.0,
            1e-6
        ));
        // 纯上升（NED z<0）：max_z_neg = speed_up。
        assert!(approx(
            kinematic_limit_dir(V3::new(0.0, 0.0, -1.0), 10.0, 2.5, 1.5),
            2.5,
            1e-6
        ));
        // 纯下降（NED z>0）：max_z_pos = speed_down。
        assert!(approx(
            kinematic_limit_dir(V3::new(0.0, 0.0, 1.0), 10.0, 2.5, 1.5),
            1.5,
            1e-6
        ));
        // 缓降（slope 0.1 < 1.5/10）：水平限幅主导 → 沿轨 10 / xy_unit。
        let dir = V3::new(10.0, 0.0, 1.0);
        let expect = 10.0 / (dir.x / dir.length());
        assert!(approx(
            kinematic_limit_dir(dir, 10.0, 2.5, 1.5),
            expect,
            1e-4
        ));
        // 陡降（slope 1.0 > 0.15）：垂直限幅主导 → 沿轨 1.5 / z_unit。
        let dir = V3::new(1.0, 0.0, 1.0);
        let expect = 1.5 / (dir.z / dir.length());
        assert!(approx(
            kinematic_limit_dir(dir, 10.0, 2.5, 1.5),
            expect,
            1e-4
        ));
        // 零方向 / 零限幅 → 0。
        assert_eq!(kinematic_limit_dir(V3::zero(), 10.0, 2.5, 1.5), 0.0);
        assert_eq!(
            kinematic_limit_dir(V3::new(1.0, 0.0, 0.0), 0.0, 2.5, 1.5),
            0.0
        );
    }

    #[test]
    fn calculate_path_returns_consistent_segment_times() {
        let sm = 5.235988f32;
        // 长直段 + 满加速：solution 7（t2,t4,t6 均 > 0）。
        let (jm, tj, t2, t4, t6) = calculate_path(sm, 1.0, 0.0, 2.5, 10.0, 200.0);
        assert!(approx(jm, 1.0, 1e-5));
        assert!(approx(tj, 0.3, 1e-4)); // tj = Jm*pi/(2*Sm)
        assert!(approx(t2, 2.2, 1e-3)); // Am/Jm - tj
        assert!(
            t4 > 1.0,
            "expected a clear constant-velocity segment, t4={t4}"
        );
        assert!(approx(t6, t2, 1e-5));
        // 速度受限（Vm=2）：solution 5 → t4=0, t2=t6>0, 峰值加速度被 Vm 限制（< Am）。
        let (jm2, _tj2, t2b, t4b, t6b) = calculate_path(sm, 1.0, 0.0, 2.5, 2.0, 200.0);
        assert!(approx(jm2, 1.0, 1e-5));
        assert_eq!(t4b, 0.0);
        assert!(approx(t2b, t6b, 1e-5));
        assert!(t2b > 0.5 && t2b < 1.5, "t2={t2b}");
        // 非法输入 → 全 0（不 panic / 不 NaN）。
        let z = calculate_path(sm, 1.0, 0.0, 2.5, 10.0, 0.0);
        assert_eq!(z, (0.0, 0.0, 0.0, 0.0, 0.0));
        let z = calculate_path(0.0, 1.0, 0.0, 2.5, 10.0, 100.0);
        assert_eq!(z, (0.0, 0.0, 0.0, 0.0, 0.0));
        // V0 >= Vm → 无速度变化（0 段）。
        let z = calculate_path(sm, 1.0, 10.0, 2.5, 10.0, 100.0);
        assert_eq!(z, (0.0, 0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn scurve_motion_is_symmetric_and_reaches_target() {
        let mut sc = SCurve::new();
        sc.calculate_track(
            V3::new(0.0, 0.0, 0.0),
            V3::new(100.0, 0.0, 0.0),
            10.0,
            2.5,
            1.5,
            2.5,
            1.0,
            5.0,
            5.235988,
            1.0,
        );
        assert_eq!(sc.num_segs, SEGMENTS_MAX);
        let t_end = sc.time_end();
        assert!(t_end > 12.0 && t_end < 20.0, "t_end={t_end}");

        // 端点：t=0 全 0；t=time_end 位置=目标、速度/加速度/ jerk≈0。
        let (j0, a0, v0, p0) = sc.get_jerk_accel_vel_pos_at_time(0.0);
        assert!(j0.abs() < 1e-6 && a0.abs() < 1e-6 && v0.abs() < 1e-6 && p0.abs() < 1e-6);
        let (j1, a1, v1, p1) = sc.get_jerk_accel_vel_pos_at_time(t_end);
        assert!(j1.abs() < 1e-3 && a1.abs() < 1e-3 && v1.abs() < 1e-2);
        assert!(approx(p1, 100.0, 1e-3), "p_end={p1}");

        // 加速/减速对称：v(t) = v(T-t)，p(t)+p(T-t) = 100。
        for k in 1..20 {
            let t = t_end * (k as f32) / 20.0;
            let (_, _, va, pa) = sc.get_jerk_accel_vel_pos_at_time(t);
            let (_, _, vb, pb) = sc.get_jerk_accel_vel_pos_at_time(t_end - t);
            assert!(approx(va, vb, 2e-3), "k={k} va={va} vb={vb}");
            assert!(approx(pa + pb, 100.0, 2e-2), "k={k} pa={pa} pb={pb}");
        }

        // 峰值：巡航 10 m/s、满加速 2.5 m/s²、|jerk| ≤ 1；位置单调不减。
        let mut vmax = 0.0f32;
        let mut amax = 0.0f32;
        let mut jmax = 0.0f32;
        let mut p_prev = 0.0f32;
        for i in 0..=2000 {
            let t = t_end * (i as f32) / 2000.0;
            let (j, a, v, p) = sc.get_jerk_accel_vel_pos_at_time(t);
            vmax = vmax.max(v);
            amax = amax.max(a.abs());
            jmax = jmax.max(j.abs());
            assert!(p >= p_prev - 1e-4, "position went backwards at t={t}");
            p_prev = p;
        }
        assert!(approx(vmax, 10.0, 0.02), "vmax={vmax}");
        assert!(approx(amax, 2.5, 0.01), "amax={amax}");
        assert!(jmax <= 1.001, "jmax={jmax}");

        // 数值积分速度 ≈ 位移（梯形法；验证 P/V/A/J 四者解析自洽）。
        let mut integral = 0.0f32;
        let n = 4000;
        let h = t_end / n as f32;
        for i in 0..n {
            let (_, _, va, _) = sc.get_jerk_accel_vel_pos_at_time(h * i as f32);
            let (_, _, vb, _) = sc.get_jerk_accel_vel_pos_at_time(h * (i + 1) as f32);
            integral += 0.5 * (va + vb) * h;
        }
        assert!(approx(integral, 100.0, 0.05), "integral={integral}");
    }

    #[test]
    fn vertical_leg_uses_up_down_limits_and_zero_length_is_empty() {
        // 纯爬升：NED z 从 -20 到 -80（Up 20→80），受 WP_SPD_UP=2.5 限制。
        let mut up = SCurve::new();
        up.calculate_track(
            V3::new(0.0, 0.0, -20.0),
            V3::new(0.0, 0.0, -80.0),
            10.0,
            2.5,
            1.5,
            2.5,
            1.0,
            5.0,
            5.235988,
            1.0,
        );
        assert_eq!(up.num_segs, SEGMENTS_MAX);
        assert!(approx(up.vel_max, 2.5, 1e-4), "vel_max={}", up.vel_max);
        assert!(
            approx(up.accel_max, 1.0, 1e-4),
            "accel_max={}",
            up.accel_max
        );
        assert!(
            approx(up.time_end(), 30.0, 3.0),
            "time_end={}",
            up.time_end()
        );

        // 纯下降：受 WP_SPD_DN=1.5 限制。
        let mut down = SCurve::new();
        down.calculate_track(
            V3::new(0.0, 0.0, -80.0),
            V3::new(0.0, 0.0, -20.0),
            10.0,
            2.5,
            1.5,
            2.5,
            1.0,
            5.0,
            5.235988,
            1.0,
        );
        assert_eq!(down.num_segs, SEGMENTS_MAX);
        assert!(approx(down.vel_max, 1.5, 1e-4), "vel_max={}", down.vel_max);
        assert!(
            approx(down.time_end(), 45.0, 5.0),
            "time_end={}",
            down.time_end()
        );

        // 零长度：保持空路径（num_segs=1, time_end=0），get 返回全 0。
        let mut zero = SCurve::new();
        zero.calculate_track(
            V3::new(1.0, 2.0, 3.0),
            V3::new(1.0, 2.0, 3.0),
            10.0,
            2.5,
            1.5,
            2.5,
            1.0,
            5.0,
            5.235988,
            1.0,
        );
        assert_eq!(zero.num_segs, 1);
        assert_eq!(zero.time_end(), 0.0);
        let (j, a, v, p) = zero.get_jerk_accel_vel_pos_at_time(1.0);
        assert!(j == 0.0 && a == 0.0 && v == 0.0 && p == 0.0);
    }

    #[test]
    fn attitude_limits_cap_jerk_and_snap_with_warnings() {
        let raw = RawParams {
            atc_rate_r_max: 30.0,
            atc_rate_p_max: 30.0,
            atc_acc_r_max: 200.0,
            atc_acc_p_max: 200.0,
            wp_jerk: 10.0,
            wp_acc: 3.0,
            wp_spd: 12.0,
            ..RawParams::default()
        };
        let (kin, warnings) = build_kinematics(&raw).unwrap();
        // 30 deg/s → 0.5236 rad/s × 9.80665 = 5.1347 m/s³（< WP_JERK=10）。
        assert!(
            (kin.jerk_max_mps3 - 5.1347).abs() < 1e-3,
            "jerk={}",
            kin.jerk_max_mps3
        );
        assert!(kin.jerk_limited_by_attitude);
        // 200 deg/s² → 3.49066 rad/s² × g = 34.23 m/s⁴ < J*pi/(2*0.15)=53.77 → 限制后再 ×0.5。
        assert!(
            (kin.snap_max_mps4 - 17.115).abs() < 0.02,
            "snap={}",
            kin.snap_max_mps4
        );
        assert!(kin.snap_limited_by_attitude);
        assert!(warnings.iter().any(|w| w.contains("jerk")));
        assert!(warnings.iter().any(|w| w.contains("snap")));
    }
}
