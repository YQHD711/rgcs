/**
 * 飞行模式表与相关字段常量。
 *
 * **为什么放前端而不是后端**：模式编号的含义随**机架类型**变化——
 * ArduCopter 的 5 是 LOITER，ArduPlane 的 5 是 FBWA，Rover 又是别的。
 * 后端只发 custom_mode 数字（proto/frames.md 字段 37），由前端按机型翻译，
 * 这样换机型只改这一张表，不用动协议。
 *
 * **固件维度（PX4 支持）**：
 * 同一个 `custom_mode` 数字在两套固件里含义完全错位——ArduCopter 的 6 是 RTL，
 * PX4 的 6 是 OFFBOARD。所以这里不仅有"机型表"，还有"固件表"：
 * 调用方必须先给出 `autopilot`（3=ArduPilot，12=PX4，见 HEARTBEAT.autopilot），
 * 再给 `custom_mode`。见 [`modeName`]。
 *
 * 目前实现了两个固件：
 *   * ArduPilot → ArduCopter 4.x 表（我们验证过的唯一机型，Plane/Rover 未实现）
 *   * PX4       → main_mode/sub_mode 组合表
 * 其他固件、以及两套表里没有的编号，一律退化成 `mode N`——
 * 显示"不认识"比显示一个错误的模式名安全得多。
 */

import { translate, type MessageKey, type UiLocale } from './i18n/translate.ts';

/** 纯模块不在 Svelte 运行时里：优先显式 locale；省略时读 setLang 写入的 rgcs.lang（Node/测试下回退 zh-CN）。 */
function runtimeLocale(): UiLocale {
  try {
    const ls = (globalThis as { localStorage?: { getItem(k: string): string | null } }).localStorage;
    return ls?.getItem('rgcs.lang') === 'en' ? 'en' : 'zh-CN';
  } catch {
    return 'zh-CN';
  }
}
const tr = (key: MessageKey, params?: Record<string, string | number>): string =>
  translate(runtimeLocale(), key, params);
import { FIELDS_BY_NAME } from './fields';
import { getWriteBuffer, hasSeen } from '../state/telemetry';

function idOf(name: string): number {
  const f = FIELDS_BY_NAME.get(name);
  if (f === undefined)
    throw new Error(
      tr('full.full-studio.vehicleMode.fieldTableHasNo') +
        name +
        tr('full.full-studio.vehicleMode.updateThisWhenTheField')
    );
  return f.id;
}

export const F_ARMED = idOf('armed');
export const F_CUSTOM_MODE = idOf('custom_mode');
export const F_SYS_STATUS = idOf('system_status');
export const F_LINK_QUALITY = idOf('link_quality');
export const F_BATT_VOLTAGE = idOf('battery_voltage');
export const F_BATT_CURRENT = idOf('battery_current');
export const F_BATT_REMAIN = idOf('battery_remaining');
export const F_AUTOPILOT = idOf('autopilot');

/* ==========================================================================
 * 固件（MAV_AUTOPILOT）
 * ========================================================================== */

/** HEARTBEAT.autopilot = MAV_AUTOPILOT_ARDUPILOTMEGA */
export const AUTOPILOT_ARDUPILOT = 3;
/** HEARTBEAT.autopilot = MAV_AUTOPILOT_PX4 */
export const AUTOPILOT_PX4 = 12;
/**
 * [`readAutopilot`] 在**还没收到心跳**时的返回值。
 * 故意用 -1 而不是 0——MAV_AUTOPILOT_GENERIC 就是 0，用 0 会把"不知道"说成一种固件。
 */
export const AUTOPILOT_UNKNOWN = -1;

/**
 * 当前飞控的 autopilot 枚举值（没收到心跳时返回 [`AUTOPILOT_UNKNOWN`]）。
 *
 * **为什么读写入端**（`getWriteBuffer`）而不是渲染用的 snapshot：
 * 参数面板 / 校准面板自己不做 `commit()`（那是渲染循环和少数面板的事），
 * 而 autopilot 是心跳里的**常量**，不存在"读一半"的撕裂问题。
 * 如果读 snapshot，这几个面板就得依赖"别处恰好 commit 过"，
 * 一旦那个面板被关掉，固件判断会莫名其妙地变回"未知"。
 */
export function readAutopilot(): number {
  if (!hasSeen(F_AUTOPILOT)) return AUTOPILOT_UNKNOWN;
  const v = getWriteBuffer()[F_AUTOPILOT]!;
  return Number.isFinite(v) ? Math.round(v) : AUTOPILOT_UNKNOWN;
}

export function isArduPilot(autopilot: number): boolean {
  return autopilot === AUTOPILOT_ARDUPILOT;
}

export function isPx4(autopilot: number): boolean {
  return autopilot === AUTOPILOT_PX4;
}

/** 固件的人话名，给面板标题/提示用 */
export function autopilotName(autopilot: number): string {
  if (isArduPilot(autopilot)) return 'ArduPilot';
  if (isPx4(autopilot)) return 'PX4';
  if (autopilot === AUTOPILOT_UNKNOWN) return tr('full.full-studio.vehicleMode.unknownNoHeartbeatYet');
  return 'autopilot ' + autopilot;
}

/* ==========================================================================
 * ArduPilot / ArduCopter
 * ========================================================================== */

/** ArduCopter 4.x 的模式编号（0..27）。来源：ArduCopter/mode.h 的 Mode::Number */
const COPTER_MODES: Record<number, string> = {
  0: 'STABILIZE',
  1: 'ACRO',
  2: 'ALT_HOLD',
  3: 'AUTO',
  4: 'GUIDED',
  5: 'LOITER',
  6: 'RTL',
  7: 'CIRCLE',
  9: 'LAND',
  11: 'DRIFT',
  13: 'SPORT',
  14: 'FLIP',
  15: 'AUTOTUNE',
  16: 'POSHOLD',
  17: 'BRAKE',
  18: 'THROW',
  19: 'AVOID_ADSB',
  20: 'GUIDED_NOGPS',
  21: 'SMART_RTL',
  22: 'FLOWHOLD',
  23: 'FOLLOW',
  24: 'ZIGZAG',
  25: 'SYSTEMID',
  26: 'AUTOROTATE',
  27: 'AUTO_RTL'
};

/**
 * ArduCopter 的快捷模式按钮（[0,2,5,16,6,9,3,4]）。
 * 不是全部 28 个，只放现场真会切的（Mission Planner 的下拉也是按场景挑）。
 * 放在这里而不是面板里，是为了让"哪套固件有哪些模式"只有一处定义。
 */
const COPTER_QUICK_MODES: readonly number[] = [0, 2, 5, 16, 6, 9, 3, 4];

/**
 * ArduCopter 模式名。
 *
 * 保留这个名字（而不是只留 [`modeName`]）是有意的：有些调用点拿到的**本来就是
 * ArduCopter 编号**——例如 WizardPanel 读的 `FLTMODE1..6` 参数值，那是
 * ArduPilot 专有参数，值是 ArduCopter 的 Mode::Number，跟 PX4 无关。
 * 那种地方用这个函数比硬塞一个 autopilot 参数更准确。
 */
export function copterModeName(m: number): string {
  return COPTER_MODES[m] ?? 'mode ' + m;
}

/* ==========================================================================
 * PX4
 * ========================================================================== */

/**
 * PX4 的 `custom_mode` 编码。**这是真机上量出来的，和最初写的正好反了。**
 *
 * ## 编码
 *
 * PX4 的 `px4_custom_mode` 是个 union：
 * ```c
 * union px4_custom_mode {
 *     struct {
 *         uint16_t reserved;   // bit 0..15
 *         uint8_t  main_mode;  // bit 16..23
 *         uint8_t  sub_mode;   // bit 24..31
 *     } bits;
 *     uint32_t data;
 * };
 * ```
 *
 * 所以 **`data = sub_mode << 24 | main_mode << 16`**，sub 在高字节。
 *
 * ## 最初写错了
 *
 * 第一版按 `main << 16 | sub` 写（把 sub 放在低 16 位）。
 * 真机（PX4 1.18.0-rc，串口 COM14）一验就露了：
 * ```
 * HEARTBEAT.custom_mode = 50593792 = 0x03040000
 *   按错的编码解 -> main = 50593792 / 65536 = 772   <- main_mode 是 uint8，772 非法
 *   按正确的解 -> main = (0x03040000 >> 16) & 0xFF = 4 (AUTO)
 *                 sub  = (0x03040000 >> 24) & 0xFF = 3 (LOITER)
 *   -> AUTO.LOITER   <- 当时飞控确实在悬停模式，对上了
 * ```
 *
 * `MAIN_MODE_(x) = x << 16` 那句（QGC 头文件里确实这么写）是对的——
 * 它只说明 main 在 bit16，没说 sub 在哪。我当初把"sub 在低位"当成了默认。
 *
 * ## 为什么用乘法而不是 `>>`
 * `custom_mode` 经遥测走的是 f32 字段；取值范围 < 2^32 时 f32 已经不精确，
 * 但算术拆分不依赖"这个数一定小于 2^31"这种隐含假设，读代码的人也更容易看懂。
 */
export function px4CustomMode(main: number, sub = 0): number {
  return sub * 16_777_216 + main * 65_536;
}

/**
 * 把 `custom_mode` 转成 **`DO_SET_MODE` 要发的参数**。
 *
 * ## 这是一个真机撞出来的坑：两个方向的编码不同
 *
 * | 方向 | 编码 |
 * |---|---|
 * | HEARTBEAT.custom_mode（飞控 → GCS） | `sub << 24 \| main << 16`（PX4） |
 * | DO_SET_MODE.param2/param3（GCS → 飞控） | **`param2 = main` 数值，`param3 = sub` 数值** |
 *
 * 我们原来把 HEARTBEAT 的编码原样发回去，PX4 全部回：
 * ```
 * MAV_RESULT_DENIED + STATUSTEXT "Unsupported main mode"
 * ```
 * 连 `MANUAL` 都不行——因为它解 `param2 >> 16` 得到的是 0。
 *
 * 真机实测（PX4 1.18）：
 * ```
 * param1=1 param2=1 param3=0  -> result=0  (MANUAL)
 * param1=1 param2=3 param3=0  -> result=0  (POSCTL)
 * param1=1 param2=4 param3=3  -> result=0  (AUTO.LOITER)
 * ```
 *
 * ArduPilot 那边是**另一种**：它的 `param2` 就是模式编号（0..27），`param3` 不用。
 * 所以返回的两个值对 ArduPilot 来说就是 `(custom_mode, 0)`。
 */
export function modeCommandParams(autopilot: number, customMode: number): { param2: number; param3: number } {
  if (!isPx4(autopilot)) {
    // ArduPilot：param2 = 模式编号，param3 忽略
    return { param2: customMode, param3: 0 };
  }
  const { main, sub } = px4Split(customMode);
  return { param2: main, param3: sub };
}

/** PX4 MAIN_MODE。0 不是合法值（0 = 未设置），所以表里没有 */
const PX4_MAIN: Record<number, string> = {
  1: 'MANUAL',
  2: 'ALTCTL',
  3: 'POSCTL',
  4: 'AUTO',
  5: 'ACRO',
  6: 'OFFBOARD',
  7: 'STABILIZED',
  8: 'RATTITUDE',
  9: 'SIMPLE',
  10: 'TERMINATION',
  11: 'ALTITUDE_CRUISE'
};

/** PX4 SUB_MODE_AUTO（只在 main_mode = 4 时有意义）。7 是保留位（曾是 RTGS），故意不填 */
const PX4_AUTO_SUB: Record<number, string> = {
  1: 'READY',
  2: 'TAKEOFF',
  3: 'LOITER',
  4: 'MISSION',
  5: 'RTL',
  6: 'LAND',
  8: 'FOLLOW_TARGET',
  9: 'PRECLAND',
  10: 'VTOL_TAKEOFF',
  19: 'GUIDED_COURSE'
};

/** PX4 SUB_MODE_POSCTL（只在 main_mode = 3 时有意义）。sub = 0 就是 POSCTL 本身，不单列 */
const PX4_POSCTL_SUB: Record<number, string> = {
  1: 'ORBIT',
  2: 'SLOW'
};

/** MAIN_MODE 的中文注解（面板上的小字，不是模式名本身） */
const PX4_MAIN_ZH: Record<number, string> = {
  get 1() {
    return tr('full.full-studio.vehicleMode.manualDirectStickInputNo');
  },
  get 2() {
    return tr('full.full-studio.vehicleMode.altholdAttitudeStabilizationAltitudeHold');
  },
  get 3() {
    return tr('full.full-studio.vehicleMode.loiterPositionHoldGpsOptical');
  },
  get 4() {
    return tr('full.full-studio.vehicleMode.autoBehaviourDependsOnSubmode');
  },
  get 5() {
    return tr('full.full-studio.vehicleMode.acroDirectRateControlWill');
  },
  get 6() {
    return tr('full.full-studio.vehicleMode.externalControlControlOwnedBy');
  },
  get 7() {
    return tr('full.full-studio.vehicleMode.stabilizeAttitudeStabilizationNoAltitude');
  },
  get 8() {
    return tr('full.full-studio.vehicleMode.stabilizeRattitudeIsDeprecated');
  },
  get 9() {
    return tr('full.full-studio.vehicleMode.simpleModeReservedNotEnabled');
  },
  get 10() {
    return tr('full.full-studio.vehicleMode.terminationImmediateMotorStopAnd');
  },
  get 11() {
    return tr('full.full-studio.vehicleMode.altitudeCruise');
  }
};

/** SUB_MODE_AUTO 的中文注解 */
const PX4_AUTO_ZH: Record<number, string> = {
  get 1() {
    return tr('full.full-studio.vehicleMode.standby');
  },
  get 2() {
    return tr('full.full-studio.vehicleMode.takeoff');
  },
  get 3() {
    return tr('full.full-studio.vehicleMode.hover');
  },
  get 4() {
    return tr('full.full-studio.vehicleMode.mission');
  },
  get 5() {
    return tr('full.full-studio.vehicleMode.rtl');
  },
  get 6() {
    return tr('full.full-studio.vehicleMode.land');
  },
  get 8() {
    return tr('full.full-studio.vehicleMode.followTarget');
  },
  get 9() {
    return tr('full.full-studio.vehicleMode.precisionLanding');
  },
  get 10() {
    return tr('full.full-studio.vehicleMode.vtolTakeoff');
  },
  get 19() {
    return tr('full.full-studio.vehicleMode.guidedCourse');
  }
};

/**
 * 把 custom_mode 拆成 (main, sub)。
 *
 * **两个字段都必须掩码成 8 位。**
 *
 * 第一版是 `const main = Math.floor(m / 65536)`（没掩码）——
 * 真机上 `custom_mode = 0x03040000` 时它算出 `main = 772`，
 * 而 main_mode 是 uint8，772 非法，于是整个模式名退化成 `mode 50593792`。
 *
 * 正确拆法（结构体是 `reserved(16) | main(8) | sub(8)`）：
 *   main = (m / 65536) & 0xFF   ->  0x04 = AUTO
 *   sub  = (m / 16777216) & 0xFF -> 0x03 = LOITER
 *   -> AUTO.LOITER
 */
function px4Split(m: number): { main: number; sub: number } {
  return {
    main: Math.floor(m / 65_536) & 0xff,
    sub: Math.floor(m / 16_777_216) & 0xff
  };
}

/** AUTO 的子模式名；sub = 0 表示"没给子模式"，不是错误 */
function px4AutoSubName(sub: number): string {
  const n = PX4_AUTO_SUB[sub];
  if (n !== undefined) return n;
  // EXTERNAL1..8 是给机载程序注册的自定义模式预留的连续段
  if (sub >= 11 && sub <= 18) return 'EXTERNAL' + (sub - 10);
  if (sub === 0) return '';
  return 'sub' + sub;
}

/** PX4 模式名：`MANUAL` / `POSCTL` / `AUTO.MISSION` / `POSCTL.ORBIT` 这种 */
function px4ModeName(m: number): string {
  const { main, sub } = px4Split(m);
  const mainName = PX4_MAIN[main];
  // main 不认识（含 0）就整体不认识：这时候 sub 的含义也无从谈起
  if (mainName === undefined) return 'mode ' + m;
  if (main === 4) {
    const s = px4AutoSubName(sub);
    return s === '' ? 'AUTO' : 'AUTO.' + s;
  }
  // POSCTL 的 sub 0 就是 POSCTL 本身，只有 ORBIT/SLOW 才加后缀
  if (main === 3 && sub !== 0) {
    const s = PX4_POSCTL_SUB[sub];
    return s === undefined ? 'POSCTL.sub' + sub : 'POSCTL.' + s;
  }
  return mainName;
}

/** PX4 模式的中文注解；没有注解时返回空串 */
function px4ModeDetail(m: number): string {
  const { main, sub } = px4Split(m);
  if (main === 4) {
    const zh = PX4_AUTO_ZH[sub];
    if (zh !== undefined) return zh;
    if (sub >= 11 && sub <= 18)
      return (
        tr('full.full-studio.vehicleMode.externalMode') +
        (sub - 10) +
        tr('full.full-studio.vehicleMode.onboardProgramInControl')
      );
    if (sub === 0) return tr('full.full-studio.vehicleMode.autoNoSubmodeSpecified');
    return '';
  }
  if (main === 3) {
    if (sub === 1) return tr('full.full-studio.vehicleMode.orbit');
    if (sub === 2) return tr('full.full-studio.vehicleMode.positionSlow');
    return tr('full.full-studio.vehicleMode.loiterPositionHoldGpsOptical');
  }
  return PX4_MAIN_ZH[main] ?? '';
}

/**
 * PX4 快捷模式按钮。
 *
 * 与 ArduCopter 那张表**不能共用**：两套编号在同一批数字上含义不同
 * （6 = RTL vs OFFBOARD），共用就是拿命开玩笑。
 *
 * 为什么不放 AUTO.TAKEOFF：起飞由 DO_TAKEOFF 命令触发（面板上本来就有"起飞"按钮），
 * 单独切到 TAKEOFF 模式时飞控会先进去等着起飞指令，反而容易让人误以为已经在飞。
 * STABILIZED 放进来是因为它是 PX4 的"兜底手动模式"（对应 ArduCopter 的 STABILIZE）。
 */
const PX4_QUICK_MODES: readonly number[] = [
  px4CustomMode(1), // MANUAL
  px4CustomMode(2), // ALTCTL 定高
  px4CustomMode(3), // POSCTL 定点
  px4CustomMode(7), // STABILIZED 增稳
  px4CustomMode(4, 3), // AUTO.LOITER 悬停
  px4CustomMode(4, 4), // AUTO.MISSION 任务
  px4CustomMode(4, 5), // AUTO.RTL 返航
  px4CustomMode(4, 6) // AUTO.LAND 降落
];

/* ==========================================================================
 * 按固件选表
 * ========================================================================== */

/**
 * 模式名。
 *
 *   autopilot == 3  → ArduCopter 表（与改造前完全一致）
 *   autopilot == 12 → PX4 表
 *   其他            → `mode N`（N 就是 custom_mode 原值）
 *
 * **未知固件一律不认识**：宁可在屏幕上看到 `mode 5`，也不要看见一个
 * 别人的固件语义的 'LOITER'——现场看错模式名的代价是误判飞机在干什么。
 */
export function modeName(autopilot: number, customMode: number): string {
  if (isPx4(autopilot)) return px4ModeName(customMode);
  if (isArduPilot(autopilot)) return copterModeName(customMode);
  return 'mode ' + customMode;
}

/**
 * 模式的中文一句话解释（UI 上的小字，**不是**模式名）。
 *
 * ArduPilot 返回空串：现有界面从来没用中文模式名，加进去等于改动现有观感。
 * PX4 返回中文是因为 PX4 的模式名（ALTCTL / POSCTL / OFFBOARD）对普通用户不直观。
 */
export function modeDetail(autopilot: number, customMode: number): string {
  if (isPx4(autopilot)) return px4ModeDetail(customMode);
  return '';
}

/** 模式编号的原始文本：PX4 用 main/sub + 十六进制（QGC 也是这么显示） */
export function modeCodeText(autopilot: number, customMode: number): string {
  if (isPx4(autopilot)) {
    const { main, sub } = px4Split(customMode);
    const hex = customMode.toString(16).toUpperCase().padStart(8, '0');
    return 'main ' + main + ' / sub ' + sub + ' · 0x' + hex;
  }
  return 'mode ' + customMode;
}

/** ArduCopter 的模式颜色：自动模式偏蓝、手动模式偏绿、降落/返航偏橙 —— 一眼分辨风险 */
function copterModeColor(m: number): string {
  if (m === 6 || m === 9 || m === 21 || m === 27) return '#ffb020'; // RTL / LAND / SMART_RTL / AUTO_RTL
  if (m === 3 || m === 4 || m === 20 || m === 23) return '#4aa3ff'; // AUTO / GUIDED / GUIDED_NOGPS / FOLLOW
  if (m === 0 || m === 1 || m === 2 || m === 11 || m === 13) return '#35d07f'; // 手动类
  return '#cfe3f5';
}

/**
 * PX4 的模式颜色，按 main_mode 分类（不是按逐个模式列）：
 *   TERMINATION            → 橙（比返航更该警惕：会直接停机）
 *   AUTO.RTL / AUTO.LAND   → 橙（飞行器自己在动，人不再直接操纵）
 *   AUTO 其余 / OFFBOARD   → 蓝（自动类）
 *   MANUAL/ALTCTL/POSCTL/ACRO/STABILIZED → 绿（人直接操纵）
 *
 * POSCTL 归到"手动类"是有意的：PX4 的 POSCTL 仍然吃摇杆输入，只是加了位置保持，
 * 风险等级和 ALTCTL 一样；这和 ArduCopter 的 LOITER 不同（那边 LOITER 的摇杆
 * 只在有限范围内起作用），所以没有照抄 ArduPilot 的分类。
 */
function px4ModeColor(m: number): string {
  const { main, sub } = px4Split(m);
  if (main === 10) return '#ffb020'; // TERMINATION
  if (main === 4) {
    if (sub === 5 || sub === 6) return '#ffb020'; // AUTO.RTL / AUTO.LAND
    return '#4aa3ff';
  }
  if (main === 6) return '#4aa3ff'; // OFFBOARD
  if (main === 1 || main === 2 || main === 3 || main === 5 || main === 7) return '#35d07f';
  return '#cfe3f5';
}

export function modeColor(autopilot: number, customMode: number): string {
  if (isPx4(autopilot)) return px4ModeColor(customMode);
  if (isArduPilot(autopilot)) return copterModeColor(customMode);
  // 未知固件：不用任何"按语义分类"的颜色，避免颜色本身在暗示模式含义
  return '#cfe3f5';
}

/**
 * 快捷模式按钮的编号表（按固件选）。
 *
 * 未知固件返回 ArduPilot 那一套：此时心跳还没到，按钮全部禁用、
 * 文本也显示 '—'，这张表只是为了让 `{#each}` 有个占位长度。
 */
export function quickModes(autopilot: number): readonly number[] {
  return isPx4(autopilot) ? PX4_QUICK_MODES : COPTER_QUICK_MODES;
}

/**
 * 「返航」按钮要切的模式编号。
 *
 * **这是接 PX4 时最容易出人命的一处**：面板原来把 RTL 写死成 `setMode(6)`，
 * 而 6 在 PX4 里是 **OFFBOARD**——点"返航"会把控制权交给机载程序，
 * 飞机不会回来。PX4 的 RTL 是 AUTO 的子模式，即 `4 << 16 | 5`。
 */
export function rtlMode(autopilot: number): number {
  return isPx4(autopilot) ? px4CustomMode(4, 5) : 6; // ArduCopter 6 = RTL
}

/* ==========================================================================
 * 系统状态 / 解锁
 * ========================================================================== */

/** MAV_STATE（HEARTBEAT.system_status）→ 人话 */
const SYS_STATUS_NAMES: Record<number, string> = {
  0: 'UNINIT',
  1: 'BOOT',
  2: 'CALIBRATING',
  3: 'STANDBY',
  4: 'ACTIVE',
  5: 'CRITICAL',
  6: 'EMERGENCY',
  7: 'POWEROFF',
  8: 'FLIGHT_TERMINATION'
};

export function sysStatusName(s: number): string {
  return SYS_STATUS_NAMES[s] ?? 'state ' + s;
}

/** 系统状态是否算健康（STANDBY / ACTIVE 正常，其余要显眼提示） */
export function sysStatusHealthy(s: number): boolean {
  return s === 3 || s === 4;
}

/**
 * 哪些模式下**不允许解锁**（**仅 ArduCopter**）。
 *
 * 依据实测（2026-12-07）：在 LAND(9) 模式下点解锁，飞控回 `result=4`（FAILED）。
 * 这类模式分两种：
 *   * 自动类（AUTO / RTL / SMART_RTL / AUTO_RTL）—— 需要任务或 home，未解锁时没有意义
 *   * LAND —— 飞控要求已解锁才允许进入，反过来在 LAND 里也不允许解锁
 *
 * 手动类（STABILIZE / ALT_HOLD / LOITER / POSHOLD / GUIDED / ACRO）都可以直接解锁。
 *
 * **这不是飞控文档里的完整规则**（还有 AUTO_OPTIONS 之类会影响），
 * 但覆盖了实际会遇到的情况；不确定的模式一律按"允许"处理 ——
 * 宁可让飞控自己拒绝并回 result=4，也不要在 UI 上拦住一个其实能解锁的模式。
 */
const NO_ARM_MODES = new Set([3, 6, 9, 21, 27]);

/**
 * 该模式下能不能解锁。
 *
 * PX4：**一律允许**。PX4 的前置检查（preflight check）看的是传感器/EKF/电池/
 * 遥控校准，与当前飞行模式无关，没有 ArduCopter 那种"某些模式不许解锁"的规则。
 * 按上面同一条原则（不确定就允许，让飞控自己拒并回 result=4）。
 *
 * 未知固件：一律允许。原来的实现会把任意数字按 ArduCopter 规则判，
 * 那等于拿别人的表去猜，没必要。
 */
export function canArmInMode(autopilot: number, customMode: number): boolean {
  if (isArduPilot(autopilot)) return !NO_ARM_MODES.has(customMode);
  return true;
}

/** 给用户的解释；允许解锁时返回空串 */
export function armBlockReason(autopilot: number, customMode: number): string {
  if (canArmInMode(autopilot, customMode)) return '';
  return copterModeName(customMode) + tr('full.full-studio.vehicleMode.modeDoesNotAllowArming');
}
