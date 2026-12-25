//! rotation_check — ArduPilot 标准旋转（AHRS_ORIENTATION / COMPASS_ORIENT）与 321 欧拉角检查、可视化数据。
//!
//! 原生 Rust 重写/扩展，对标 ArduPilot WebTools 的 RotationCheck（不内嵌其页面/JS/资源）。
//!
//! ## 来源与许可
//!
//! - 上游：GPL-3.0-only，https://github.com/ArduPilot/WebTools ，commit
//!   6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49（2026-12-03）。
//! - 参考文件（sha256 见 tests/fixtures/rotation_check/golden.json）：
//!   RotationCheck/RotationCheck.js（箭头图元、origin_size=0.2、旋转轴长 0.3、颜色/布局/相机）、
//!   RotationCheck/Matrix3.js（ROTATION_* 枚举、rotate() 分支、from_rotation/from_euler/to_euler/
//!   to_euler312/from_euler312）、RotationCheck/index.html（Rotations 下拉表 0..=43 + 101/102；
//!   从名称解析 Euler 角并在页面加载时逐个校验 from_rotation == from_euler）。
//! - 修改说明：只改写算法为 Rust，不复制页面/Plotly/资源。RGCS 侧做了：
//!   (1) 参数化输入（rotation 编号/名称，或 roll/pitch/yaw 角度）与严格校验；
//!   (2) 输出旋转矩阵、旋转后的三轴、轴指向映射、规范化 321/312 欧拉角、检查列表、可视化数据；
//!   (3) 可选读取当前 DataFlash 日志的 AHRS_ORIENTATION / COMPASS_ORIENT* / COMPASS_EXTERNAL* /
//!   COMPASS_USE* / 自定义角度参数，给出安装方向检查与对比；
//!   (4) 修正 WebTools to_euler()/to_euler312() 在万向锁处不能回代的缺陷（见「与 WebTools 的差异」）。
//!
//! ## 算法要点
//!
//! - 旋转矩阵 R 的 9 个元素（行 a,b,c）与上游 Matrix3 的 this.a/this.b/this.c 一一对应。
//!   v_vehicle = R * v_sensor；矩阵列 = 传感器 +X（前）/ +Y（右）/ +Z（下）在机体坐标系中的方向。
//!   约定：321 内旋（先绕 X 的 roll，再绕 Y 的 pitch，最后绕 Z 的 yaw），R = Rz(yaw) Ry(pitch) Rx(roll)。
//!   from_euler 与 Matrix3.js:395-412 逐式一致；from_rotation(id) 通过 rotate(id, e_x/e_y/e_z)
//!   三根基向量构造（Matrix3.js:420-434）。44 个标准旋转（0..=43）的 rotate() 分支逐行移植
//!   （Matrix3.js:69-393），保留 38（ROTATION_ROLL_90_PITCH_68_YAW_293）与 41（ROTATION_PITCH_7）
//!   的精确常量与运算顺序；标准旋转矩阵与上游逐位一致（含带符号零），并已用真实页面黄金验证。
//! - 标准旋转的输入角度盒（euler_input_deg）取上游 index.html 由下拉名称解析出的角度：
//!   名称里的 Roll/Pitch/Yaw 数字；id=38 特判为 [90, 68.8, 293.3]；缺省为 0。
//!   例：39 Pitch315 -> [0,315,0]；24 Pitch90 -> [0,90,0]；36 -> [90,180,90]。
//!   上游页面加载时对 44 项逐一断言 from_euler(这些角度) 与 from_rotation 矩阵差 <= EPS*9；
//!   本模块在 checks.euler_input_consistency 中复验（黄金实测最大差 2.22e-16）。
//! - 可视化（RotationCheck.js reset()/update()）：参考轴长 origin_size=0.2（X 蓝/Y 红/Z 绿，
//!   opacity 0.5），旋转后的轴长 0.3（同色 opacity 1.0；箭头/线段从原点指向 R * (0.3*e_axis)）；
//!   场景范围 x∈[-0.3,0.3]、y/z 反向 [0.3,-0.3]，aspectratio 0.75，相机 eye=(-1.25,1.25,1.25)，
//!   轴标题 "X, forward" / "Y, right" / "Z, down"。RGCS 输出这些几何/样式/相机参数，前端可用
//!   Canvas/SVG/CSS 自行绘制，不依赖 Plotly。
//!
//! ## 与 WebTools 的差异（正确性优先，留痕）
//!
//! - 上游 Matrix3.to_euler()（Matrix3.js:414-418）在万向锁（pitch=±90°）且矩阵含带符号零时，
//!   atan2(c.y, c.z) 会取到 ±180° 的 roll，导致用 from_euler(结果) 不能重建原矩阵：
//!   例 rotation=24 Pitch90 的矩阵为 [[0,0,1],[0,1,0],[-1,0,0]]，上游 to_euler() 返回
//!   roll=-180°, pitch=90°, yaw=0°（弧度 [-π, π/2, 0]），回代后与旋转矩阵最大差 = 2.0。
//!   RGCS 处理：euler_upstream_deg 原样保留上游公式结果；euler_deg 在 raw 回代误差 > 1e-9 且
//!   |c.x|≈1 时改用规范解 roll=0, pitch=+90°（c.x<0）或 -90°（c.x>0），
//!   yaw=atan2(-a.y, -c.x*a.z)，实测回代误差 <= 1.3e-16。
//!   真实黄金中触发该修正的标准旋转：24,25,28,29,30,33,34,35（共 8 个）。
//! - 上游 to_euler312()（Matrix3.js:436-440）在 |c.y|=1 的万向锁处同样不能回代：
//!   例 rotation=16 Roll90 上游返回 [90°, 0°, -180°]，回代最大差 = 2.0。
//!   RGCS 同理保留 euler_312_upstream_deg；euler_312_deg 在 |c.y|≈1 时改用规范解
//!   roll=±90°（c.y 的符号）, pitch=0, yaw=atan2(sign(c.y)*a.z, a.x)，回代误差 <= 1.2e-16。
//!   触发该修正的标准旋转：16,17,18,19,20,21,22,23,31,32,36,37（共 12 个）。
//!   非万向锁情形两者完全一致；自定义角度若矩阵中 c.y/c.z 为非零小量（如 roll=-90,pitch=90,yaw=45）
//!   上游 to_euler 本身可回代，则不做修正（黄金 customs 中 fix_applied 全为 false）。
//! - 上游页面选择标准旋转时会禁用并覆盖 Roll/Pitch/Yaw 输入框；RGCS 对标准 rotation 同样忽略
//!   roll/pitch/yaw，但若传入角度与预设角度不一致会给出 warning（而不是静默忽略）。
//! - 上游页面无输入校验（NaN/非法旋转会抛错或画出空图）；RGCS 对非整数/越界 rotation、非有限角度
//!   返回 BadParams（中文原因）。上游页面不支持 rotation=100；RGCS 参数同样拒绝 100，但读取日志
//!   AHRS_ORIENTATION=100 时按 ArduPilot 旧版 Custom（AHRS_CUSTOM_ROLL/PIT/YAW 或
//!   COMPASS_CUS_ROLL/PIT/YAW）解析。
//! - 上游页面只在浏览器画 Plotly 3D 图，无 JSON 输出、无日志读取、无检查结论；RGCS 额外输出
//!   axis_mapping/checks/standard_match/log_context，并支持默认采用日志 AHRS_ORIENTATION。
//!
//! ## 输入（params JSON 对象，全部可选）
//!
//! - rotation：标准旋转编号 0..=43（整数或整数字符串），或 101/102（Custom 1/2），
//!   或名称字符串（不区分大小写、忽略空格/下划线/连字符）：UI 标签如 "Yaw90"、"Yaw90Roll180"、
//!   "Pitch315"、"Custom 1"，或 ArduPilot 枚举名如 "ROTATION_YAW_90"、"ROTATION_ROLL_180_YAW_90"。
//!   rotation=100 被拒绝（BadParams）；其他编号/非整数/未知名称 -> BadParams。
//! - roll / pitch / yaw：角度（度，有限数值或数字字符串）。仅当 rotation 缺省或为 101/102 时生效；
//!   只给其中部分时其余按 0。省略 rotation 而给出角度 -> 自定义旋转（rotation.id=null,
//!   name="Custom"）。rotation 为 101/102 但未给角度 -> 三角均为 0。
//! - 缺省解析顺序：显式 rotation（标准/101/102） -> 显式角度 -> 日志 AHRS_ORIENTATION
//!   （仅当当前日志为 DataFlash .bin 且该参数有效可解析）-> None(0)。
//!   想强制从 None 开始：显式传 "rotation": 0。
//! - 未知键忽略；params 必须是对象或 null（其他类型 -> BadParams）。
//!
//! ## 结果 JSON schema（schema=1, kind="rotation_check"）
//!
//! - mode: "standard" | "custom"；source: "default" | "params" | "log_ahrs"（矩阵取自日志 AHRS_ORIENTATION）。
//! - rotation: {id: 0..=43|100|101|102|null, name: 上游下拉标签或 "Custom"/"Custom 4.1 and older",
//!   enum_name: "ROTATION_..."|null, is_custom: bool}。
//! - catalog: 固定 46 项 [{id, name, enum_name, euler_input_deg:[roll,pitch,yaw]|null, is_custom}]：
//!   0..=43 标准旋转 + 101 Custom 1 + 102 Custom 2，顺序/标签/枚举名与上游下拉表一致；
//!   前端可直接用它渲染旋转下拉（自定义项 euler_input_deg=null，由 roll/pitch/yaw 输入框提供）。
//! - euler_input_deg: {roll,pitch,yaw}，上游角度输入盒显示的值（度）；标准旋转为名称解析值
//!   （未归一化，如 Pitch315 -> pitch=315），自定义为调用方输入的原值（未归一化，如 370/720）。
//! - euler_deg: {roll,pitch,yaw}，由矩阵计算的规范化 321 欧拉角（度），可回代重建矩阵；
//!   euler_upstream_deg: 上游 to_euler() 原样结果（度）；两者仅在万向锁修正时不同（见上）。
//! - euler_312_deg / euler_312_upstream_deg: 由 to_euler312() 计算的 312 欧拉角（度，x/y/z 映射为
//!   roll/pitch/yaw；euler_312_deg 在万向锁处已规范修正，可回代）。
//! - euler_fix: { "321": {applied, upstream_roundtrip_max_abs, roundtrip_max_abs},
//!   "312": {...} }，万向锁修正留痕。
//! - matrix: 3x3 行主序 [[R00,R01,R02],[R10,R11,R12],[R20,R21,R22]]，行 = 上游 a/b/c；
//!   v_vehicle = matrix * v_sensor（列向量）。列 = 传感器 +X/+Y/+Z 轴在机体坐标系中的单位方向。
//! - basis_rotated: {x:[x,y,z], y:[...], z:[...]}，矩阵三列（= 传感器三轴旋转后的单位向量；
//!   x=前进、y=右、z=下）。
//! - axis_mapping: [{sensor_axis:"x"|"y"|"z", sensor_meaning:"forward"|"right"|"down",
//!   sensor_meaning_zh:"前进"|"右"|"下", rotated_vector:[3], points_to:"前"|"后"|"右"|"左"|"下"|"上",
//!   points_to_axis:"x"|"y"|"z", points_to_sign:1|-1, alignment:0..1（最大分量绝对值）,
//!   pure: bool（是否与某机体轴严格对齐，|alignment-1|<=1e-9）, description:"中文说明"}]。
//! - standard_match: {matched, ids:[匹配的标准编号，升序], names:[...], best_id, best_name,
//!   max_abs_error（best 的矩阵最大元素差）, closest_id, closest_name, closest_max_abs_error,
//!   tolerance:1e-6}。标准模式下 ids 含全部等价标准编号（10 与 27 同矩阵、14 与 26 同矩阵），
//!   best_id 优先为所选编号；自定义角度若等价标准旋转则 matched=true 并列出 ids。
//! - checks: [{id, ok: bool, severity:"ok"|"info"|"warn"|"error", message, detail?}]，顺序：
//!   matrix_orthonormal（max|RᵀR−I|<=1e-9）、matrix_determinant（|det−1|<=1e-9）、
//!   euler_input_consistency（from_euler(euler_input_deg) 与 matrix 最大差<=1e-9）、
//!   euler_321_roundtrip、euler_312_roundtrip、standard_match；有日志上下文时追加
//!   log_ahrs_orientation、log_compass_orientations、log_selected_matches_ahrs。
//! - visualization: {origin:[0,0,0], origin_size:0.2, arrow_length:0.3,
//!   axes:[{key:"x"|"y"|"z", axis_title:"X, forward"|..., meaning:"forward"|"right"|"down",
//!   color:"#0000ff"|"#ff0000"|"#00ff00", reference_opacity:0.5, rotated_opacity:1.0,
//!   reference_end:[3]（参考轴端点）, rotated_end:[3]（旋转后轴端点：R*(0.3*e_axis)）,
//!   rotated_unit:[3]}],
//!   scene:{ranges:{x:[-0.3,0.3],y:[0.3,-0.3],z:[0.3,-0.3]}, aspectratio:{x:0.75,y:0.75,z:0.75},
//!   camera_eye:{x:-1.25,y:1.25,z:1.25}, axis_titles:{x:"X, forward",y:"Y, right",z:"Z, down"}}}。
//!   对应上游 Plotly 的参考轴（data[1]/[3]/[5]，长 0.2，opacity 0.5）与旋转轴（data[7]/[9]/[11]，
//!   长 0.3，opacity 1.0）；锥形箭头由前端用 rotated_end/rotated_unit 绘制。
//! - log_context: null（无 DataFlash 日志）或 {
//!   present:true, log_params_available:bool, param_values_source:"log.params（PARM 末值快照）",
//!   ahrs:{param:"AHRS_ORIENTATION", present, raw_value:number|null, valid, is_custom,
//!   rotation_id:number|null, name:string|null, enum_name:string|null,
//!   custom_euler_deg:{roll,pitch,yaw}|null, custom_params:[3 个参数名]|null,
//!   matches_selected:bool|null, note:string},
//!   compasses:[{index:1..3, suffix:""|"2"|"3", orient:与 ahrs 同构（param:"COMPASS_ORIENT*"）,
//!   external_param, external:number|null, external_class:"internal"|"external"|"forced_external"|"unknown",
//!   use_param, use:number|null, enabled:bool|null, device_id_param, device_id:number|null,
//!   effective_source:"compass_orient"|"ahrs_orientation"|"unknown",
//!   effective_rotation_id:number|null, effective_name:string|null, effective_enum_name:string|null,
//!   effective_is_custom:bool, effective_custom_euler_deg:{...}|null,
//!   matches_selected:bool|null, note:string}],
//!   comparison:{selected_matches_ahrs:bool|null, matching_compasses:[index],
//!   mismatching_compasses:[index], unknown_compasses:[index]},
//!   changed_during_log:[记录期间发生变化的参数名]}。
//!   ArduPilot 语义：AHRS_ORIENTATION 为板载/内部 IMU 与内部罗盘方向；外部罗盘
//!   （COMPASS_EXTERNAL=1 或 COMPASS_EXTERN2/3=1，2=强制外部）使用各自的 COMPASS_ORIENT*；
//!   内部罗盘（=0）使用 AHRS_ORIENTATION。external 缺省或非 0/1/2 时 effective_source="unknown"。
//!   自定义：AHRS 100 -> AHRS_CUSTOM_ROLL/PIT/YAW；COMPASS 100 -> COMPASS_CUS_ROLL/PIT/YAW；
//!   AHRS 101/102 -> CUST_ROT1_*/CUST_ROT2_* 或 CUST_1_*/CUST_2_*；罗盘 101/102 ->
//!   CUST_1_*/CUST_2_* 或 CUST_ROT1_*/CUST_ROT2_* 或 COMPASS_CUS_*。缺少角度参数时 valid=true
//!   但矩阵为 null 并给 warning。
//! - warnings: 中文警告数组（无则 []）；含万向锁修正说明、日志方向异常、被忽略的角度等。
//!
//! ## 未实现 / 限制
//!
//! - 不输出 Plotly 配置/不绘图；只给可视化几何与样式数据，由 RGCS 前端原生渲染。
//! - 不读取/解析 .tlog、.ulg 的方向参数；非 DataFlash 日志会被忽略（warning），不影响参数计算。
//! - 日志参数只取 log.params 末值快照；飞行中变化仅通过 changed_during_log + warning 提示。
//! - COMPASS_EXTERNAL 的自动检测（固件按总线位自动覆盖 0/1）无法从参数快照判断，按记录值分类。
//! - 不判断实际飞行姿态/传感器数据与安装方向是否吻合（那是 MAGFit/日志分析工具的职责）。
//! - 自定义角度不限制范围（与上游一致，任意有限度数值均可），仅拒绝非有限/非数值输入。

use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI};

use logparse::LogFile;
use serde_json::{Map, Value, json};

use crate::{Ctl, ToolError};

/// 工具 id（与 lib.rs TOOLS / analysisCatalog 对应）。
pub const KIND: &str = "rotation_check";
/// 结果 schema 版本。
pub const SCHEMA_VERSION: u32 = 1;
/// 上游 RotationCheck.js 的 origin_size（参考轴长度）。
pub const ORIGIN_SIZE: f64 = 0.2;
/// 上游 RotationCheck.js 中旋转后轴的长度：origin_size * 1.5。
pub const ARROW_LENGTH: f64 = 0.3;
/// 标准旋转最大编号（ROTATION_MAX - 1）。
pub const MAX_STANDARD_ID: u32 = 43;
/// 自定义旋转 1 / 2 的编号（ROTATION_CUSTOM_1 / ROTATION_CUSTOM_2）。
pub const CUSTOM_1: u32 = 101;
pub const CUSTOM_2: u32 = 102;
/// 旧版自定义（ROTATION_CUSTOM_OLD = 100）；仅日志 AHRS_ORIENTATION/COMPASS_ORIENT 读取时解析。
pub const CUSTOM_OLD: u32 = 100;

const DEG2RAD: f64 = PI / 180.0;
const ROUNDTRIP_TOL: f64 = 1e-9;
const MATCH_TOL: f64 = 1e-6;
const ORTHO_TOL: f64 = 1e-9;
const HALF_SQRT_2: f64 = FRAC_1_SQRT_2;

type Mat3 = [[f64; 3]; 3];
type Vec3 = [f64; 3];

#[derive(Clone, Copy, Debug)]
struct Preset {
    id: u32,
    /// 上游 index.html Rotations 下拉标签（如 "Yaw90Roll180"）。
    name: &'static str,
    /// ArduPilot ROTATION_* 枚举名。
    enum_name: &'static str,
    /// 上游 index.html 由标签解析出的角度输入盒值 [roll, pitch, yaw]（度）。
    euler_deg: [f64; 3],
}

const PRESETS: [Preset; 44] = [
    Preset {
        id: 0,
        name: "None",
        enum_name: "ROTATION_NONE",
        euler_deg: [0.0, 0.0, 0.0],
    },
    Preset {
        id: 1,
        name: "Yaw45",
        enum_name: "ROTATION_YAW_45",
        euler_deg: [0.0, 0.0, 45.0],
    },
    Preset {
        id: 2,
        name: "Yaw90",
        enum_name: "ROTATION_YAW_90",
        euler_deg: [0.0, 0.0, 90.0],
    },
    Preset {
        id: 3,
        name: "Yaw135",
        enum_name: "ROTATION_YAW_135",
        euler_deg: [0.0, 0.0, 135.0],
    },
    Preset {
        id: 4,
        name: "Yaw180",
        enum_name: "ROTATION_YAW_180",
        euler_deg: [0.0, 0.0, 180.0],
    },
    Preset {
        id: 5,
        name: "Yaw225",
        enum_name: "ROTATION_YAW_225",
        euler_deg: [0.0, 0.0, 225.0],
    },
    Preset {
        id: 6,
        name: "Yaw270",
        enum_name: "ROTATION_YAW_270",
        euler_deg: [0.0, 0.0, 270.0],
    },
    Preset {
        id: 7,
        name: "Yaw315",
        enum_name: "ROTATION_YAW_315",
        euler_deg: [0.0, 0.0, 315.0],
    },
    Preset {
        id: 8,
        name: "Roll180",
        enum_name: "ROTATION_ROLL_180",
        euler_deg: [180.0, 0.0, 0.0],
    },
    Preset {
        id: 9,
        name: "Yaw45Roll180",
        enum_name: "ROTATION_ROLL_180_YAW_45",
        euler_deg: [180.0, 0.0, 45.0],
    },
    Preset {
        id: 10,
        name: "Yaw90Roll180",
        enum_name: "ROTATION_ROLL_180_YAW_90",
        euler_deg: [180.0, 0.0, 90.0],
    },
    Preset {
        id: 11,
        name: "Yaw135Roll180",
        enum_name: "ROTATION_ROLL_180_YAW_135",
        euler_deg: [180.0, 0.0, 135.0],
    },
    Preset {
        id: 12,
        name: "Pitch180",
        enum_name: "ROTATION_PITCH_180",
        euler_deg: [0.0, 180.0, 0.0],
    },
    Preset {
        id: 13,
        name: "Yaw225Roll180",
        enum_name: "ROTATION_ROLL_180_YAW_225",
        euler_deg: [180.0, 0.0, 225.0],
    },
    Preset {
        id: 14,
        name: "Yaw270Roll180",
        enum_name: "ROTATION_ROLL_180_YAW_270",
        euler_deg: [180.0, 0.0, 270.0],
    },
    Preset {
        id: 15,
        name: "Yaw315Roll180",
        enum_name: "ROTATION_ROLL_180_YAW_315",
        euler_deg: [180.0, 0.0, 315.0],
    },
    Preset {
        id: 16,
        name: "Roll90",
        enum_name: "ROTATION_ROLL_90",
        euler_deg: [90.0, 0.0, 0.0],
    },
    Preset {
        id: 17,
        name: "Yaw45Roll90",
        enum_name: "ROTATION_ROLL_90_YAW_45",
        euler_deg: [90.0, 0.0, 45.0],
    },
    Preset {
        id: 18,
        name: "Yaw90Roll90",
        enum_name: "ROTATION_ROLL_90_YAW_90",
        euler_deg: [90.0, 0.0, 90.0],
    },
    Preset {
        id: 19,
        name: "Yaw135Roll90",
        enum_name: "ROTATION_ROLL_90_YAW_135",
        euler_deg: [90.0, 0.0, 135.0],
    },
    Preset {
        id: 20,
        name: "Roll270",
        enum_name: "ROTATION_ROLL_270",
        euler_deg: [270.0, 0.0, 0.0],
    },
    Preset {
        id: 21,
        name: "Yaw45Roll270",
        enum_name: "ROTATION_ROLL_270_YAW_45",
        euler_deg: [270.0, 0.0, 45.0],
    },
    Preset {
        id: 22,
        name: "Yaw90Roll270",
        enum_name: "ROTATION_ROLL_270_YAW_90",
        euler_deg: [270.0, 0.0, 90.0],
    },
    Preset {
        id: 23,
        name: "Yaw135Roll270",
        enum_name: "ROTATION_ROLL_270_YAW_135",
        euler_deg: [270.0, 0.0, 135.0],
    },
    Preset {
        id: 24,
        name: "Pitch90",
        enum_name: "ROTATION_PITCH_90",
        euler_deg: [0.0, 90.0, 0.0],
    },
    Preset {
        id: 25,
        name: "Pitch270",
        enum_name: "ROTATION_PITCH_270",
        euler_deg: [0.0, 270.0, 0.0],
    },
    Preset {
        id: 26,
        name: "Yaw90Pitch180",
        enum_name: "ROTATION_PITCH_180_YAW_90",
        euler_deg: [0.0, 180.0, 90.0],
    },
    Preset {
        id: 27,
        name: "Yaw270Pitch180",
        enum_name: "ROTATION_PITCH_180_YAW_270",
        euler_deg: [0.0, 180.0, 270.0],
    },
    Preset {
        id: 28,
        name: "Pitch90Roll90",
        enum_name: "ROTATION_ROLL_90_PITCH_90",
        euler_deg: [90.0, 90.0, 0.0],
    },
    Preset {
        id: 29,
        name: "Pitch90Roll180",
        enum_name: "ROTATION_ROLL_180_PITCH_90",
        euler_deg: [180.0, 90.0, 0.0],
    },
    Preset {
        id: 30,
        name: "Pitch90Roll270",
        enum_name: "ROTATION_ROLL_270_PITCH_90",
        euler_deg: [270.0, 90.0, 0.0],
    },
    Preset {
        id: 31,
        name: "Pitch180Roll90",
        enum_name: "ROTATION_ROLL_90_PITCH_180",
        euler_deg: [90.0, 180.0, 0.0],
    },
    Preset {
        id: 32,
        name: "Pitch180Roll270",
        enum_name: "ROTATION_ROLL_270_PITCH_180",
        euler_deg: [270.0, 180.0, 0.0],
    },
    Preset {
        id: 33,
        name: "Pitch270Roll90",
        enum_name: "ROTATION_ROLL_90_PITCH_270",
        euler_deg: [90.0, 270.0, 0.0],
    },
    Preset {
        id: 34,
        name: "Pitch270Roll180",
        enum_name: "ROTATION_ROLL_180_PITCH_270",
        euler_deg: [180.0, 270.0, 0.0],
    },
    Preset {
        id: 35,
        name: "Pitch270Roll270",
        enum_name: "ROTATION_ROLL_270_PITCH_270",
        euler_deg: [270.0, 270.0, 0.0],
    },
    Preset {
        id: 36,
        name: "Yaw90Pitch180Roll90",
        enum_name: "ROTATION_ROLL_90_PITCH_180_YAW_90",
        euler_deg: [90.0, 180.0, 90.0],
    },
    Preset {
        id: 37,
        name: "Yaw270Roll90",
        enum_name: "ROTATION_ROLL_90_YAW_270",
        euler_deg: [90.0, 0.0, 270.0],
    },
    Preset {
        id: 38,
        name: "Yaw293Pitch68Roll180",
        enum_name: "ROTATION_ROLL_90_PITCH_68_YAW_293",
        euler_deg: [90.0, 68.8, 293.3],
    },
    Preset {
        id: 39,
        name: "Pitch315",
        enum_name: "ROTATION_PITCH_315",
        euler_deg: [0.0, 315.0, 0.0],
    },
    Preset {
        id: 40,
        name: "Pitch315Roll90",
        enum_name: "ROTATION_ROLL_90_PITCH_315",
        euler_deg: [90.0, 315.0, 0.0],
    },
    Preset {
        id: 41,
        name: "Pitch7",
        enum_name: "ROTATION_PITCH_7",
        euler_deg: [0.0, 7.0, 0.0],
    },
    Preset {
        id: 42,
        name: "Roll45",
        enum_name: "ROTATION_ROLL_45",
        euler_deg: [45.0, 0.0, 0.0],
    },
    Preset {
        id: 43,
        name: "Roll315",
        enum_name: "ROTATION_ROLL_315",
        euler_deg: [315.0, 0.0, 0.0],
    },
];

fn preset_by_id(id: u32) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// 上游 Matrix3.js rotate(rotation, v) 的逐分支移植：返回 None 表示该编号无标准旋转。
/// 保留上游的 tmp 交换写法以便逐行对照（clippy::manual_swap 仅风格提示）。
#[allow(clippy::manual_swap)]
fn rotate_switch(rotation: u32, v: Vec3) -> Option<Vec3> {
    let mut x = v[0];
    let mut y = v[1];
    let mut z = v[2];
    match rotation {
        0 => {}
        1 => {
            let tmp = HALF_SQRT_2 * (x - y);
            y = HALF_SQRT_2 * (x + y);
            x = tmp;
        }
        2 => {
            let tmp = x;
            x = -y;
            y = tmp;
        }
        3 => {
            let tmp = -HALF_SQRT_2 * (x + y);
            y = HALF_SQRT_2 * (x - y);
            x = tmp;
        }
        4 => {
            x = -x;
            y = -y;
        }
        5 => {
            let tmp = HALF_SQRT_2 * (y - x);
            y = -HALF_SQRT_2 * (x + y);
            x = tmp;
        }
        6 => {
            let tmp = x;
            x = y;
            y = -tmp;
        }
        7 => {
            let tmp = HALF_SQRT_2 * (x + y);
            y = HALF_SQRT_2 * (y - x);
            x = tmp;
        }
        8 => {
            y = -y;
            z = -z;
        }
        9 => {
            let tmp = HALF_SQRT_2 * (x + y);
            y = HALF_SQRT_2 * (x - y);
            x = tmp;
            z = -z;
        }
        10 | 27 => {
            let tmp = x;
            x = y;
            y = tmp;
            z = -z;
        }
        11 => {
            let tmp = HALF_SQRT_2 * (y - x);
            y = HALF_SQRT_2 * (y + x);
            x = tmp;
            z = -z;
        }
        12 => {
            x = -x;
            z = -z;
        }
        13 => {
            let tmp = -HALF_SQRT_2 * (x + y);
            y = HALF_SQRT_2 * (y - x);
            x = tmp;
            z = -z;
        }
        14 | 26 => {
            let tmp = x;
            x = -y;
            y = -tmp;
            z = -z;
        }
        15 => {
            let tmp = HALF_SQRT_2 * (x - y);
            y = -HALF_SQRT_2 * (x + y);
            x = tmp;
            z = -z;
        }
        16 => {
            let tmp = z;
            z = y;
            y = -tmp;
        }
        17 => {
            let tmp = z;
            z = y;
            y = -tmp;
            let tmp = HALF_SQRT_2 * (x - y);
            y = HALF_SQRT_2 * (x + y);
            x = tmp;
        }
        18 => {
            let tmp = z;
            z = y;
            y = -tmp;
            let tmp = x;
            x = -y;
            y = tmp;
        }
        19 => {
            let tmp = z;
            z = y;
            y = -tmp;
            let tmp = -HALF_SQRT_2 * (x + y);
            y = HALF_SQRT_2 * (x - y);
            x = tmp;
        }
        20 => {
            let tmp = z;
            z = -y;
            y = tmp;
        }
        21 => {
            let tmp = z;
            z = -y;
            y = tmp;
            let tmp = HALF_SQRT_2 * (x - y);
            y = HALF_SQRT_2 * (x + y);
            x = tmp;
        }
        22 => {
            let tmp = z;
            z = -y;
            y = tmp;
            let tmp = x;
            x = -y;
            y = tmp;
        }
        23 => {
            let tmp = z;
            z = -y;
            y = tmp;
            let tmp = -HALF_SQRT_2 * (x + y);
            y = HALF_SQRT_2 * (x - y);
            x = tmp;
        }
        24 => {
            let tmp = z;
            z = -x;
            x = tmp;
        }
        25 => {
            let tmp = z;
            z = x;
            x = -tmp;
        }
        28 => {
            let tmp = z;
            z = y;
            y = -tmp;
            let tmp = z;
            z = -x;
            x = tmp;
        }
        29 => {
            y = -y;
            z = -z;
            let tmp = z;
            z = -x;
            x = tmp;
        }
        30 => {
            let tmp = z;
            z = -y;
            y = tmp;
            let tmp = z;
            z = -x;
            x = tmp;
        }
        31 => {
            let tmp = z;
            z = y;
            y = -tmp;
            x = -x;
            z = -z;
        }
        32 => {
            let tmp = z;
            z = -y;
            y = tmp;
            x = -x;
            z = -z;
        }
        33 => {
            let tmp = z;
            z = y;
            y = -tmp;
            let tmp = z;
            z = x;
            x = -tmp;
        }
        34 => {
            y = -y;
            z = -z;
            let tmp = z;
            z = x;
            x = -tmp;
        }
        35 => {
            let tmp = z;
            z = -y;
            y = tmp;
            let tmp = z;
            z = x;
            x = -tmp;
        }
        36 => {
            let tmp = z;
            z = y;
            y = -tmp;
            x = -x;
            z = -z;
            let tmp = x;
            x = -y;
            y = tmp;
        }
        37 => {
            let tmp = z;
            z = y;
            y = -tmp;
            let tmp = x;
            x = y;
            y = -tmp;
        }
        38 => {
            let tmp_x = x;
            let tmp_y = y;
            let tmp_z = z;
            x = 0.14303897231223747 * tmp_x + 0.368_776_486_503_203_8 * tmp_y
                - 0.9184463813430871 * tmp_z;
            y = -0.3321327777966474 * tmp_x
                - 0.8562894214664188 * tmp_y
                - 0.3955455025629652 * tmp_z;
            z = -0.9323238012155122 * tmp_x
                + 0.3616245700820924 * tmp_y
                + 2.214311861220361e-17 * tmp_z;
        }
        39 => {
            let tmp = HALF_SQRT_2 * (x - z);
            z = HALF_SQRT_2 * (x + z);
            x = tmp;
        }
        40 => {
            let tmp = z;
            z = y;
            y = -tmp;
            let tmp = HALF_SQRT_2 * (x - z);
            z = HALF_SQRT_2 * (x + z);
            x = tmp;
        }
        41 => {
            let sin_pitch = 0.12186934340514749;
            let cos_pitch = 0.992546151641322;
            let tmp_x = x;
            let tmp_z = z;
            x = cos_pitch * tmp_x + sin_pitch * tmp_z;
            z = -sin_pitch * tmp_x + cos_pitch * tmp_z;
        }
        42 => {
            let tmp = HALF_SQRT_2 * (y - z);
            z = HALF_SQRT_2 * (y + z);
            y = tmp;
        }
        43 => {
            let tmp = HALF_SQRT_2 * (y + z);
            z = HALF_SQRT_2 * (z - y);
            y = tmp;
        }
        _ => return None,
    }
    Some([x, y, z])
}

/// 上游 Matrix3.js from_rotation(rotation)：三根基向量作为矩阵列。
fn mat_from_rotation(id: u32) -> Option<Mat3> {
    let a = rotate_switch(id, [1.0, 0.0, 0.0])?;
    let b = rotate_switch(id, [0.0, 1.0, 0.0])?;
    let c = rotate_switch(id, [0.0, 0.0, 1.0])?;
    Some([[a[0], b[0], c[0]], [a[1], b[1], c[1]], [a[2], b[2], c[2]]])
}

/// 上游 Matrix3.js from_euler(roll, pitch, yaw)（弧度）；这里输入为度。
fn mat_from_euler_deg(euler: [f64; 3]) -> Mat3 {
    let roll = euler[0] * DEG2RAD;
    let pitch = euler[1] * DEG2RAD;
    let yaw = euler[2] * DEG2RAD;
    let cp = pitch.cos();
    let sp = pitch.sin();
    let sr = roll.sin();
    let cr = roll.cos();
    let sy = yaw.sin();
    let cy = yaw.cos();
    [
        [
            cp * cy,
            (sr * sp * cy) - (cr * sy),
            (cr * sp * cy) + (sr * sy),
        ],
        [
            cp * sy,
            (sr * sp * sy) + (cr * cy),
            (cr * sp * sy) - (sr * cy),
        ],
        [-sp, sr * cp, cr * cp],
    ]
}

/// 上游 Matrix3.js from_euler312(roll, pitch, yaw)（度输入）。
fn mat_from_euler312_deg(euler: [f64; 3]) -> Mat3 {
    let roll = euler[0] * DEG2RAD;
    let pitch = euler[1] * DEG2RAD;
    let yaw = euler[2] * DEG2RAD;
    let c3 = pitch.cos();
    let s3 = pitch.sin();
    let s2 = roll.sin();
    let c2 = roll.cos();
    let s1 = yaw.sin();
    let c1 = yaw.cos();
    let mut m = [[0.0f64; 3]; 3];
    m[0][0] = c1 * c3 - s1 * s2 * s3;
    m[0][1] = -c2 * s1;
    m[0][2] = s3 * c1 + c3 * s2 * s1;
    m[1][0] = c3 * s1 + s3 * s2 * c1;
    m[1][1] = c1 * c2;
    m[1][2] = s1 * s3 - s2 * c1 * c3;
    m[2][0] = -s3 * c2;
    m[2][1] = s2;
    m[2][2] = c3 * c2;
    m
}

fn mat_rotate(m: &Mat3, v: Vec3) -> Vec3 {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn max_abs_diff(a: &Mat3, b: &Mat3) -> f64 {
    let mut mx = 0.0f64;
    for i in 0..3 {
        for j in 0..3 {
            mx = mx.max((a[i][j] - b[i][j]).abs());
        }
    }
    mx
}

fn det3(m: &Mat3) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

fn safe_asin(f: f64) -> f64 {
    if f >= 1.0 {
        FRAC_PI_2
    } else if f <= -1.0 {
        -FRAC_PI_2
    } else {
        f.asin()
    }
}

/// 规范解 yaw 的统一表示：把 -180° 写成 +180°（两者旋转等价），消除带符号零带来的 ±180 差异。
fn canon_yaw_deg(v: f64) -> f64 {
    if v <= -180.0 + 1e-9 { 180.0 } else { v }
}

/// 上游 Matrix3.to_euler() 原始公式（弧度）。
fn to_euler_raw_rad(m: &Mat3) -> Vec3 {
    [
        m[2][1].atan2(m[2][2]),
        -safe_asin(m[2][0]),
        m[1][0].atan2(m[0][0]),
    ]
}

/// 上游 Matrix3.to_euler312() 原始公式（弧度）。
fn to_euler312_raw_rad(m: &Mat3) -> Vec3 {
    [
        safe_asin(m[2][1]),
        (-m[2][0]).atan2(m[2][2]),
        (-m[0][1]).atan2(m[1][1]),
    ]
}

/// 欧拉角解析结果（度）：deg 为 RGCS 规范解（可回代），upstream_deg 为 WebTools 原始输出。
#[derive(Clone, Debug)]
struct EulerResult {
    deg: Vec3,
    upstream_deg: Vec3,
    upstream_roundtrip: f64,
    roundtrip: f64,
    fix_applied: bool,
}

/// 321 欧拉角：先按上游公式；若回代不能重建矩阵（万向锁 + 带符号零），使用可回代的规范解。
fn resolve_euler321(m: &Mat3) -> EulerResult {
    let raw = to_euler_raw_rad(m);
    let upstream_deg = [
        raw[0].to_degrees(),
        raw[1].to_degrees(),
        raw[2].to_degrees(),
    ];
    let upstream_roundtrip = max_abs_diff(&mat_from_euler_deg(upstream_deg), m);
    if upstream_roundtrip > ROUNDTRIP_TOL && m[2][0].abs() > 1.0 - 1e-9 {
        // pitch = ±90°：c.x = -sin(pitch)。取 roll=0，yaw 由 a 行恢复。
        let pitch = if m[2][0] < 0.0 { 90.0 } else { -90.0 };
        let yaw = canon_yaw_deg((-m[0][1]).atan2(-m[2][0] * m[0][2]).to_degrees());
        let deg = [0.0, pitch, yaw];
        let roundtrip = max_abs_diff(&mat_from_euler_deg(deg), m);
        EulerResult {
            deg,
            upstream_deg,
            upstream_roundtrip,
            roundtrip,
            fix_applied: true,
        }
    } else {
        EulerResult {
            deg: upstream_deg,
            upstream_deg,
            upstream_roundtrip,
            roundtrip: upstream_roundtrip,
            fix_applied: false,
        }
    }
}

/// 312 欧拉角：同上；万向锁为 |c.y|=1（c.y = sin(roll)）。
fn resolve_euler312(m: &Mat3) -> EulerResult {
    let raw = to_euler312_raw_rad(m);
    let upstream_deg = [
        raw[0].to_degrees(),
        raw[1].to_degrees(),
        raw[2].to_degrees(),
    ];
    let upstream_roundtrip = max_abs_diff(&mat_from_euler312_deg(upstream_deg), m);
    if upstream_roundtrip > ROUNDTRIP_TOL && m[2][1].abs() > 1.0 - 1e-9 {
        let s = if m[2][1] >= 0.0 { 1.0 } else { -1.0 };
        let deg = [
            s * 90.0,
            0.0,
            canon_yaw_deg((s * m[0][2]).atan2(m[0][0]).to_degrees()),
        ];
        let roundtrip = max_abs_diff(&mat_from_euler312_deg(deg), m);
        EulerResult {
            deg,
            upstream_deg,
            upstream_roundtrip,
            roundtrip,
            fix_applied: true,
        }
    } else {
        EulerResult {
            deg: upstream_deg,
            upstream_deg,
            upstream_roundtrip,
            roundtrip: upstream_roundtrip,
            fix_applied: false,
        }
    }
}

// ---------------------------------------------------------------------------
// 参数解析
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RotationArg {
    Standard(u32),
    Custom(u32),
}

#[derive(Clone, Debug, Default)]
struct Params {
    rotation: Option<RotationArg>,
    angles: Option<Vec3>,
}

fn normalize_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn parse_rotation_number(v: f64) -> Result<RotationArg, ToolError> {
    if !v.is_finite() || (v - v.round()).abs() > 1e-9 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.rotation.err_rotation_must_be_integer",
            "v" => v
        )));
    }
    let id = v.round() as i64;
    match id {
        0..=43 => Ok(RotationArg::Standard(id as u32)),
        101 | 102 => Ok(RotationArg::Custom(id as u32)),
        100 => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.rotation.err_rotation_100_legacy"
        ))),
        _ => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.rotation.err_rotation_id_invalid",
            "id" => id
        ))),
    }
}

fn parse_rotation_string(raw: &str) -> Result<RotationArg, ToolError> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.rotation.err_rotation_empty"
        )));
    }
    if let Ok(v) = s.parse::<f64>() {
        return parse_rotation_number(v);
    }
    let key = normalize_key(s);
    for p in &PRESETS {
        if key == normalize_key(p.name) || key == normalize_key(p.enum_name) {
            return Ok(RotationArg::Standard(p.id));
        }
    }
    match key.as_str() {
        "custom1" | "rotationcustom1" => Ok(RotationArg::Custom(CUSTOM_1)),
        "custom2" | "rotationcustom2" => Ok(RotationArg::Custom(CUSTOM_2)),
        _ => Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.rotation.err_rotation_unrecognized",
            "raw" => format!("{raw:?}")
        ))),
    }
}

fn parse_angle(
    map: &Map<String, Value>,
    key: &str,
    out: &mut Option<Vec3>,
    idx: usize,
) -> Result<(), ToolError> {
    let Some(v) = map.get(key) else {
        return Ok(());
    };
    if v.is_null() {
        return Ok(());
    }
    let n = match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    let Some(n) = n.filter(|x| x.is_finite()) else {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_geo.rotation.err_angle_must_be_finite",
            "key" => key,
            "v" => v
        )));
    };
    let arr = out.get_or_insert([0.0, 0.0, 0.0]);
    arr[idx] = n;
    Ok(())
}

fn parse_params(params: &Value) -> Result<Params, ToolError> {
    let empty = Map::new();
    let map: &Map<String, Value> = match params {
        Value::Object(m) => m,
        Value::Null => &empty,
        _ => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_geo.rotation.err_params_must_be_object"
            )));
        }
    };
    let rotation = match map.get("rotation") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => {
            let Some(v) = n.as_f64() else {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_geo.rotation.err_rotation_not_number"
                )));
            };
            Some(parse_rotation_number(v)?)
        }
        Some(Value::String(s)) => Some(parse_rotation_string(s)?),
        Some(other) => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_geo.rotation.err_rotation_bad_type",
                "other" => other
            )));
        }
    };
    let mut angles = None;
    parse_angle(map, "roll", &mut angles, 0)?;
    parse_angle(map, "pitch", &mut angles, 1)?;
    parse_angle(map, "yaw", &mut angles, 2)?;
    Ok(Params { rotation, angles })
}

// ---------------------------------------------------------------------------
// 日志方向参数（RGCS 扩展）
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OrientKind {
    Ahrs,
    Compass,
}

const T_AHRS_LEGACY: &[&[&str; 3]] = &[&["AHRS_CUSTOM_ROLL", "AHRS_CUSTOM_PIT", "AHRS_CUSTOM_YAW"]];
const T_AHRS_CUSTOM1: &[&[&str; 3]] = &[
    &["CUST_ROT1_ROLL", "CUST_ROT1_PIT", "CUST_ROT1_YAW"],
    &["CUST_1_ROLL", "CUST_1_PIT", "CUST_1_YAW"],
];
const T_AHRS_CUSTOM2: &[&[&str; 3]] = &[
    &["CUST_ROT2_ROLL", "CUST_ROT2_PIT", "CUST_ROT2_YAW"],
    &["CUST_2_ROLL", "CUST_2_PIT", "CUST_2_YAW"],
];
const T_COMPASS_LEGACY: &[&[&str; 3]] =
    &[&["COMPASS_CUS_ROLL", "COMPASS_CUS_PIT", "COMPASS_CUS_YAW"]];
const T_COMPASS_CUSTOM1: &[&[&str; 3]] = &[
    &["CUST_1_ROLL", "CUST_1_PIT", "CUST_1_YAW"],
    &["CUST_ROT1_ROLL", "CUST_ROT1_PIT", "CUST_ROT1_YAW"],
    &["COMPASS_CUS_ROLL", "COMPASS_CUS_PIT", "COMPASS_CUS_YAW"],
];
const T_COMPASS_CUSTOM2: &[&[&str; 3]] = &[
    &["CUST_2_ROLL", "CUST_2_PIT", "CUST_2_YAW"],
    &["CUST_ROT2_ROLL", "CUST_ROT2_PIT", "CUST_ROT2_YAW"],
    &["COMPASS_CUS_ROLL", "COMPASS_CUS_PIT", "COMPASS_CUS_YAW"],
];

fn get_param(log: &LogFile, name: &str) -> Option<f64> {
    log.params
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| *v)
        .filter(|v| v.is_finite())
}

/// 参数在日志记录期间是否出现过不同取值（仅看 param_history；无历史时为 false）。
fn param_changed(log: &LogFile, name: &str) -> bool {
    let mut first: Option<f64> = None;
    for s in &log.param_history {
        if s.name.eq_ignore_ascii_case(name) && s.value.is_finite() {
            match first {
                Some(f) => {
                    if (s.value - f).abs() > 1e-12 {
                        return true;
                    }
                }
                None => first = Some(s.value),
            }
        }
    }
    false
}

fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return "null".to_string();
    }
    let r = v.round();
    if (v - r).abs() < 1e-9 {
        format!("{}", r as i64)
    } else {
        format!("{v}")
    }
}

fn fmt_vec(v: &Vec3) -> String {
    format!("[{}, {}, {}]", fmt_num(v[0]), fmt_num(v[1]), fmt_num(v[2]))
}

fn lookup_triples(
    log: &LogFile,
    triples: &[&[&'static str; 3]],
) -> Option<(Vec3, [&'static str; 3])> {
    for tri in triples {
        if let (Some(r), Some(p), Some(y)) = (
            get_param(log, tri[0]),
            get_param(log, tri[1]),
            get_param(log, tri[2]),
        ) {
            return Some(([r, p, y], **tri));
        }
    }
    None
}

fn triples_hint(triples: &[&[&'static str; 3]]) -> String {
    triples
        .iter()
        .map(|t| format!("{}/{}/{}", t[0], t[1], t[2]))
        .collect::<Vec<_>>()
        .join(&i18n::tr!("be.lt_geo.rotation.or_separator"))
}

#[derive(Clone, Debug)]
struct LogOrientation {
    param: String,
    present: bool,
    raw: Option<f64>,
    valid: bool,
    is_custom: bool,
    rotation_id: Option<u32>,
    name: Option<&'static str>,
    enum_name: Option<&'static str>,
    custom_euler_deg: Option<Vec3>,
    custom_params: Option<[&'static str; 3]>,
    matrix: Option<Mat3>,
}

fn resolve_log_orientation(
    log: &LogFile,
    param: &str,
    kind: OrientKind,
    warnings: &mut Vec<String>,
) -> LogOrientation {
    let raw = get_param(log, param);
    let mut res = LogOrientation {
        param: param.to_string(),
        present: raw.is_some(),
        raw,
        valid: false,
        is_custom: false,
        rotation_id: None,
        name: None,
        enum_name: None,
        custom_euler_deg: None,
        custom_params: None,
        matrix: None,
    };
    let Some(v) = raw else {
        return res;
    };
    let rounded = v.round();
    if (v - rounded).abs() > 1e-6 || rounded < 0.0 || rounded > 102.0 {
        warnings.push(i18n::tr!(
            "be.lt_geo.rotation.warn_log_invalid_rotation_id",
            "param" => param,
            "value" => fmt_num(v)
        ));
        return res;
    }
    let id = rounded as u32;
    if id <= MAX_STANDARD_ID {
        let Some(p) = preset_by_id(id) else {
            return res;
        };
        res.valid = true;
        res.rotation_id = Some(id);
        res.name = Some(p.name);
        res.enum_name = Some(p.enum_name);
        res.matrix = mat_from_rotation(id);
        return res;
    }
    if !(100..=102).contains(&id) {
        warnings.push(i18n::tr!(
            "be.lt_geo.rotation.warn_log_invalid_rotation_id",
            "param" => param,
            "value" => fmt_num(v)
        ));
        return res;
    }
    let (triples, name, enum_name): (&[&[&'static str; 3]], &'static str, &'static str) =
        match (kind, id) {
            (OrientKind::Ahrs, 100) => {
                (T_AHRS_LEGACY, "Custom 4.1 and older", "ROTATION_CUSTOM_OLD")
            }
            (OrientKind::Ahrs, 101) => (T_AHRS_CUSTOM1, "Custom 1", "ROTATION_CUSTOM_1"),
            (OrientKind::Ahrs, 102) => (T_AHRS_CUSTOM2, "Custom 2", "ROTATION_CUSTOM_2"),
            (OrientKind::Compass, 100) => (
                T_COMPASS_LEGACY,
                "Custom 4.1 and older",
                "ROTATION_CUSTOM_OLD",
            ),
            (OrientKind::Compass, 101) => (T_COMPASS_CUSTOM1, "Custom 1", "ROTATION_CUSTOM_1"),
            (OrientKind::Compass, 102) => (T_COMPASS_CUSTOM2, "Custom 2", "ROTATION_CUSTOM_2"),
            _ => return res,
        };
    res.valid = true;
    res.is_custom = true;
    res.rotation_id = Some(id);
    res.name = Some(name);
    res.enum_name = Some(enum_name);
    if let Some((euler, names)) = lookup_triples(log, triples) {
        res.custom_euler_deg = Some(euler);
        res.custom_params = Some(names);
        res.matrix = Some(mat_from_euler_deg(euler));
    } else {
        warnings.push(i18n::tr!(
            "be.lt_geo.rotation.warn_log_custom_missing_angles",
            "param" => param,
            "id" => id,
            "name" => name,
            "params" => triples_hint(triples)
        ));
    }
    res
}

#[derive(Clone, Debug)]
struct CompassInfo {
    index: usize,
    suffix: &'static str,
    orient: LogOrientation,
    external_param: String,
    external_raw: Option<f64>,
    external_class: &'static str,
    use_param: String,
    use_raw: Option<f64>,
    enabled: Option<bool>,
    device_id_param: String,
    device_id: Option<f64>,
    effective_source: &'static str,
    effective_rotation_id: Option<u32>,
    effective_name: Option<&'static str>,
    effective_enum_name: Option<&'static str>,
    effective_is_custom: bool,
    effective_custom_euler_deg: Option<Vec3>,
    effective_matrix: Option<Mat3>,
    matches_selected: Option<bool>,
}

#[derive(Clone, Debug)]
struct LogCtx {
    params_available: bool,
    ahrs: LogOrientation,
    compasses: Vec<CompassInfo>,
    changed: Vec<String>,
}

const COMPASS_SUFFIX: [&str; 3] = ["", "2", "3"];
const COMPASS_EXTERNAL_PARAM: [&str; 3] =
    ["COMPASS_EXTERNAL", "COMPASS_EXTERN2", "COMPASS_EXTERN3"];
const COMPASS_USE_PARAM: [&str; 3] = ["COMPASS_USE", "COMPASS_USE2", "COMPASS_USE3"];
const COMPASS_DEV_PARAM: [&str; 3] = ["COMPASS_DEV_ID", "COMPASS_DEV_ID2", "COMPASS_DEV_ID3"];

fn compass_present(log: &LogFile, i: usize) -> bool {
    let suffix = COMPASS_SUFFIX[i];
    let orient = format!("COMPASS_ORIENT{suffix}");
    get_param(log, &orient).is_some()
        || get_param(log, COMPASS_EXTERNAL_PARAM[i]).is_some()
        || get_param(log, COMPASS_USE_PARAM[i]).is_some()
        || get_param(log, COMPASS_DEV_PARAM[i]).is_some()
}

fn inspect_log(log: &LogFile, warnings: &mut Vec<String>) -> LogCtx {
    let params_available = !log.params.is_empty();
    if !params_available {
        warnings.push(i18n::tr!("be.lt_geo.rotation.warn_no_param_snapshot"));
    }
    let ahrs = resolve_log_orientation(log, "AHRS_ORIENTATION", OrientKind::Ahrs, warnings);
    let mut compasses = Vec::new();
    for i in 0..3 {
        if !compass_present(log, i) {
            continue;
        }
        let suffix = COMPASS_SUFFIX[i];
        let index = i + 1;
        let orient_param = format!("COMPASS_ORIENT{suffix}");
        let orient = resolve_log_orientation(log, &orient_param, OrientKind::Compass, warnings);
        let external_raw = get_param(log, COMPASS_EXTERNAL_PARAM[i]);
        let external_class = match external_raw {
            Some(v) if (v - 0.0).abs() < 1e-6 => "internal",
            Some(v) if (v - 1.0).abs() < 1e-6 => "external",
            Some(v) if (v - 2.0).abs() < 1e-6 => "forced_external",
            _ => "unknown",
        };
        let use_raw = get_param(log, COMPASS_USE_PARAM[i]);
        let enabled = use_raw.map(|v| v >= 0.5);
        let device_id = get_param(log, COMPASS_DEV_PARAM[i]);
        let (effective_source, eff): (&'static str, Option<&LogOrientation>) = match external_class
        {
            "external" | "forced_external" => ("compass_orient", Some(&orient)),
            "internal" => ("ahrs_orientation", Some(&ahrs)),
            _ => ("unknown", None),
        };
        let (
            effective_matrix,
            effective_rotation_id,
            effective_name,
            effective_enum_name,
            effective_is_custom,
            effective_custom_euler_deg,
        ) = match eff {
            Some(o) if o.valid => (
                o.matrix,
                o.rotation_id,
                o.name,
                o.enum_name,
                o.is_custom,
                o.custom_euler_deg,
            ),
            _ => (None, None, None, None, false, None),
        };
        compasses.push(CompassInfo {
            index,
            suffix,
            orient,
            external_param: COMPASS_EXTERNAL_PARAM[i].to_string(),
            external_raw,
            external_class,
            use_param: COMPASS_USE_PARAM[i].to_string(),
            use_raw,
            enabled,
            device_id_param: COMPASS_DEV_PARAM[i].to_string(),
            device_id,
            effective_source,
            effective_rotation_id,
            effective_name,
            effective_enum_name,
            effective_is_custom,
            effective_custom_euler_deg,
            effective_matrix,
            matches_selected: None,
        });
    }
    let mut changed = Vec::new();
    let mut candidates: Vec<String> = vec!["AHRS_ORIENTATION".to_string()];
    for i in 0..3 {
        let suffix = COMPASS_SUFFIX[i];
        candidates.push(format!("COMPASS_ORIENT{suffix}"));
        candidates.push(COMPASS_EXTERNAL_PARAM[i].to_string());
        candidates.push(COMPASS_USE_PARAM[i].to_string());
    }
    for name in &candidates {
        if get_param(log, name).is_some() && param_changed(log, name) {
            changed.push(name.clone());
        }
    }
    if !changed.is_empty() {
        warnings.push(i18n::tr!(
            "be.lt_geo.rotation.warn_orientation_params_changed",
            "params" => changed.join(", ")
        ));
    }
    LogCtx {
        params_available,
        ahrs,
        compasses,
        changed,
    }
}

// ---------------------------------------------------------------------------
// 选择与结果组装
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Selection {
    mode: &'static str,
    source: &'static str,
    rotation_id: Option<u32>,
    name: String,
    enum_name: Option<&'static str>,
    is_custom: bool,
    euler_input_deg: Vec3,
    matrix: Mat3,
}

fn default_selection() -> Selection {
    Selection {
        mode: "standard",
        source: "default",
        rotation_id: Some(0),
        name: "None".to_string(),
        enum_name: Some("ROTATION_NONE"),
        is_custom: false,
        euler_input_deg: [0.0, 0.0, 0.0],
        matrix: mat_from_rotation(0).unwrap_or([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
    }
}

fn resolve_selection(
    parsed: &Params,
    log_ctx: Option<&LogCtx>,
    warnings: &mut Vec<String>,
) -> Selection {
    if let Some(rot) = parsed.rotation {
        match rot {
            RotationArg::Standard(id) => {
                if let Some(p) = preset_by_id(id) {
                    if let Some(a) = parsed.angles {
                        let diff = (0..3)
                            .map(|i| (a[i] - p.euler_deg[i]).abs())
                            .fold(0.0f64, f64::max);
                        if diff > 1e-9 {
                            warnings.push(i18n::tr!(
                                "be.lt_geo.rotation.warn_standard_ignores_angles",
                                "id" => id,
                                "name" => p.name,
                                "preset" => fmt_vec(&p.euler_deg)
                            ));
                        }
                    }
                    if let Some(m) = mat_from_rotation(id) {
                        return Selection {
                            mode: "standard",
                            source: "params",
                            rotation_id: Some(id),
                            name: p.name.to_string(),
                            enum_name: Some(p.enum_name),
                            is_custom: false,
                            euler_input_deg: p.euler_deg,
                            matrix: m,
                        };
                    }
                }
            }
            RotationArg::Custom(id) => {
                let angles = parsed.angles.unwrap_or([0.0, 0.0, 0.0]);
                let (name, enum_name) = if id == CUSTOM_2 {
                    ("Custom 2", "ROTATION_CUSTOM_2")
                } else {
                    ("Custom 1", "ROTATION_CUSTOM_1")
                };
                return Selection {
                    mode: "custom",
                    source: "params",
                    rotation_id: Some(id),
                    name: name.to_string(),
                    enum_name: Some(enum_name),
                    is_custom: true,
                    euler_input_deg: angles,
                    matrix: mat_from_euler_deg(angles),
                };
            }
        }
    }
    if let Some(angles) = parsed.angles {
        return Selection {
            mode: "custom",
            source: "params",
            rotation_id: None,
            name: "Custom".to_string(),
            enum_name: None,
            is_custom: true,
            euler_input_deg: angles,
            matrix: mat_from_euler_deg(angles),
        };
    }
    if let Some(ctx) = log_ctx {
        let ahrs = &ctx.ahrs;
        if ahrs.present && ahrs.valid {
            if let (Some(id), Some(name), Some(enum_name)) =
                (ahrs.rotation_id, ahrs.name, ahrs.enum_name)
            {
                if !ahrs.is_custom {
                    if let (Some(p), Some(m)) = (preset_by_id(id), mat_from_rotation(id)) {
                        return Selection {
                            mode: "standard",
                            source: "log_ahrs",
                            rotation_id: Some(id),
                            name: name.to_string(),
                            enum_name: Some(enum_name),
                            is_custom: false,
                            euler_input_deg: p.euler_deg,
                            matrix: m,
                        };
                    }
                } else if let Some(angles) = ahrs.custom_euler_deg {
                    return Selection {
                        mode: "custom",
                        source: "log_ahrs",
                        rotation_id: Some(id),
                        name: name.to_string(),
                        enum_name: Some(enum_name),
                        is_custom: true,
                        euler_input_deg: angles,
                        matrix: mat_from_euler_deg(angles),
                    };
                } else {
                    warnings.push(i18n::tr!(
                        "be.lt_geo.rotation.warn_log_ahrs_custom_missing_angles",
                        "id" => id,
                        "name" => name
                    ));
                }
            }
        } else if ahrs.present {
            warnings.push(i18n::tr!(
                "be.lt_geo.rotation.warn_log_ahrs_invalid_fallback",
                "value" => ahrs.raw.map(fmt_num).unwrap_or_else(|| "null".into())
            ));
        }
    }
    default_selection()
}

// ---------------------------------------------------------------------------
// 标准旋转匹配、轴映射、检查、可视化
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct MatchInfo {
    matched: bool,
    ids: Vec<u32>,
    best_id: Option<u32>,
    best_name: Option<&'static str>,
    max_abs_error: Option<f64>,
    closest_id: Option<u32>,
    closest_name: Option<&'static str>,
    closest_max_abs_error: Option<f64>,
}

fn match_standard(m: &Mat3, selected_standard: Option<u32>) -> MatchInfo {
    let mut ids: Vec<u32> = Vec::new();
    let mut id_errors: Vec<(u32, f64)> = Vec::new();
    let mut closest: Option<(u32, f64)> = None;
    for p in &PRESETS {
        let Some(pm) = mat_from_rotation(p.id) else {
            continue;
        };
        let d = max_abs_diff(&pm, m);
        if d <= MATCH_TOL {
            ids.push(p.id);
            id_errors.push((p.id, d));
        }
        if closest.is_none_or(|(_, cd)| d < cd) {
            closest = Some((p.id, d));
        }
    }
    let matched = !ids.is_empty();
    let (closest_id, closest_err) = match closest {
        Some((id, err)) => (Some(id), Some(err)),
        None => (None, None),
    };
    let best_id = match selected_standard {
        Some(sel) if ids.contains(&sel) => Some(sel),
        _ => ids.first().copied(),
    };
    let best_err =
        best_id.and_then(|bid| id_errors.iter().find(|(id, _)| *id == bid).map(|(_, e)| *e));
    MatchInfo {
        matched,
        ids,
        best_id,
        best_name: best_id.and_then(|id| preset_by_id(id).map(|p| p.name)),
        max_abs_error: best_err,
        closest_id,
        closest_name: closest_id.and_then(|id| preset_by_id(id).map(|p| p.name)),
        closest_max_abs_error: closest_err,
    }
}

fn match_json(mi: &MatchInfo) -> Value {
    let names: Vec<&str> = mi
        .ids
        .iter()
        .filter_map(|id| preset_by_id(*id).map(|p| p.name))
        .collect();
    json!({
        "matched": mi.matched,
        "ids": mi.ids,
        "names": names,
        "best_id": mi.best_id,
        "best_name": mi.best_name,
        "max_abs_error": mi.max_abs_error,
        "closest_id": mi.closest_id,
        "closest_name": mi.closest_name,
        "closest_max_abs_error": mi.closest_max_abs_error,
        "tolerance": MATCH_TOL,
    })
}

const AXIS_KEYS: [&str; 3] = ["x", "y", "z"];
const AXIS_MEANINGS: [&str; 3] = ["forward", "right", "down"];
const AXIS_MEANING_KEYS: [&str; 3] = [
    "be.lt_geo.rotation.axis_forward",
    "be.lt_geo.rotation.dir_right",
    "be.lt_geo.rotation.dir_down",
];

fn direction_name(axis: usize, sign: i32) -> String {
    match (axis, sign) {
        (0, 1) => i18n::tr!("be.lt_geo.rotation.dir_forward"),
        (0, -1) => i18n::tr!("be.lt_geo.rotation.dir_back"),
        (1, 1) => i18n::tr!("be.lt_geo.rotation.dir_right"),
        (1, -1) => i18n::tr!("be.lt_geo.rotation.dir_left"),
        (2, 1) => i18n::tr!("be.lt_geo.rotation.dir_down"),
        _ => i18n::tr!("be.lt_geo.rotation.dir_up"),
    }
}

/// 矩阵列（传感器 +X/+Y/+Z 旋转后的单位向量）。
fn basis_columns(m: &Mat3) -> [Vec3; 3] {
    [
        [m[0][0], m[1][0], m[2][0]],
        [m[0][1], m[1][1], m[2][1]],
        [m[0][2], m[1][2], m[2][2]],
    ]
}

fn axis_mapping_json(m: &Mat3) -> Value {
    let cols = basis_columns(m);
    let mut out = Vec::with_capacity(3);
    for (k, vec) in cols.iter().enumerate() {
        let mut dom = 0usize;
        for j in 1..3 {
            if vec[j].abs() > vec[dom].abs() {
                dom = j;
            }
        }
        let alignment = vec[dom].abs();
        let sign = if vec[dom] < 0.0 { -1 } else { 1 };
        let pure = (alignment - 1.0).abs() <= 1e-9;
        let sign_str = if sign > 0 { "+" } else { "-" };
        let target = i18n::tr!(
            "be.lt_geo.rotation.direction_with_axis",
            "direction" => direction_name(dom, sign),
            "sign" => sign_str,
            "axis" => AXIS_KEYS[dom].to_uppercase()
        );
        let src = i18n::tr!(
            "be.lt_geo.rotation.axis_label",
            "meaning" => i18n::tr!(AXIS_MEANING_KEYS[k]),
            "axis" => AXIS_KEYS[k].to_uppercase()
        );
        let description = if pure {
            i18n::tr!(
                "be.lt_geo.rotation.axis_mapping_exact",
                "src" => &src,
                "target" => &target
            )
        } else {
            i18n::tr!(
                "be.lt_geo.rotation.axis_mapping_approx",
                "src" => &src,
                "target" => &target,
                "alignment" => format!("{alignment:.3}")
            )
        };
        out.push(json!({
            "sensor_axis": AXIS_KEYS[k],
            "sensor_meaning": AXIS_MEANINGS[k],
            "sensor_meaning_zh": i18n::tr!(AXIS_MEANING_KEYS[k]),
            "rotated_vector": vec,
            "points_to": direction_name(dom, sign),
            "points_to_axis": AXIS_KEYS[dom],
            "points_to_sign": sign,
            "alignment": alignment,
            "pure": pure,
            "description": description,
        }));
    }
    Value::Array(out)
}

fn basis_json(m: &Mat3) -> Value {
    let cols = basis_columns(m);
    json!({ "x": cols[0], "y": cols[1], "z": cols[2] })
}

fn build_visualization(m: &Mat3) -> Value {
    let colors = ["#0000ff", "#ff0000", "#00ff00"];
    let titles = ["X, forward", "Y, right", "Z, down"];
    let cols = basis_columns(m);
    let mut axes = Vec::with_capacity(3);
    for k in 0..3 {
        let mut reference_end = [0.0f64; 3];
        reference_end[k] = ORIGIN_SIZE;
        let mut v = [0.0f64; 3];
        v[k] = ARROW_LENGTH;
        let rotated_end = mat_rotate(m, v);
        axes.push(json!({
            "key": AXIS_KEYS[k],
            "axis_title": titles[k],
            "meaning": AXIS_MEANINGS[k],
            "color": colors[k],
            "reference_opacity": 0.5,
            "rotated_opacity": 1.0,
            "reference_end": reference_end,
            "rotated_end": rotated_end,
            "rotated_unit": cols[k],
        }));
    }
    json!({
        "origin": [0.0, 0.0, 0.0],
        "origin_size": ORIGIN_SIZE,
        "arrow_length": ARROW_LENGTH,
        "axes": axes,
        "scene": {
            "ranges": { "x": [-0.3, 0.3], "y": [0.3, -0.3], "z": [0.3, -0.3] },
            "aspectratio": { "x": 0.75, "y": 0.75, "z": 0.75 },
            "camera_eye": { "x": -1.25, "y": 1.25, "z": 1.25 },
            "axis_titles": { "x": "X, forward", "y": "Y, right", "z": "Z, down" },
        },
    })
}

fn euler_json(v: Vec3) -> Value {
    json!({ "roll": v[0], "pitch": v[1], "yaw": v[2] })
}

/// 固定旋转目录：0..=43 标准旋转 + 101/102 自定义；顺序与上游 index.html 下拉表一致。
fn catalog_json() -> Value {
    let mut items = Vec::with_capacity(46);
    for p in &PRESETS {
        items.push(json!({
            "id": p.id,
            "name": p.name,
            "enum_name": p.enum_name,
            "euler_input_deg": p.euler_deg,
            "is_custom": false,
        }));
    }
    items.push(json!({
        "id": CUSTOM_1,
        "name": "Custom 1",
        "enum_name": "ROTATION_CUSTOM_1",
        "euler_input_deg": null,
        "is_custom": true,
    }));
    items.push(json!({
        "id": CUSTOM_2,
        "name": "Custom 2",
        "enum_name": "ROTATION_CUSTOM_2",
        "euler_input_deg": null,
        "is_custom": true,
    }));
    Value::Array(items)
}

fn check(id: &str, ok: bool, severity: &str, message: String, detail: Value) -> Value {
    let mut m = Map::new();
    m.insert("id".to_string(), json!(id));
    m.insert("ok".to_string(), json!(ok));
    m.insert("severity".to_string(), json!(severity));
    m.insert("message".to_string(), json!(message));
    if !detail.is_null() {
        m.insert("detail".to_string(), detail);
    }
    Value::Object(m)
}

fn orthonormality_error(m: &Mat3) -> f64 {
    let mut worst = 0.0f64;
    for i in 0..3 {
        for j in 0..3 {
            let mut dot = 0.0f64;
            for row in m {
                dot += row[i] * row[j];
            }
            let target = if i == j { 1.0 } else { 0.0 };
            worst = worst.max((dot - target).abs());
        }
    }
    worst
}

fn selection_label(s: &Selection) -> String {
    match s.rotation_id {
        Some(id) => format!("#{id} {}", s.name),
        None => s.name.clone(),
    }
}

fn matrix_checks(
    selection: &Selection,
    e321: &EulerResult,
    e312: &EulerResult,
    mi: &MatchInfo,
) -> Vec<Value> {
    let m = &selection.matrix;
    let mut checks = Vec::new();
    let ortho = orthonormality_error(m);
    let det = det3(m);
    checks.push(check(
        "matrix_orthonormal",
        ortho <= ORTHO_TOL,
        if ortho <= ORTHO_TOL { "ok" } else { "error" },
        i18n::tr!(
            "be.lt_geo.rotation.check_matrix_orthonormal",
            "error" => format!("{ortho:.3e}")
        ),
        json!({ "max_abs_error": ortho }),
    ));
    let det_err = (det - 1.0).abs();
    checks.push(check(
        "matrix_determinant",
        det_err <= ORTHO_TOL,
        if det_err <= ORTHO_TOL { "ok" } else { "error" },
        i18n::tr!(
            "be.lt_geo.rotation.check_matrix_determinant",
            "det" => format!("{det:.15}")
        ),
        json!({ "determinant": det, "max_abs_error": det_err }),
    ));
    let ec = max_abs_diff(&mat_from_euler_deg(selection.euler_input_deg), m);
    let ec_msg = if selection.mode == "standard" {
        i18n::tr!(
            "be.lt_geo.rotation.check_euler_input_standard_consistency",
            "roll" => fmt_num(selection.euler_input_deg[0]),
            "pitch" => fmt_num(selection.euler_input_deg[1]),
            "yaw" => fmt_num(selection.euler_input_deg[2]),
            "selected" => selection_label(selection),
            "error" => format!("{ec:.3e}")
        )
    } else {
        i18n::tr!(
            "be.lt_geo.rotation.check_euler_input_custom_consistency",
            "roll" => fmt_num(selection.euler_input_deg[0]),
            "pitch" => fmt_num(selection.euler_input_deg[1]),
            "yaw" => fmt_num(selection.euler_input_deg[2]),
            "error" => format!("{ec:.3e}")
        )
    };
    checks.push(check(
        "euler_input_consistency",
        ec <= ROUNDTRIP_TOL,
        if ec <= ROUNDTRIP_TOL { "ok" } else { "error" },
        ec_msg,
        json!({ "max_abs_error": ec }),
    ));
    let ok321 = e321.roundtrip <= ROUNDTRIP_TOL;
    let msg321 = if e321.fix_applied {
        i18n::tr!(
            "be.lt_geo.rotation.check_euler321_gimbal_lock",
            "upstream" => fmt_vec(&e321.upstream_deg),
            "error" => format!("{:.3}", e321.upstream_roundtrip),
            "fixed" => fmt_vec(&e321.deg),
            "fixed_error" => format!("{:.3e}", e321.roundtrip)
        )
    } else {
        i18n::tr!(
            "be.lt_geo.rotation.check_euler321_roundtrip_ok",
            "roll" => fmt_num(e321.deg[0]),
            "pitch" => fmt_num(e321.deg[1]),
            "yaw" => fmt_num(e321.deg[2]),
            "error" => format!("{:.3e}", e321.roundtrip)
        )
    };
    checks.push(check(
        "euler_321_roundtrip",
        ok321,
        if ok321 { "ok" } else { "error" },
        msg321,
        json!({
            "roundtrip_max_abs": e321.roundtrip,
            "upstream_roundtrip_max_abs": e321.upstream_roundtrip,
            "fix_applied": e321.fix_applied,
        }),
    ));
    let ok312 = e312.roundtrip <= ROUNDTRIP_TOL;
    let msg312 = if e312.fix_applied {
        i18n::tr!(
            "be.lt_geo.rotation.check_euler312_gimbal_lock",
            "upstream" => fmt_vec(&e312.upstream_deg),
            "error" => format!("{:.3}", e312.upstream_roundtrip),
            "fixed" => fmt_vec(&e312.deg),
            "fixed_error" => format!("{:.3e}", e312.roundtrip)
        )
    } else {
        i18n::tr!(
            "be.lt_geo.rotation.check_euler312_roundtrip_ok",
            "roll" => fmt_num(e312.deg[0]),
            "pitch" => fmt_num(e312.deg[1]),
            "yaw" => fmt_num(e312.deg[2]),
            "error" => format!("{:.3e}", e312.roundtrip)
        )
    };
    checks.push(check(
        "euler_312_roundtrip",
        ok312,
        if ok312 { "ok" } else { "error" },
        msg312,
        json!({
            "roundtrip_max_abs": e312.roundtrip,
            "upstream_roundtrip_max_abs": e312.upstream_roundtrip,
            "fix_applied": e312.fix_applied,
        }),
    ));
    let (sevs, mmsg): (&str, String) = if mi.matched {
        let extra = if selection.mode == "standard" {
            if mi.ids.len() > 1 {
                i18n::tr!(
                    "be.lt_geo.rotation.check_equivalent_ids_standard_suffix",
                    "ids" => mi
                        .ids
                        .iter()
                        .map(|x| x.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            } else {
                String::new()
            }
        } else {
            i18n::tr!(
                "be.lt_geo.rotation.check_equivalent_ids_custom_suffix",
                "ids" => mi
                    .ids
                    .iter()
                    .map(|x| x.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        (
            "ok",
            i18n::tr!(
                "be.lt_geo.rotation.check_matrix_matches_standard",
                "id" => mi.best_id.unwrap_or(0),
                "name" => mi.best_name.unwrap_or("?"),
                "error" => format!("{:.3e}", mi.max_abs_error.unwrap_or(0.0)),
                "extra" => extra
            ),
        )
    } else {
        (
            "info",
            i18n::tr!(
                "be.lt_geo.rotation.check_custom_no_standard_match",
                "id" => mi.closest_id.unwrap_or(0),
                "name" => mi.closest_name.unwrap_or("?"),
                "error" => format!("{:.6}", mi.closest_max_abs_error.unwrap_or(0.0))
            ),
        )
    };
    checks.push(check(
        "standard_match",
        mi.matched,
        sevs,
        mmsg,
        json!({
            "matched": mi.matched,
            "ids": mi.ids,
            "best_id": mi.best_id,
            "best_name": mi.best_name,
            "max_abs_error": mi.max_abs_error,
            "closest_id": mi.closest_id,
            "closest_name": mi.closest_name,
            "closest_max_abs_error": mi.closest_max_abs_error,
        }),
    ));
    checks
}

fn orientation_json(o: &LogOrientation, matches: Option<bool>, note: &str) -> Value {
    json!({
        "param": o.param,
        "present": o.present,
        "raw_value": o.raw,
        "valid": o.valid,
        "is_custom": o.is_custom,
        "rotation_id": o.rotation_id,
        "name": o.name,
        "enum_name": o.enum_name,
        "custom_euler_deg": o.custom_euler_deg.map(euler_json),
        "custom_params": o.custom_params.map(|p| json!([p[0], p[1], p[2]])),
        "matches_selected": matches,
        "note": note,
    })
}

fn ahrs_note(o: &LogOrientation) -> String {
    if !o.present {
        return i18n::tr!(
            "be.lt_geo.rotation.note_ahrs_not_found",
            "param" => &o.param
        );
    }
    let raw = o.raw.map(fmt_num).unwrap_or_else(|| "null".into());
    if !o.valid {
        return i18n::tr!(
            "be.lt_geo.rotation.note_invalid_orientation",
            "param" => &o.param,
            "raw" => raw
        );
    }
    if o.is_custom {
        match o.custom_euler_deg {
            Some(e) => i18n::tr!(
                "be.lt_geo.rotation.note_custom_orientation",
                "param" => &o.param,
                "raw" => raw,
                "name" => o.name.unwrap_or("?"),
                "roll" => fmt_num(e[0]),
                "pitch" => fmt_num(e[1]),
                "yaw" => fmt_num(e[2]),
                "params" => o
                    .custom_params
                    .map(|p| p.join("/"))
                    .unwrap_or_else(|| "?".into())
            ),
            None => i18n::tr!(
                "be.lt_geo.rotation.note_custom_orientation_missing_angles",
                "param" => &o.param,
                "raw" => raw,
                "name" => o.name.unwrap_or("?")
            ),
        }
    } else {
        i18n::tr!(
            "be.lt_geo.rotation.note_standard_orientation",
            "param" => &o.param,
            "raw" => raw,
            "name" => o.name.unwrap_or("?")
        )
    }
}

fn compass_note(c: &CompassInfo, ahrs: &LogOrientation) -> String {
    let idx = c.index;
    let not_recorded = || i18n::tr!("be.lt_geo.rotation.not_recorded");
    let unknown = || i18n::tr!("be.lt_geo.rotation.unknown");
    let ext = c.external_raw.map(fmt_num).unwrap_or_else(not_recorded);
    let use_part = match c.use_raw {
        Some(u) => i18n::tr!(
            "be.lt_geo.rotation.use_state",
            "param" => &c.use_param,
            "value" => fmt_num(u),
            "state" => if u >= 0.5 {
                i18n::tr!("be.lt_geo.rotation.use_enabled")
            } else {
                i18n::tr!("be.lt_geo.rotation.use_disabled")
            }
        ),
        None => i18n::tr!(
            "be.lt_geo.rotation.use_state_not_recorded",
            "param" => &c.use_param
        ),
    };
    let orient_raw = c.orient.raw.map(fmt_num).unwrap_or_else(not_recorded);
    match c.external_class {
        "external" | "forced_external" => i18n::tr!(
            "be.lt_geo.rotation.note_external_compass",
            "idx" => idx,
            "ext_param" => &c.external_param,
            "ext" => &ext,
            "orient_param" => &c.orient.param,
            "orient_raw" => &orient_raw,
            "orient_name" => c.orient.name.map(str::to_string).unwrap_or_else(unknown),
            "use" => &use_part
        ),
        "internal" => i18n::tr!(
            "be.lt_geo.rotation.note_internal_compass",
            "idx" => idx,
            "ext_param" => &c.external_param,
            "ext" => &ext,
            "ahrs_raw" => ahrs.raw.map(fmt_num).unwrap_or_else(not_recorded),
            "ahrs_name" => ahrs.name.map(str::to_string).unwrap_or_else(unknown),
            "orient_param" => &c.orient.param,
            "orient_raw" => &orient_raw,
            "use" => &use_part
        ),
        _ => i18n::tr!(
            "be.lt_geo.rotation.note_unknown_compass",
            "idx" => idx,
            "ext_param" => &c.external_param,
            "ext" => &ext,
            "orient_param" => &c.orient.param,
            "use" => &use_part
        ),
    }
}

fn log_context_json(ctx: &LogCtx, ahrs_matches: Option<bool>) -> Value {
    let ahrs_note_s = ahrs_note(&ctx.ahrs);
    let ahrs_json = orientation_json(&ctx.ahrs, ahrs_matches, &ahrs_note_s);
    let mut compasses_json = Vec::with_capacity(ctx.compasses.len());
    for c in &ctx.compasses {
        let mut obj = Map::new();
        obj.insert("index".into(), json!(c.index));
        obj.insert("suffix".into(), json!(c.suffix));
        let note = compass_note(c, &ctx.ahrs);
        obj.insert(
            "orient".into(),
            orientation_json(&c.orient, c.matches_selected, &note),
        );
        obj.insert("external_param".into(), json!(c.external_param));
        obj.insert("external".into(), json!(c.external_raw));
        obj.insert("external_class".into(), json!(c.external_class));
        obj.insert("use_param".into(), json!(c.use_param));
        obj.insert("use".into(), json!(c.use_raw));
        obj.insert("enabled".into(), json!(c.enabled));
        obj.insert("device_id_param".into(), json!(c.device_id_param));
        obj.insert("device_id".into(), json!(c.device_id));
        obj.insert("effective_source".into(), json!(c.effective_source));
        obj.insert(
            "effective_rotation_id".into(),
            json!(c.effective_rotation_id),
        );
        obj.insert("effective_name".into(), json!(c.effective_name));
        obj.insert("effective_enum_name".into(), json!(c.effective_enum_name));
        obj.insert("effective_is_custom".into(), json!(c.effective_is_custom));
        obj.insert(
            "effective_custom_euler_deg".into(),
            c.effective_custom_euler_deg
                .map(euler_json)
                .unwrap_or(Value::Null),
        );
        obj.insert("matches_selected".into(), json!(c.matches_selected));
        obj.insert("note".into(), json!(note));
        compasses_json.push(Value::Object(obj));
    }
    let matching: Vec<usize> = ctx
        .compasses
        .iter()
        .filter(|c| c.matches_selected == Some(true))
        .map(|c| c.index)
        .collect();
    let mismatching: Vec<usize> = ctx
        .compasses
        .iter()
        .filter(|c| c.matches_selected == Some(false))
        .map(|c| c.index)
        .collect();
    let unknown: Vec<usize> = ctx
        .compasses
        .iter()
        .filter(|c| c.matches_selected.is_none())
        .map(|c| c.index)
        .collect();
    json!({
        "present": true,
        "log_params_available": ctx.params_available,
        "param_values_source": i18n::tr!("be.lt_geo.rotation.param_values_source"),
        "ahrs": ahrs_json,
        "compasses": compasses_json,
        "comparison": {
            "selected_matches_ahrs": ahrs_matches,
            "matching_compasses": matching,
            "mismatching_compasses": mismatching,
            "unknown_compasses": unknown,
        },
        "changed_during_log": ctx.changed,
    })
}

fn log_checks(ctx: &LogCtx, selection: &Selection, ahrs_matches: Option<bool>) -> Vec<Value> {
    let mut checks = Vec::new();
    if !ctx.params_available {
        checks.push(check(
            "log_ahrs_orientation",
            false,
            "warn",
            i18n::tr!("be.lt_geo.rotation.check_no_param_snapshot"),
            Value::Null,
        ));
        return checks;
    }
    let a = &ctx.ahrs;
    if !a.present {
        checks.push(check(
            "log_ahrs_orientation",
            true,
            "info",
            i18n::tr!("be.lt_geo.rotation.check_ahrs_not_found"),
            Value::Null,
        ));
    } else if a.valid {
        let mut msg = i18n::tr!(
            "be.lt_geo.rotation.check_ahrs_valid",
            "raw" => a.raw.map(fmt_num).unwrap_or_else(|| "null".into()),
            "name" => a.name.unwrap_or("?")
        );
        if a.is_custom {
            if let Some(e) = a.custom_euler_deg {
                msg.push_str(&i18n::tr!(
                    "be.lt_geo.rotation.check_ahrs_custom_angles_suffix",
                    "roll" => fmt_num(e[0]),
                    "pitch" => fmt_num(e[1]),
                    "yaw" => fmt_num(e[2])
                ));
            } else {
                msg.push_str(&i18n::tr!(
                    "be.lt_geo.rotation.check_ahrs_custom_missing_suffix"
                ));
            }
        }
        checks.push(check("log_ahrs_orientation", true, "ok", msg, Value::Null));
    } else {
        checks.push(check(
            "log_ahrs_orientation",
            false,
            "warn",
            i18n::tr!(
                "be.lt_geo.rotation.check_ahrs_invalid",
                "value" => a.raw.map(fmt_num).unwrap_or_else(|| "null".into())
            ),
            Value::Null,
        ));
    }
    if ctx.compasses.is_empty() {
        checks.push(check(
            "log_compass_orientations",
            true,
            "info",
            i18n::tr!("be.lt_geo.rotation.check_no_compass_params"),
            Value::Null,
        ));
    } else {
        let invalid: Vec<String> = ctx
            .compasses
            .iter()
            .filter(|c| c.orient.present && !c.orient.valid)
            .map(|c| {
                format!(
                    "{}={}",
                    c.orient.param,
                    c.orient.raw.map(fmt_num).unwrap_or_else(|| "null".into())
                )
            })
            .collect();
        let missing: Vec<String> = ctx
            .compasses
            .iter()
            .filter(|c| c.orient.valid && c.orient.is_custom && c.orient.matrix.is_none())
            .map(|c| {
                format!(
                    "{}={}",
                    c.orient.param,
                    c.orient.raw.map(fmt_num).unwrap_or_else(|| "null".into())
                )
            })
            .collect();
        if !invalid.is_empty() || !missing.is_empty() {
            let list_sep = i18n::tr!("be.lt_geo.rotation.list_separator");
            let mut parts = Vec::new();
            if !invalid.is_empty() {
                parts.push(i18n::tr!(
                    "be.lt_geo.rotation.compass_invalid_values",
                    "values" => invalid.join(&list_sep)
                ));
            }
            if !missing.is_empty() {
                parts.push(i18n::tr!(
                    "be.lt_geo.rotation.compass_missing_angles",
                    "values" => missing.join(&list_sep)
                ));
            }
            checks.push(check(
                "log_compass_orientations",
                false,
                "warn",
                i18n::tr!(
                    "be.lt_geo.rotation.check_compass_problems",
                    "problems" => parts.join(&i18n::tr!("be.lt_geo.rotation.clause_separator"))
                ),
                Value::Null,
            ));
        } else {
            let parts: Vec<String> = ctx
                .compasses
                .iter()
                .map(|c| match c.effective_source {
                    "compass_orient" => i18n::tr!(
                        "be.lt_geo.rotation.check_compass_effective",
                        "idx" => c.index,
                        "param" => &c.orient.param,
                        "raw" => c.orient.raw.map(fmt_num).unwrap_or_else(|| "null".into()),
                        "name" => c.effective_name.unwrap_or("?")
                    ),
                    "ahrs_orientation" => i18n::tr!(
                        "be.lt_geo.rotation.check_compass_follows_ahrs",
                        "idx" => c.index,
                        "raw" => ctx
                            .ahrs
                            .raw
                            .map(fmt_num)
                            .unwrap_or_else(|| i18n::tr!("be.lt_geo.rotation.not_recorded")),
                        "name" => ctx
                            .ahrs
                            .name
                            .map(str::to_string)
                            .unwrap_or_else(|| i18n::tr!("be.lt_geo.rotation.unknown"))
                    ),
                    _ => i18n::tr!(
                        "be.lt_geo.rotation.check_compass_unknown",
                        "idx" => c.index
                    ),
                })
                .collect();
            checks.push(check(
                "log_compass_orientations",
                true,
                "ok",
                i18n::tr!(
                    "be.lt_geo.rotation.check_compass_summary",
                    "count" => ctx.compasses.len(),
                    "items" => parts.join(&i18n::tr!("be.lt_geo.rotation.clause_separator"))
                ),
                Value::Null,
            ));
        }
    }
    if let Some(matches) = ahrs_matches {
        let sel = selection_label(selection);
        let a_label = i18n::tr!(
            "be.lt_geo.rotation.ahrs_label",
            "raw" => ctx.ahrs.raw.map(fmt_num).unwrap_or_else(|| "null".into()),
            "name" => ctx.ahrs.name.unwrap_or("?")
        );
        if matches {
            checks.push(check(
                "log_selected_matches_ahrs",
                true,
                "ok",
                i18n::tr!(
                    "be.lt_geo.rotation.check_selected_matches_log",
                    "selected" => &sel,
                    "ahrs" => &a_label
                ),
                Value::Null,
            ));
        } else {
            checks.push(check(
                "log_selected_matches_ahrs",
                false,
                "info",
                i18n::tr!(
                    "be.lt_geo.rotation.check_selected_differs_log",
                    "selected" => &sel,
                    "ahrs" => &a_label
                ),
                Value::Null,
            ));
        }
    }
    checks
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

/// 运行 RotationCheck。无日志时按 params 计算；有 DataFlash 日志时额外读取 AHRS_ORIENTATION /
/// COMPASS_ORIENT* 等方向参数（见模块头 schema）。
pub fn run(log: Option<&LogFile>, params: &Value, ctl: &mut Ctl<'_>) -> Result<Value, ToolError> {
    ctl.checkpoint()?;
    ctl.report(&i18n::tr!("be.lt_geo.common.progress_parse_params"), 5.0);
    let parsed = parse_params(params)?;
    let mut warnings: Vec<String> = Vec::new();
    let mut log_ctx: Option<LogCtx> = match log {
        Some(lf) if lf.kind == logparse::FileKind::DataFlash => {
            Some(inspect_log(lf, &mut warnings))
        }
        Some(_) => {
            warnings.push(i18n::tr!("be.lt_geo.rotation.warn_not_dataflash"));
            None
        }
        None => None,
    };
    ctl.checkpoint()?;
    ctl.report(
        &i18n::tr!("be.lt_geo.rotation.progress_parse_rotation_angles"),
        25.0,
    );
    let selection = resolve_selection(&parsed, log_ctx.as_ref(), &mut warnings);
    let m = &selection.matrix;
    let e321 = resolve_euler321(m);
    let e312 = resolve_euler312(m);
    if e321.fix_applied {
        warnings.push(i18n::tr!(
            "be.lt_geo.rotation.warn_euler321_gimbal_lock_fallback",
            "upstream" => fmt_vec(&e321.upstream_deg),
            "error" => format!("{:.3}", e321.upstream_roundtrip),
            "fixed" => fmt_vec(&e321.deg),
            "fixed_error" => format!("{:.3e}", e321.roundtrip)
        ));
    }
    if e312.fix_applied {
        warnings.push(i18n::tr!(
            "be.lt_geo.rotation.warn_euler312_gimbal_lock_fallback",
            "upstream" => fmt_vec(&e312.upstream_deg),
            "error" => format!("{:.3}", e312.upstream_roundtrip),
            "fixed" => fmt_vec(&e312.deg),
            "fixed_error" => format!("{:.3e}", e312.roundtrip)
        ));
    }
    ctl.checkpoint()?;
    ctl.report(
        &i18n::tr!("be.lt_geo.rotation.progress_build_checks_visualization"),
        60.0,
    );
    let selected_standard = if selection.mode == "standard" {
        selection.rotation_id
    } else {
        None
    };
    let mi = match_standard(m, selected_standard);
    let mut checks = matrix_checks(&selection, &e321, &e312, &mi);
    let mut log_json = Value::Null;
    if let Some(ctx) = log_ctx.as_mut() {
        let ahrs_matches = ctx
            .ahrs
            .matrix
            .as_ref()
            .map(|am| max_abs_diff(am, m) <= MATCH_TOL);
        for c in ctx.compasses.iter_mut() {
            c.matches_selected = c
                .effective_matrix
                .as_ref()
                .map(|em| max_abs_diff(em, m) <= MATCH_TOL);
        }
        let log_checks_v = log_checks(ctx, &selection, ahrs_matches);
        checks.extend(log_checks_v);
        log_json = log_context_json(ctx, ahrs_matches);
    }
    ctl.checkpoint()?;
    ctl.report(
        &i18n::tr!("be.lt_geo.rotation.progress_assemble_result"),
        90.0,
    );
    let mut out = Map::new();
    out.insert("schema".into(), json!(SCHEMA_VERSION));
    out.insert("kind".into(), json!(KIND));
    out.insert("mode".into(), json!(selection.mode));
    out.insert("source".into(), json!(selection.source));
    out.insert(
        "rotation".into(),
        json!({
            "id": selection.rotation_id,
            "name": selection.name,
            "enum_name": selection.enum_name,
            "is_custom": selection.is_custom,
        }),
    );
    out.insert(
        "euler_input_deg".into(),
        euler_json(selection.euler_input_deg),
    );
    out.insert("catalog".into(), catalog_json());
    out.insert("euler_deg".into(), euler_json(e321.deg));
    out.insert("euler_upstream_deg".into(), euler_json(e321.upstream_deg));
    out.insert("euler_312_deg".into(), euler_json(e312.deg));
    out.insert(
        "euler_312_upstream_deg".into(),
        euler_json(e312.upstream_deg),
    );
    out.insert(
        "euler_fix".into(),
        json!({
            "321": {
                "applied": e321.fix_applied,
                "upstream_roundtrip_max_abs": e321.upstream_roundtrip,
                "roundtrip_max_abs": e321.roundtrip,
            },
            "312": {
                "applied": e312.fix_applied,
                "upstream_roundtrip_max_abs": e312.upstream_roundtrip,
                "roundtrip_max_abs": e312.roundtrip,
            },
        }),
    );
    out.insert("matrix".into(), json!(m));
    out.insert("basis_rotated".into(), basis_json(m));
    out.insert("axis_mapping".into(), axis_mapping_json(m));
    out.insert("standard_match".into(), match_json(&mi));
    out.insert("checks".into(), Value::Array(checks));
    out.insert("visualization".into(), build_visualization(m));
    out.insert("log_context".into(), log_json);
    out.insert("warnings".into(), json!(warnings));
    ctl.report(&i18n::tr!("be.lt_geo.common.progress_done"), 100.0);
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::atomic::AtomicBool;

    fn run_params(params: Value) -> Value {
        let cancel = AtomicBool::new(false);
        let mut prog = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut prog);
        i18n::with_locale(i18n::Locale::En, || run(None, &params, &mut ctl))
            .expect("rotation_check::run failed")
    }

    fn run_on(log: &LogFile, params: Value) -> Value {
        let cancel = AtomicBool::new(false);
        let mut prog = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut prog);
        i18n::with_locale(i18n::Locale::En, || run(Some(log), &params, &mut ctl))
            .expect("rotation_check::run(log) failed")
    }

    fn f(v: &Value) -> f64 {
        v.as_f64()
            .unwrap_or_else(|| panic!("expected number, got {v}"))
    }

    fn mat_of(out: &Value) -> Mat3 {
        let rows = out["matrix"].as_array().expect("matrix rows");
        assert_eq!(rows.len(), 3);
        let mut m = [[0.0f64; 3]; 3];
        for i in 0..3 {
            let cols = rows[i].as_array().expect("matrix cols");
            assert_eq!(cols.len(), 3);
            for j in 0..3 {
                m[i][j] = f(&cols[j]);
            }
        }
        m
    }

    fn assert_mat_close(got: &Mat3, want: &Mat3, tol: f64, label: &str) {
        let d = max_abs_diff(got, want);
        assert!(
            d <= tol,
            "{label}: max abs diff {d:e} > {tol:e}; got={got:?} want={want:?}"
        );
    }

    fn assert_vec_close(got: &Value, want: Vec3, tol: f64, label: &str) {
        let a = got
            .as_array()
            .unwrap_or_else(|| panic!("{label}: expected array, got {got}"));
        assert_eq!(a.len(), 3, "{label}: len");
        for i in 0..3 {
            let d = (f(&a[i]) - want[i]).abs();
            assert!(
                d <= tol,
                "{label}[{i}]: got={} want={} diff={d:e}",
                f(&a[i]),
                want[i]
            );
        }
    }

    fn assert_finite(v: &Value) {
        match v {
            Value::Number(n) => {
                assert!(
                    n.as_f64().is_some_and(|x| x.is_finite()),
                    "non-finite JSON number: {v}"
                );
            }
            Value::Array(a) => {
                for x in a {
                    assert_finite(x);
                }
            }
            Value::Object(m) => {
                for x in m.values() {
                    assert_finite(x);
                }
            }
            _ => {}
        }
    }

    fn check_ids(out: &Value) -> Vec<String> {
        out["checks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap().to_string())
            .collect()
    }

    fn check_by_id<'a>(out: &'a Value, id: &str) -> &'a Value {
        out["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("missing check {id}"))
    }

    fn log_with(pairs: &[(&str, f64)]) -> LogFile {
        let mut lf = LogFile::default();
        lf.kind = logparse::FileKind::DataFlash;
        lf.params = pairs.iter().map(|(k, v)| ((*k).to_string(), *v)).collect();
        lf
    }

    #[test]
    fn presets_cover_0_to_43_and_are_proper_rotations() {
        assert_eq!(PRESETS.len(), 44);
        let mut names = std::collections::BTreeSet::new();
        let mut enums = std::collections::BTreeSet::new();
        for (i, p) in PRESETS.iter().enumerate() {
            assert_eq!(p.id, i as u32, "preset order");
            assert!(names.insert(p.name), "duplicate name {}", p.name);
            assert!(enums.insert(p.enum_name), "duplicate enum {}", p.enum_name);
            let m = mat_from_rotation(p.id).expect("standard matrix");
            let ortho = orthonormality_error(&m);
            assert!(ortho <= 1e-12, "id {} ortho error {ortho:e}", p.id);
            let det = det3(&m);
            assert!((det - 1.0).abs() <= 1e-12, "id {} det {det}", p.id);
            // 上游 index.html 的加载时校验：名称解析角度 from_euler == from_rotation
            let fe = mat_from_euler_deg(p.euler_deg);
            let d = max_abs_diff(&fe, &m);
            assert!(d <= 1e-9, "id {} from_euler(label) diff {d:e}", p.id);
            for x in p.euler_deg {
                assert!(x.is_finite());
            }
        }
        // from_rotation 对非标准编号返回 None（上游 rotate() 落入 invalid 分支）
        for bad in [44u32, 100, 101, 102, 103, 999] {
            assert!(
                mat_from_rotation(bad).is_none(),
                "id {bad} should not be a standard rotation"
            );
        }
    }

    #[test]
    fn yaw90_maps_forward_to_right() {
        let out = run_params(json!({ "rotation": 2 }));
        assert_eq!(out["schema"], 1);
        assert_eq!(out["kind"], "rotation_check");
        assert_eq!(out["mode"], "standard");
        assert_eq!(out["source"], "params");
        assert_eq!(out["rotation"]["id"], 2);
        assert_eq!(out["rotation"]["name"], "Yaw90");
        assert_eq!(out["rotation"]["enum_name"], "ROTATION_YAW_90");
        assert_eq!(out["rotation"]["is_custom"], false);
        let m = mat_of(&out);
        assert_mat_close(
            &m,
            &[[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            1e-15,
            "Yaw90 matrix",
        );
        // 传感器 +X（前进）旋转后指向机体 +Y（右）
        assert_vec_close(
            &out["basis_rotated"]["x"],
            [0.0, 1.0, 0.0],
            1e-15,
            "basis x",
        );
        assert_vec_close(
            &out["basis_rotated"]["y"],
            [-1.0, 0.0, 0.0],
            1e-15,
            "basis y",
        );
        assert_vec_close(
            &out["basis_rotated"]["z"],
            [0.0, 0.0, 1.0],
            1e-15,
            "basis z",
        );
        let am = out["axis_mapping"].as_array().unwrap();
        assert_eq!(am[0]["sensor_axis"], "x");
        assert_eq!(am[0]["sensor_meaning"], "forward");
        assert_eq!(am[0]["points_to"], "Right");
        assert_eq!(am[0]["points_to_axis"], "y");
        assert_eq!(am[0]["points_to_sign"], 1);
        assert_eq!(am[0]["pure"], true);
        assert_eq!(am[0]["description"], "Forward axis (+X) -> Right (+Y)");
        assert_eq!(am[1]["points_to"], "Back");
        assert_eq!(am[1]["points_to_axis"], "x");
        assert_eq!(am[1]["points_to_sign"], -1);
        assert_eq!(am[1]["description"], "Right axis (+Y) -> Back (-X)");
        assert_eq!(am[2]["points_to"], "Down");
        assert_eq!(am[2]["description"], "Down axis (+Z) -> Down (+Z)");
        assert_eq!(f(&out["euler_deg"]["roll"]), 0.0);
        assert_eq!(f(&out["euler_deg"]["pitch"]), 0.0);
        assert_eq!(f(&out["euler_deg"]["yaw"]), 90.0);
        assert_eq!(out["euler_input_deg"]["yaw"], 90.0);
        assert_eq!(out["euler_fix"]["321"]["applied"], false);
        assert_eq!(out["euler_fix"]["312"]["applied"], false);
        assert_eq!(out["warnings"], json!([]));
        assert_eq!(
            check_ids(&out),
            vec![
                "matrix_orthonormal",
                "matrix_determinant",
                "euler_input_consistency",
                "euler_321_roundtrip",
                "euler_312_roundtrip",
                "standard_match"
            ]
        );
        for c in out["checks"].as_array().unwrap() {
            assert_eq!(c["ok"], true, "check {:?} should be ok: {c}", c["id"]);
        }
        assert_eq!(out["standard_match"]["matched"], true);
        assert_eq!(out["standard_match"]["ids"], json!([2]));
        assert_eq!(out["standard_match"]["best_id"], 2);
        assert_eq!(out["standard_match"]["best_name"], "Yaw90");
        assert!(out["log_context"].is_null());
    }

    #[test]
    fn default_is_none_and_null_params_allowed() {
        let out = run_params(json!({}));
        assert_eq!(out["mode"], "standard");
        assert_eq!(out["source"], "default");
        assert_eq!(out["rotation"]["id"], 0);
        assert_eq!(out["rotation"]["name"], "None");
        assert_eq!(out["rotation"]["enum_name"], "ROTATION_NONE");
        assert_eq!(
            out["euler_input_deg"],
            json!({"roll":0.0,"pitch":0.0,"yaw":0.0})
        );
        assert_mat_close(
            &mat_of(&out),
            &[[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            0.0,
            "identity",
        );
        // 全部是单位置映射
        for (k, m) in [("x", "Forward"), ("y", "Right"), ("z", "Down")] {
            let axis = out["axis_mapping"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["sensor_axis"] == k)
                .unwrap();
            assert_eq!(axis["points_to"], m);
            assert_eq!(axis["pure"], true);
        }
        let cancel = AtomicBool::new(false);
        let mut prog = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut prog);
        let out2 = run(None, &Value::Null, &mut ctl).expect("null params");
        assert_eq!(out2["rotation"]["id"], 0);
    }

    #[test]
    fn custom_angles_and_matching() {
        let out = run_params(json!({ "roll": 30.0, "pitch": -20.0, "yaw": 135.0 }));
        assert_eq!(out["mode"], "custom");
        assert_eq!(out["source"], "params");
        assert_eq!(out["rotation"]["is_custom"], true);
        assert!(out["rotation"]["id"].is_null());
        assert_eq!(out["rotation"]["name"], "Custom");
        assert!(out["rotation"]["enum_name"].is_null());
        assert_eq!(
            out["euler_input_deg"],
            json!({"roll":30.0,"pitch":-20.0,"yaw":135.0})
        );
        let m = mat_of(&out);
        assert!((m[0][0] - (-0.6644630243886747)).abs() < 1e-12);
        assert!((m[0][1] - (-0.491450054371807)).abs() < 1e-9);
        assert!((m[0][2] - 0.5629970988186382).abs() < 1e-9);
        assert!((f(&out["euler_deg"]["roll"]) - 30.0).abs() < 1e-9);
        assert!((f(&out["euler_deg"]["pitch"]) - (-20.0)).abs() < 1e-9);
        assert!((f(&out["euler_deg"]["yaw"]) - 135.0).abs() < 1e-9);
        assert_eq!(out["standard_match"]["matched"], false);
        assert_eq!(out["standard_match"]["ids"], json!([]));
        assert_eq!(out["standard_match"]["closest_id"], 3);
        assert_eq!(out["standard_match"]["closest_name"], "Yaw135");
        let sm = check_by_id(&out, "standard_match");
        assert_eq!(sm["ok"], false);
        assert_eq!(sm["severity"], "info");
        // 其余检查仍全部通过
        for c in out["checks"].as_array().unwrap() {
            if c["id"] != "standard_match" {
                assert_eq!(c["ok"], true, "check {:?} should be ok", c["id"]);
            }
        }

        // 与标准旋转等价的输入（Yaw90）
        let out = run_params(json!({ "roll": 0, "pitch": 0, "yaw": 90 }));
        assert_eq!(out["mode"], "custom");
        assert_eq!(out["standard_match"]["matched"], true);
        assert_eq!(out["standard_match"]["ids"], json!([2]));
        assert_eq!(out["standard_match"]["best_id"], 2);
        assert_eq!(out["standard_match"]["best_name"], "Yaw90");
        assert!(f(&out["standard_match"]["max_abs_error"]) <= 1e-6);
        assert_eq!(check_by_id(&out, "standard_match")["ok"], true);

        // Yaw90Roll180(10) 与 Yaw270Pitch180(27) 矩阵相同
        let out = run_params(json!({ "roll": 180, "pitch": 0, "yaw": 90 }));
        assert_eq!(out["standard_match"]["ids"], json!([10, 27]));
        assert_eq!(out["standard_match"]["best_id"], 10);
        assert_eq!(
            out["standard_match"]["names"],
            json!(["Yaw90Roll180", "Yaw270Pitch180"])
        );
        // 标准模式下 best_id 优先所选编号
        let out = run_params(json!({ "rotation": 27 }));
        assert_eq!(out["rotation"]["id"], 27);
        assert_eq!(out["rotation"]["name"], "Yaw270Pitch180");
        assert_eq!(out["standard_match"]["matched"], true);
        assert_eq!(out["standard_match"]["ids"], json!([10, 27]));
        assert_eq!(out["standard_match"]["best_id"], 27);
        assert_eq!(out["standard_match"]["best_name"], "Yaw270Pitch180");
        assert!(f(&out["standard_match"]["max_abs_error"]) <= 1e-12);
        // 另一组等价：14 与 26
        let out = run_params(json!({ "rotation": 14 }));
        assert_eq!(out["standard_match"]["ids"], json!([14, 26]));
        assert_eq!(out["standard_match"]["best_id"], 14);
        let out = run_params(json!({ "rotation": 26 }));
        assert_eq!(out["standard_match"]["ids"], json!([14, 26]));
        assert_eq!(out["standard_match"]["best_id"], 26);
    }

    #[test]
    fn gimbal_lock_corrections_and_upstream_trace() {
        // WebTools 原函数在 Pitch90 上返回 -180,90,0，不能回代（最大矩阵差 2.0）；RGCS 规范解 0,90,0。
        let out = run_params(json!({ "rotation": 24 }));
        assert_eq!(out["euler_upstream_deg"]["roll"], -180.0);
        assert_eq!(out["euler_upstream_deg"]["pitch"], 90.0);
        assert_eq!(f(&out["euler_upstream_deg"]["yaw"]), 0.0);
        assert_eq!(out["euler_deg"]["roll"], 0.0);
        assert_eq!(out["euler_deg"]["pitch"], 90.0);
        assert_eq!(f(&out["euler_deg"]["yaw"]), 0.0);
        assert_eq!(out["euler_fix"]["321"]["applied"], true);
        assert!(f(&out["euler_fix"]["321"]["upstream_roundtrip_max_abs"]) > 1.0);
        assert!(f(&out["euler_fix"]["321"]["roundtrip_max_abs"]) <= 1e-9);
        assert_eq!(check_by_id(&out, "euler_321_roundtrip")["ok"], true);
        assert!(
            out["warnings"].as_array().unwrap().iter().any(|w| w
                .as_str()
                .unwrap()
                .contains("to_euler()")
                && w.as_str().unwrap().contains("gimbal lock")),
            "warnings should document upstream gimbal-lock difference: {:?}",
            out["warnings"]
        );

        // 321 万向锁修正的标准旋转全集（真实 WebTools 黄金中的 fix 列表）
        let expected_321: [u32; 8] = [24, 25, 28, 29, 30, 33, 34, 35];
        for id in 0..=43u32 {
            let o = run_params(json!({ "rotation": id }));
            let applied = o["euler_fix"]["321"]["applied"].as_bool().unwrap();
            assert_eq!(
                applied,
                expected_321.contains(&id),
                "321 fix flag for id {id}"
            );
            assert!(
                f(&o["euler_fix"]["321"]["roundtrip_max_abs"]) <= 1e-9,
                "321 roundtrip id {id}"
            );
            assert!(
                f(&o["euler_fix"]["312"]["roundtrip_max_abs"]) <= 1e-9,
                "312 roundtrip id {id}"
            );
            // 未修正时规范解 == 上游原始值
            if !applied {
                assert_eq!(o["euler_deg"], o["euler_upstream_deg"], "321 id {id}");
            } else {
                assert!(f(&o["euler_fix"]["321"]["upstream_roundtrip_max_abs"]) > 1e-9);
            }
            // 312 修正时规范解与上游不同
            if o["euler_fix"]["312"]["applied"].as_bool().unwrap() {
                assert_ne!(
                    o["euler_312_deg"], o["euler_312_upstream_deg"],
                    "312 id {id}"
                );
            } else {
                assert_eq!(
                    o["euler_312_deg"], o["euler_312_upstream_deg"],
                    "312 id {id}"
                );
            }
        }
        let expected_312: [u32; 12] = [16, 17, 18, 19, 20, 21, 22, 23, 31, 32, 36, 37];
        for id in 0..=43u32 {
            let o = run_params(json!({ "rotation": id }));
            let applied = o["euler_fix"]["312"]["applied"].as_bool().unwrap();
            assert_eq!(
                applied,
                expected_312.contains(&id),
                "312 fix flag for id {id}"
            );
        }

        // Roll90: 上游 312 原始值 [90, 0, -180] 不能回代；规范解 [90, 0, 0]。
        let out = run_params(json!({ "rotation": 16 }));
        assert_eq!(
            out["euler_312_upstream_deg"],
            json!({"roll":90.0,"pitch":0.0,"yaw":-180.0})
        );
        assert_eq!(
            out["euler_312_deg"],
            json!({"roll":90.0,"pitch":0.0,"yaw":0.0})
        );
        assert_eq!(out["euler_fix"]["312"]["applied"], true);
        assert!(f(&out["euler_fix"]["312"]["upstream_roundtrip_max_abs"]) > 1.0);
        assert_eq!(check_by_id(&out, "euler_312_roundtrip")["ok"], true);
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("to_euler312()")),
            "warnings should document upstream 312 gimbal-lock difference"
        );

        // 自定义万向锁角度：WebTools 因 c.y/c.z 为非零小量而能回代，RGCS 不做修正（保持上游一致）。
        let out = run_params(json!({ "rotation": 102, "roll": -90.0, "pitch": 90.0, "yaw": 45.0 }));
        assert_eq!(out["euler_fix"]["321"]["applied"], false);
        assert_eq!(out["euler_fix"]["312"]["applied"], false);
        assert_eq!(out["warnings"], json!([]));
        assert!((f(&out["euler_deg"]["roll"]) - (-90.0)).abs() < 1e-9);
        assert!((f(&out["euler_deg"]["pitch"]) - 90.0).abs() < 1e-9);
        assert!((f(&out["euler_deg"]["yaw"]) - 45.0).abs() < 1e-9);
    }

    #[test]
    fn euler312_known_values() {
        let out = run_params(json!({ "rotation": 2 }));
        assert_eq!(
            out["euler_312_deg"],
            json!({"roll":0.0,"pitch":0.0,"yaw":90.0})
        );
        let out = run_params(json!({ "rotation": 38 }));
        assert!((f(&out["euler_312_deg"]["roll"]) - 21.2).abs() < 1e-6);
        assert!((f(&out["euler_312_deg"]["pitch"]) - 90.0).abs() < 1e-6);
        assert!((f(&out["euler_312_deg"]["yaw"]) - (-156.7)).abs() < 1e-6);
        let out = run_params(json!({ "roll": 30.0, "pitch": -20.0, "yaw": 135.0 }));
        assert!((f(&out["euler_312_deg"]["roll"]) - 28.024321).abs() < 1e-4);
        assert!((f(&out["euler_312_deg"]["pitch"]) - (-22.795877)).abs() < 1e-4);
        assert!((f(&out["euler_312_deg"]["yaw"]) - 146.170229).abs() < 1e-4);
        // 312 自定义角度回代
        let e = [
            f(&out["euler_312_deg"]["roll"]),
            f(&out["euler_312_deg"]["pitch"]),
            f(&out["euler_312_deg"]["yaw"]),
        ];
        let d = max_abs_diff(&mat_of(&out), &mat_from_euler312_deg(e));
        assert!(d <= 1e-9, "312 custom roundtrip diff {d:e}");
    }

    #[test]
    fn standard_ignores_angles_with_warning_and_accepts_names() {
        let base = run_params(json!({ "rotation": 2 }));
        let out = run_params(json!({ "rotation": 2, "roll": 30.0 }));
        assert_eq!(out["rotation"]["id"], 2);
        assert_eq!(out["matrix"], base["matrix"]);
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("ignored")),
            "expected ignore warning, got {:?}",
            out["warnings"]
        );
        // 角度与预设一致时无警告
        let out = run_params(json!({ "rotation": 2, "roll": 0.0, "pitch": 0.0, "yaw": 90.0 }));
        assert_eq!(out["warnings"], json!([]));
        // 名称 / 枚举名 / 数字字符串 / 大小写 / 空格与下划线
        for name in [
            "Yaw90",
            "yaw90",
            "YAW90",
            "Yaw 90",
            "ROTATION_YAW_90",
            "rotation_yaw_90",
            "2",
            " 2 ",
        ] {
            let o = run_params(json!({ "rotation": name }));
            assert_eq!(o["rotation"]["id"], 2, "name {name:?}");
            assert_eq!(o["matrix"], base["matrix"], "name {name:?}");
        }
        let out = run_params(json!({ "rotation": "ROTATION_ROLL_180_YAW_90" }));
        assert_eq!(out["rotation"]["id"], 10);
        assert_eq!(out["rotation"]["name"], "Yaw90Roll180");
        let out = run_params(json!({ "rotation": "Custom 2", "roll": 0, "pitch": 0, "yaw": 0 }));
        assert_eq!(out["mode"], "custom");
        assert_eq!(out["rotation"]["id"], 102);
        assert_eq!(out["rotation"]["name"], "Custom 2");
        assert_eq!(out["rotation"]["enum_name"], "ROTATION_CUSTOM_2");
        assert_eq!(
            out["euler_input_deg"],
            json!({"roll":0.0,"pitch":0.0,"yaw":0.0})
        );
        // 101 无角度 -> 零角度
        let out = run_params(json!({ "rotation": 101 }));
        assert_eq!(out["mode"], "custom");
        assert_eq!(out["rotation"]["id"], 101);
        assert_eq!(out["rotation"]["name"], "Custom 1");
        assert_eq!(
            out["euler_input_deg"],
            json!({"roll":0.0,"pitch":0.0,"yaw":0.0})
        );
        let identity = run_params(json!({ "rotation": 0 }));
        assert_eq!(out["matrix"], identity["matrix"]); // 零角度 == None
        // 数字字符串角度
        let a = run_params(json!({ "roll": "30", "pitch": "-20", "yaw": "135" }));
        let b = run_params(json!({ "roll": 30.0, "pitch": -20.0, "yaw": 135.0 }));
        assert_eq!(a["matrix"], b["matrix"]);
        // 部分角度 -> 其余为 0
        let out = run_params(json!({ "yaw": 90 }));
        assert_eq!(
            out["euler_input_deg"],
            json!({"roll":0.0,"pitch":0.0,"yaw":90.0})
        );
        assert_eq!(out["standard_match"]["ids"], json!([2]));
        // 自定义角度不归一化显示（370 / -270.75 等），euler_deg 归一化后回代
        let out =
            run_params(json!({ "rotation": 102, "roll": 370.0, "pitch": -20.0, "yaw": 720.0 }));
        assert_eq!(
            out["euler_input_deg"],
            json!({"roll":370.0,"pitch":-20.0,"yaw":720.0})
        );
        assert!((f(&out["euler_deg"]["roll"]) - 10.0).abs() < 1e-9);
        assert!((f(&out["euler_deg"]["pitch"]) - (-20.0)).abs() < 1e-9);
        assert!((f(&out["euler_deg"]["yaw"])).abs() < 1e-9);
    }

    #[test]
    fn params_validation_rejects_bad_input() {
        let bad_cases: Vec<(&str, Value)> = vec![
            ("rotation 44", json!({ "rotation": 44 })),
            ("rotation -1", json!({ "rotation": -1 })),
            ("rotation 100", json!({ "rotation": 100 })),
            ("rotation 103", json!({ "rotation": 103 })),
            ("rotation 2.5", json!({ "rotation": 2.5 })),
            ("rotation string 2.5", json!({ "rotation": "2.5" })),
            ("rotation bogus", json!({ "rotation": "bogus" })),
            ("rotation bool", json!({ "rotation": true })),
            ("rotation array", json!({ "rotation": [2] })),
            ("rotation empty string", json!({ "rotation": "" })),
            ("roll abc", json!({ "roll": "abc" })),
            ("pitch array", json!({ "pitch": [1.0] })),
            ("yaw bool", json!({ "yaw": false })),
            ("roll object", json!({ "roll": { "v": 1 } })),
        ];
        for (label, p) in bad_cases {
            let cancel = AtomicBool::new(false);
            let mut prog = |_: &str, _: f32| {};
            let mut ctl = Ctl::new(&cancel, &mut prog);
            let err = run(None, &p, &mut ctl).expect_err(label);
            assert_eq!(err.code(), "bad_params", "{label}: {err}");
            assert!(!err.to_string().is_empty());
        }
        let cancel = AtomicBool::new(false);
        let mut prog = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut prog);
        let err = i18n::with_locale(i18n::Locale::En, || run(None, &json!([1, 2, 3]), &mut ctl))
            .expect_err("non-object params");
        assert_eq!(err.code(), "bad_params");
        assert!(err.to_string().contains("params must be an object"));
        // null 值视为缺省
        let out = run_params(json!({ "rotation": null, "roll": null, "pitch": null, "yaw": null }));
        assert_eq!(out["rotation"]["id"], 0);
        assert_eq!(out["source"], "default");
        // 未知键忽略
        let out = run_params(json!({ "rotation": 2, "whatever": 123 }));
        assert_eq!(out["rotation"]["id"], 2);
    }

    #[test]
    fn visualization_matches_upstream_layout() {
        let out = run_params(json!({ "rotation": 0 }));
        let v = &out["visualization"];
        assert_eq!(f(&v["origin_size"]), 0.2);
        assert_eq!(f(&v["arrow_length"]), 0.3);
        assert_eq!(v["origin"], json!([0.0, 0.0, 0.0]));
        let axes = v["axes"].as_array().unwrap();
        assert_eq!(axes.len(), 3);
        let titles = ["X, forward", "Y, right", "Z, down"];
        let colors = ["#0000ff", "#ff0000", "#00ff00"];
        let refs: [Vec3; 3] = [[0.2, 0.0, 0.0], [0.0, 0.2, 0.0], [0.0, 0.0, 0.2]];
        for k in 0..3 {
            assert_eq!(axes[k]["key"], AXIS_KEYS[k]);
            assert_eq!(axes[k]["axis_title"], titles[k]);
            assert_eq!(axes[k]["color"], colors[k]);
            assert_eq!(f(&axes[k]["reference_opacity"]), 0.5);
            assert_eq!(f(&axes[k]["rotated_opacity"]), 1.0);
            assert_vec_close(&axes[k]["reference_end"], refs[k], 0.0, "reference_end");
            let mut rot_want = [0.0f64; 3];
            rot_want[k] = 0.3;
            assert_vec_close(
                &axes[k]["rotated_end"],
                rot_want,
                1e-15,
                "identity rotated_end",
            );
            assert_vec_close(
                &axes[k]["rotated_unit"],
                [
                    if k == 0 { 1.0 } else { 0.0 },
                    if k == 1 { 1.0 } else { 0.0 },
                    if k == 2 { 1.0 } else { 0.0 },
                ],
                0.0,
                "unit",
            );
        }
        let scene = &v["scene"];
        assert_eq!(
            scene["ranges"],
            json!({"x":[-0.3,0.3],"y":[0.3,-0.3],"z":[0.3,-0.3]})
        );
        assert_eq!(scene["aspectratio"], json!({"x":0.75,"y":0.75,"z":0.75}));
        assert_eq!(scene["camera_eye"], json!({"x":-1.25,"y":1.25,"z":1.25}));
        assert_eq!(
            scene["axis_titles"],
            json!({"x":"X, forward","y":"Y, right","z":"Z, down"})
        );
        // 所有标准旋转：rotated_end == R * (0.3 e_k)，且与黄金一样是矩阵列 * 0.3
        for id in 0..=43u32 {
            let o = run_params(json!({ "rotation": id }));
            assert_finite(&o);
            let m = mat_of(&o);
            let axes = o["visualization"]["axes"].as_array().unwrap();
            for k in 0..3 {
                let mut v3 = [0.0f64; 3];
                v3[k] = 0.3;
                let want = mat_rotate(&m, v3);
                assert_vec_close(&axes[k]["rotated_end"], want, 1e-15, "rotated_end");
                assert_vec_close(
                    &axes[k]["rotated_unit"],
                    [m[0][k], m[1][k], m[2][k]],
                    0.0,
                    "rotated_unit",
                );
                let got = axes[k]["rotated_end"].as_array().unwrap();
                for j in 0..3 {
                    assert!(
                        (f(&got[j]) - 0.3 * m[j][k]).abs() <= 1e-15,
                        "arrow end id {id} axis {k}"
                    );
                }
            }
        }
    }

    #[test]
    fn axis_mapping_for_oblique_custom_rotation() {
        let out = run_params(json!({ "roll": 45.0, "pitch": 45.0, "yaw": 45.0 }));
        let am = out["axis_mapping"].as_array().unwrap();
        // 前进轴旋转后 [0.5, 0.5, -0.7071]：主要指向 -Z（上），非纯对齐
        assert_eq!(am[0]["points_to"], "Up");
        assert_eq!(am[0]["points_to_axis"], "z");
        assert_eq!(am[0]["points_to_sign"], -1);
        assert_eq!(am[0]["pure"], false);
        assert!((f(&am[0]["alignment"]) - FRAC_1_SQRT_2).abs() < 1e-12);
        assert!(
            am[0]["description"]
                .as_str()
                .unwrap()
                .contains("mainly points to")
        );
        // 右轴旋转后 [-0.1464, 0.8536, 0.5]：主要指向 +Y（右）
        assert_eq!(am[1]["points_to"], "Right");
        assert_eq!(am[1]["points_to_axis"], "y");
        assert_eq!(am[1]["pure"], false);
        // 下轴旋转后 [0.8536, -0.1464, 0.5]：主要指向 +X（前）
        assert_eq!(am[2]["points_to"], "Forward");
        assert_eq!(am[2]["points_to_axis"], "x");
        assert_eq!(am[2]["pure"], false);
    }

    #[test]
    fn log_context_drives_default_and_compares_compasses() {
        let lf = log_with(&[
            ("AHRS_ORIENTATION", 2.0),
            ("COMPASS_ORIENT", 6.0),
            ("COMPASS_EXTERNAL", 1.0),
            ("COMPASS_USE", 1.0),
            ("COMPASS_DEV_ID", 12345.0),
        ]);
        // 缺省：采用日志 AHRS_ORIENTATION=2 (Yaw90)
        let out = run_on(&lf, json!({}));
        assert_eq!(out["mode"], "standard");
        assert_eq!(out["source"], "log_ahrs");
        assert_eq!(out["rotation"]["id"], 2);
        assert_eq!(out["rotation"]["name"], "Yaw90");
        assert_eq!(out["matrix"], run_params(json!({"rotation": 2}))["matrix"]);
        let lc = &out["log_context"];
        assert_eq!(lc["present"], true);
        assert_eq!(lc["log_params_available"], true);
        assert_eq!(lc["ahrs"]["param"], "AHRS_ORIENTATION");
        assert_eq!(lc["ahrs"]["present"], true);
        assert_eq!(lc["ahrs"]["raw_value"], 2.0);
        assert_eq!(lc["ahrs"]["valid"], true);
        assert_eq!(lc["ahrs"]["rotation_id"], 2);
        assert_eq!(lc["ahrs"]["name"], "Yaw90");
        assert_eq!(lc["ahrs"]["enum_name"], "ROTATION_YAW_90");
        assert_eq!(lc["ahrs"]["matches_selected"], true);
        let cs = lc["compasses"].as_array().unwrap();
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0]["index"], 1);
        assert_eq!(cs[0]["suffix"], "");
        assert_eq!(cs[0]["orient"]["param"], "COMPASS_ORIENT");
        assert_eq!(cs[0]["orient"]["raw_value"], 6.0);
        assert_eq!(cs[0]["orient"]["rotation_id"], 6);
        assert_eq!(cs[0]["orient"]["name"], "Yaw270");
        assert_eq!(cs[0]["external_param"], "COMPASS_EXTERNAL");
        assert_eq!(cs[0]["external"], 1.0);
        assert_eq!(cs[0]["external_class"], "external");
        assert_eq!(cs[0]["use_param"], "COMPASS_USE");
        assert_eq!(cs[0]["use"], 1.0);
        assert_eq!(cs[0]["enabled"], true);
        assert_eq!(cs[0]["device_id_param"], "COMPASS_DEV_ID");
        assert_eq!(cs[0]["device_id"], 12345.0);
        assert_eq!(cs[0]["effective_source"], "compass_orient");
        assert_eq!(cs[0]["effective_rotation_id"], 6);
        assert_eq!(cs[0]["effective_name"], "Yaw270");
        assert_eq!(cs[0]["matches_selected"], false);
        assert!(
            cs[0]["note"]
                .as_str()
                .unwrap()
                .contains("External compass 1")
        );
        assert_eq!(lc["comparison"]["selected_matches_ahrs"], true);
        assert_eq!(lc["comparison"]["matching_compasses"], json!([]));
        assert_eq!(lc["comparison"]["mismatching_compasses"], json!([1]));
        assert_eq!(lc["comparison"]["unknown_compasses"], json!([]));
        assert_eq!(check_by_id(&out, "log_ahrs_orientation")["ok"], true);
        assert_eq!(check_by_id(&out, "log_compass_orientations")["ok"], true);
        assert_eq!(check_by_id(&out, "log_selected_matches_ahrs")["ok"], true);
        assert_eq!(
            check_by_id(&out, "log_selected_matches_ahrs")["severity"],
            "ok"
        );

        // 显式 rotation=6：与外部罗盘一致，与 AHRS 不一致
        let out = run_on(&lf, json!({ "rotation": 6 }));
        assert_eq!(out["source"], "params");
        assert_eq!(out["rotation"]["id"], 6);
        let lc = &out["log_context"];
        assert_eq!(lc["ahrs"]["matches_selected"], false);
        assert_eq!(lc["compasses"][0]["matches_selected"], true);
        assert_eq!(lc["comparison"]["selected_matches_ahrs"], false);
        assert_eq!(lc["comparison"]["matching_compasses"], json!([1]));
        assert_eq!(lc["comparison"]["mismatching_compasses"], json!([]));
        let ck = check_by_id(&out, "log_selected_matches_ahrs");
        assert_eq!(ck["ok"], false);
        assert_eq!(ck["severity"], "info");
        // 显式角度优先于日志 AHRS
        let out = run_on(&lf, json!({ "roll": 0, "pitch": 0, "yaw": 270 }));
        assert_eq!(out["source"], "params");
        assert!(out["rotation"]["id"].is_null());
        assert_eq!(out["log_context"]["ahrs"]["matches_selected"], false);
        assert_eq!(out["log_context"]["compasses"][0]["matches_selected"], true);
    }

    #[test]
    fn log_context_internal_external_and_ahrs_matching() {
        // 内部罗盘跟随 AHRS_ORIENTATION，COMPASS_ORIENT 不生效（ArduPilot 文档）
        let lf = log_with(&[
            ("AHRS_ORIENTATION", 2.0),
            ("COMPASS_ORIENT", 6.0),
            ("COMPASS_EXTERNAL", 0.0),
            ("COMPASS_USE", 1.0),
        ]);
        let out = run_on(&lf, json!({ "rotation": 6 }));
        let c = &out["log_context"]["compasses"][0];
        assert_eq!(c["external_class"], "internal");
        assert_eq!(c["orient"]["raw_value"], 6.0);
        assert_eq!(c["effective_source"], "ahrs_orientation");
        assert_eq!(c["effective_rotation_id"], 2);
        assert_eq!(c["effective_name"], "Yaw90");
        assert_eq!(c["matches_selected"], false);
        assert!(c["note"].as_str().unwrap().contains("AHRS_ORIENTATION"));
        assert!(c["note"].as_str().unwrap().contains("has no effect"));
        // 与 AHRS 一致时匹配
        let out = run_on(&lf, json!({ "rotation": 2 }));
        assert_eq!(out["log_context"]["compasses"][0]["matches_selected"], true);
        assert_eq!(
            out["log_context"]["comparison"]["matching_compasses"],
            json!([1])
        );

        // 强制外部 (2) 与缺省 external -> unknown
        let lf_forced = log_with(&[
            ("AHRS_ORIENTATION", 0.0),
            ("COMPASS_ORIENT", 4.0),
            ("COMPASS_EXTERNAL", 2.0),
            ("COMPASS_USE", 1.0),
        ]);
        let out = run_on(&lf_forced, json!({}));
        let c = &out["log_context"]["compasses"][0];
        assert_eq!(c["external_class"], "forced_external");
        assert_eq!(c["effective_source"], "compass_orient");
        assert_eq!(c["effective_rotation_id"], 4);
        assert_eq!(c["matches_selected"], false);
        let lf_unknown = log_with(&[
            ("AHRS_ORIENTATION", 0.0),
            ("COMPASS_ORIENT", 4.0),
            ("COMPASS_USE", 1.0),
        ]);
        let out = run_on(&lf_unknown, json!({}));
        let c = &out["log_context"]["compasses"][0];
        assert_eq!(c["external_class"], "unknown");
        assert_eq!(c["effective_source"], "unknown");
        assert!(c["effective_rotation_id"].is_null());
        assert!(c["matches_selected"].is_null());
        assert_eq!(
            out["log_context"]["comparison"]["unknown_compasses"],
            json!([1])
        );
        assert!(
            c["note"]
                .as_str()
                .unwrap()
                .contains("takes effect is unknown")
        );
    }

    #[test]
    fn log_context_custom_orientations_and_fallbacks() {
        // AHRS_ORIENTATION=101 + CUST_ROT1_* -> 采用日志自定义角度
        let lf = log_with(&[
            ("AHRS_ORIENTATION", 101.0),
            ("CUST_ROT1_ROLL", 10.0),
            ("CUST_ROT1_PIT", 20.0),
            ("CUST_ROT1_YAW", 30.0),
        ]);
        let out = run_on(&lf, json!({}));
        assert_eq!(out["mode"], "custom");
        assert_eq!(out["source"], "log_ahrs");
        assert_eq!(out["rotation"]["id"], 101);
        assert_eq!(out["rotation"]["name"], "Custom 1");
        assert_eq!(out["rotation"]["enum_name"], "ROTATION_CUSTOM_1");
        assert_eq!(
            out["euler_input_deg"],
            json!({"roll":10.0,"pitch":20.0,"yaw":30.0})
        );
        let expected = run_params(json!({"roll":10.0,"pitch":20.0,"yaw":30.0}));
        assert_eq!(out["matrix"], expected["matrix"]);
        let a = &out["log_context"]["ahrs"];
        assert_eq!(a["is_custom"], true);
        assert_eq!(
            a["custom_euler_deg"],
            json!({"roll":10.0,"pitch":20.0,"yaw":30.0})
        );
        assert_eq!(
            a["custom_params"],
            json!(["CUST_ROT1_ROLL", "CUST_ROT1_PIT", "CUST_ROT1_YAW"])
        );
        assert_eq!(a["matches_selected"], true);
        assert_eq!(check_by_id(&out, "log_ahrs_orientation")["ok"], true);

        // CUST_1_* 别名也接受
        let lf = log_with(&[
            ("AHRS_ORIENTATION", 102.0),
            ("CUST_2_ROLL", 0.0),
            ("CUST_2_PIT", 0.0),
            ("CUST_2_YAW", 90.0),
        ]);
        let out = run_on(&lf, json!({}));
        assert_eq!(out["mode"], "custom");
        assert_eq!(out["rotation"]["id"], 102);
        assert_eq!(
            out["euler_input_deg"],
            json!({"roll":0.0,"pitch":0.0,"yaw":90.0})
        );
        assert_eq!(out["standard_match"]["ids"], json!([2]));
        assert_eq!(out["source"], "log_ahrs");

        // 缺少自定义角度 -> 回退 None + warning
        let lf = log_with(&[("AHRS_ORIENTATION", 102.0)]);
        let out = run_on(&lf, json!({}));
        assert_eq!(out["source"], "default");
        assert_eq!(out["rotation"]["id"], 0);
        assert_eq!(out["log_context"]["ahrs"]["valid"], true);
        assert!(out["log_context"]["ahrs"]["custom_euler_deg"].is_null());
        assert!(out["log_context"]["ahrs"]["matches_selected"].is_null());
        let warnings = out["warnings"].as_array().unwrap();
        assert!(warnings.iter().any(|w| {
            w.as_str()
                .unwrap()
                .contains("missing the custom angle parameters")
        }));
        assert!(out["log_context"]["comparison"]["selected_matches_ahrs"].is_null());

        // 显式角度仍可覆盖（日志缺角度不影响计算）
        let out = run_on(&lf, json!({ "roll": 0.0, "pitch": 0.0, "yaw": 90.0 }));
        assert_eq!(out["source"], "params");
        assert_eq!(out["standard_match"]["ids"], json!([2]));

        // 旧版 100 -> AHRS_CUSTOM_*（roll/pitch/yaw 顺序）
        let lf = log_with(&[
            ("AHRS_ORIENTATION", 100.0),
            ("AHRS_CUSTOM_ROLL", 0.0),
            ("AHRS_CUSTOM_PIT", 0.0),
            ("AHRS_CUSTOM_YAW", 45.0),
        ]);
        let out = run_on(&lf, json!({}));
        assert_eq!(out["mode"], "custom");
        assert_eq!(out["source"], "log_ahrs");
        assert_eq!(out["rotation"]["id"], 100);
        assert_eq!(out["rotation"]["name"], "Custom 4.1 and older");
        assert_eq!(out["rotation"]["enum_name"], "ROTATION_CUSTOM_OLD");
        assert_eq!(
            out["euler_input_deg"],
            json!({"roll":0.0,"pitch":0.0,"yaw":45.0})
        );
        assert_eq!(out["standard_match"]["ids"], json!([1]));
        assert_eq!(
            out["log_context"]["ahrs"]["custom_params"],
            json!(["AHRS_CUSTOM_ROLL", "AHRS_CUSTOM_PIT", "AHRS_CUSTOM_YAW"])
        );

        // 罗盘自定义 100 -> COMPASS_CUS_*
        let lf = log_with(&[
            ("AHRS_ORIENTATION", 0.0),
            ("COMPASS_ORIENT", 100.0),
            ("COMPASS_EXTERNAL", 1.0),
            ("COMPASS_USE", 1.0),
            ("COMPASS_CUS_ROLL", 0.0),
            ("COMPASS_CUS_PIT", 0.0),
            ("COMPASS_CUS_YAW", 90.0),
        ]);
        let out = run_on(&lf, json!({ "rotation": 2 }));
        let c = &out["log_context"]["compasses"][0];
        assert_eq!(c["effective_name"], "Custom 4.1 and older");
        assert_eq!(c["effective_is_custom"], true);
        assert_eq!(
            c["effective_custom_euler_deg"],
            json!({"roll":0.0,"pitch":0.0,"yaw":90.0})
        );
        assert_eq!(c["matches_selected"], true);
        assert_eq!(
            out["log_context"]["comparison"]["matching_compasses"],
            json!([1])
        );
    }

    #[test]
    fn log_context_invalid_and_changed_params() {
        // 无效 AHRS_ORIENTATION -> 回退 None + warning + warn check
        let lf = log_with(&[
            ("AHRS_ORIENTATION", 44.0),
            ("COMPASS_ORIENT", 99.0),
            ("COMPASS_USE", 1.0),
        ]);
        let out = run_on(&lf, json!({}));
        assert_eq!(out["source"], "default");
        assert_eq!(out["rotation"]["id"], 0);
        assert_eq!(out["log_context"]["ahrs"]["valid"], false);
        assert_eq!(out["log_context"]["ahrs"]["raw_value"], 44.0);
        assert!(out["log_context"]["ahrs"]["matches_selected"].is_null());
        let ck = check_by_id(&out, "log_ahrs_orientation");
        assert_eq!(ck["ok"], false);
        assert_eq!(ck["severity"], "warn");
        let cc = check_by_id(&out, "log_compass_orientations");
        assert_eq!(cc["ok"], false);
        assert_eq!(cc["severity"], "warn");
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("AHRS_ORIENTATION=44"))
        );
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("COMPASS_ORIENT=99"))
        );
        // 非整数方向值
        let lf = log_with(&[("AHRS_ORIENTATION", 2.5)]);
        let out = run_on(&lf, json!({}));
        assert_eq!(out["log_context"]["ahrs"]["valid"], false);
        assert_eq!(out["source"], "default");

        // 参数在记录期间变化 -> changed_during_log + warning；取值用末值
        let mut lf = log_with(&[("AHRS_ORIENTATION", 6.0), ("COMPASS_ORIENT", 0.0)]);
        lf.param_history = vec![
            logparse::ParamSample {
                time_us: 1_000_000,
                name: "AHRS_ORIENTATION".into(),
                value: 0.0,
            },
            logparse::ParamSample {
                time_us: 2_000_000,
                name: "AHRS_ORIENTATION".into(),
                value: 6.0,
            },
            logparse::ParamSample {
                time_us: 2_000_000,
                name: "COMPASS_ORIENT".into(),
                value: 0.0,
            },
        ];
        let out = run_on(&lf, json!({}));
        assert_eq!(out["source"], "log_ahrs");
        assert_eq!(out["rotation"]["id"], 6);
        assert_eq!(
            out["log_context"]["changed_during_log"],
            json!(["AHRS_ORIENTATION"])
        );
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("changed during the log")),
            "expected changed warning"
        );

        // 无参数快照的 DataFlash 日志
        let lf = log_with(&[]);
        let out = run_on(&lf, json!({ "rotation": 2 }));
        assert_eq!(out["log_context"]["present"], true);
        assert_eq!(out["log_context"]["log_params_available"], false);
        assert_eq!(out["log_context"]["ahrs"]["present"], false);
        assert_eq!(
            check_by_id(&out, "log_ahrs_orientation")["severity"],
            "warn"
        );
        assert!(out["warnings"].as_array().unwrap().iter().any(|w| {
            w.as_str()
                .unwrap()
                .contains("contains no parameter snapshot")
        }));

        // 非 DataFlash 日志：忽略日志上下文但仍按参数计算
        let mut lf = log_with(&[("AHRS_ORIENTATION", 6.0)]);
        lf.kind = logparse::FileKind::Ulog;
        let out = run_on(&lf, json!({ "rotation": 2 }));
        assert!(out["log_context"].is_null());
        assert_eq!(out["source"], "params");
        assert_eq!(out["rotation"]["id"], 2);
        assert!(
            out["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("not an ArduPilot DataFlash")),
            "expected non-dataflash warning"
        );
    }

    #[test]
    fn cancel_and_progress() {
        let cancel = AtomicBool::new(true);
        let mut prog = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut prog);
        let err = run(None, &json!({ "rotation": 2 }), &mut ctl).expect_err("cancelled");
        assert_eq!(err.code(), "cancelled");

        let cancel = AtomicBool::new(false);
        let progress = RefCell::new(Vec::<(String, f32)>::new());
        let mut cb = |stage: &str, pct: f32| progress.borrow_mut().push((stage.to_string(), pct));
        let mut ctl = Ctl::new(&cancel, &mut cb);
        let out = run(None, &json!({ "rotation": 2 }), &mut ctl).expect("run with progress");
        assert_eq!(out["rotation"]["id"], 2);
        let p = progress.borrow();
        assert!(!p.is_empty());
        assert!(p.iter().all(|(s, _)| !s.is_empty()));
        assert!(p.iter().all(|(_, pct)| (0.0..=100.0).contains(pct)));
        assert!(
            p.windows(2).all(|w| w[1].1 >= w[0].1),
            "progress should be monotonic: {p:?}"
        );
        assert_eq!(p.last().unwrap().1, 100.0);
    }

    #[test]
    fn extreme_angles_stay_finite_and_checks_ok() {
        let out = run_params(json!({ "roll": 1e308, "pitch": -1e308, "yaw": 1e308 }));
        assert_finite(&out);
        assert_eq!(check_by_id(&out, "matrix_orthonormal")["ok"], true);
        assert_eq!(check_by_id(&out, "matrix_determinant")["ok"], true);
        assert_eq!(check_by_id(&out, "euler_321_roundtrip")["ok"], true);
        assert_eq!(check_by_id(&out, "euler_312_roundtrip")["ok"], true);
        for id in 0..=43u32 {
            let o = run_params(json!({ "rotation": id }));
            assert_finite(&o);
            for c in o["checks"].as_array().unwrap() {
                assert_eq!(c["ok"], true, "id {id} check {:?}", c["id"]);
            }
        }
        // 自定义角度：数学检查全部通过（standard_match 可以是 info）
        let o = run_params(json!({ "roll": 12.345, "pitch": -67.89, "yaw": 234.56 }));
        assert_finite(&o);
        for c in o["checks"].as_array().unwrap() {
            if c["id"] != "standard_match" {
                assert_eq!(c["ok"], true, "custom check {:?}", c["id"]);
            }
        }
    }
}
