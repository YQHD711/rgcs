//! thrust_expo — ArduPilot 推力指数（MOT_THST_EXPO）计算器：由电机/电池/螺旋桨的油门-推力台架数据
//! 拟合推力线性化指数，并给出 MOT_THST_HOVER 估计与 `.param` 导出。
//!
//! 原生 Rust 重写，对标 ArduPilot WebTools 的 ThrustExpo（不内嵌其页面/JS/资源）。
//!
//! ## 来源与许可
//!
//! - 上游：GPL-3.0-only，https://github.com/ArduPilot/WebTools ，commit
//!   6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49（2026-12-03）。
//! - 主要参考（sha256）：`ThrustExpo/ThrustExpo.js`（f8fc6b1db8782580f388c4744b1f0bae8c9b47b3dd099ee27b84e338e6f28e3a）、
//!   `ThrustExpo/index.html`（5190a646d608e7ddb088b0f3f241f3b10a762275df254026813b4fe50f9ce266）、
//!   `ThrustExpo/params.json`（57c193729e0c4566435677ed9e229f960305230e04e45237dbe62e4f7ddfbe53）、
//!   `Libraries/Array_Math.js`（079a903f5d6a3b24ccee5fe7eaa2aaba9ee23ae84dc061cc8621a2e244045dae）、
//!   `Libraries/Param_Helpers.js`（55aa3d16798e2692570d6172605f9a7d15e15aad9513e6da6f2c880ce5ba1131）、
//!   `Libraries/ParameterMetadata.js`（219420a28fd01f8c3f1f1b37a9a699955f6ed2bc413668f331d635fe81543cc5）。
//! - 修改说明：只把数学模型/参数口径改写为 Rust，不复制页面、Plotly/Tabulator 或其他资源。
//!   RGCS 侧重新组织了输入（JSON 表、粘贴文本、`.param` 文本、可选当前日志参数）、校验、
//!   JSON 输出与导出；按“正确性优先”修正了上游若干静默/顺序相关行为（见下「已知差异」）。
//!
//! ## 算法要点（与 ThrustExpo.js 逐式对应）
//!
//! - 默认参数（同 ThrustExpo.js 顶部 `params` 与 index.html）：MOT_SPIN_ARM=0.1、MOT_SPIN_MIN=0.15、
//!   MOT_SPIN_MAX=0.95、MOT_PWM_MIN=1000、MOT_PWM_MAX=2000、MOT_THST_EXPO=0.65（当前值）、
//!   MOT_THST_HOVER=null（仅计算）、MOTOR_COUNT=4、COPTER_AUW=0。
//! - 只使用 `pwm` 与 `thrust` 两列；`voltage`/`current` 仅原样回显（同 WebTools：“Current data is optional，
//!   for reference only，not used in calculation”）。有效行：pwm、thrust 均非零、有限、非负；
//!   与 WebTools 的 `row.pwm && row.thrust && !isNaN(...)` truthy 过滤一致，0 行会被忽略并告警。
//! - 作动器测试网格：`array_from_range(0, 1, 0.001)` → 1001 点（逐次 `v += 0.001` 累积，与 JS 位级一致）。
//! - ArduPilot 推力曲线（AP_Motors_Thrust_Linearization.cpp `apply_thrust_curve_and_volt_scaling`，
//!   假定 battery_scale=1、lift_max=1）：
//!   `throttle_ratio = (e - 1 + sqrt((1-e)^2 + 4*e*thrust)) / (2*e)`，e=expo 夹紧到 [-1,1]；e=0 时直通；
//!   结果夹紧 [0,1]。`thrust_to_actuator(t) = SPIN_MIN + (SPIN_MAX-SPIN_MIN)*ratio`，
//!   `output_to_pwm(a) = PWM_MIN + (PWM_MAX-PWM_MIN)*a`。
//! - 线性化推力：对 1001 个作动器值算出目标 PWM，再对实测 (pwm → thrust) 做分段线性插值
//!   （两端钳制到表首/表尾；与 Array_Math.js `linear_interp` 相同）。
//! - 梯度：`gradient[i] = (corrected[i+1]-corrected[i]) / 0.001`（1000 点）；线性化良好的曲线梯度应恒定。
//!   目标函数 = 梯度的总体标准差 `sqrt(sum((g-mean)^2)/n)`（注意除以 n 而非 n-1，同上游）。
//! - 优化：expo 从 -1 到 1、步长 0.005 逐次累加（`expo += 0.005`，复刻 JS 浮点累积顺序），
//!   取标准差严格最小者（并列取先出现者）；逐次累加共 400 个候选（-1 … 0.9950000000000015；
//!   再下一步为 1.0000000000000016 > 1，与 JS for 循环一致，不测试 1.0）。
//!   用户给定固定 `expo`（或 `optimize:false` / 无非优化输入）时不做搜索。
//! - 未校正推力（Measured Thrust 曲线）：`u = ((pwm - PWM_MIN)/(PWM_MAX-PWM_MIN) - SPIN_MIN) / (SPIN_MAX-SPIN_MIN)`，
//!   对 (u → thrust) 在 1001 个作动器值上插值（同上游 `uncorrected_thrust`）。
//! - 悬停估计：仅当 COPTER_AUW>0 且 MOTOR_COUNT>0：单电机所需推力 `required = AUW / MOTOR_COUNT`；
//!   在 (throttle_pct → linearized_thrust) 上插值得到 `throttle_pct`；`MOT_THST_HOVER = round(throttle_pct/100*10000)/10000`
//!   （JS Math.round 四舍五入到 4 位小数）。`in_range=false` 表示 required 超出线性化推力范围，
//!   值按端点钳制（仍给出，附 warning；WebTools 同样会写出 0 或 1 附近的边界值）。
//! - `.param` 导出：顺序 = MOT_SPIN_ARM、MOT_SPIN_MIN、MOT_SPIN_MAX、MOT_PWM_MIN、MOT_PWM_MAX、
//!   MOT_THST_EXPO、MOT_THST_HOVER（若估计成功）；值经 `param_to_string`（先 f32，再依次尝试 7/8/9 位
//!   有效数字，能 f32 往返即用最短十进制，例如 0.38500000000000106 → "0.385"），与 WebTools Save Parameters
//!   逐字节一致。`MOT_THST_HOVER` 不参与拟合；输入里的同名字段被忽略（同 WebTools 只由 AUW/电机数估计）。
//!
//! ## 输入（params JSON 对象；全部可选，缺省用默认值）
//!
//! - `table`: 推力表数组，每行对象 `{pwm, thrust, voltage?, current?}`（键名大小写不敏感；数值或数字字符串；
//!   空字符串/null 视为空）或数组 `[pwm, thrust, voltage?, current?]`。
//! - `table_text`: 粘贴文本（与 `table` 二选一）。按行解析：含 Tab 用 Tab，否则含逗号用逗号，否则按空白；
//!   首行若 pwm/thrust 列以字母开头则视为表头跳过；空行与 `#`/`//` 注释行忽略；至少 2 列；
//!   第 3/4 列为可选 voltage/current。支持表头行与 Excel 粘贴的 TSV/CSV。
//! - `param_text`: ArduPilot `.param` 文本（`NAME,VALUE`；也接受 `NAME=VALUE` / Tab/空白分隔；`#` 注释），
//!   识别 MOT_SPIN_ARM/MIN/MAX、MOT_PWM_MIN/MAX、MOT_THST_EXPO、MOT_THST_HOVER、MOTOR_COUNT、COPTER_AUW，
//!   其余参数忽略并汇总 warning（可整份飞控参数文件直接传入）。
//! - `params`: 参数覆盖对象（键名大小写不敏感，可用上述 9 个参数名）；未知键忽略并告警。
//! - 顶层平铺参数：也可直接给 `MOT_SPIN_ARM` 等 9 个参数名（与 `params` 对象可混用）。
//! - `expo`（别名 `fixed_expo`）: 固定 MOT_THST_EXPO（-1..1）；给出时不做优化（优先于 `optimize`）。
//! - `optimize`: bool，默认 true。`false` 时不优化，使用 MOT_THST_EXPO 的当前值（来自参数/日志/默认 0.65）。
//! - `auw`: COPTER_AUW 覆盖（≥0，单位同推力表，例如 kg）；`motor_count`: MOTOR_COUNT 覆盖（1..=64 整数）。
//! - `use_log_params`: bool，默认 true；当前日志存在时从 `log.params` 读取上述参数作为基础层。
//! - `max_points`: 2..=2000，默认 2000（每序列最大点数）。默认网格 1001/1000 点不抽稀；
//!   仅在网格点数超过 `max_points` 时按索引均匀抽稀（保留首尾）；拟合始终在完整网格上计算。
//! - 层叠顺序：默认值 → 日志参数 → `param_text` → `params` 对象 → 顶层平铺参数 → `auw`/`motor_count`。
//! - 未知顶层键 → `BadParams`；`table` 与 `table_text` 同时给出 → `BadParams`。
//! - 校验：0 ≤ SPIN_ARM ≤ SPIN_MIN < SPIN_MAX ≤ 1；0 ≤ PWM_MIN < PWM_MAX ≤ 10000；
//!   MOT_THST_EXPO/expo ∈ [-1,1]；COPTER_AUW ≥ 0；MOTOR_COUNT 为 1..=64 整数；推力表至少 2 个不同 PWM
//!   的有效行；pwm/thrust 非负有限。非法 → `ToolError::BadParams`（中文原因）。
//! - 排序：有效行稳定排序为 PWM 升序；原顺序非升序时告警（WebTools 直接按原顺序插值，乱序不可靠）。
//! - 无日志也能用；传了日志且 `use_log_params` 未关闭时自动读取 `log.params`（非 DataFlash 日志也可读，
//!   但本工具结果对标仅针对 ArduPilot DataFlash `.bin` 的日志参数）。
//!
//! ## 结果 JSON schema（schema=1, kind="thrust_expo"）
//!
//! - `inputs`: {`sources`:["defaults","log_params","param_text","params","flat_params","auw","motor_count" 中实际用到的],
//!   `from_log`:bool, `params`:{9 个参数的生效输入回显；MOT_THST_HOVER 为输入值或 null}, `fixed_expo`:number|null,
//!   `optimize`:bool, `table`:{rows_valid, rows_input, rows_skipped_empty, rows_skipped_zero, rows_ignored,
//!   reordered, pwm_first, pwm_last, thrust_min, thrust_max}, `options`:{max_points, actuator_step, grid_points,
//!   gradient_points, expo_min, expo_max, expo_step, use_log_params}}。
//! - `fit`: {`expo`: 优化/固定所得原始 f64（与 WebTools result.expo 位级一致，如 0.38500000000000106；
//!   expo 单位无量纲）, `expo_display`: 三位小数字符串（toFixed(3) 同款，如 "0.385"）, `mot_thst_expo`: 写入 .param
//!   的 f32 往返数值（如 0.385）, `optimized`:bool, `mean_gradient`: 梯度均值（推力单位/满量程油门，
//!   同表中 thrust 单位）, `std_deviation`: 梯度总体标准差（同单位，优化目标）, `tested_expos`: 评估的 expo 个数
//!   （优化 400 / 固定 1）, `gradient_points`: 1000}。
//! - `suggested`: 建议写入飞控的参数（仅 `.param` 保存的集合）：MOT_SPIN_ARM、MOT_SPIN_MIN、MOT_SPIN_MAX、
//!   MOT_PWM_MIN、MOT_PWM_MAX、MOT_THST_EXPO（f32 往返后的数值，如 0.385），以及 MOT_THST_HOVER（0..1 分数，
//!   4 位小数；无法估计时为 null）。
//! - `hover`: null（AUW≤0、未给，或所需推力高于曲线最大推力（同 WebTools 不给估计））
//!   或 {`auw`, `motor_count`, `required_thrust`（单电机推力，同 thrust 单位）, `throttle_pct`
//!   （0..100，线性化曲线上的悬停油门）, `hover_thrust`（MOT_THST_HOVER 分数，0..1，4 位小数）, `in_range`:bool,
//!   `measured_thrust_min`, `measured_thrust_max`（线性化曲线端点推力）}。
//! - `curves`: 绘图序列（默认完整 1001/1000 点；按 max_points 可抽稀）：
//!   {`throttle_pct`:[0..100 的作动器油门%], `measured_thrust`:[未校正推力], `linearized_thrust`:[线性化推力],
//!   `gradient_pct`:[梯度点横坐标% = (act+0.0005)*100], `gradient`:[dThrust/dActuator],
//!   `hover_point`: null 或 {`throttle_pct`, `thrust`（=required_thrust）}, `points`, `gradient_points`, `decimated`:bool}。
//!   数值均为有限 f64；若出现非有限值写 null 并附 warning（正常输入不会出现）。
//! - `measured`: 有效实测行（PWM 升序）：{`pwm`, `thrust`, `voltage`(number|null), `current`(number|null),
//!   `actuator`（未校正作动器值 (throttle-SPIN_MIN)/(SPIN_MAX-SPIN_MIN)）, `pwm_points`:[[pwm,thrust]...]}。
//! - `export`: {`param_file_name`:"ThrustExpo.param", `param_text`:"NAME,VALUE\\n..."（无末尾换行）, `params`:
//!   [{`name`, `value`:number, `text`:string}]}。`param_text` 与 WebTools Save Parameters 逐字节一致。
//! - `warnings`: 中文告警字符串数组；无则 []。
//!
//! ## 已知差异 / 未实现（正确性优先，均有留痕）
//!
//! 1. `param_text` 中的 MOT_SPIN_MIN 生效：WebTools `loadParamFile` 对每个输入只派发 `change` 事件，
//!    但 MOT_SPIN_MIN 只在 `input` 事件里更新 `params.MOT_SPIN_MIN.value`（`change` 只重绘）→ 页面上输入框
//!    显示新值而计算仍用旧值。RGCS 按文件里的值计算。黄金对照：fixtures/thrust_expo/golden.json 的
//!    `param_file_min016`：WebTools 文件上传结果 expo=0.30/std=0.3344/hover=0.2955（仍按 MIN=0.15）；
//!    同一组参数用真实输入事件（input+change）驱动页面得到正确参考 expo=0.27/std=0.3263/hover=0.2945，
//!    RGCS 断言后者（输入/期望/实际/依据记录在 fixture 的 `webtools_actual_param_file` 与 note）。
//! 2. 固定 expo 的确定性：WebTools 里“离散 expo”只在一次 `updatePlotData(expo)` 生效；之后任何参数
//!    （如 AUW/MOTOR_COUNT/参数文件后续行）触发 `updatePlotData()` 都会重新优化覆盖它（顺序相关）。
//!    RGCS 用显式 `expo`（或 `optimize:false`）锁定 expo，与参数/表格顺序无关；未给出时总是优化。
//!    `.param` 文本里的 MOT_THST_EXPO 只更新“当前值”，不会锁定优化；要固定请传 `expo` 或 `optimize:false`。
//! 3. 乱序推力表：RGCS 按 PWM 升序稳定排序后插值并告警；WebTools 按原顺序插值（乱序时 `linear_interp`
//!    不保证正确）。PWM 重复行保留（稳定排序）。
//! 4. 输入校验更严格：NaN/Inf、负 pwm/thrust、非法参数范围、SPIN_MAX≤SPIN_MIN、PWM_MIN≥PWM_MAX、
//!    电机数非整数等直接 `BadParams`；WebTools 会得到 NaN/Infinity 或静默继续。
//! 5. 悬停参数：AUW≤0 时 MOT_THST_HOVER 为 null 且不导出（WebTools 在曾算出后把 AUW 改回 0 时会保留旧
//!    的 `save=true` 与旧值）。required 低于曲线最小推力时 WebTools 反插值取端点得 hover=0，RGCS 同样给出
//!    hover=0 并标 `in_range=false` + warning；required 高于最大推力时反插值得到 actuator_pct 末位
//!    100.00000000000007（>100），WebTools 不写 HOVER，RGCS 同样 `hover=null`、不导出并给 warning。
//! 6. 未实现：Plotly 绘图、Tabulator 表格编辑/剪贴板 UI、参数文件下载触发（由 RGCS 前端使用 `export`）；
//!    电压/电流不参与任何补偿（上游同样不参与）；不读取实时飞控参数（只读日志参数/文本/JSON）。
//!
//! 黄金参考：tests/fixtures/thrust_expo/golden.json（真实 WebTools 6a1e594 页面在 Edge headless + CDP 中运行，
//! 参考脚本与原始输出在 .tmp/webtools/thrustexpo-ref/，不随分发）。

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::{Ctl, ToolError};

/// 对标的上游 WebTools commit。
pub const UPSTREAM_COMMIT: &str = "6a1e594e0d26f7905c6dcdbdbb68e4f529c58e49";
/// 结果 schema 版本。
pub const SCHEMA: u64 = 1;

/// 已知参数名（规范大写），顺序同 ThrustExpo.js 的 `params` 对象。
const PARAM_NAMES: [&str; 9] = [
    "MOT_SPIN_ARM",
    "MOT_SPIN_MIN",
    "MOT_SPIN_MAX",
    "MOT_PWM_MIN",
    "MOT_PWM_MAX",
    "MOT_THST_EXPO",
    "MOT_THST_HOVER",
    "MOTOR_COUNT",
    "COPTER_AUW",
];

/// 顶层选项键（其余顶层键必须是已知参数名或报 BadParams）。
const OPTION_KEYS: [&str; 11] = [
    "params",
    "param_text",
    "table",
    "table_text",
    "expo",
    "fixed_expo",
    "optimize",
    "auw",
    "motor_count",
    "use_log_params",
    "max_points",
];

const ACTUATOR_STEP: f64 = 0.001;
const EXPO_STEP: f64 = 0.005;
const EXPO_MIN: f64 = -1.0;
const EXPO_MAX: f64 = 1.0;
const MAX_POINTS_DEFAULT: usize = 2000;
const MAX_POINTS_LIMIT: usize = 2000;
const PARAM_FILE_NAME: &str = "ThrustExpo.param";

/// 有效配置（默认值 + 参数覆盖后的计算输入）。
#[derive(Clone, Debug)]
struct Cfg {
    spin_arm: f64,
    spin_min: f64,
    spin_max: f64,
    pwm_min: f64,
    pwm_max: f64,
    /// 当前 MOT_THST_EXPO 输入值（optimize=false 时作为固定值）。
    thst_expo: f64,
    auw: f64,
    motor_count: f64,
}

/// 一条有效实测行（pwm/thrust 非零、有限、非负）。
#[derive(Clone, Debug)]
struct Row {
    pwm: f64,
    thrust: f64,
    voltage: Option<f64>,
    current: Option<f64>,
}

/// 给定 expo 的完整网格拟合结果。
#[derive(Clone, Debug)]
struct Fit {
    expo: f64,
    corrected: Vec<f64>,
    gradient: Vec<f64>,
    mean: f64,
    std: f64,
}

/// 悬停估计结果。
#[derive(Clone, Debug)]
struct Hover {
    auw: f64,
    motor_count: f64,
    required_thrust: f64,
    throttle_pct: f64,
    hover_thrust: f64,
    in_range: bool,
    measured_min: f64,
    measured_max: f64,
}

/// 推力表解析统计。
#[derive(Clone, Debug, Default)]
struct TableStats {
    rows_input: usize,
    rows_skipped_empty: usize,
    rows_skipped_zero: usize,
    bad_optional: usize,
    /// 有效行原始顺序是否不是按 PWM 升序（在排序前判定）。
    reordered: bool,
}

// ---------------------------------------------------------------------------
// 公共入口
// ---------------------------------------------------------------------------

/// 运行 ThrustExpo。`log` 可为 `None`（纯参数/表格工具）；若提供日志且 `use_log_params` 未关闭，
/// 会从 `log.params` 读取 MOT_* 参数作为基础层（显式参数仍可覆盖）。
pub fn run(
    log: Option<&logparse::LogFile>,
    params: &Value,
    ctl: &mut Ctl<'_>,
) -> Result<Value, ToolError> {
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
    ctl.report(
        &i18n::tr!("be.lt_kin.thrust.stage_parse_params_and_table"),
        5.0,
    );

    let mut warnings: Vec<String> = Vec::new();
    let mut sources: Vec<&'static str> = vec!["defaults"];
    let mut map = default_params();
    let mut hover_input: Option<f64> = None;

    let use_log_params = match obj.get("use_log_params") {
        Some(v) if !v.is_null() => bool_value(v, "use_log_params")?,
        _ => true,
    };
    let mut from_log = false;
    if use_log_params {
        if let Some(lf) = log {
            let n = apply_log_params(lf, &mut map, &mut hover_input);
            if n > 0 {
                push_source(&mut sources, "log_params");
                from_log = true;
            }
        }
    }

    if let Some(v) = obj.get("param_text") {
        if !v.is_null() {
            let text = v.as_str().ok_or_else(|| {
                ToolError::BadParams(i18n::tr!("be.lt_kin.thrust.param_text_must_be_string"))
            })?;
            parse_param_text(text, &mut map, &mut hover_input, &mut warnings)?;
            push_source(&mut sources, "param_text");
            if !text.trim().is_empty() {
                // 空文本也算给出了一层来源，但无需告警。
            }
        }
    }
    if let Some(v) = obj.get("params") {
        if !v.is_null() {
            let m = v.as_object().ok_or_else(|| {
                ToolError::BadParams(i18n::tr!("be.lt_kin.thrust.params_field_must_be_object"))
            })?;
            apply_params_obj(m, &mut map, &mut hover_input, &mut warnings)?;
            push_source(&mut sources, "params");
        }
    }
    // 顶层平铺参数（未知顶层键报错，避免拼写错误被静默忽略）。
    for (k, v) in obj {
        if OPTION_KEYS.contains(&k.as_str()) {
            continue;
        }
        let Some(canon) = canonical_param(k) else {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.unknown_param",
                "key" => k
            )));
        };
        if v.is_null() {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.common.param_cannot_be_null",
                "key" => k
            )));
        }
        let n = number_value(v, &i18n::tr!("be.lt_kin.thrust.param_prefix", "key" => k))?;
        if canon == "MOT_THST_HOVER" {
            hover_input = Some(n);
        } else {
            map.insert(canon, n);
        }
        push_source(&mut sources, "flat_params");
    }
    if let Some(v) = obj.get("auw") {
        if !v.is_null() {
            let x = number_value(v, "auw")?;
            map.insert("COPTER_AUW", x);
            push_source(&mut sources, "auw");
        }
    }
    if let Some(v) = obj.get("motor_count") {
        if !v.is_null() {
            let x = number_value(v, "motor_count")?;
            map.insert("MOTOR_COUNT", x);
            push_source(&mut sources, "motor_count");
        }
    }

    // 固定 expo / 优化开关。
    let expo_arg = match (obj.get("expo"), obj.get("fixed_expo")) {
        (Some(a), Some(b)) if !a.is_null() && !b.is_null() => {
            let x = number_value(a, "expo")?;
            let y = number_value(b, "fixed_expo")?;
            if (x - y).abs() > 1e-12 {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_kin.thrust.expo_fixed_expo_conflict"
                )));
            }
            Some(x)
        }
        (Some(a), _) if !a.is_null() => Some(number_value(a, "expo")?),
        (_, Some(b)) if !b.is_null() => Some(number_value(b, "fixed_expo")?),
        _ => None,
    };
    if let Some(e) = expo_arg {
        if !(-1.0..=1.0).contains(&e) {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.expo_out_of_range",
                "value" => e
            )));
        }
    }
    let optimize_arg = match obj.get("optimize") {
        Some(v) if !v.is_null() => Some(bool_value(v, "optimize")?),
        _ => None,
    };
    let optimize = match (expo_arg, optimize_arg) {
        (Some(_), opt) => {
            if opt == Some(true) {
                warnings.push(i18n::tr!("be.lt_kin.thrust.expo_with_optimize_warning"));
            }
            false
        }
        (None, Some(false)) => false,
        _ => true,
    };

    let max_points = match obj.get("max_points") {
        Some(v) if !v.is_null() => {
            let x = number_value(v, "max_points")?;
            if x.fract() != 0.0 || !(2.0..=MAX_POINTS_LIMIT as f64).contains(&x) {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_kin.common.max_points_out_of_range",
                    "max" => MAX_POINTS_LIMIT
                )));
            }
            x as usize
        }
        _ => MAX_POINTS_DEFAULT,
    };

    let cfg = Cfg::from_map(&map)?;
    let fixed = if optimize {
        None
    } else {
        Some(expo_arg.unwrap_or(cfg.thst_expo))
    };

    // 推力表：table 与 table_text 二选一。
    let has_table = obj.get("table").is_some_and(|v| !v.is_null());
    let has_text = obj.get("table_text").is_some_and(|v| !v.is_null());
    if has_table && has_text {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.thrust.table_and_table_text_conflict"
        )));
    }
    if !has_table && !has_text {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.thrust.missing_thrust_table"
        )));
    }
    let mut stats = TableStats::default();
    let raw_rows = if has_table {
        let arr = obj["table"].as_array().ok_or_else(|| {
            ToolError::BadParams(i18n::tr!("be.lt_kin.thrust.table_must_be_array"))
        })?;
        parse_table_array(arr, &mut stats)?
    } else {
        let text = obj["table_text"].as_str().ok_or_else(|| {
            ToolError::BadParams(i18n::tr!("be.lt_kin.thrust.table_text_must_be_string"))
        })?;
        parse_table_text(text, &mut stats, &mut warnings)?
    };
    let rows = normalize_rows(raw_rows, &mut stats, &mut warnings)?;
    if stats.bad_optional > 0 {
        warnings.push(i18n::tr!(
            "be.lt_kin.thrust.bad_optional_cells",
            "count" => stats.bad_optional
        ));
    }
    let pwm: Vec<f64> = rows.iter().map(|r| r.pwm).collect();
    let thrust: Vec<f64> = rows.iter().map(|r| r.thrust).collect();
    let first_pwm = rows[0].pwm;
    let last_pwm = rows[rows.len() - 1].pwm;
    if first_pwm > cfg.pwm_min || last_pwm < cfg.pwm_max {
        warnings.push(i18n::tr!(
            "be.lt_kin.thrust.pwm_range_not_covered",
            "first_pwm" => first_pwm,
            "last_pwm" => last_pwm,
            "pwm_min" => cfg.pwm_min,
            "pwm_max" => cfg.pwm_max
        ));
    }
    let reordered = stats.reordered;
    if reordered {
        warnings.push(i18n::tr!("be.lt_kin.thrust.table_reordered_warning"));
    }

    ctl.checkpoint()?;
    ctl.report(&i18n::tr!("be.lt_kin.thrust.stage_fit_expo"), 20.0);

    // 作动器测试网格：array_from_range(0, 1, 0.001)，逐次累加复刻 JS 浮点。
    let grid_len = ((1.0 - 0.0) / ACTUATOR_STEP).floor() as usize + 1;
    let mut act = Vec::with_capacity(grid_len);
    let mut v = 0.0f64;
    for _ in 0..grid_len {
        act.push(v);
        v += ACTUATOR_STEP;
    }

    let (fit, tested) = match fixed {
        Some(e) => (fit_for_expo(e, &cfg, &pwm, &thrust, &act), 1usize),
        None => {
            let mut best: Option<Fit> = None;
            let mut tested = 0usize;
            let mut e = EXPO_MIN;
            while e <= EXPO_MAX {
                ctl.checkpoint()?;
                if tested % 32 == 0 {
                    let frac = ((e - EXPO_MIN) / (EXPO_MAX - EXPO_MIN)) as f32;
                    ctl.report(
                        &i18n::tr!("be.lt_kin.thrust.stage_fit_expo"),
                        20.0 + 55.0 * frac,
                    );
                }
                let f = fit_for_expo(e, &cfg, &pwm, &thrust, &act);
                if best.as_ref().is_none_or(|b| f.std < b.std) {
                    best = Some(f);
                }
                tested += 1;
                e += EXPO_STEP;
            }
            let best = best.ok_or_else(|| {
                ToolError::Internal(i18n::tr!("be.lt_kin.thrust.expo_search_no_result"))
            })?;
            (best, tested)
        }
    };
    if !fit.std.is_finite() || !fit.mean.is_finite() || !fit.expo.is_finite() {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_kin.thrust.fit_nonfinite",
            "expo" => fit.expo,
            "mean" => fit.mean,
            "std" => fit.std
        )));
    }

    ctl.checkpoint()?;
    ctl.report(
        &i18n::tr!("be.lt_kin.thrust.stage_compute_linearization_and_hover"),
        80.0,
    );

    // 未校正作动器轴：((pwm-PWM_MIN)/(PWM_MAX-PWM_MIN) - SPIN_MIN)/(SPIN_MAX-SPIN_MIN)。
    let uncorrected_axis: Vec<f64> = rows
        .iter()
        .map(|r| {
            let throttle = (r.pwm - cfg.pwm_min) / (cfg.pwm_max - cfg.pwm_min);
            (throttle - cfg.spin_min) / (cfg.spin_max - cfg.spin_min)
        })
        .collect();
    let measured_thrust = linear_interp(&thrust, &uncorrected_axis, &act);
    let actuator_pct: Vec<f64> = act.iter().map(|x| x * 100.0).collect();
    let gradient_pct_all: Vec<f64> = act[..act.len() - 1]
        .iter()
        .map(|x| (x + ACTUATOR_STEP * 0.5) * 100.0)
        .collect();

    // 悬停估计（仅 AUW>0 且 MOTOR_COUNT>0）。
    let hover = if cfg.auw > 0.0 && cfg.motor_count > 0.0 {
        let required = cfg.auw / cfg.motor_count;
        let lo = fit.corrected.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = fit
            .corrected
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        let hp = linear_interp(&actuator_pct, &fit.corrected, &[required])[0];
        // WebTools: if (hoverThrottle >= 0 && hoverThrottle <= 100) 才写 MOT_THST_HOVER。
        // 注意 actuator_pct 末位是 100.00000000000007，超出上端点时插值得到它（>100），
        // 下端点以下则得到负值；两种情况 WebTools 都不给估计，RGCS 同样省略并告警。
        if hp.is_finite() && required.is_finite() && (0.0..=100.0).contains(&hp) {
            let in_range = required >= lo && required <= hi;
            if !in_range {
                warnings.push(i18n::tr!(
                    "be.lt_kin.thrust.required_thrust_out_of_range",
                    "required" => required,
                    "lo" => lo,
                    "hi" => hi
                ));
            }
            let hover_thrust = ((hp / 100.0) * 10000.0 + 0.5).floor() / 10000.0;
            Some(Hover {
                auw: cfg.auw,
                motor_count: cfg.motor_count,
                required_thrust: required,
                throttle_pct: hp,
                hover_thrust,
                in_range,
                measured_min: lo,
                measured_max: hi,
            })
        } else {
            warnings.push(i18n::tr!(
                "be.lt_kin.thrust.hover_throttle_not_in_range",
                "required" => required,
                "lo" => lo,
                "hi" => hi
            ));
            None
        }
    } else {
        None
    };

    ctl.checkpoint()?;
    ctl.report(
        &i18n::tr!("be.lt_kin.thrust.stage_build_curves_and_export"),
        92.0,
    );

    // 导出参数：顺序 = WebTools saveParamFile；值经 f32 往返格式。
    let expo_text = param_to_string(fit.expo)?;
    let expo_param: f64 = expo_text.parse().map_err(|_| {
        ToolError::Internal(i18n::tr!(
            "be.lt_kin.thrust.expo_written_value_unparsable",
            "value" => expo_text
        ))
    })?;
    let mut exported: Vec<(&'static str, f64)> = vec![
        ("MOT_SPIN_ARM", cfg.spin_arm),
        ("MOT_SPIN_MIN", cfg.spin_min),
        ("MOT_SPIN_MAX", cfg.spin_max),
        ("MOT_PWM_MIN", cfg.pwm_min),
        ("MOT_PWM_MAX", cfg.pwm_max),
        ("MOT_THST_EXPO", fit.expo),
    ];
    if let Some(h) = &hover {
        exported.push(("MOT_THST_HOVER", h.hover_thrust));
    }
    let mut param_lines: Vec<String> = Vec::with_capacity(exported.len());
    let mut export_params: Vec<Value> = Vec::with_capacity(exported.len());
    let mut suggested = Map::new();
    for (name, val) in &exported {
        let text = param_to_string(*val)?;
        let numeric: f64 = text.parse().map_err(|_| {
            ToolError::Internal(i18n::tr!(
                "be.lt_kin.thrust.param_written_value_unparsable",
                "name" => name,
                "value" => text
            ))
        })?;
        param_lines.push(format!("{name},{text}"));
        export_params.push(json!({"name": name, "value": numeric, "text": text}));
        suggested.insert((*name).to_string(), json!(numeric));
    }
    if hover.is_none() {
        suggested.insert("MOT_THST_HOVER".to_string(), Value::Null);
    }
    let param_text = param_lines.join("\n");

    // 抽稀（默认完整网格无需抽稀）。
    let idx_main = decimate_indices(act.len(), max_points);
    let idx_grad = decimate_indices(fit.gradient.len(), max_points);
    let decimated = idx_main.len() < act.len() || idx_grad.len() < fit.gradient.len();
    let mut nonfinite = 0usize;
    let throttle_pct_v = series_from(&idx_main, |i| actuator_pct[i], &mut nonfinite);
    let measured_v = series_from(&idx_main, |i| measured_thrust[i], &mut nonfinite);
    let linearized_v = series_from(&idx_main, |i| fit.corrected[i], &mut nonfinite);
    let gradient_pct_v = series_from(&idx_grad, |i| gradient_pct_all[i], &mut nonfinite);
    let gradient_v = series_from(&idx_grad, |i| fit.gradient[i], &mut nonfinite);
    if nonfinite > 0 {
        warnings.push(i18n::tr!(
            "be.lt_kin.thrust.curve_nonfinite_warning",
            "count" => nonfinite
        ));
    }

    let hover_json = match &hover {
        Some(h) => json!({
            "auw": h.auw,
            "motor_count": h.motor_count,
            "required_thrust": h.required_thrust,
            "throttle_pct": h.throttle_pct,
            "hover_thrust": h.hover_thrust,
            "in_range": h.in_range,
            "measured_thrust_min": h.measured_min,
            "measured_thrust_max": h.measured_max,
        }),
        None => Value::Null,
    };
    let hover_point = match &hover {
        Some(h) => json!({"throttle_pct": h.throttle_pct, "thrust": h.required_thrust}),
        None => Value::Null,
    };

    // 实测行回显。
    let mut m_pwm = Vec::with_capacity(rows.len());
    let mut m_thrust = Vec::with_capacity(rows.len());
    let mut m_voltage = Vec::with_capacity(rows.len());
    let mut m_current = Vec::with_capacity(rows.len());
    let mut m_act = Vec::with_capacity(rows.len());
    let mut pwm_points = Vec::with_capacity(rows.len());
    for (i, r) in rows.iter().enumerate() {
        m_pwm.push(json!(r.pwm));
        m_thrust.push(json!(r.thrust));
        m_voltage.push(r.voltage.map_or(Value::Null, |x| json!(x)));
        m_current.push(r.current.map_or(Value::Null, |x| json!(x)));
        m_act.push(json!(uncorrected_axis[i]));
        pwm_points.push(json!([r.pwm, r.thrust]));
    }

    // 输入参数回显（9 项）。
    let mut echo = Map::new();
    for name in PARAM_NAMES {
        if name == "MOT_THST_HOVER" {
            echo.insert(
                name.to_string(),
                hover_input.map_or(Value::Null, |x| json!(x)),
            );
        } else {
            echo.insert(
                name.to_string(),
                json!(map.get(name).copied().unwrap_or(0.0)),
            );
        }
    }

    let thrust_min = thrust.iter().copied().fold(f64::INFINITY, f64::min);
    let thrust_max = thrust.iter().copied().fold(f64::NEG_INFINITY, f64::max);

    ctl.report(&i18n::tr!("be.lt_kin.common.stage_done"), 100.0);

    Ok(json!({
        "schema": SCHEMA,
        "kind": "thrust_expo",
        "inputs": {
            "sources": sources,
            "from_log": from_log,
            "params": Value::Object(echo),
            "fixed_expo": fixed.map_or(Value::Null, |x| json!(x)),
            "optimize": optimize,
            "table": {
                "rows_valid": rows.len(),
                "rows_input": stats.rows_input,
                "rows_skipped_empty": stats.rows_skipped_empty,
                "rows_skipped_zero": stats.rows_skipped_zero,
                "rows_ignored": stats.rows_skipped_empty + stats.rows_skipped_zero,
                "reordered": reordered,
                "pwm_first": first_pwm,
                "pwm_last": last_pwm,
                "thrust_min": thrust_min,
                "thrust_max": thrust_max,
            },
            "options": {
                "max_points": max_points,
                "actuator_step": ACTUATOR_STEP,
                "grid_points": act.len(),
                "gradient_points": fit.gradient.len(),
                "expo_min": EXPO_MIN,
                "expo_max": EXPO_MAX,
                "expo_step": EXPO_STEP,
                "use_log_params": use_log_params,
            },
        },
        "fit": {
            "expo": fit.expo,
            "expo_display": format!("{:.3}", fit.expo),
            "mot_thst_expo": expo_param,
            "optimized": fixed.is_none(),
            "mean_gradient": fit.mean,
            "std_deviation": fit.std,
            "tested_expos": tested,
            "gradient_points": fit.gradient.len(),
        },
        "suggested": Value::Object(suggested),
        "hover": hover_json,
        "curves": {
            "throttle_pct": throttle_pct_v,
            "measured_thrust": measured_v,
            "linearized_thrust": linearized_v,
            "gradient_pct": gradient_pct_v,
            "gradient": gradient_v,
            "hover_point": hover_point,
            "points": idx_main.len(),
            "gradient_points": idx_grad.len(),
            "decimated": decimated,
        },
        "measured": {
            "pwm": m_pwm,
            "thrust": m_thrust,
            "voltage": m_voltage,
            "current": m_current,
            "actuator": m_act,
            "pwm_points": pwm_points,
        },
        "export": {
            "param_file_name": PARAM_FILE_NAME,
            "param_text": param_text,
            "params": export_params,
        },
        "warnings": warnings,
    }))
}

// ---------------------------------------------------------------------------
// 参数/输入解析
// ---------------------------------------------------------------------------

fn default_params() -> BTreeMap<&'static str, f64> {
    let mut m = BTreeMap::new();
    m.insert("MOT_SPIN_ARM", 0.1);
    m.insert("MOT_SPIN_MIN", 0.15);
    m.insert("MOT_SPIN_MAX", 0.95);
    m.insert("MOT_PWM_MIN", 1000.0);
    m.insert("MOT_PWM_MAX", 2000.0);
    m.insert("MOT_THST_EXPO", 0.65);
    m.insert("MOTOR_COUNT", 4.0);
    m.insert("COPTER_AUW", 0.0);
    m
}

fn canonical_param(name: &str) -> Option<&'static str> {
    PARAM_NAMES
        .iter()
        .copied()
        .find(|p| p.eq_ignore_ascii_case(name.trim()))
}

fn push_source(sources: &mut Vec<&'static str>, s: &'static str) {
    if !sources.contains(&s) {
        sources.push(s);
    }
}

fn number_value(v: &Value, what: &str) -> Result<f64, ToolError> {
    let x = match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| {
            ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.what_must_be_finite_number",
                "what" => what
            ))
        })?,
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_kin.thrust.what_cannot_be_empty_string",
                    "what" => what
                )));
            }
            t.parse::<f64>().map_err(|_| {
                ToolError::BadParams(i18n::tr!(
                    "be.lt_kin.thrust.what_not_valid_number",
                    "what" => what,
                    "value" => s
                ))
            })?
        }
        _ => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.what_must_be_number",
                "what" => what
            )));
        }
    };
    if !x.is_finite() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.thrust.what_must_be_finite_number",
            "what" => what
        )));
    }
    Ok(x)
}

fn bool_value(v: &Value, what: &str) -> Result<bool, ToolError> {
    v.as_bool().ok_or_else(|| {
        ToolError::BadParams(i18n::tr!(
            "be.lt_kin.thrust.what_must_be_boolean",
            "what" => what
        ))
    })
}

fn set_param_value(
    canon: &'static str,
    value: f64,
    map: &mut BTreeMap<&'static str, f64>,
    hover_input: &mut Option<f64>,
) {
    if canon == "MOT_THST_HOVER" {
        *hover_input = Some(value);
    } else {
        map.insert(canon, value);
    }
}

fn apply_log_params(
    log: &logparse::LogFile,
    map: &mut BTreeMap<&'static str, f64>,
    hover_input: &mut Option<f64>,
) -> usize {
    let mut n = 0usize;
    for (name, value) in &log.params {
        if !value.is_finite() {
            continue;
        }
        if let Some(canon) = canonical_param(name) {
            set_param_value(canon, *value, map, hover_input);
            n += 1;
        }
    }
    n
}

fn apply_params_obj(
    obj: &Map<String, Value>,
    map: &mut BTreeMap<&'static str, f64>,
    hover_input: &mut Option<f64>,
    warnings: &mut Vec<String>,
) -> Result<usize, ToolError> {
    let mut applied = 0usize;
    let mut unknown: Vec<String> = Vec::new();
    for (k, v) in obj {
        let Some(canon) = canonical_param(k) else {
            unknown.push(k.clone());
            continue;
        };
        if v.is_null() {
            if canon == "MOT_THST_HOVER" {
                continue;
            }
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.common.param_cannot_be_null",
                "key" => k
            )));
        }
        let x = number_value(v, &i18n::tr!("be.lt_kin.thrust.param_prefix", "key" => k))?;
        set_param_value(canon, x, map, hover_input);
        applied += 1;
    }
    if !unknown.is_empty() {
        warnings.push(i18n::tr!(
            "be.lt_kin.thrust.unknown_params_warning",
            "keys" => unknown.join(", ")
        ));
    }
    Ok(applied)
}

/// 解析 `.param` 文本（NAME,VALUE / NAME=VALUE / NAME VALUE）。返回应用的已知参数数。
fn parse_param_text(
    text: &str,
    map: &mut BTreeMap<&'static str, f64>,
    hover_input: &mut Option<f64>,
    warnings: &mut Vec<String>,
) -> Result<usize, ToolError> {
    let mut applied = 0usize;
    let mut unknown: Vec<String> = Vec::new();
    let mut unknown_count = 0usize;
    for (lineno, raw) in text.lines().enumerate() {
        let mut line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        if let Some(pos) = line.find('#') {
            line = line[..pos].trim();
            if line.is_empty() {
                continue;
            }
        }
        let Some((name, val_str)) = split_param_line(line) else {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.param_text_line_unparsable",
                "line_no" => lineno + 1,
                "line" => line
            )));
        };
        let Some(canon) = canonical_param(name) else {
            unknown_count += 1;
            if unknown.len() < 8 {
                unknown.push(name.to_string());
            }
            continue;
        };
        let x: f64 = val_str.trim().parse().map_err(|_| {
            ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.param_text_line_value_not_number",
                "line_no" => lineno + 1,
                "name" => name,
                "value" => val_str
            ))
        })?;
        if !x.is_finite() {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.param_text_line_value_not_finite",
                "line_no" => lineno + 1,
                "name" => name,
                "value" => val_str
            )));
        }
        set_param_value(canon, x, map, hover_input);
        applied += 1;
    }
    if unknown_count > 0 {
        let more = if unknown_count > unknown.len() {
            i18n::tr!(
                "be.lt_kin.thrust.unknown_param_more",
                "count" => unknown_count
            )
        } else {
            String::new()
        };
        warnings.push(i18n::tr!(
            "be.lt_kin.thrust.param_text_unknown_params_warning",
            "count" => unknown_count,
            "names" => unknown.join(", "),
            "more" => more
        ));
    }
    Ok(applied)
}

fn split_param_line(line: &str) -> Option<(&str, &str)> {
    if let Some(i) = line.find(',') {
        let (a, b) = line.split_at(i);
        let a = a.trim();
        let b = b[1..].trim();
        return (!a.is_empty() && !b.is_empty()).then_some((a, b));
    }
    if let Some(i) = line.find('=') {
        let (a, b) = line.split_at(i);
        let a = a.trim();
        let b = b[1..].trim();
        return (!a.is_empty() && !b.is_empty()).then_some((a, b));
    }
    let mut it = line.split_whitespace();
    let a = it.next()?;
    let b = it.next()?;
    if it.next().is_some() {
        return None;
    }
    Some((a, b))
}

impl Cfg {
    fn from_map(map: &BTreeMap<&'static str, f64>) -> Result<Self, ToolError> {
        let get = |k: &'static str| map.get(k).copied().unwrap_or(0.0);
        let cfg = Cfg {
            spin_arm: get("MOT_SPIN_ARM"),
            spin_min: get("MOT_SPIN_MIN"),
            spin_max: get("MOT_SPIN_MAX"),
            pwm_min: get("MOT_PWM_MIN"),
            pwm_max: get("MOT_PWM_MAX"),
            thst_expo: get("MOT_THST_EXPO"),
            auw: get("COPTER_AUW"),
            motor_count: get("MOTOR_COUNT"),
        };
        if !(0.0..=1.0).contains(&cfg.spin_arm) {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.param_must_be_in_unit_interval",
                "name" => "MOT_SPIN_ARM",
                "value" => cfg.spin_arm
            )));
        }
        if !(0.0..=1.0).contains(&cfg.spin_min) {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.param_must_be_in_unit_interval",
                "name" => "MOT_SPIN_MIN",
                "value" => cfg.spin_min
            )));
        }
        if !(0.0..=1.0).contains(&cfg.spin_max) {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.param_must_be_in_unit_interval",
                "name" => "MOT_SPIN_MAX",
                "value" => cfg.spin_max
            )));
        }
        if cfg.spin_arm > cfg.spin_min {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.spin_arm_exceeds_spin_min",
                "arm" => cfg.spin_arm,
                "min" => cfg.spin_min
            )));
        }
        if cfg.spin_min >= cfg.spin_max {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.spin_min_not_below_spin_max",
                "min" => cfg.spin_min,
                "max" => cfg.spin_max
            )));
        }
        if cfg.pwm_min < 0.0 {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.pwm_min_negative",
                "value" => cfg.pwm_min
            )));
        }
        if cfg.pwm_min >= cfg.pwm_max {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.pwm_min_not_below_pwm_max",
                "min" => cfg.pwm_min,
                "max" => cfg.pwm_max
            )));
        }
        if cfg.pwm_max > 10000.0 {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.pwm_max_out_of_range",
                "value" => cfg.pwm_max
            )));
        }
        if !(-1.0..=1.0).contains(&cfg.thst_expo) {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.thst_expo_out_of_range",
                "value" => cfg.thst_expo
            )));
        }
        if cfg.auw < 0.0 {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.auw_negative",
                "value" => cfg.auw
            )));
        }
        if cfg.motor_count.fract() != 0.0 || !(1.0..=64.0).contains(&cfg.motor_count) {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.motor_count_invalid",
                "value" => cfg.motor_count
            )));
        }
        Ok(cfg)
    }
}

// ---------------------------------------------------------------------------
// 推力表解析
// ---------------------------------------------------------------------------

fn parse_loose_optional(v: Option<&Value>, what: &str, stats: &mut TableStats) -> Option<f64> {
    let out = match v? {
        Value::Null => None,
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<f64>().ok().filter(|x| x.is_finite())
            }
        }
        _ => None,
    };
    if out.is_none() {
        let is_missing = matches!(v, Some(Value::Null) | None)
            || matches!(v, Some(Value::String(s)) if s.trim().is_empty());
        if !is_missing {
            let _ = what;
            stats.bad_optional += 1;
        }
    }
    out
}

fn get_field<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    obj.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn strict_cell(v: &Value, row: usize, field: &str) -> Result<f64, ToolError> {
    let x = match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| {
            ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.table_row_field_must_be_finite_number",
                "row" => row + 1,
                "field" => field
            ))
        })?,
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_kin.thrust.table_row_missing_field",
                    "row" => row + 1,
                    "field" => field
                )));
            }
            t.parse::<f64>().map_err(|_| {
                ToolError::BadParams(i18n::tr!(
                    "be.lt_kin.thrust.table_row_field_not_valid_number",
                    "row" => row + 1,
                    "field" => field,
                    "value" => s
                ))
            })?
        }
        _ => {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.table_row_field_must_be_number",
                "row" => row + 1,
                "field" => field
            )));
        }
    };
    if !x.is_finite() {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.thrust.table_row_field_must_be_finite_number",
            "row" => row + 1,
            "field" => field
        )));
    }
    Ok(x)
}

fn parse_table_array(arr: &[Value], stats: &mut TableStats) -> Result<Vec<Row>, ToolError> {
    let mut rows = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        match item {
            Value::Object(o) => {
                let pwm_v = get_field(o, "pwm");
                let thrust_v = get_field(o, "thrust");
                let pwm_missing = pwm_v.is_none_or(|v| v.is_null())
                    || matches!(pwm_v, Some(Value::String(s)) if s.trim().is_empty());
                let thrust_missing = thrust_v.is_none_or(|v| v.is_null())
                    || matches!(thrust_v, Some(Value::String(s)) if s.trim().is_empty());
                stats.rows_input += 1;
                if pwm_missing && thrust_missing {
                    stats.rows_skipped_empty += 1;
                    continue;
                }
                if pwm_missing {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_kin.thrust.table_row_missing_field",
                        "row" => i + 1,
                        "field" => "pwm"
                    )));
                }
                if thrust_missing {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_kin.thrust.table_row_missing_field",
                        "row" => i + 1,
                        "field" => "thrust"
                    )));
                }
                let pwm = strict_cell(pwm_v.expect("pwm checked"), i, "pwm")?;
                let thrust = strict_cell(thrust_v.expect("thrust checked"), i, "thrust")?;
                let voltage = parse_loose_optional(get_field(o, "voltage"), "voltage", stats);
                let current = parse_loose_optional(get_field(o, "current"), "current", stats);
                rows.push(Row {
                    pwm,
                    thrust,
                    voltage,
                    current,
                });
            }
            Value::Array(a) => {
                stats.rows_input += 1;
                let all_empty = a
                    .iter()
                    .all(|v| v.is_null() || matches!(v, Value::String(s) if s.trim().is_empty()));
                if all_empty {
                    stats.rows_skipped_empty += 1;
                    continue;
                }
                if a.len() < 2 {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_kin.thrust.table_row_needs_two_columns",
                        "row" => i + 1
                    )));
                }
                if a.len() > 4 {
                    return Err(ToolError::BadParams(i18n::tr!(
                        "be.lt_kin.thrust.table_row_max_four_columns",
                        "row" => i + 1
                    )));
                }
                let pwm = strict_cell(&a[0], i, "pwm")?;
                let thrust = strict_cell(&a[1], i, "thrust")?;
                let voltage = parse_loose_optional(a.get(2), "voltage", stats);
                let current = parse_loose_optional(a.get(3), "current", stats);
                rows.push(Row {
                    pwm,
                    thrust,
                    voltage,
                    current,
                });
            }
            _ => {
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_kin.thrust.table_row_must_be_object_or_array",
                    "row" => i + 1
                )));
            }
        }
    }
    Ok(rows)
}

fn parse_table_text(
    text: &str,
    stats: &mut TableStats,
    warnings: &mut Vec<String>,
) -> Result<Vec<Row>, ToolError> {
    let mut rows: Vec<Row> = Vec::new();
    let mut data_started = false;
    let mut bad_voltage = 0usize;
    let mut bad_current = 0usize;
    let mut bad_optional_total = 0usize;
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let fields: Vec<&str> = if line.contains('\t') {
            line.split('\t').map(str::trim).collect()
        } else if line.contains(',') {
            line.split(',').map(str::trim).collect()
        } else {
            line.split_whitespace().collect()
        };
        if fields.len() < 2 {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.table_text_row_needs_two_columns",
                "line_no" => lineno + 1,
                "line" => line
            )));
        }
        let pwm_s = fields[0];
        let thr_s = fields[1];
        if !data_started {
            let starts_alpha = |s: &str| {
                s.chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || !c.is_ascii())
            };
            if pwm_s.parse::<f64>().is_err() || thr_s.parse::<f64>().is_err() {
                if starts_alpha(pwm_s) || starts_alpha(thr_s) {
                    // 表头行（如 "pwm\tthrust\tvoltage\tcurrent"）。
                    continue;
                }
                return Err(ToolError::BadParams(i18n::tr!(
                    "be.lt_kin.thrust.table_text_row_unparsable",
                    "line_no" => lineno + 1,
                    "line" => line
                )));
            }
            data_started = true;
        }
        stats.rows_input += 1;
        if pwm_s.is_empty() && thr_s.is_empty() {
            stats.rows_skipped_empty += 1;
            continue;
        }
        if pwm_s.is_empty() {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.table_text_row_missing_pwm",
                "line_no" => lineno + 1,
                "line" => line
            )));
        }
        if thr_s.is_empty() {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.table_text_row_missing_thrust",
                "line_no" => lineno + 1,
                "line" => line
            )));
        }
        let pwm: f64 = pwm_s.parse().map_err(|_| {
            ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.table_text_row_pwm_invalid",
                "line_no" => lineno + 1,
                "value" => pwm_s
            ))
        })?;
        let thrust: f64 = thr_s.parse().map_err(|_| {
            ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.table_text_row_thrust_invalid",
                "line_no" => lineno + 1,
                "value" => thr_s
            ))
        })?;
        if !pwm.is_finite() || !thrust.is_finite() {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.table_text_row_values_must_be_finite",
                "line_no" => lineno + 1
            )));
        }
        let parse_opt_text = |s: Option<&&str>, bad: &mut usize| -> Option<f64> {
            let s = s?.trim();
            if s.is_empty() {
                return None;
            }
            match s.parse::<f64>() {
                Ok(x) if x.is_finite() => Some(x),
                _ => {
                    *bad += 1;
                    None
                }
            }
        };
        let voltage = parse_opt_text(fields.get(2), &mut bad_voltage);
        let current = parse_opt_text(fields.get(3), &mut bad_current);
        rows.push(Row {
            pwm,
            thrust,
            voltage,
            current,
        });
    }
    if bad_voltage > 0 {
        bad_optional_total += bad_voltage;
        warnings.push(i18n::tr!(
            "be.lt_kin.thrust.table_text_bad_voltage_rows",
            "count" => bad_voltage
        ));
    }
    if bad_current > 0 {
        bad_optional_total += bad_current;
        warnings.push(i18n::tr!(
            "be.lt_kin.thrust.table_text_bad_current_rows",
            "count" => bad_current
        ));
    }
    stats.bad_optional += bad_optional_total;
    Ok(rows)
}

fn normalize_rows(
    rows: Vec<Row>,
    stats: &mut TableStats,
    warnings: &mut Vec<String>,
) -> Result<Vec<Row>, ToolError> {
    let mut valid: Vec<Row> = Vec::with_capacity(rows.len());
    let mut zero_skipped = 0usize;
    for r in rows {
        if !r.pwm.is_finite() || !r.thrust.is_finite() {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.table_pwm_thrust_must_be_finite"
            )));
        }
        if r.pwm < 0.0 || r.thrust < 0.0 {
            return Err(ToolError::BadParams(i18n::tr!(
                "be.lt_kin.thrust.table_pwm_thrust_negative",
                "pwm" => r.pwm,
                "thrust" => r.thrust
            )));
        }
        if r.pwm == 0.0 || r.thrust == 0.0 {
            zero_skipped += 1;
            continue;
        }
        valid.push(r);
    }
    stats.rows_skipped_zero = zero_skipped;
    if zero_skipped > 0 {
        warnings.push(i18n::tr!(
            "be.lt_kin.thrust.zero_rows_ignored",
            "count" => zero_skipped
        ));
    }
    if valid.len() < 2 {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.thrust.table_needs_two_valid_rows",
            "count" => valid.len()
        )));
    }
    stats.reordered = !valid.windows(2).all(|w| w[0].pwm <= w[1].pwm);
    valid.sort_by(|a, b| {
        a.pwm
            .partial_cmp(&b.pwm)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if !valid.windows(2).any(|w| w[0].pwm != w[1].pwm) {
        return Err(ToolError::BadParams(i18n::tr!(
            "be.lt_kin.thrust.table_needs_distinct_pwm"
        )));
    }
    Ok(valid)
}

// ---------------------------------------------------------------------------
// 数值核心（与 ThrustExpo.js / Array_Math.js 逐式对应）
// ---------------------------------------------------------------------------

/// AP 推力曲线反函数：thrust(0..1) → throttle_ratio(0..1)，battery_scale=lift_max=1。
fn apply_thrust_curve(expo: f64, thrust: f64) -> f64 {
    let e = expo.clamp(-1.0, 1.0);
    let thrust = thrust.clamp(0.0, 1.0);
    if e == 0.0 {
        return thrust;
    }
    let disc = (1.0 - e) * (1.0 - e) + 4.0 * e * thrust;
    let ratio = (e - 1.0 + disc.sqrt()) / (2.0 * e);
    ratio.clamp(0.0, 1.0)
}

/// thrust_to_actuator + output_to_pwm（ThrustExpo.js 内嵌的 AP 线性化公式）。
fn thrust_to_pwm(thrust_in: f64, expo: f64, cfg: &Cfg) -> f64 {
    let t = thrust_in.clamp(0.0, 1.0);
    let actuator = cfg.spin_min + (cfg.spin_max - cfg.spin_min) * apply_thrust_curve(expo, t);
    cfg.pwm_min + (cfg.pwm_max - cfg.pwm_min) * actuator
}

/// 与 Array_Math.js `linear_interp(values, index, query_index)` 等价（含递增游标与重复 x 行为）：
/// `index` 通常升序；query ≤ index[0] 取 values[0]，≥ index[last] 取 values[last]，否则从上次游标起
/// 找第一个满足 `query < index[i+1]` 的区间做线性插值。queries 非递减时与 JS 完全同序；若出现回退，
/// 游标重置为 0（JS 不重置，仅乱序查询时不同；本工具所有调用均为非递减或单点）。
fn linear_interp(values: &[f64], index: &[f64], queries: &[f64]) -> Vec<f64> {
    let last = index.len() - 1;
    let mut out = Vec::with_capacity(queries.len());
    let mut interpolate_index = 0usize;
    let mut prev_q = f64::NEG_INFINITY;
    for &q in queries {
        if q < prev_q {
            interpolate_index = 0;
        }
        prev_q = q;
        if q <= index[0] {
            out.push(values[0]);
            continue;
        }
        if q >= index[last] {
            out.push(values[last]);
            continue;
        }
        let mut done = false;
        while interpolate_index < last {
            if q < index[interpolate_index + 1] {
                let ratio = (q - index[interpolate_index])
                    / (index[interpolate_index + 1] - index[interpolate_index]);
                out.push(
                    values[interpolate_index]
                        + (values[interpolate_index + 1] - values[interpolate_index]) * ratio,
                );
                done = true;
                break;
            }
            interpolate_index += 1;
        }
        // 理论上不会发生：q < index[last] 保证 while 内必然命中某个区间。兜底以防非单调 index 异常。
        if !done {
            out.push(values[last]);
        }
    }
    out
}

/// 对给定 expo 计算 1001 点线性化推力、1000 点梯度、梯度均值与总体标准差。
fn fit_for_expo(expo: f64, cfg: &Cfg, pwm: &[f64], thrust: &[f64], act: &[f64]) -> Fit {
    let pwm_q: Vec<f64> = act.iter().map(|&t| thrust_to_pwm(t, expo, cfg)).collect();
    let corrected = linear_interp(thrust, pwm, &pwm_q);
    let gradient = corrected
        .windows(2)
        .map(|w| (w[1] - w[0]) / ACTUATOR_STEP)
        .collect::<Vec<f64>>();
    let n = gradient.len() as f64;
    let mean = gradient.iter().sum::<f64>() / n;
    let var = gradient
        .iter()
        .map(|g| (g - mean) * (g - mean))
        .sum::<f64>()
        / n;
    Fit {
        expo,
        corrected,
        gradient,
        mean,
        std: var.sqrt(),
    }
}

/// 均匀抽稀索引（保留首尾、最多 max_points 个）。点数不超过上限时原样返回 0..n。
fn decimate_indices(n: usize, max_points: usize) -> Vec<usize> {
    if n <= max_points || max_points < 2 || n <= 2 {
        return (0..n).collect();
    }
    let mut out = Vec::with_capacity(max_points);
    let denom = (max_points - 1) as f64;
    let span = (n - 1) as f64;
    let mut last: Option<usize> = None;
    for i in 0..max_points {
        let idx = (i as f64 * span / denom).round() as usize;
        let idx = idx.min(n - 1);
        if last != Some(idx) {
            out.push(idx);
            last = Some(idx);
        }
    }
    out
}

fn series_from(indices: &[usize], f: impl Fn(usize) -> f64, nonfinite: &mut usize) -> Vec<Value> {
    indices
        .iter()
        .map(|&i| {
            let v = f(i);
            if v.is_finite() {
                json!(v)
            } else {
                *nonfinite += 1;
                Value::Null
            }
        })
        .collect()
}

/// 复刻 Param_Helpers.js `param_to_string`：f32 往返 + 7/8/9 位有效数字，返回最短十进制。
/// 仅覆盖本工具的值域（约 0..10000 与 -1..1，且最小非零值 ≥ 1e-4），此时 JS `Number.toString`
/// 与 Rust `f64::to_string` 的最短往返表示一致。
fn param_to_string(value: f64) -> Result<String, ToolError> {
    let f = value as f32;
    if !f.is_finite() {
        return Err(ToolError::Internal(i18n::tr!(
            "be.lt_kin.thrust.cannot_write_nonfinite_value",
            "value" => value
        )));
    }
    if f == 0.0 {
        return Ok("0".into());
    }
    let abs = (f as f64).abs();
    for figures in [7usize, 8, 9] {
        let exp = abs.log10().floor() as i32;
        let decimals = (figures as i32 - 1 - exp).max(0) as usize;
        let s = format!("{:.*}", decimals, f as f64);
        if let Ok(n) = s.parse::<f64>() {
            if (n as f32) == f {
                return Ok(js_number_to_string(n));
            }
        }
    }
    Err(ToolError::Internal(i18n::tr!(
        "be.lt_kin.thrust.cannot_format_param_value",
        "value" => value
    )))
}

fn js_number_to_string(n: f64) -> String {
    if n == 0.0 {
        return "0".into();
    }
    format!("{n}")
}

// ---------------------------------------------------------------------------
// 单元测试（合成数据/公式/校验；真实 WebTools 黄金对照见 tests/thrust_expo_golden.rs）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn run_params(params: Value) -> Result<Value, ToolError> {
        let cancel = AtomicBool::new(false);
        let mut prog = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut prog);
        run(None, &params, &mut ctl)
    }

    fn run_log(log: &logparse::LogFile, params: Value) -> Result<Value, ToolError> {
        let cancel = AtomicBool::new(false);
        let mut prog = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut prog);
        run(Some(log), &params, &mut ctl)
    }

    /// 合成台架表：thrust = 2*(pwm 线性) 的幂曲线；覆盖 1000..2000，每 50 一点。
    fn synth_table() -> Vec<Value> {
        (0..=20)
            .map(|i| {
                let pwm = 1000.0 + 50.0 * i as f64;
                let t = (pwm - 1000.0) / 1000.0;
                let thrust = 0.05 + 2.5 * t.powf(1.5) + 0.02 * (i % 3) as f64;
                json!({"pwm": pwm, "thrust": thrust, "voltage": 21.7, "current": 0.1 * i as f64})
            })
            .collect()
    }

    fn base_params() -> Value {
        json!({"auw": 2.0, "motor_count": 4, "table": synth_table()})
    }

    fn assert_no_nonfinite(v: &Value, path: &str) {
        match v {
            Value::Number(n) => {
                assert!(
                    n.as_f64().is_some_and(f64::is_finite),
                    "non-finite number @{path}"
                )
            }
            Value::Array(a) => {
                for (i, x) in a.iter().enumerate() {
                    assert_no_nonfinite(x, &format!("{path}[{i}]"));
                }
            }
            Value::Object(o) => {
                for (k, x) in o {
                    assert_no_nonfinite(x, &format!("{path}.{k}"));
                }
            }
            _ => {}
        }
    }

    #[test]
    fn param_to_string_matches_webtools_f32_roundtrip() {
        let cases: &[(f64, &str)] = &[
            (0.1, "0.1"),
            (0.15, "0.15"),
            (0.95, "0.95"),
            (1000.0, "1000"),
            (2000.0, "2000"),
            (0.38500000000000106, "0.385"),
            (0.19000000000000092, "0.19"),
            (0.27000000000000096, "0.27"),
            (0.2019, "0.2019"),
            (0.2955, "0.2955"),
            (0.7, "0.7"),
            (-1.0, "-1"),
            (0.0, "0"),
            (1050.0, "1050"),
            (1980.0, "1980"),
            (0.6650000000000013, "0.665"),
        ];
        for (v, want) in cases {
            assert_eq!(param_to_string(*v).unwrap(), *want, "value {v}");
        }
    }

    #[test]
    fn linear_interp_matches_js_semantics() {
        let values = [10.0, 20.0, 30.0];
        let index = [0.0, 10.0, 20.0];
        let q = [-5.0, 0.0, 5.0, 10.0, 15.0, 20.0, 25.0];
        let got = linear_interp(&values, &index, &q);
        assert_eq!(got, vec![10.0, 10.0, 15.0, 20.0, 25.0, 30.0, 30.0]);
        // 重复 x：取最后一个重复点之后的区间（与 JS 循环一致）。
        let values = [1.0, 2.0, 3.0, 4.0];
        let index = [0.0, 10.0, 10.0, 20.0];
        let got = linear_interp(&values, &index, &[10.0, 15.0]);
        assert_eq!(got, vec![3.0, 3.5]);
    }

    #[test]
    fn thrust_curve_known_values_and_monotonicity() {
        // expo=0 为线性直通。
        assert_eq!(apply_thrust_curve(0.0, 0.37), 0.37);
        // expo=1：ratio = sqrt(thrust)；expo=-1：ratio = 1 - sqrt(1-thrust)。
        assert!((apply_thrust_curve(1.0, 0.25) - 0.5).abs() < 1e-15);
        assert!((apply_thrust_curve(-1.0, 0.5) - (1.0 - 0.5f64.sqrt())).abs() < 1e-15);
        let mut prev = -1.0;
        for i in 0..=100 {
            let t = i as f64 / 100.0;
            for e in [-1.0, -0.5, 0.0, 0.385, 0.65, 1.0] {
                let r = apply_thrust_curve(e, t);
                assert!(
                    (0.0..=1.0).contains(&r),
                    "ratio out of range e={e} t={t} r={r}"
                );
                if e == 0.65 {
                    assert!(r + 1e-12 >= prev, "not monotonic at t={t}");
                    prev = r;
                }
            }
        }
        // 越界 thrust 夹紧。
        assert_eq!(apply_thrust_curve(0.65, 2.0), apply_thrust_curve(0.65, 1.0));
        assert_eq!(apply_thrust_curve(0.65, -1.0), 0.0);
    }

    #[test]
    fn grid_and_optimization_shape() {
        let p = base_params();
        let out = run_params(p).unwrap();
        assert_eq!(out["schema"], 1);
        assert_eq!(out["kind"], "thrust_expo");
        assert_eq!(out["inputs"]["options"]["grid_points"], 1001);
        assert_eq!(out["fit"]["gradient_points"], 1000);
        assert_eq!(
            out["curves"]["throttle_pct"].as_array().unwrap().len(),
            1001
        );
        assert_eq!(
            out["curves"]["measured_thrust"].as_array().unwrap().len(),
            1001
        );
        assert_eq!(
            out["curves"]["linearized_thrust"].as_array().unwrap().len(),
            1001
        );
        assert_eq!(out["curves"]["gradient"].as_array().unwrap().len(), 1000);
        assert_eq!(out["fit"]["optimized"], true);
        assert_eq!(out["fit"]["tested_expos"], 400);
        let x = out["curves"]["throttle_pct"].as_array().unwrap();
        assert_eq!(x[0], 0.0);
        assert!((x[1000].as_f64().unwrap() - 100.0).abs() < 1e-9);
        let gx = out["curves"]["gradient_pct"].as_array().unwrap();
        assert!((gx[0].as_f64().unwrap() - 0.05).abs() < 1e-12);
        assert!((gx[999].as_f64().unwrap() - 99.95).abs() < 1e-9);
        let expo = out["fit"]["expo"].as_f64().unwrap();
        assert!((-1.0..=1.0).contains(&expo));
        assert!(out["fit"]["std_deviation"].as_f64().unwrap() > 0.0);
        assert_no_nonfinite(&out, "out");
    }

    #[test]
    fn fixed_expo_modes_are_order_independent() {
        let mut p = base_params();
        p["expo"] = json!(0.65);
        let fixed = run_params(p.clone()).unwrap();
        assert_eq!(fixed["fit"]["optimized"], false);
        assert_eq!(fixed["fit"]["tested_expos"], 1);
        assert_eq!(fixed["fit"]["expo"], 0.65);
        assert_eq!(fixed["inputs"]["fixed_expo"], 0.65);
        assert_eq!(fixed["inputs"]["optimize"], false);
        // optimize:false + MOT_THST_EXPO 当前值 → 同一固定结果。
        let mut q = base_params();
        q["optimize"] = json!(false);
        q["params"] = json!({"MOT_THST_EXPO": 0.65});
        let fixed2 = run_params(q).unwrap();
        assert_eq!(fixed2["fit"]["expo"], 0.65);
        // optimize:true（默认）忽略 MOT_THST_EXPO 当前值，只做初始回显。
        let mut r = base_params();
        r["params"] = json!({"MOT_THST_EXPO": 0.2});
        let opt = run_params(r).unwrap();
        assert_eq!(opt["fit"]["optimized"], true);
        assert_eq!(opt["inputs"]["params"]["MOT_THST_EXPO"], 0.2);
        let plain = run_params(base_params()).unwrap();
        assert_eq!(opt["fit"]["expo"], plain["fit"]["expo"]);
        // expo 与 optimize:true 同时给出：expo 优先并告警。
        let mut s = base_params();
        s["expo"] = json!(0.4);
        s["optimize"] = json!(true);
        let w = run_params(s).unwrap();
        assert_eq!(w["fit"]["expo"], 0.4);
        assert!(
            w["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|x| x.as_str().unwrap().contains("optimize:true"))
        );
        // fixed_expo 别名与 expo 一致；不一致时报 BadParams。
        let mut t = base_params();
        t["fixed_expo"] = json!(0.55);
        assert_eq!(run_params(t).unwrap()["fit"]["expo"], 0.55);
        let mut u = base_params();
        u["expo"] = json!(0.55);
        u["fixed_expo"] = json!(0.45);
        let e = run_params(u).unwrap_err();
        assert_eq!(e.code(), "bad_params");
    }

    #[test]
    fn table_forms_are_equivalent() {
        let table = synth_table();
        let mut tsv = String::from("pwm\tthrust\tvoltage\tcurrent\n");
        for r in &table {
            tsv.push_str(&format!(
                "{}\t{}\t{}\t{}\n",
                r["pwm"], r["thrust"], r["voltage"], r["current"]
            ));
        }
        let mut csv = String::from("pwm,thrust\n");
        for r in &table {
            csv.push_str(&format!("{},{}\n", r["pwm"], r["thrust"]));
        }
        let mut ws = String::new();
        for r in &table {
            ws.push_str(&format!("{} {}\n", r["pwm"], r["thrust"]));
        }
        let a = run_params(json!({"auw": 2.0, "table": table})).unwrap();
        let b = run_params(json!({"auw": 2.0, "table_text": tsv})).unwrap();
        let c = run_params(json!({"auw": 2.0, "table_text": csv})).unwrap();
        let d = run_params(json!({"auw": 2.0, "table_text": ws})).unwrap();
        for other in [&b, &c, &d] {
            assert_eq!(a["fit"], other["fit"]);
            assert_eq!(a["curves"], other["curves"]);
            assert_eq!(a["export"], other["export"]);
            assert_eq!(a["suggested"], other["suggested"]);
        }
        // 数组行形式 [pwm, thrust, voltage, current]。
        let arr: Vec<Value> = table
            .iter()
            .map(|r| json!([r["pwm"], r["thrust"], r["voltage"], r["current"]]))
            .collect();
        let e = run_params(json!({"auw": 2.0, "table": arr})).unwrap();
        assert_eq!(a["fit"], e["fit"]);
        assert_eq!(a["measured"], e["measured"]);
    }

    #[test]
    fn table_cleaning_sorting_and_zero_rows() {
        let mut rows = synth_table();
        // 打乱顺序 + 插入空行和零值行。
        rows.reverse();
        rows.insert(
            3,
            json!({"pwm": "", "thrust": "", "voltage": "", "current": ""}),
        );
        rows.insert(7, json!({"pwm": 0, "thrust": 0.1}));
        rows.insert(9, json!({"pwm": 1500, "thrust": 0}));
        let out = i18n::with_locale(i18n::Locale::En, || {
            run_params(json!({"auw": 2.0, "table": rows}))
        })
        .unwrap();
        assert_eq!(out["inputs"]["table"]["rows_valid"], 21);
        assert_eq!(out["inputs"]["table"]["rows_skipped_empty"], 1);
        assert_eq!(out["inputs"]["table"]["rows_skipped_zero"], 2);
        assert_eq!(out["inputs"]["table"]["reordered"], true);
        let ws = out["warnings"].as_array().unwrap();
        assert!(
            ws.iter()
                .any(|w| w.as_str().unwrap().contains("stably sorted"))
        );
        assert!(
            ws.iter()
                .any(|w| w.as_str().unwrap().contains("Ignored 2 rows"))
        );
        let sorted = run_params(json!({"auw": 2.0, "table": synth_table()})).unwrap();
        assert_eq!(out["fit"], sorted["fit"]);
        assert_eq!(out["curves"], sorted["curves"]);
        assert_eq!(out["measured"]["pwm"], sorted["measured"]["pwm"]);
        // 重复 PWM 保留（稳定排序），不 panic/NaN。
        let dup = json!({"auw": 0.0, "table": [{"pwm": 1000, "thrust": 0.1}, {"pwm": 1500, "thrust": 0.5}, {"pwm": 1500, "thrust": 0.8}, {"pwm": 2000, "thrust": 2.0}]});
        let d = run_params(dup).unwrap();
        assert_eq!(d["inputs"]["table"]["rows_valid"], 4);
        assert_no_nonfinite(&d, "dup");
    }

    #[test]
    fn param_layers_param_text_and_log_params() {
        let mut lf = logparse::LogFile::default();
        lf.kind = logparse::FileKind::DataFlash;
        lf.params = vec![
            ("MOT_PWM_MIN".into(), 1050.0),
            ("MOT_PWM_MAX".into(), 1950.0),
            ("MOT_SPIN_ARM".into(), 0.12),
            ("MOT_SPIN_MIN".into(), 0.14),
            ("MOT_THST_EXPO".into(), 0.5),
            ("MOTOR_COUNT".into(), 6.0),
            ("COPTER_AUW".into(), 3.0),
            ("BATT_CAPACITY".into(), 5000.0),
        ];
        let table_text = "1000,0.05\n1200,0.3\n1400,0.8\n1600,1.5\n1800,2.4\n2000,3.5";
        // 仅日志参数：应读出 7 个 MOT_*。
        let a = run_log(&lf, json!({"table_text": table_text})).unwrap();
        assert_eq!(a["inputs"]["from_log"], true);
        assert_eq!(a["inputs"]["params"]["MOT_PWM_MIN"], 1050.0);
        assert_eq!(a["inputs"]["params"]["MOTOR_COUNT"], 6.0);
        assert_eq!(a["inputs"]["params"]["COPTER_AUW"], 3.0);
        assert_eq!(a["hover"]["required_thrust"], 0.5);
        assert!(
            a["inputs"]["sources"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s == "log_params")
        );
        // param_text 覆盖日志；params 对象再覆盖；顶层平铺再覆盖；auw/motor_count 最后覆盖。
        let b = run_log(
            &lf,
            json!({
                "table_text": table_text,
                "param_text": "MOT_SPIN_ARM,0.11\nMOT_SPIN_MIN,0.16\nMOT_PWM_MIN,1100\n# comment\nUNKNOWN_X,42\nCOPTER_AUW,2.0",
                "params": {"MOT_PWM_MAX": 1900, "BOGUS": 1},
                "MOT_SPIN_MAX": 0.9,
                "motor_count": 4,
                "auw": 2.4,
            }),
        )
        .unwrap();
        let p = &b["inputs"]["params"];
        assert_eq!(p["MOT_SPIN_ARM"], 0.11);
        assert_eq!(p["MOT_SPIN_MIN"], 0.16);
        assert_eq!(p["MOT_SPIN_MAX"], 0.9);
        assert_eq!(p["MOT_PWM_MIN"], 1100.0);
        assert_eq!(p["MOT_PWM_MAX"], 1900.0);
        assert_eq!(p["MOTOR_COUNT"], 4.0);
        assert_eq!(p["COPTER_AUW"], 2.4);
        assert_eq!(p["MOT_THST_EXPO"], 0.5);
        assert_eq!(b["hover"]["required_thrust"], 0.6);
        let sources: Vec<&str> = b["inputs"]["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect();
        assert_eq!(
            sources,
            vec![
                "defaults",
                "log_params",
                "param_text",
                "params",
                "flat_params",
                "auw",
                "motor_count"
            ]
        );
        let ws: Vec<&str> = b["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect();
        assert!(ws.iter().any(|w| w.contains("UNKNOWN_X")));
        assert!(ws.iter().any(|w| w.contains("BOGUS")));
        // use_log_params:false 时不读日志。
        let c = run_log(
            &lf,
            json!({"table_text": table_text, "use_log_params": false}),
        )
        .unwrap();
        assert_eq!(c["inputs"]["from_log"], false);
        assert_eq!(c["inputs"]["params"]["MOT_PWM_MIN"], 1000.0);
        assert_eq!(c["inputs"]["params"]["COPTER_AUW"], 0.0);
        assert_eq!(c["hover"], Value::Null);
        assert_eq!(c["suggested"]["MOT_THST_HOVER"], Value::Null);
        assert!(
            !c["export"]["param_text"]
                .as_str()
                .unwrap()
                .contains("MOT_THST_HOVER")
        );
    }

    #[test]
    fn hover_estimate_rounding_and_range() {
        let out = run_params(base_params()).unwrap();
        let h = &out["hover"];
        let hov = h["hover_thrust"].as_f64().unwrap();
        assert!((0.0..=1.0).contains(&hov));
        // 4 位小数。
        assert!(((hov * 10000.0).round() - hov * 10000.0).abs() < 1e-9);
        assert_eq!(out["suggested"]["MOT_THST_HOVER"].as_f64().unwrap(), hov);
        assert_eq!(h["in_range"], true);
        // 悬停点坐标与曲线一致：在 hover.point 处插值应得到 required_thrust。
        assert_eq!(out["curves"]["hover_point"]["thrust"], h["required_thrust"]);
        assert_eq!(
            out["curves"]["hover_point"]["throttle_pct"],
            h["throttle_pct"]
        );
        // AUW 极大 → 超出曲线端点（last actuator_pct = 100.00000000000007 > 100）：同 WebTools 不给估计。
        let mut big = base_params();
        big["auw"] = json!(400.0);
        let b = i18n::with_locale(i18n::Locale::En, || run_params(big)).unwrap();
        assert_eq!(b["hover"], Value::Null);
        assert_eq!(b["suggested"]["MOT_THST_HOVER"], Value::Null);
        assert!(
            !b["export"]["param_text"]
                .as_str()
                .unwrap()
                .contains("MOT_THST_HOVER")
        );
        assert!(b["warnings"].as_array().unwrap().iter().any(|w| {
            w.as_str()
                .unwrap()
                .contains("cannot yield a hover throttle")
        }));
        // AUW=0 → 不估计、不导出 hover。
        let mut none = base_params();
        none["auw"] = json!(0.0);
        let n = run_params(none).unwrap();
        assert_eq!(n["hover"], Value::Null);
        assert_eq!(n["suggested"]["MOT_THST_HOVER"], Value::Null);
        assert!(
            !n["export"]["param_text"]
                .as_str()
                .unwrap()
                .contains("MOT_THST_HOVER")
        );
        assert_eq!(n["export"]["params"].as_array().unwrap().len(), 6);
        // AUW 极小 → 所需推力低于曲线最小推力：反插值取端点 actuator_pct[0]=0 → hover=0、in_range=false
        // （与 WebTools 一致：hoverThrottle=0 通过 0..100 检查，会写出 MOT_THST_HOVER,0）。
        let mut tiny = base_params();
        tiny["auw"] = json!(0.001);
        let t = i18n::with_locale(i18n::Locale::En, || run_params(tiny)).unwrap();
        assert_eq!(t["hover"]["in_range"], false);
        assert_eq!(t["hover"]["throttle_pct"], 0.0);
        assert_eq!(t["hover"]["hover_thrust"], 0.0);
        assert_eq!(t["suggested"]["MOT_THST_HOVER"], 0.0);
        assert!(
            t["export"]["param_text"]
                .as_str()
                .unwrap()
                .contains("MOT_THST_HOVER,0")
        );
        assert!(t["warnings"].as_array().unwrap().iter().any(|w| {
            w.as_str()
                .unwrap()
                .contains("outside the linearization curve endpoint range")
        }));
    }

    #[test]
    fn export_param_text_is_well_formed() {
        let out = run_params(base_params()).unwrap();
        let text = out["export"]["param_text"].as_str().unwrap();
        let lines: Vec<&str> = text.split('\n').collect();
        let names: Vec<&str> = lines.iter().map(|l| l.split(',').next().unwrap()).collect();
        assert_eq!(
            names,
            vec![
                "MOT_SPIN_ARM",
                "MOT_SPIN_MIN",
                "MOT_SPIN_MAX",
                "MOT_PWM_MIN",
                "MOT_PWM_MAX",
                "MOT_THST_EXPO",
                "MOT_THST_HOVER"
            ]
        );
        for l in &lines {
            let (n, v) = l.split_once(',').unwrap();
            assert!(v.parse::<f64>().is_ok(), "{n},{v}");
        }
        assert_eq!(out["export"]["param_file_name"], "ThrustExpo.param");
        // 值与 suggested 一致。
        for p in out["export"]["params"].as_array().unwrap() {
            let name = p["name"].as_str().unwrap();
            assert_eq!(out["suggested"][name], p["value"]);
        }
        // 参数取值与输入一致。
        assert_eq!(out["suggested"]["MOT_SPIN_ARM"], 0.1);
        assert_eq!(out["suggested"]["MOT_PWM_MIN"], 1000.0);
    }

    #[test]
    fn decimation_respects_max_points() {
        let mut p = base_params();
        p["max_points"] = json!(50);
        let out = run_params(p).unwrap();
        let c = &out["curves"];
        assert_eq!(c["decimated"], true);
        for key in [
            "throttle_pct",
            "measured_thrust",
            "linearized_thrust",
            "gradient_pct",
            "gradient",
        ] {
            let a = c[key].as_array().unwrap();
            assert!(a.len() <= 50 && a.len() >= 2, "{key} len {}", a.len());
            assert!(a.iter().all(|v| v.is_number()));
        }
        // 保留首尾。
        let tp = c["throttle_pct"].as_array().unwrap();
        assert_eq!(tp[0], 0.0);
        assert!((tp[tp.len() - 1].as_f64().unwrap() - 100.0).abs() < 1e-9);
        // 抽稀不影响拟合结果。
        let full = run_params(base_params()).unwrap();
        assert_eq!(out["fit"], full["fit"]);
        // 默认不抽稀。
        assert_eq!(full["curves"]["decimated"], false);
    }

    #[test]
    fn validation_errors_are_bad_params() {
        let table = synth_table();
        let bad = |p: Value| {
            let e = run_params(p).unwrap_err();
            assert_eq!(e.code(), "bad_params", "{e}");
            e.to_string()
        };
        // 非对象 params。
        assert_eq!(
            run_params(json!([1, 2, 3])).unwrap_err().code(),
            "bad_params"
        );
        // 缺表 / 空表 / 单点 / 同 PWM。
        bad(json!({}));
        bad(json!({"table": []}));
        bad(json!({"table": [{"pwm": 1000, "thrust": 1.0}]}));
        bad(json!({"table": [{"pwm": 1000, "thrust": 1.0}, {"pwm": 1000, "thrust": 2.0}]}));
        bad(json!({"table": [{"pwm": 1000, "thrust": 0.0}, {"pwm": 1000, "thrust": 0.0}]}));
        // table 与 table_text 同时给。
        bad(json!({"table": table, "table_text": "1000,0.1\n2000,1"}));
        // 缺一列 / 非数字 / 负数。
        bad(json!({"table": [{"pwm": "", "thrust": 1.0}]}));
        bad(json!({"table": [{"pwm": 1000, "thrust": "abc"}, {"pwm": 2000, "thrust": 1.0}]}));
        bad(json!({"table": [{"pwm": 1000, "thrust": -0.1}, {"pwm": 2000, "thrust": 1.0}]}));
        bad(json!({"table": [{"pwm": -1000, "thrust": 0.1}, {"pwm": 2000, "thrust": 1.0}]}));
        bad(json!({"table": [{"pwm": 1000, "thrust": 1.0}, 5]}));
        // table_text 错误。
        bad(json!({"table_text": "pwm,thrust\n1000,0.1\n2000"}));
        bad(json!({"table_text": "pwm,thrust\n1000,0.1\nfoo,bar"}));
        bad(json!({"table_text": ""}));
        // 未知顶层键。
        let msg = bad(json!({"table": table, "tabel": 1}));
        assert!(msg.contains("tabel"));
        // 参数范围/关系。
        bad(json!({"table": table, "MOT_PWM_MIN": 2000, "MOT_PWM_MAX": 1000}));
        bad(json!({"table": table, "MOT_PWM_MAX": 20000}));
        bad(json!({"table": table, "MOT_SPIN_ARM": 0.3, "MOT_SPIN_MIN": 0.2}));
        bad(json!({"table": table, "MOT_SPIN_MIN": 0.96, "MOT_SPIN_MAX": 0.95}));
        bad(json!({"table": table, "MOT_SPIN_MAX": 1.2}));
        bad(json!({"table": table, "expo": 1.5}));
        bad(json!({"table": table, "MOT_THST_EXPO": -1.5}));
        bad(json!({"table": table, "COPTER_AUW": -1}));
        bad(json!({"table": table, "MOTOR_COUNT": 0}));
        bad(json!({"table": table, "MOTOR_COUNT": 4.5}));
        bad(json!({"table": table, "max_points": 1}));
        bad(json!({"table": table, "max_points": 5000}));
        bad(json!({"table": table, "optimize": "yes"}));
        bad(json!({"table": table, "params": 5}));
        bad(json!({"table": table, "param_text": "MOT_PWM_MIN,abc"}));
        bad(json!({"table": table, "param_text": "MOT_PWM_MIN"}));
        // 非法值不会产生 panic/NaN JSON。
        bad(json!({"table": [{"pwm": 1000, "thrust": "NaN"}, {"pwm": 2000, "thrust": 1.0}]}));
        bad(json!({"table": [{"pwm": 1000, "thrust": "Infinity"}, {"pwm": 2000, "thrust": 1.0}]}));
    }

    #[test]
    fn warnings_for_partial_coverage_and_ignored_params() {
        // 只用表中间一段 → 覆盖告警。
        let rows: Vec<Value> = synth_table()
            .into_iter()
            .filter(|r| {
                r["pwm"].as_f64().unwrap() >= 1200.0 && r["pwm"].as_f64().unwrap() <= 1800.0
            })
            .collect();
        let out =
            i18n::with_locale(i18n::Locale::En, || run_params(json!({"table": rows}))).unwrap();
        let ws: Vec<&str> = out["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect();
        assert!(ws.iter().any(|w| w.contains("does not cover")), "{ws:?}");
        assert_eq!(out["hover"], Value::Null);
        // 非数字 voltage/current 被忽略且告警，不影响拟合。
        let mut t = base_params();
        t["table"][0]["voltage"] = json!("N/A");
        t["table"][1]["current"] = json!(null);
        let o = run_params(t).unwrap();
        assert!(
            o["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("voltage/current"))
        );
        assert_eq!(o["measured"]["voltage"][0], Value::Null);
        assert_eq!(o["measured"]["current"][1], Value::Null);
        // 未知 params 键告警。
        let mut u = base_params();
        u["params"] = json!({"MOT_PWM_MIN": 1000, "NOPE": 3});
        let ou = run_params(u).unwrap();
        assert!(
            ou["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("NOPE"))
        );
    }

    #[test]
    fn cancellation_is_observed() {
        let cancel = AtomicBool::new(true);
        let mut prog = |_: &str, _: f32| {};
        let mut ctl = Ctl::new(&cancel, &mut prog);
        let err = run(None, &base_params(), &mut ctl).unwrap_err();
        assert_eq!(err.code(), "cancelled");
        // 进度回调至少报告过。
        let cancel = AtomicBool::new(false);
        let seen: std::rc::Rc<std::cell::RefCell<Vec<(String, f32)>>> =
            std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen2 = seen.clone();
        let mut prog = move |s: &str, p: f32| seen2.borrow_mut().push((s.to_string(), p));
        let mut ctl = Ctl::new(&cancel, &mut prog);
        let v = run(None, &base_params(), &mut ctl).unwrap();
        assert_eq!(v["schema"], 1);
        assert!(!seen.borrow().is_empty());
        assert!(seen.borrow().iter().all(|(_, p)| (0.0..=100.0).contains(p)));
    }

    #[test]
    fn messages_follow_locale() {
        let missing_table_en = i18n::with_locale(i18n::Locale::En, || {
            run_params(json!({})).unwrap_err().to_string()
        });
        assert!(
            missing_table_en.contains("Missing thrust test table"),
            "{missing_table_en}"
        );
        assert!(
            !missing_table_en
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "{missing_table_en}"
        );
        let missing_table_zh = i18n::with_locale(i18n::Locale::ZhCn, || {
            run_params(json!({})).unwrap_err().to_string()
        });
        let missing_table_expected = i18n::translate_for(
            i18n::Locale::ZhCn,
            "be.lt_kin.thrust.missing_thrust_table",
            &[],
        );
        assert!(
            missing_table_zh.contains(&missing_table_expected),
            "{missing_table_zh}"
        );

        // 占位符在英文/中文下都按参数展开。
        let bad_expo = json!({"table": synth_table(), "expo": 1.5});
        let expo_en = i18n::with_locale(i18n::Locale::En, || {
            run_params(bad_expo.clone()).unwrap_err().to_string()
        });
        assert!(
            expo_en.contains("expo must be in [-1, 1] (currently 1.5)"),
            "{expo_en}"
        );
        let expo_zh = i18n::with_locale(i18n::Locale::ZhCn, || {
            run_params(bad_expo.clone()).unwrap_err().to_string()
        });
        let expo_expected = i18n::translate_for(
            i18n::Locale::ZhCn,
            "be.lt_kin.thrust.expo_out_of_range",
            &[("value", "1.5".to_string())],
        );
        assert!(expo_zh.contains(&expo_expected), "{expo_zh}");

        // 含占位符的 warning 在英文下同样展开。
        let warn_params =
            json!({"auw": 2.0, "table": synth_table(), "expo": 0.4, "optimize": true});
        let warn_en = i18n::with_locale(i18n::Locale::En, || {
            run_params(warn_params.clone()).unwrap()["warnings"].to_string()
        });
        assert!(warn_en.contains("expo takes precedence"), "{warn_en}");
        assert!(
            !warn_en
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "{warn_en}"
        );
    }
}
