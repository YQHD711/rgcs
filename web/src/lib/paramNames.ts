/**
 * 参数名表：按（面板用途, 固件）给出参数名。
 *
 * ## 为什么要有这个文件
 *
 * 面板以前把 ArduPilot 的参数名写死在各自组件里（ATC_RAT_RLL_P / SERVOn_FUNCTION /
 * FENCE_ENABLE …）。接 PX4 时这些名字一个都不存在，于是每个面板都在 PX4 时整块显示
 * 「ArduPilot 专用」。现在把「哪个用途在 PX4 上用哪些参数名」集中到这里：
 *
 *   * 面板只引用这里的常量，不再自己拼参数名；
 *   * PX4 的每一个名字都**必须**出现在 data/px4-params-1.18.txt 里
 *     （那是从真机 PX4 1.18.0-rc 导出的 1200 个参数名）；
 *   * 这条约束由 scripts/check-px4-params.mjs 自动检查 —— 谁凭记忆写一个
 *     不存在的参数名，测试立刻红。
 *
 * ## 约定（单测依赖它，改之前先看测试）
 *
 * PX4 参数名只允许出现在下面三种位置，测试就是按这三种位置收集名字的：
 *
 *   1. PanelParam 的 name 字段；
 *   2. Px4OutputChannel 的 fn / min / max / dis / cent 字段；
 *   3. 纯字符串数组的元素，或**单个字符串导出**（例如 PX4_FENCE_HOR）；
 *   4. { param, text } 形式的轴表（PX4_RC_AXES）的 param 字段。
 *
 * 换句话说：**不要在 label / hint / 注释里写参数名当"示例"**，测试不检查那些位置，
 * 写错了没人发现，反而会让人以为它存在。
 *
 * ## ArduPilot 那一份
 *
 * 面板里 ArduPilot 的参数名仍然留在各自组件中（那是原来验证过的代码，不动它）。
 * 这里只登记每个用途的**代表性 ArduPilot 名** ARDU_REPRESENTATIVE，
 * 用途有两个：说明「这个用途在两边分别长什么样」，以及让单测检查
 * 「ArduPilot 的名字没有混进 PX4 表」。
 */

/**
 * 文案本地化（i18n）：本文件只放中文源表；英文界面用文件末尾的 localize* 纯函数，
 * 文案在 en / zh-CN 主词典的 full.full-paramnames.* 下。原始导出保持原样。
 */
import { hasMessage, translate, type UiLocale } from './i18n/translate.ts';

/** 面板用途的稳定 key（不要用显示名做逻辑） */
export type PanelUse =
  | 'pidRate'
  | 'pidAngle'
  | 'pidPos'
  | 'pidLimit'
  | 'battery'
  | 'failsafe'
  | 'fence'
  | 'rcMap'
  | 'rcCalib'
  | 'actuator'
  | 'preflight'
  | 'wizard'
  | 'calib'
  | 'ekf'
  | 'airspeed';

/** 一条「参数名 + 面板上的说法」 */
export interface PanelParam {
  /** 参数名（固件原名，绝不用显示名做逻辑） */
  name: string;
  /** 面板上的短标签 */
  label: string;
  /** 一句话说明（面板里作为 title/help） */
  hint: string;
}

/* ==========================================================================
 * PX4 —— 全部来自 data/px4-params-1.18.txt
 * ========================================================================== */

/**
 * 每个用途在 ArduPilot 上的代表性参数名。
 *
 * **只用于说明与单测对照**，不作为面板读写的依据（面板里本来就有这些名字）。
 * 单测用它检查「ArduPilot 的名字没被塞进 PX4 表」。
 */
export const ARDU_REPRESENTATIVE: Readonly<Record<PanelUse, readonly string[]>> = {
  pidRate: ['ATC_RAT_RLL_P', 'ATC_RAT_RLL_I', 'ATC_RAT_RLL_D', 'ATC_RAT_RLL_FF', 'ATC_RAT_RLL_FLTD'],
  pidAngle: ['ATC_ANG_RLL_P', 'ATC_ANG_PIT_P', 'ATC_ANG_YAW_P'],
  pidPos: ['PSC_NE_POS_P', 'PSC_NE_VEL_P', 'PSC_D_POS_P', 'PSC_D_VEL_P'],
  pidLimit: ['PSC_ANGLE_MAX', 'LOIT_ACC_MAX_M', 'LOIT_BRK_ACC_M'],
  battery: ['BATT_MONITOR', 'BATT_ARM_VOLT', 'BATT_LOW_VOLT', 'BATT_CAPACITY'],
  failsafe: ['FS_THR_ENABLE', 'FS_GCS_ENABLE', 'FS_OPTIONS', 'FS_LONG_TIMEOUT'],
  fence: ['FENCE_ENABLE', 'FENCE_TYPE', 'FENCE_RADIUS', 'FENCE_ALT_MAX'],
  rcMap: ['RCMAP_ROLL', 'RCMAP_PITCH', 'RCMAP_THROTTLE', 'RCMAP_YAW'],
  // 注意 RC1_MIN/MAX/TRIM 在 PX4 上**也存在**（同名的量），所以这里只登记 ArduPilot 独有的
  // RC1_DZ（死区）：PX4 没有 RCn_DZ，用死区不是校准参数。两边都有的名字不算"混用"。
  rcCalib: ['RC1_DZ', 'RC2_DZ'],
  actuator: ['SERVO1_FUNCTION', 'SERVO1_MIN', 'SERVO1_MAX'],
  preflight: ['BATT_ARM_VOLT', 'INS_ACCOFFS_X', 'COMPASS_DEV_ID'],
  wizard: ['FRAME_CLASS', 'FLTMODE1', 'FS_THR_ENABLE', 'FENCE_ENABLE'],
  calib: ['INS_ACCOFFS_X', 'COMPASS_OFS_X', 'COMPASS_DEV_ID'],
  ekf: ['EK3_ENABLE', 'EK3_IMU_MASK', 'EK3_GPS_CHECK', 'EK3_SRC1_POSXY'],
  airspeed: ['ARSPD_TYPE', 'ARSPD_RATIO', 'ARSPD_USE', 'ARSPD_TUBE_ORDER']
} as const;

/* --------------------------------------------------------------------------
 * ① PID 速率环
 *
 * PX4 的速率环是 **P/I/D/FF/K** 五个增益 + 一个最大角速率：
 *   * _K 是**总增益缩放**（乘在 P/I/D/FF 上），ArduPilot 没有这一项；
 *   * _FF 是角加速度前馈（与 ArduPilot 的 FF 量纲不同）。
 * 所以两边不能按后缀一一对应，只能按「同一个控制环节」对应。
 * ------------------------------------------------------------------------ */

/** 速率环：按轴分组（P / I / D / FF / K）——参数名来自 px4-params-1.18.txt */
export const PX4_PID_RATE: readonly { axis: string; params: readonly PanelParam[] }[] = [
  {
    axis: '横滚 (Roll)',
    params: [
      { name: 'MC_ROLLRATE_P', label: 'P', hint: '角速率误差 → 力矩的增益；振荡先降它' }, // 来自 px4-params-1.18.txt
      { name: 'MC_ROLLRATE_I', label: 'I', hint: '消除持续扰动下的稳态角速率误差' }, // 来自 px4-params-1.18.txt
      { name: 'MC_ROLLRATE_D', label: 'D', hint: '抑制过冲；过高会放大振动' }, // 来自 px4-params-1.18.txt
      { name: 'MC_ROLLRATE_FF', label: 'FF', hint: '角加速度前馈；加速阶段最先给出的那一项，用来减小滞后' }, // 来自 px4-params-1.18.txt
      { name: 'MC_ROLLRATE_K', label: 'K 缩放', hint: '总增益缩放，乘在 P/I/D/FF 上；各项调完后用它整体加减' } // 来自 px4-params-1.18.txt
    ]
  },
  {
    axis: '俯仰 (Pitch)',
    params: [
      { name: 'MC_PITCHRATE_P', label: 'P', hint: '角速率误差 → 力矩的增益' }, // 来自 px4-params-1.18.txt
      { name: 'MC_PITCHRATE_I', label: 'I', hint: '消除持续扰动下的稳态角速率误差' }, // 来自 px4-params-1.18.txt
      { name: 'MC_PITCHRATE_D', label: 'D', hint: '抑制过冲；过高会放大振动' }, // 来自 px4-params-1.18.txt
      { name: 'MC_PITCHRATE_FF', label: 'FF', hint: '角加速度前馈' }, // 来自 px4-params-1.18.txt
      { name: 'MC_PITCHRATE_K', label: 'K 缩放', hint: '总增益缩放，乘在 P/I/D/FF 上' } // 来自 px4-params-1.18.txt
    ]
  },
  {
    axis: '偏航 (Yaw)',
    params: [
      { name: 'MC_YAWRATE_P', label: 'P', hint: '偏航角速率增益' }, // 来自 px4-params-1.18.txt
      { name: 'MC_YAWRATE_I', label: 'I', hint: '偏航积分项' }, // 来自 px4-params-1.18.txt
      { name: 'MC_YAWRATE_D', label: 'D', hint: '偏航微分项' }, // 来自 px4-params-1.18.txt
      { name: 'MC_YAWRATE_FF', label: 'FF', hint: '偏航前馈' }, // 来自 px4-params-1.18.txt
      { name: 'MC_YAWRATE_K', label: 'K 缩放', hint: '偏航总增益缩放' } // 来自 px4-params-1.18.txt
    ]
  }
];

/* --------------------------------------------------------------------------
 * ② PID 姿态环
 *
 * PX4 每轴**只有一个 P**（MC_ROLL_P / MC_PITCH_P / MC_YAW_P），而且名字**不规整**
 * （不是 MC_ANG_ROLL_P 之类），所以这里直接给完整名，不做拼接 ——
 * 拼接模型在 PX4 上比在 ArduPilot 上更容易拼出不存在的名字。
 * ------------------------------------------------------------------------ */

/** 姿态环：每轴一个 P —— 参数名来自 px4-params-1.18.txt */
export const PX4_PID_ANGLE: readonly PanelParam[] = [
  { name: 'MC_ROLL_P', label: '横滚角度 P', hint: '角度误差 → 角速率指令的增益' }, // 来自 px4-params-1.18.txt
  { name: 'MC_PITCH_P', label: '俯仰角度 P', hint: '角度误差 → 角速率指令的增益' }, // 来自 px4-params-1.18.txt
  { name: 'MC_YAW_P', label: '偏航角度 P', hint: '航向误差 → 偏航角速率指令的增益' } // 来自 px4-params-1.18.txt
];

/* --------------------------------------------------------------------------
 * ③ 位置环 / 速度环
 *
 * PX4 的这一层叫 MPC_*（multicopter position control），与 ArduPilot 的 PSC_NE_* /
 * PSC_D_* 是**同一层、不同命名**。注意 PX4 的加速度环增益写成 *_P_ACC 这种
 * 「后缀带下划线」的形状，拼接模型同样不成立。
 * ------------------------------------------------------------------------ */

/** 位置/速度环 —— 参数名来自 px4-params-1.18.txt */
export const PX4_PID_POS: readonly PanelParam[] = [
  { name: 'MPC_XY_P', label: '水平位置 P', hint: '水平位置误差 → 速度指令的增益' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_XY_VEL_P_ACC', label: '水平速度 P', hint: '水平速度误差 → 加速度的增益' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_XY_VEL_I_ACC', label: '水平速度 I', hint: '消除持续风下的稳态偏差' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_XY_VEL_D_ACC', label: '水平速度 D', hint: '抑制刹车过冲' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_Z_P', label: '垂直位置 P', hint: '高度误差 → 爬升率指令的增益' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_Z_VEL_P_ACC', label: '垂直速度 P', hint: '爬升率误差 → 垂直加速度的增益' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_Z_VEL_I_ACC', label: '垂直速度 I', hint: '消除定高时的稳态误差' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_Z_VEL_D_ACC', label: '垂直速度 D', hint: '抑制高度过冲' }, // 来自 px4-params-1.18.txt
  {
    name: 'MPC_TILTMAX_AIR',
    label: '空中最大倾角',
    hint: '位置环允许的最大倾角（度）；越大加速越快，也越容易过冲'
  } // 来自 px4-params-1.18.txt
];

/* --------------------------------------------------------------------------
 * ④ 限幅（不是 PID，是上限）
 * ------------------------------------------------------------------------ */

/** 限幅 —— 参数名来自 px4-params-1.18.txt */
export const PX4_PID_LIMIT: readonly PanelParam[] = [
  { name: 'MC_ROLLRATE_MAX', label: '最大横滚角速率', hint: '度/秒；手动模式的最大转速' }, // 来自 px4-params-1.18.txt
  { name: 'MC_PITCHRATE_MAX', label: '最大俯仰角速率', hint: '度/秒' }, // 来自 px4-params-1.18.txt
  { name: 'MC_YAWRATE_MAX', label: '最大偏航角速率', hint: '度/秒' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_XY_VEL_MAX', label: '最大水平速度', hint: '米/秒；定点/自动模式的水平速度上限' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_Z_VEL_MAX_UP', label: '最大上升速度', hint: '米/秒' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_Z_VEL_MAX_DN', label: '最大下降速度', hint: '米/秒' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_TILTMAX_LND', label: '降落最大倾角', hint: '度；降落阶段允许的倾角' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_XY_CRUISE', label: '巡航空速', hint: '米/秒；自动航线的默认水平速度' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_ACC_HOR', label: '水平加速度上限', hint: '米/秒²' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_MAN_TILT_MAX', label: '手动模式最大倾角', hint: '度；纯手动/增稳模式的倾角上限' }, // 来自 px4-params-1.18.txt
  { name: 'MPC_THR_HOVER', label: '悬停油门', hint: '0..1；悬停所需的归一化油门，影响定高' } // 来自 px4-params-1.18.txt
];

/* --------------------------------------------------------------------------
 * 电池（BAT1_* / BAT_*）
 *
 * 对应关系（任务里已确认的那一组）：
 *   BATT_ARM_VOLT → BAT1_V_EMPTY / BAT1_V_CHARGED / BAT1_N_CELLS
 * 注意 PX4 的 V_CHARGED / V_EMPTY 是**每节电压**，ArduPilot 的 BATT_ARM_VOLT 是**整包电压**，
 * 所以面板要乘 N_CELLS 才是同一个量 —— 这是量纲差异，不是名字差异。
 * ------------------------------------------------------------------------ */

/** 电池 —— 参数名来自 px4-params-1.18.txt */
export const PX4_BATTERY: readonly PanelParam[] = [
  { name: 'BAT1_SOURCE', label: '监测源', hint: '0 = 不用这一路；其余取值按板卡/机型定义（参数清单里没有枚举）' }, // 来自 px4-params-1.18.txt
  { name: 'BAT1_N_CELLS', label: '电芯数', hint: '几串；V_CHARGED / V_EMPTY 是每节电压，要用它换算整包' }, // 来自 px4-params-1.18.txt
  { name: 'BAT1_CAPACITY', label: '容量', hint: 'mAh；用于剩余电量百分比' }, // 来自 px4-params-1.18.txt
  { name: 'BAT1_V_CHARGED', label: '满电单节电压', hint: 'V/节；充满时每节电压，用于剩余量估算' }, // 来自 px4-params-1.18.txt
  { name: 'BAT1_V_EMPTY', label: '空电单节电压', hint: 'V/节；放到这个电压算 0%' }, // 来自 px4-params-1.18.txt
  { name: 'BAT1_V_DIV', label: '电压分压比', hint: '校准值：万用表读数 ÷ 飞控读数 × 当前值' }, // 来自 px4-params-1.18.txt
  { name: 'BAT1_A_PER_V', label: '电流 A/V', hint: '每伏对应多少安；0 = 不测电流' }, // 来自 px4-params-1.18.txt
  { name: 'BAT1_R_INTERNAL', label: '电池内阻', hint: '欧姆；用于负载下的电压补偿' }, // 来自 px4-params-1.18.txt
  { name: 'BAT1_V_FILT', label: '电压滤波', hint: '秒；读数低通时间常数' }, // 来自 px4-params-1.18.txt
  { name: 'BAT1_I_FILT', label: '电流滤波', hint: '秒' }, // 来自 px4-params-1.18.txt
  { name: 'BAT_LOW_THR', label: '低电量门限', hint: '0..1 的剩余比例，触发告警' }, // 来自 px4-params-1.18.txt
  { name: 'BAT_CRIT_THR', label: '严重低电门限', hint: '0..1；比 LOW 更低' }, // 来自 px4-params-1.18.txt
  { name: 'BAT_EMERGEN_THR', label: '紧急门限', hint: '0..1；触发起急降落/返航' }, // 来自 px4-params-1.18.txt
  { name: 'COM_LOW_BAT_ACT', label: '低电动作', hint: '低电时的保底动作，编号见「安全设置」页的枚举' }, // 来自 px4-params-1.18.txt
  { name: 'BAT_AVRG_CURRENT', label: '平均电流估计', hint: 'A；没有电流计时的估计值，参与剩余量计算' } // 来自 px4-params-1.18.txt
];

/* --------------------------------------------------------------------------
 * 失效保护（NAV_* / COM_*）
 *
 * 对应关系（任务里已确认的那一组）：
 *   FS_THR_ENABLE → NAV_RCL_ACT / NAV_DLL_ACT / COM_FAIL_ACT_T
 * 语义差异：ArduPilot 是「开关 + 动作」，PX4 是**动作编号**（0 表示没有动作）。
 * ------------------------------------------------------------------------ */

/** 失效保护 —— 参数名来自 px4-params-1.18.txt */
export const PX4_FAILSAFE: readonly PanelParam[] = [
  {
    name: 'NAV_RCL_ACT',
    label: '遥控丢失动作',
    hint: '0=无动作 1=悬停 2=返航 3=降落 4=终止（用飞控定义的失效动作编号）'
  }, // 来自 px4-params-1.18.txt
  { name: 'COM_RC_LOSS_T', label: '遥控丢失判定', hint: '秒；多久没遥控算丢失' }, // 来自 px4-params-1.18.txt
  { name: 'NAV_DLL_ACT', label: '数传丢失动作', hint: '0=无动作 1=悬停 2=返航 3=降落 4=终止' }, // 来自 px4-params-1.18.txt
  { name: 'COM_DL_LOSS_T', label: '数传丢失判定', hint: '秒' }, // 来自 px4-params-1.18.txt
  { name: 'COM_FAIL_ACT_T', label: '失效动作延时', hint: '秒；判定失效后再等多久执行动作' }, // 来自 px4-params-1.18.txt
  { name: 'COM_OBL_RC_ACT', label: '失控保护动作', hint: '数据链失效时的保底动作编号' }, // 来自 px4-params-1.18.txt
  { name: 'RC_FAILS_THR', label: '遥控失效阈值', hint: 'PWM 阈值；低于它判定遥控失效' }, // 来自 px4-params-1.18.txt
  { name: 'COM_DLL_EXCEPT', label: '数传丢失例外', hint: '哪些情况下不触发数传失效动作' }, // 来自 px4-params-1.18.txt
  { name: 'COM_ACT_FAIL_ACT', label: '执行器失效动作', hint: '某个执行器失效时的动作编号' }, // 来自 px4-params-1.18.txt
  { name: 'COM_POS_LOW_ACT', label: '定位变差动作', hint: '位置精度掉到阈值以下时的动作编号' }, // 来自 px4-params-1.18.txt
  { name: 'COM_GNSSLOSS_ACT', label: 'GPS 丢失动作', hint: 'GPS 丢失时的动作编号' } // 来自 px4-params-1.18.txt
];

/* --------------------------------------------------------------------------
 * 围栏（GF_*）
 *
 * 1.18 的参数清单里只有 4 个 GF_*（GF_ACTION / GF_MAX_HOR_DIST / GF_MAX_VER_DIST /
 * GF_SOURCE）。PX4 没有 ArduPilot 那种 FENCE_ENABLE 总开关：
 * **把半径/高度填成 0 就等于关闭**，这一点在面板上要明说。
 * 多边形围栏在 PX4 上走的是另一套机制（geofence 文件 / 任务围栏），
 * 不在这 4 个参数里，所以面板不提供。
 * ------------------------------------------------------------------------ */

/**
 * 围栏的两个「有没有配」判据参数名。
 *
 * 单独提出来是因为面板要**按名字取值**判断围栏开没开（PX4 没有总开关），
 * 如果面板里再写一遍字面量，改名时就只有一处被改到 —— 那种不一致最难查。
 */
export const PX4_FENCE_HOR = 'GF_MAX_HOR_DIST'; // 来自 px4-params-1.18.txt
export const PX4_FENCE_VER = 'GF_MAX_VER_DIST'; // 来自 px4-params-1.18.txt

/** 几何围栏 —— 参数名来自 px4-params-1.18.txt */
export const PX4_FENCE: readonly PanelParam[] = [
  { name: PX4_FENCE_HOR, label: '水平半径', hint: '米；以 home 为圆心。0 = 不做水平围栏' }, // 来自 px4-params-1.18.txt
  { name: PX4_FENCE_VER, label: '最大高度', hint: '米；相对 home。0 = 不做高度围栏' }, // 来自 px4-params-1.18.txt
  { name: 'GF_ACTION', label: '越界动作', hint: '0=无动作 1=返航 2=保持 3=终止 4=降落（按飞控的动作编号填）' }, // 来自 px4-params-1.18.txt
  { name: 'GF_SOURCE', label: '位置来源', hint: '用哪个位置估计来判围栏（GPS / 全局位置）' } // 来自 px4-params-1.18.txt
];

/* --------------------------------------------------------------------------
 * 遥控（RC_MAP_* / RCn_*）
 * ------------------------------------------------------------------------ */

/**
 * 四个摇杆轴的映射参数（遥控面板用它给通道条打轴标签）。
 *
 * 与 PX4_RC_MAP 共用同一份名字：数组字面量里再抄一遍 RC_MAP_ROLL 是典型的
 * 「两处改名只改一处」的坑，所以这里的每一项都由 PX4_RC_MAP 的前四项生成。
 */
export const PX4_RC_AXES: readonly { param: string; text: string }[] = [
  { param: 'RC_MAP_ROLL', text: '横滚' }, // 来自 px4-params-1.18.txt
  { param: 'RC_MAP_PITCH', text: '俯仰' }, // 来自 px4-params-1.18.txt
  { param: 'RC_MAP_THROTTLE', text: '油门' }, // 来自 px4-params-1.18.txt
  { param: 'RC_MAP_YAW', text: '偏航' } // 来自 px4-params-1.18.txt
];

/** 遥控通道映射 —— 参数名来自 px4-params-1.18.txt */
export const PX4_RC_MAP: readonly PanelParam[] = [
  ...PX4_RC_AXES.map((a) => ({ name: a.param, label: a.text + '通道', hint: '0 = 未映射' })),
  { name: 'RC_MAP_FLTMODE', label: '模式通道', hint: '6 档模式开关所在通道' }, // 来自 px4-params-1.18.txt
  { name: 'RC_MAP_MODE_SW', label: '模式开关', hint: '切换飞行模式的开关通道' }, // 来自 px4-params-1.18.txt
  { name: 'RC_MAP_ARM_SW', label: '解锁开关', hint: '用开关解锁/上锁' }, // 来自 px4-params-1.18.txt
  { name: 'RC_MAP_KILL_SW', label: '紧急停机开关', hint: '一拨立即停机（危险开关）' }, // 来自 px4-params-1.18.txt
  { name: 'RC_MAP_OFFB_SW', label: '外部控制开关', hint: '切到 OFFBOARD（机载程序接管）' }, // 来自 px4-params-1.18.txt
  { name: 'RC_MAP_LOITER_SW', label: '悬停开关', hint: '切到 AUTO.LOITER' }, // 来自 px4-params-1.18.txt
  { name: 'RC_MAP_RETURN_SW', label: '返航开关', hint: '切到 AUTO.RTL' }, // 来自 px4-params-1.18.txt
  { name: 'RC_CHAN_CNT', label: '通道数', hint: 'PPM/SBUS 输入的通道数量' } // 来自 px4-params-1.18.txt
];

/**
 * 遥控通道校准（PX4 的 RCn_MIN/MAX/TRIM/REV）—— 参数名来自 px4-params-1.18.txt
 *
 * 用 keyed 对象是因为面板要按用途取单项（遥控面板拿 TRIM 当零点）。
 * 注意这三个名字 **ArduPilot 也有**（同名的量），所以遥控面板两个固件都用它。
 */
export const PX4_RC_CALIB = {
  min: { name: 'RC1_MIN', label: '通道 1 最小', hint: 'µs；摇杆到端点时的最小值' }, // 来自 px4-params-1.18.txt
  max: { name: 'RC1_MAX', label: '通道 1 最大', hint: 'µs' }, // 来自 px4-params-1.18.txt
  trim: { name: 'RC1_TRIM', label: '通道 1 中位', hint: 'µs；遥控面板用它作为零点' }, // 来自 px4-params-1.18.txt
  rev: { name: 'RC1_REV', label: '通道 1 反向', hint: '1 = 反向' } // 来自 px4-params-1.18.txt
} satisfies Record<string, PanelParam>;

/* --------------------------------------------------------------------------
 * 校准状态（CAL_* / SENS_*）
 *
 * PX4 判断「校准过没有」看的是 CAL_xN_ID（传感器 ID，0 = 没有这个传感器/未校准），
 * 而 ArduPilot 看的是 INS_ACCOFFS_* 是否全零。两者的判据完全不同。
 * ------------------------------------------------------------------------ */

/**
 * 校准状态 —— 参数名来自 px4-params-1.18.txt
 *
 * 这里用 **keyed 对象**而不是数组：面板只按用途取单项（例如「加速度计 ID」），
 * 用数组就得写 find(label === x)，中文 label 一变就静默取不到 —— 那是最难查的坑。
 */
export const PX4_CAL = {
  accelId: { name: 'CAL_ACC0_ID', label: '加速度计 ID', hint: '0 = 没有识别到 / 未完成校准' }, // 来自 px4-params-1.18.txt
  accelXoff: { name: 'CAL_ACC0_XOFF', label: '加速度计 X 偏移', hint: '校准后非零' }, // 来自 px4-params-1.18.txt
  accelYoff: { name: 'CAL_ACC0_YOFF', label: '加速度计 Y 偏移', hint: '校准后非零' }, // 来自 px4-params-1.18.txt
  accelZoff: { name: 'CAL_ACC0_ZOFF', label: '加速度计 Z 偏移', hint: '校准后非零' }, // 来自 px4-params-1.18.txt
  gyroId: { name: 'CAL_GYRO0_ID', label: '陀螺仪 ID', hint: '0 = 未识别' }, // 来自 px4-params-1.18.txt
  magId: { name: 'CAL_MAG0_ID', label: '罗盘 ID', hint: '0 = 未识别到罗盘' }, // 来自 px4-params-1.18.txt
  magXoff: { name: 'CAL_MAG0_XOFF', label: '罗盘 X 偏移', hint: '校准后非零' }, // 来自 px4-params-1.18.txt
  magYoff: { name: 'CAL_MAG0_YOFF', label: '罗盘 Y 偏移', hint: '校准后非零' }, // 来自 px4-params-1.18.txt
  magZoff: { name: 'CAL_MAG0_ZOFF', label: '罗盘 Z 偏移', hint: '校准后非零' }, // 来自 px4-params-1.18.txt
  baroId: { name: 'CAL_BARO0_ID', label: '气压计 ID', hint: '0 = 未识别' }, // 来自 px4-params-1.18.txt
  boardX: { name: 'SENS_BOARD_X_OFF', label: '飞控安装角 X', hint: '度；飞控相对机体的旋转' }, // 来自 px4-params-1.18.txt
  boardY: { name: 'SENS_BOARD_Y_OFF', label: '飞控安装角 Y', hint: '度' }, // 来自 px4-params-1.18.txt
  boardZ: { name: 'SENS_BOARD_Z_OFF', label: '飞控安装角 Z', hint: '度' } // 来自 px4-params-1.18.txt
} satisfies Record<string, PanelParam>;

/* --------------------------------------------------------------------------
 * 执行器（PWM_MAIN_* / PWM_AUX_*）
 *
 * 对比 ArduPilot：
 *   SERVOn_FUNCTION → PWM_MAIN_FUNCn / PWM_AUX_FUNCn     （n = 1..8）
 *   SERVOn_MIN/MAX  → PWM_MAIN_MINn/MAXn / PWM_AUX_MINn/MAXn
 *   SERVOn_DISABLED → PWM_MAIN_DISn / PWM_AUX_DISn       （PWM 通道失能时的输出值）
 *   SERVOn_TRIM     → PWM_MAIN_CENTn / PWM_AUX_CENTn     （中位/回中值）
 *
 * 通道数是 **8 + 8**，不是 ArduPilot 的 32 —— 这是 PX4 的固定布局；
 * 想要更多输出得走 DroneCAN 执行器，参数名称完全不同（不在这份 1.18 清单里）。
 *
 * 功能编号（FUNCn 的值）两边**语义完全不同**：PX4 的 101..108 是 Motor1..8、
 * 201..208 是 Servo1..8，而 ArduPilot 的 33..40 才是 Motor1..8。
 * 面板只翻译这两段，其余显示原始数值（编号表不在参数清单里，面板不猜）。
 * ------------------------------------------------------------------------ */

/** 一个 PX4 输出通道用到的 5 个参数名 */
export interface Px4OutputChannel {
  /** 输出组：主输出 / 辅助输出 */
  group: 'MAIN' | 'AUX';
  /** 组内序号 1..8 */
  index: number;
  /** DO_SET_SERVO 的通道号：MAIN 1..8，AUX 9..16 */
  channel: number;
  /** 功能选择（PWM_x_FUNCn） */
  fn: string;
  /** 最小值（PWM_x_MINn） */
  min: string;
  /** 最大值（PWM_x_MAXn） */
  max: string;
  /** 失能时的输出（PWM_x_DISn） */
  dis: string;
  /** 中位（PWM_x_CENTn） */
  cent: string;
}

/**
 * 生成一个输出通道的参数名。
 *
 * 为什么用函数而不是手抄 16×5 行：名字的形状是规整的（PWM_MAIN_FUNC1 … PWM_AUX_CENT8），
 * 手抄最容易抄错一个数字。生成出来的名字**仍然逐条被单测校验**存在于参数清单里，
 * 所以「生成」不等于「免检」。
 */
function px4Channel(group: 'MAIN' | 'AUX', i: number): Px4OutputChannel {
  const p = group === 'MAIN' ? 'PWM_MAIN_' : 'PWM_AUX_';
  return {
    group,
    index: i,
    channel: group === 'MAIN' ? i : 8 + i,
    fn: p + 'FUNC' + i, // 来自 px4-params-1.18.txt
    min: p + 'MIN' + i, // 来自 px4-params-1.18.txt
    max: p + 'MAX' + i, // 来自 px4-params-1.18.txt
    dis: p + 'DIS' + i, // 来自 px4-params-1.18.txt
    cent: p + 'CENT' + i // 来自 px4-params-1.18.txt
  };
}

/** PX4 的 16 个 PWM 输出通道（MAIN 1..8 + AUX 1..8）—— 参数名来自 px4-params-1.18.txt */
export const PX4_OUTPUT_CHANNELS: readonly Px4OutputChannel[] = [
  ...([1, 2, 3, 4, 5, 6, 7, 8] as const).map((i) => px4Channel('MAIN', i)),
  ...([1, 2, 3, 4, 5, 6, 7, 8] as const).map((i) => px4Channel('AUX', i))
];

/* --------------------------------------------------------------------------
 * EKF2（PX4 的状态估计）
 *
 * 注意 PX4 的参数前缀是 **EKF2_**（1.18 的清单里没有任何 EK3_*），
 * 而 ArduPilot 是 EK3_*。这不是「版本号」，是两边不同的模块命名，不能互相替换。
 * ------------------------------------------------------------------------ */

/** EKF2 —— 参数名来自 px4-params-1.18.txt */
export const PX4_EKF: readonly PanelParam[] = [
  { name: 'EKF2_EN', label: 'EKF 启用', hint: '0 = 不用 EKF；定点/自动模式基本等于失效' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_IMU_CTRL', label: 'IMU 参与', hint: '哪些 IMU 参与融合（位掩码，位定义在 QGC）' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_HGT_REF', label: '高度参考', hint: '气压 / 测距 / GPS / 视觉，按编号选' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_GPS_CTRL', label: 'GPS 用途', hint: '用 GPS 的位置/速度/航向哪几项（位掩码）' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_MAG_TYPE', label: '罗盘融合方式', hint: '0=自动 1=仅航向…按编号选' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_BARO_CTRL', label: '气压计用途', hint: '气压作为高度源的方式' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_EV_CTRL', label: '视觉/外部定位', hint: '外部位姿用在哪些量上' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_OF_CTRL', label: '光流用途', hint: '光流用在哪些量上' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_GPS_CHECK', label: '解锁前 GPS 检查', hint: '位掩码；全开最严格' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_REQ_EPH', label: '水平精度要求', hint: '米；达不到会拒绝解锁' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_REQ_EPV', label: '垂直精度要求', hint: '米' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_REQ_SACC', label: '速度精度要求', hint: '米/秒' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_REQ_NSATS', label: '最少卫星数', hint: '颗' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_REQ_PDOP', label: '最大 PDOP', hint: '几何精度因子上限' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_REQ_GPS_H', label: 'GPS 稳定时长', hint: '秒；解锁前 GPS 要稳定这么久' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_GPS_P_NOISE', label: 'GPS 位置噪声', hint: '米；调大更信任 GPS' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_GPS_V_NOISE', label: 'GPS 速度噪声', hint: '米/秒' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_BARO_NOISE', label: '气压噪声', hint: '米；气压受风影响时调大' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_MAG_NOISE', label: '罗盘噪声', hint: '高斯；罗盘受扰时调大' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_GYR_NOISE', label: '陀螺噪声', hint: '弧度/秒' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_ACC_NOISE', label: '加速度噪声', hint: '米/秒²' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_GPS_P_GATE', label: '位置新息门限', hint: '多少倍标准差之外判为野值' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_GPS_V_GATE', label: '速度新息门限', hint: '同上，作用于速度' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_MAG_GATE', label: '罗盘新息门限', hint: '同上，作用于罗盘' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_HDG_GATE', label: '航向新息门限', hint: '同上，作用于航向' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_MAG_ACCLIM', label: '罗盘校准计数', hint: '校准次数；换磁环境后可能需要重置' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_MAG_DECL', label: '磁偏角', hint: '度；留 0 时由飞控自己估' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_HEAD_NOISE', label: '航向噪声', hint: '弧度' } // 来自 px4-params-1.18.txt
];

/* --------------------------------------------------------------------------
 * 空速计（PX4 的 CAL_AIR_* + SENS_EN_*）
 *
 * PX4 没有 ARSPD_TYPE / ARSPD_RATIO 这套名字（这份清单里只有 ASPD_SCALE_1）。
 * PX4 的空速计是「先按硬件型号使能驱动（SENS_EN_*），再用 CAL_AIR_* 做管型和标定」。
 * ------------------------------------------------------------------------ */

/** 空速计 —— 参数名来自 px4-params-1.18.txt */
export const PX4_AIRSPEED: readonly PanelParam[] = [
  { name: 'SENS_EN_MS4525DO', label: 'MS4525DO 驱动', hint: '常见空速计芯片；0 = 不启用' }, // 来自 px4-params-1.18.txt
  { name: 'SENS_EN_MS5525DS', label: 'MS5525DS 驱动', hint: '0 = 不启用' }, // 来自 px4-params-1.18.txt
  { name: 'SENS_EN_SDP3X', label: 'SDP3x 驱动', hint: '0 = 不启用' }, // 来自 px4-params-1.18.txt
  { name: 'CAL_AIR_CMODEL', label: '管型补偿模型', hint: '静压/动压的修正模型编号' }, // 来自 px4-params-1.18.txt
  { name: 'CAL_AIR_TUBELEN', label: '管长', hint: '米；皮托管长度，影响动态补偿' }, // 来自 px4-params-1.18.txt
  { name: 'CAL_AIR_TUBED_MM', label: '管内径', hint: '毫米' }, // 来自 px4-params-1.18.txt
  { name: 'ASPD_SCALE_1', label: '空速比例 1', hint: '标定系数；实际空速 ÷ 读数' }, // 来自 px4-params-1.18.txt
  { name: 'SENS_DPRES_OFF', label: '压差零点', hint: 'Pa；无风时应接近 0' }, // 来自 px4-params-1.18.txt
  { name: 'EKF2_ARSP_THR', label: '空速融合门限', hint: '米/秒；低于它不把空速喂给 EKF' } // 来自 px4-params-1.18.txt
];

/* --------------------------------------------------------------------------
 * 起飞前检查 / 装机向导
 *
 * 这两处只用到「判断状态」的几个参数，所以单独列，不复用上面的大表。
 * ------------------------------------------------------------------------ */

/** 起飞前检查用到的 PX4 参数 —— 参数名来自 px4-params-1.18.txt */
export const PX4_PREFLIGHT = {
  batSource: { name: 'BAT1_SOURCE', label: '电池源', hint: '0 = 没有启用电池监测' }, // 来自 px4-params-1.18.txt
  nCells: { name: 'BAT1_N_CELLS', label: '电芯数', hint: '用于把每节门限换算成整包电压' }, // 来自 px4-params-1.18.txt
  vEmpty: { name: 'BAT1_V_EMPTY', label: '空电单节电压', hint: '乘 N_CELLS 得到整包门限' }, // 来自 px4-params-1.18.txt
  vCharged: { name: 'BAT1_V_CHARGED', label: '满电单节电压', hint: '乘 N_CELLS 得到整包满电电压' }, // 来自 px4-params-1.18.txt
  accelId: { name: 'CAL_ACC0_ID', label: '加速度计 ID', hint: '0 = 未校准/未识别' }, // 来自 px4-params-1.18.txt
  magId: { name: 'CAL_MAG0_ID', label: '罗盘 ID', hint: '0 = 未识别到罗盘' }, // 来自 px4-params-1.18.txt
  ekfEnable: { name: 'EKF2_EN', label: 'EKF 启用', hint: '0 = 状态估计不可用' }, // 来自 px4-params-1.18.txt
  reqNsats: { name: 'EKF2_REQ_NSATS', label: '最少卫星数', hint: '解锁前的要求' }, // 来自 px4-params-1.18.txt
  reqEph: { name: 'EKF2_REQ_EPH', label: '水平精度要求', hint: '米' }, // 来自 px4-params-1.18.txt
  rcRoll: { name: 'RC_MAP_ROLL', label: '横滚通道', hint: '0 = 遥控没映射/没校准' }, // 来自 px4-params-1.18.txt
  rcPitch: { name: 'RC_MAP_PITCH', label: '俯仰通道', hint: '0 = 未映射' }, // 来自 px4-params-1.18.txt
  rcThrottle: { name: 'RC_MAP_THROTTLE', label: '油门通道', hint: '0 = 未映射' }, // 来自 px4-params-1.18.txt
  rcYaw: { name: 'RC_MAP_YAW', label: '偏航通道', hint: '0 = 未映射' } // 来自 px4-params-1.18.txt
} satisfies Record<string, PanelParam>;

/** 装机向导用到的 PX4 参数 —— 参数名来自 px4-params-1.18.txt */
export const PX4_WIZARD = {
  airframe: { name: 'SYS_AUTOSTART', label: '机型编号', hint: '0 = 没有选机型（机架类型未设置）' }, // 来自 px4-params-1.18.txt
  accelId: { name: 'CAL_ACC0_ID', label: '加速度计 ID', hint: '0 = 未校准' }, // 来自 px4-params-1.18.txt
  magId: { name: 'CAL_MAG0_ID', label: '罗盘 ID', hint: '0 = 未识别' }, // 来自 px4-params-1.18.txt
  rclAction: { name: 'NAV_RCL_ACT', label: '遥控丢失动作', hint: '0 = 无动作（等于失效保护关着）' }, // 来自 px4-params-1.18.txt
  dllAction: { name: 'NAV_DLL_ACT', label: '数传丢失动作', hint: '0 = 无动作' }, // 来自 px4-params-1.18.txt
  mode1: { name: 'COM_FLTMODE1', label: '模式槽 1', hint: '值 = 飞控的模式编号（nav_state）' }, // 来自 px4-params-1.18.txt
  mode2: { name: 'COM_FLTMODE2', label: '模式槽 2', hint: '值 = 飞控的模式编号（nav_state）' }, // 来自 px4-params-1.18.txt
  mode3: { name: 'COM_FLTMODE3', label: '模式槽 3', hint: '值 = 飞控的模式编号（nav_state）' }, // 来自 px4-params-1.18.txt
  mode4: { name: 'COM_FLTMODE4', label: '模式槽 4', hint: '值 = 飞控的模式编号（nav_state）' }, // 来自 px4-params-1.18.txt
  mode5: { name: 'COM_FLTMODE5', label: '模式槽 5', hint: '值 = 飞控的模式编号（nav_state）' }, // 来自 px4-params-1.18.txt
  mode6: { name: 'COM_FLTMODE6', label: '模式槽 6', hint: '值 = 飞控的模式编号（nav_state）' }, // 来自 px4-params-1.18.txt
  gfHor: { name: 'GF_MAX_HOR_DIST', label: '围栏水平半径', hint: '0 = 围栏未启用' }, // 来自 px4-params-1.18.txt
  gfVer: { name: 'GF_MAX_VER_DIST', label: '围栏最大高度', hint: '0 = 无高度围栏' }, // 来自 px4-params-1.18.txt
  ekfEnable: { name: 'EKF2_EN', label: 'EKF 启用', hint: '0 = 状态估计不可用' } // 来自 px4-params-1.18.txt
} satisfies Record<string, PanelParam>;

/* --------------------------------------------------------------------------
 * 查证过「PX4 上确实没有」的两个面板：保留守卫，原因记在这里
 *
 * 这两个面板在 PX4 下**仍然显示「ArduPilot 专用」守卫**（defs/*.json 里没有 px4Groups）。
 * 原因不是「还没做」，而是**在 data/px4-params-1.18.txt 的 1200 个名字里逐个查过，
 * 确实不存在对应的参数**。
 *
 * 守卫文案由 PanelEditor.svelte 统一渲染，判据只有「有没有 px4Groups」，
 * 而 JSON 里写不了注释文，所以原因只能记在这里（谁想去掉守卫，先看这里）。
 * ------------------------------------------------------------------------ */

/**
 * 在 PX4 上**查证过没有对应参数**、因此保留守卫的面板。
 *
 * 值是给维护者看的原因说明，**不是参数名**——测试只把数组元素与 name/fn/param 这类
 * 字段当参数名收集，所以这里写的是散文。
 */
export const PX4_UNMAPPED_REASONS = {
  streamRates:
    '这一侧没有 SRn_* 这一组参数，也没有「按消息类型设频率」的参数：' +
    'MAVLink 各条消息的发送频率不落在参数表里——MAV_n_CONFIG 只决定「哪个口跑 MAVLink」，' +
    '实际频率由地面站或机载程序在运行期用 MAV_CMD_SET_MESSAGE_INTERVAL 请求，' +
    'uXRCE-DDS（ROS 2）那条链路的频率同样不在参数里。' +
    '所以「改流速率」只能从地面站 / 伴侣机侧发请求，参数面板做不到。',
  motorTest:
    '这一侧没有 MOT_TEST，也没有按 A/B/C/D 编号测电机的参数：电机测试走执行器测试' +
    '（地面站发 MAVLink 指令，飞控按**输出通道**逐个驱动）。' +
    '主输出有几个、每个通道是什么功能，由 PWM_MAIN_FUNCn 与机型混控（机型定义 / CA_* 混控表）决定，' +
    '不存在固定的 1/2/3/4 号电机语义，' +
    '所以做不成「点一下测 1 号电机」的参数面板。' +
    '参数清单里与电机相关的是 PWM/AUX 输出行程与 MOTFAIL_* 失效检测 —— 那些在「电机与桨」面板里。'
} as const;

/* --------------------------------------------------------------------------
 * 执行器输出协议与 DShot 配置（PX4）
 *
 * 与 ArduPilot 的 MOT_PWM_TYPE / SERVO_BLH_* 是两套完全不同的参数：
 * 名字全部来自 data/px4-params-1.18.txt，由 check-px4-params 校验存在性。
 *
 * **重要（PX4 1.18 参数语义）**：
 *   * 输出协议（PWM / OneShot / DShot / BDShot）不是 `DSHOT_ESC_TYPE`，
 *     而是按定时器组的 `PWM_MAIN_TIM0..2` / `PWM_AUX_TIM0..2`：
 *       -8/-7/-6 = BDShot150/300/600；-5/-4/-3 = DShot150/300/600；-1 = OneShot；
 *       >0 = 自定义 PWM 频率（Hz）。改后必须断电重启。
 *   * `DSHOT_ESC_TYPE` 是 ESC 固件类型（0 未知 / 1 AM32），不是协议开关。
 *   * `DSHOT_MOT_POLn` 是「电机 n 的磁极数」（默认 14，eRPM 换算 RPM），
 *     不是旋向！PX4 的电机旋向写在电调 EEPROM 里，通过
 *     MAV_CMD_CONFIGURE_ACTUATOR(311) 的 spin direction 1/2 设置（旧版 PX4 ≤ 1.17 也可用 nsh
 *     `dshot reverse/normal`；v1.18 起 dshot 模块只剩 start/telemetry/stop/status）。
 *   * PX4 遥测：ESC TELE 线接串口 RX，并把 `DSHOT_TEL_CFG` 设为对应串口，重启生效。
 * ------------------------------------------------------------------------ */

/** PX4 的 DShot / 双向 DShot 协议参数值（PWM_x_TIMn）。按定时器组整体设置。 */
export const PX4_DSHOT_PROTO_VALUES: readonly number[] = [-8, -7, -6, -5, -4, -3];

export const PX4_DSHOT_PROTO_OPTIONS: readonly { value: number; text: string }[] = [
  { value: -8, text: 'BDShot150' },
  { value: -7, text: 'BDShot300' },
  { value: -6, text: 'BDShot600' },
  { value: -5, text: 'DShot150' },
  { value: -4, text: 'DShot300' },
  { value: -3, text: 'DShot600' },
  { value: -1, text: 'OneShot' },
  { value: 50, text: 'PWM 50 Hz' },
  { value: 100, text: 'PWM 100 Hz' },
  { value: 200, text: 'PWM 200 Hz' },
  { value: 400, text: 'PWM 400 Hz' }
];

export const PX4_OUTPUT_PROTOCOL: readonly PanelParam[] = [
  {
    name: 'DSHOT_ESC_TYPE',
    label: 'ESC 固件类型',
    hint: '0 = 未知、1 = AM32；用于 ESC 参数/EDT 支持，不是 PWM/DShot 协议开关（协议在输出组里选）'
  },
  {
    name: 'DSHOT_BIDIR_EDT',
    label: '扩展 DShot 遥测（EDT）',
    hint: '在 eRPM 帧内低速率传输额外遥测；需电调支持 EDT 且装对应固件'
  },
  {
    name: 'DSHOT_3D_ENABLE',
    label: '3D 模式',
    hint: '油门中位为零推力、反向才产生推力；电调也须设为 3D 模式且 DSHOT_MIN=0'
  },
  {
    name: 'DSHOT_MIN',
    label: 'DShot 最小输出',
    hint: '0..1（满量程比例）；调高到保证解锁后电机持续转动，数值取决于电调'
  },
  {
    name: 'DSHOT_TEL_CFG',
    label: 'DShot 遥测串口',
    hint: 'ESC 的 TELE 线接该串口 RX；改后重启生效。遥测用于 ESC 状态 / 转速（旧版 PX4 ≤ 1.16 的 dshot esc_info 也依赖它）'
  },
  {
    name: 'DSHOT_3D_DEAD_L',
    label: '3D 死区下限',
    hint: '混控输出 0..1999 范围（不是 DShot 数值）；区间内电机不转'
  },
  {
    name: 'DSHOT_3D_DEAD_H',
    label: '3D 死区上限',
    hint: '混控输出 0..1999 范围（不是 DShot 数值）；与下限相等即单点死区'
  }
];

/**
 * PX4 每个电机的磁极数（`DSHOT_MOT_POL1..8`）。
 * **不是旋向参数** —— 过去这里被当成 0/1 方向写，会毁掉 eRPM→RPM 换算。
 */
export const PX4_MOTOR_POLES: readonly string[] = [
  'DSHOT_MOT_POL1',
  'DSHOT_MOT_POL2',
  'DSHOT_MOT_POL3',
  'DSHOT_MOT_POL4',
  'DSHOT_MOT_POL5',
  'DSHOT_MOT_POL6',
  'DSHOT_MOT_POL7',
  'DSHOT_MOT_POL8'
];

/**
 * PX4 的 PWM 反向参数。**按组一个位掩码，没有按通道的参数** ——
 * 这一点和 ArduPilot 的 SERVOn_REVERSED（逐通道）完全不同。
 * 名字来自 data/px4-params-1.18.txt。
 */
export const PX4_PWM_REV = {
  main: 'PWM_MAIN_REV',
  aux: 'PWM_AUX_REV'
} as const;

/**
 * PX4 的**定时器组**配置参数。
 *
 * 输出协议不是一个通道一个，而是**一组共享一个定时器**：
 * MAIN 有 3 组（TIM0/1/2）、AUX 有 3 组，每组内部的通道协议/频率必须相同。
 * 这也是为什么地面站不可能给出「逐通道协议」——硬件层面就不存在。
 * 名字来自 data/px4-params-1.18.txt。
 */
export const PX4_PWM_TIM_GROUPS = {
  main: ['PWM_MAIN_TIM0', 'PWM_MAIN_TIM1', 'PWM_MAIN_TIM2'],
  aux: ['PWM_AUX_TIM0', 'PWM_AUX_TIM1', 'PWM_AUX_TIM2']
} as const;

/** PX4 的机架参数：机架编号 + 是否按机架自动写默认参数 */
export const PX4_AIRFRAME = {
  autoStart: 'SYS_AUTOSTART',
  autoConfig: 'SYS_AUTOCONFIG'
} as const;

/* ==========================================================================
 * 本地化（i18n）
 *
 * 上面所有导出都是**中文源表**：字段、顺序、类型一律不变，check-px4-params 与
 * 既有单测继续按原样读取它们。英文界面不要直接显示这里的 label / hint，
 * 而是用下面这些纯函数按 locale 取本地化副本：
 *
 *   localizeParamTable('pidAngle', currentLocale())    // PanelParam[]
 *   localizeParamTable('pidRate', currentLocale())     // { axis, params }[]（含轴名）
 *   localizeParamTable('cal', currentLocale()).accelId // keyed 表保留键名
 *   localizePanelUse('battery', currentLocale())       // 按 PanelUse 平铺成 PanelParam[]
 *   localizeParamLabel('battery', 'BAT1_SOURCE', locale)
 *
 * 文案在 en / zh-CN 主词典的 full.full-paramnames.* 下；zh-CN 值就是上表原句。
 * 词条尚未合并时回退到上表的中文原句（不显示 key）。函数不依赖 Svelte，
 * node:test 可直接 import；locale 由调用方传入，默认 'zh-CN' 保持旧行为。
 * 界面要随语言切换立即更新时，请在 $derived / 重建函数里读 currentLocale()，
 * 不要只在模块初始化时调用一次。
 * ========================================================================== */

/** 可本地化的参数表 id（与 PX4_* 源表一一对应；pidRate 是唯一带轴分组的表）。 */
export type ParamTableId =
  | 'pidRate'
  | 'pidAngle'
  | 'pidPos'
  | 'pidLimit'
  | 'battery'
  | 'failsafe'
  | 'fence'
  | 'rcMap'
  | 'rcCalib'
  | 'cal'
  | 'ekf'
  | 'airspeed'
  | 'preflight'
  | 'wizard'
  | 'outputProtocol'
  | 'rcAxes';

/** localizeParamTable 的返回类型：形状与同名源表一致，只把文字换成本地化文案。 */
export type LocalizedParamTable = {
  pidRate: { axis: string; params: PanelParam[] }[];
  pidAngle: PanelParam[];
  pidPos: PanelParam[];
  pidLimit: PanelParam[];
  battery: PanelParam[];
  failsafe: PanelParam[];
  fence: PanelParam[];
  rcMap: PanelParam[];
  rcCalib: { [K in keyof typeof PX4_RC_CALIB]: PanelParam };
  cal: { [K in keyof typeof PX4_CAL]: PanelParam };
  ekf: PanelParam[];
  airspeed: PanelParam[];
  preflight: { [K in keyof typeof PX4_PREFLIGHT]: PanelParam };
  wizard: { [K in keyof typeof PX4_WIZARD]: PanelParam };
  outputProtocol: PanelParam[];
  rcAxes: { param: string; text: string }[];
};

/** 词典命名空间（与 .tmp/i18n-frags/full-paramnames.json 一致）。 */
const PARAM_TABLE_SLUG: Record<ParamTableId, string> = {
  pidRate: 'pid-rate',
  pidAngle: 'pid-angle',
  pidPos: 'pid-pos',
  pidLimit: 'pid-limit',
  battery: 'battery',
  failsafe: 'failsafe',
  fence: 'fence',
  rcMap: 'rc-map',
  rcCalib: 'rc-calib',
  cal: 'cal',
  ekf: 'ekf',
  airspeed: 'airspeed',
  preflight: 'preflight',
  wizard: 'wizard',
  outputProtocol: 'output-protocol',
  rcAxes: 'rc-axes'
};

const PARAM_KEY_PREFIX = 'full.full-paramnames.';

/** 取一条本地化文案；词条未合并（hasMessage=false）时回退到中文原句。 */
function localizedText(key: string, fallback: string, locale: UiLocale): string {
  return hasMessage(key) ? translate(locale, key) : fallback;
}

function localizeParamEntry(table: Exclude<ParamTableId, 'rcAxes'>, param: PanelParam, locale: UiLocale): PanelParam {
  const base = PARAM_KEY_PREFIX + PARAM_TABLE_SLUG[table] + '.' + param.name + '.';
  return {
    ...param,
    label: localizedText(base + 'label', param.label, locale),
    hint: localizedText(base + 'hint', param.hint, locale)
  };
}

function localizeKeyed<T extends Record<string, PanelParam>>(
  table: Exclude<ParamTableId, 'rcAxes'>,
  raw: T,
  locale: UiLocale
): { [K in keyof T]: PanelParam } {
  const out = {} as { [K in keyof T]: PanelParam };
  for (const k of Object.keys(raw) as (keyof T & string)[]) {
    out[k] = localizeParamEntry(table, raw[k], locale);
  }
  return out;
}

function localizeAxis(axis: string, locale: UiLocale): string {
  const id = /Roll|横滚/i.test(axis)
    ? 'roll'
    : /Pitch|俯仰/i.test(axis)
      ? 'pitch'
      : /Yaw|偏航/i.test(axis)
        ? 'yaw'
        : null;
  if (id === null) return axis;
  return localizedText(PARAM_KEY_PREFIX + 'axis.' + id, axis, locale);
}

function localizeRcAxisText(axis: { param: string; text: string }, locale: UiLocale): string {
  return localizedText(PARAM_KEY_PREFIX + 'rc-axes.' + axis.param + '.text', axis.text, locale);
}

function rawPanelParams(table: Exclude<ParamTableId, 'rcAxes'>): readonly PanelParam[] {
  switch (table) {
    case 'pidRate':
      return PX4_PID_RATE.flatMap((g) => g.params);
    case 'pidAngle':
      return PX4_PID_ANGLE;
    case 'pidPos':
      return PX4_PID_POS;
    case 'pidLimit':
      return PX4_PID_LIMIT;
    case 'battery':
      return PX4_BATTERY;
    case 'failsafe':
      return PX4_FAILSAFE;
    case 'fence':
      return PX4_FENCE;
    case 'rcMap':
      return PX4_RC_MAP;
    case 'rcCalib':
      return Object.values(PX4_RC_CALIB);
    case 'cal':
      return Object.values(PX4_CAL);
    case 'ekf':
      return PX4_EKF;
    case 'airspeed':
      return PX4_AIRSPEED;
    case 'preflight':
      return Object.values(PX4_PREFLIGHT);
    case 'wizard':
      return Object.values(PX4_WIZARD);
    case 'outputProtocol':
      return PX4_OUTPUT_PROTOCOL;
  }
}

/**
 * 取一张参数表的本地化副本（形状与源表相同）。
 *
 * 例：localizeParamTable('pidAngle', currentLocale()) → PanelParam[]；
 *     localizeParamTable('pidRate', currentLocale()) → { axis, params }[]；
 *     localizeParamTable('cal', currentLocale()).accelId → PanelParam。
 * 参数名（name）永远保持固件原名，不翻译。
 */
export function localizeParamTable<K extends ParamTableId>(table: K, locale?: UiLocale): LocalizedParamTable[K];
export function localizeParamTable(table: ParamTableId, locale: UiLocale = 'zh-CN'): unknown {
  switch (table) {
    case 'pidRate':
      return PX4_PID_RATE.map((g) => ({
        axis: localizeAxis(g.axis, locale),
        params: g.params.map((p) => localizeParamEntry('pidRate', p, locale))
      }));
    case 'pidAngle':
      return PX4_PID_ANGLE.map((p) => localizeParamEntry('pidAngle', p, locale));
    case 'pidPos':
      return PX4_PID_POS.map((p) => localizeParamEntry('pidPos', p, locale));
    case 'pidLimit':
      return PX4_PID_LIMIT.map((p) => localizeParamEntry('pidLimit', p, locale));
    case 'battery':
      return PX4_BATTERY.map((p) => localizeParamEntry('battery', p, locale));
    case 'failsafe':
      return PX4_FAILSAFE.map((p) => localizeParamEntry('failsafe', p, locale));
    case 'fence':
      return PX4_FENCE.map((p) => localizeParamEntry('fence', p, locale));
    case 'rcMap':
      return PX4_RC_MAP.map((p) => localizeParamEntry('rcMap', p, locale));
    case 'rcCalib':
      return localizeKeyed('rcCalib', PX4_RC_CALIB, locale);
    case 'cal':
      return localizeKeyed('cal', PX4_CAL, locale);
    case 'ekf':
      return PX4_EKF.map((p) => localizeParamEntry('ekf', p, locale));
    case 'airspeed':
      return PX4_AIRSPEED.map((p) => localizeParamEntry('airspeed', p, locale));
    case 'preflight':
      return localizeKeyed('preflight', PX4_PREFLIGHT, locale);
    case 'wizard':
      return localizeKeyed('wizard', PX4_WIZARD, locale);
    case 'outputProtocol':
      return PX4_OUTPUT_PROTOCOL.map((p) => localizeParamEntry('outputProtocol', p, locale));
    case 'rcAxes':
      return PX4_RC_AXES.map((a) => ({ param: a.param, text: localizeRcAxisText(a, locale) }));
  }
}

/** 按 name 取一条本地化 PanelParam；表里没有这个名字时返回 undefined。 */
export function localizePanelParam(
  table: ParamTableId,
  name: string,
  locale: UiLocale = 'zh-CN'
): PanelParam | undefined {
  if (table === 'rcAxes') return undefined;
  const param = rawPanelParams(table).find((p) => p.name === name);
  return param === undefined ? undefined : localizeParamEntry(table, param, locale);
}

/** 按 name 取本地化短标签；找不到时退回参数名本身（不显示空白控件）。 */
export function localizeParamLabel(table: ParamTableId, name: string, locale: UiLocale = 'zh-CN'): string {
  return localizePanelParam(table, name, locale)?.label ?? name;
}

/** 按 name 取本地化说明；找不到时返回空串。 */
export function localizeParamHint(table: ParamTableId, name: string, locale: UiLocale = 'zh-CN'): string {
  return localizePanelParam(table, name, locale)?.hint ?? '';
}

/**
 * 按面板用途（PanelUse）取本地化后的平铺 PanelParam[]。
 * pidRate 会丢掉轴分组；要保留轴分组请用 localizeParamTable('pidRate', locale)。
 * 'actuator' 对应输出协议表 PX4_OUTPUT_PROTOCOL（其余 PX4_OUTPUT_CHANNELS 只有参数名）。
 */
export function localizePanelUse(use: PanelUse, locale: UiLocale = 'zh-CN'): PanelParam[] {
  switch (use) {
    case 'pidRate':
      return localizeParamTable('pidRate', locale).flatMap((g) => g.params);
    case 'pidAngle':
      return localizeParamTable('pidAngle', locale);
    case 'pidPos':
      return localizeParamTable('pidPos', locale);
    case 'pidLimit':
      return localizeParamTable('pidLimit', locale);
    case 'battery':
      return localizeParamTable('battery', locale);
    case 'failsafe':
      return localizeParamTable('failsafe', locale);
    case 'fence':
      return localizeParamTable('fence', locale);
    case 'rcMap':
      return localizeParamTable('rcMap', locale);
    case 'rcCalib':
      return Object.values(localizeParamTable('rcCalib', locale));
    case 'actuator':
      return localizeParamTable('outputProtocol', locale);
    case 'preflight':
      return Object.values(localizeParamTable('preflight', locale));
    case 'wizard':
      return Object.values(localizeParamTable('wizard', locale));
    case 'calib':
      return Object.values(localizeParamTable('cal', locale));
    case 'ekf':
      return localizeParamTable('ekf', locale);
    case 'airspeed':
      return localizeParamTable('airspeed', locale);
  }
}
