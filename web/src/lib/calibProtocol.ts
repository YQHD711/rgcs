/**
 * 传感器校准的**飞控协议层**——两套固件、两套流程，这里把它们放在一处，
 * 并且把「发什么命令」也放进来。
 *
 * 为什么命令也放这里：命令的**参数位就是命令本体**，而它曾经被散落在三个面板里
 * 各写一遍，于是出现了「罗盘校准发 param7=1（那是 ESC 电调校准）」这种
 * 界面上完全看不出来的错误。现在只有本文件能构造校准命令。
 *
 * ## 两套固件的差别（都是照 QGC 源码核对的）
 *
 * ### PX4：飞控全自动，地面站只显示
 *   地面站发一条 PREFLIGHT_CALIBRATION(241)，然后**什么都由飞控决定**：
 *   它自己检测机体静止、自己确认这一面、自己进入下一面，用 STATUSTEXT
 *   以 [cal] 前缀播报进度。用户摆好之后**不需要点任何按钮**。
 *
 *   [cal] calibration started: 2 accel
 *   [cal] down orientation detected
 *   [cal] down side done, rotate to a different side
 *   [cal] progress <42>
 *   [cal] calibration done: accel
 *   [cal] calibration failed: <原因>
 *   [cal] calibration cancelled
 *   （另有副作用文本，如 motion during calibration，出现在 failed 之前）
 *
 * ### ArduPilot：双向握手
 *   发 241 之后，飞控反过来发 **COMMAND_LONG(42429)** 告诉地面站「请摆第 N 面」，
 *   用户摆好后地面站再发 42429 回去（param1 = 面编号）。飞控采样完再发下一条。
 *   顺序是**固定的**：水平 → 左 → 右 → 机头朝下 → 机尾朝下 → 倒扣。
 *   最后飞控发 42429 param1=16777215(SUCCESS) 或 16777216(FAILED)。
 *
 *   这条流程是从 QGC 的 APMSensorsComponentController::
 *   _handleCmdLongAccelcalVehiclePos 抄的。第一版我们在 STATUSTEXT 里找
 *   「Place vehicle ...」猜进度——猜不到就永远停在第一步，而且没有任何提示。
 */

import { translate, type MessageKey, type UiLocale } from './i18n/translate.ts';

const zhC = (key: MessageKey): string => translate('zh-CN', key);
/** 飞控说的六个面。命名沿用 QGC，不用 1..6 —— 数字看不出是哪一面。 */
export type CalSide = 'level' | 'nose' | 'left' | 'tail' | 'right' | 'flipped';

/** 校准类型（PX4 的 [cal] 里那个词） */
export type CalType = 'accel' | 'mag' | 'gyro' | 'airspeed' | 'level' | 'baro' | 'unknown';

/** 一条 [cal] 消息解析出来的动作 */
export type CalEvent =
  | { kind: 'started'; calType: CalType; version: number; supported: boolean }
  | { kind: 'side-begin'; side: CalSide }
  | { kind: 'side-done'; side: CalSide }
  | { kind: 'side-dup'; side: CalSide }
  | { kind: 'progress'; percent: number }
  | { kind: 'done'; calType: CalType }
  | { kind: 'failed'; reason: string }
  | { kind: 'cancelled' }
  /** 不是 [cal] 前缀：飞控在 failed 之前会先说明原因（motion during calibration 等） */
  | { kind: 'detail'; text: string }
  | { kind: 'none' };

/**
 * 飞控日志里的 side 词 -> 我们的 CalSide。
 *
 * 注意 down 是**水平**（机腹朝下、正常摆放），up 才是倒扣。
 * front 是机头朝下（front side down），back 是机尾朝下。
 */
const SIDE_WORDS: Record<string, CalSide> = {
  down: 'level',
  up: 'flipped',
  left: 'left',
  right: 'right',
  front: 'nose',
  back: 'tail'
};

/** 建议的摆放顺序（与 QGC PX4SensorsOrientation.js 的 sideIds 一致） */
export const SIDE_ORDER: CalSide[] = ['level', 'nose', 'left', 'tail', 'right', 'flipped'];

/**
 * ArduPilot 六面校准的**固定**顺序。飞控按这个顺序推进，
 * 地面站只能跟着走——不能像 PX4 那样自己挑省力的下一面。
 */
export const APM_ORDER: CalSide[] = ['level', 'left', 'right', 'nose', 'tail', 'flipped'];

/** 相对的两面——从一面到它的对面要翻 180 度 */
const OPPOSITE: Record<CalSide, CalSide> = {
  level: 'flipped',
  flipped: 'level',
  nose: 'tail',
  tail: 'nose',
  left: 'right',
  right: 'left'
};

/**
 * 建议下一面该摆哪（**只对 PX4 有意义**，它接受任意顺序）。
 *
 * 规则：优先相邻的 90 度翻面；倒扣留到最后（最难摆）；没有相邻的就挑一个没做过的。
 */
export function suggestNext(current: CalSide | null, done: CalSide[]): CalSide | null {
  let best: CalSide | null = null;
  let bestCost = Infinity;
  for (let i = 0; i < SIDE_ORDER.length; i++) {
    const side = SIDE_ORDER[i]!;
    if (side === current) continue;
    if (done.includes(side)) continue;
    let cost = i;
    if (current !== null && OPPOSITE[current] === side) cost += 100;
    if (side === 'flipped') cost += 10;
    if (cost < bestCost) {
      best = side;
      bestCost = cost;
    }
  }
  return best;
}

/** PX4 支持的可视化校准版本（QGC: _supportedFirmwareCalVersion = 2） */
export const PX4_CAL_VERSION = 2;

/**
 * 解析一条 STATUSTEXT。不是校准消息就返回 none。大小写不敏感。
 *
 * **顺序很重要**：failed / cancelled / done 必须在 started 之前判，
 * 因为 calibration started: 2 accel 与 calibration done: accel 都含 calibration。
 */
export function parseCalText(raw: string): CalEvent {
  const text = raw.trim();
  // MAVLink 会把尖括号转义成 &lt; &gt;（QGC 也做了这个替换）
  const unescaped = text.replace(/&lt;/g, '<').replace(/&gt;/g, '>');
  if (!unescaped.toLowerCase().startsWith('[cal]')) {
    return { kind: 'detail', text: unescaped };
  }
  const body = unescaped.slice(5).trim();
  const lower = body.toLowerCase();

  // progress <N>
  if (lower.startsWith('progress')) {
    const rawN = body.slice('progress'.length).replace(/[<>]/g, '').trim();
    const n = Number(rawN);
    if (Number.isFinite(n)) return { kind: 'progress', percent: Math.max(0, Math.min(100, n)) };
    return { kind: 'none' };
  }

  // calibration started: <version> <type>
  if (lower.startsWith('calibration started:')) {
    const parts = body.slice('calibration started:'.length).trim().split(/\s+/);
    const version = Number(parts[0] ?? '');
    const t = (parts[1] ?? '').toLowerCase();
    const calType: CalType =
      t === 'accel' || t === 'mag' || t === 'gyro' || t === 'airspeed' || t === 'level' || t === 'baro'
        ? (t as CalType)
        : 'unknown';
    return {
      kind: 'started',
      calType,
      version: Number.isFinite(version) ? version : -1,
      supported: version === PX4_CAL_VERSION
    };
  }

  // calibration done: <type>
  if (lower.startsWith('calibration done')) {
    const t = body
      .slice('calibration done'.length)
      .replace(/^[:\s]+/, '')
      .trim()
      .toLowerCase();
    const calType: CalType =
      t === 'accel' || t === 'mag' || t === 'gyro' || t === 'airspeed' || t === 'level' || t === 'baro'
        ? (t as CalType)
        : 'unknown';
    return { kind: 'done', calType };
  }

  // calibration cancelled / failed[: reason]
  if (lower.startsWith('calibration cancelled')) return { kind: 'cancelled' };
  if (lower.startsWith('calibration failed')) {
    const reason = body
      .slice('calibration failed'.length)
      .replace(/^[:\s]+/, '')
      .trim();
    return { kind: 'failed', reason };
  }

  // <side> side already completed
  const dup = /^(\w+)\s+side\s+already\s+completed/i.exec(body);
  if (dup !== null) {
    const side = SIDE_WORDS[dup[1]!.toLowerCase()];
    return side === undefined ? { kind: 'none' } : { kind: 'side-dup', side };
  }

  // <side> orientation detected
  const begin = /^(\w+)\s+orientation\s+detected/i.exec(body);
  if (begin !== null) {
    const side = SIDE_WORDS[begin[1]!.toLowerCase()];
    return side === undefined ? { kind: 'none' } : { kind: 'side-begin', side };
  }

  // <side> side done, rotate to a different side
  const done = /^(\w+)\s+side\s+done/i.exec(body);
  if (done !== null) {
    const side = SIDE_WORDS[done[1]!.toLowerCase()];
    return side === undefined ? { kind: 'none' } : { kind: 'side-done', side };
  }

  return { kind: 'none' };
}

/** 面的中文名（界面上用） */
export const SIDE_LABEL: Record<CalSide, string> = {
  level: zhC('full.full-studio.calibProtocol.level'),
  nose: zhC('full.full-studio.calibProtocol.noseDown'),
  tail: zhC('full.full-studio.calibProtocol.tailDown'),
  left: zhC('full.full-studio.calibProtocol.leftSideDown'),
  right: zhC('full.full-studio.calibProtocol.rightSideDown'),
  flipped: zhC('full.full-studio.calibProtocol.flipped')
};

/** 面的操作提示 */
export const SIDE_HINT: Record<CalSide, string> = {
  level: zhC('full.full-studio.calibProtocol.noseForwardFuselageLevel'),
  nose: zhC('full.full-studio.calibProtocol.noseDown90DegreesNose'),
  tail: zhC('full.full-studio.calibProtocol.tailDown90DegreesNose'),
  left: zhC('full.full-studio.calibProtocol.rollLeft90Degrees'),
  right: zhC('full.full-studio.calibProtocol.rollRight90Degrees'),
  flipped: zhC('full.full-studio.calibProtocol.fuselageFlipped180DegreesHardest')
};

/**
 * 每个面的目标姿态（度）。
 *
 * **pitch 的符号：正 = 机头抬起**（MAVLink ATTITUDE.pitch 的约定）。
 * 倒扣用 roll=180；wrap180 之后 +180 与 -180 是同一姿态，由 deviation 处理。
 */
export const SIDE_TARGET: Record<CalSide, { roll: number; pitch: number }> = {
  level: { roll: 0, pitch: 0 },
  left: { roll: -90, pitch: 0 },
  right: { roll: 90, pitch: 0 },
  nose: { roll: 0, pitch: -90 },
  tail: { roll: 0, pitch: 90 },
  flipped: { roll: 180, pitch: 0 }
};

/** 角度归一化到 [-180, 180] */
export function wrap180(a: number): number {
  return ((((a + 180) % 360) + 360) % 360) - 180;
}

/**
 * 当前姿态（度）与某个面的**最大轴偏差**（度）。
 *
 * 取两轴的较大值而不是欧氏距离：用户摆的时候是两个轴各自归位，
 * 「还差 12 度」比「欧氏距离 17」更能指导他往哪边转。
 *
 * **只有 180 度的目标才处理「正负等价」**：否则 pos(roll=-90) 在 curRoll=+90 时
 * 会算出 |90 + (-90)| = 0，左倾和右倾同时判「已到位」。
 */
export function deviation(side: CalSide, curRoll: number, curPitch: number): number {
  const t = SIDE_TARGET[side];
  const dr = Math.abs(wrap180(curRoll - t.roll));
  const dp = Math.abs(wrap180(curPitch - t.pitch));
  const isHalfTurn = Math.abs(t.roll) === 180 || Math.abs(t.pitch) === 180;
  const r = isHalfTurn ? Math.min(dr, Math.abs(wrap180(curRoll + t.roll))) : dr;
  const p = isHalfTurn ? Math.min(dp, Math.abs(wrap180(curPitch + t.pitch))) : dp;
  return Math.max(r, p);
}

/** 「摆好了」的阈值（度）。飞控容差 3–10，人手重复精度 2–3，取 5 两边都不冤。 */
export const READY_DEG = 5;

// ---------------------------------------------------------------------------
// 命令：**校准命令只能在这里构造**
// ---------------------------------------------------------------------------

/** MAV_CMD_PREFLIGHT_CALIBRATION */
export const CAL_CMD = 241;
/** MAV_CMD_DO_START_MAG_CAL（ArduPilot 罗盘） */
export const DO_START_MAG_CAL = 42424;
/** MAV_CMD_DO_CANCEL_MAG_CAL（ArduPilot 罗盘取消） */
export const DO_CANCEL_MAG_CAL = 42426;
/** MAV_CMD_ACCELCAL_VEHICLE_POS（ArduPilot 逐面确认） */
export const ACCELCAL_VEHICLE_POS = 42429;

/**
 * 241 的合法参数位（逐行照抄 QGC 的 Vehicle::startCalibration）。
 *
 * 这张表是本项目的**唯一事实来源**，服务端 command_cmd.rs 里有一份同样的校验。
 * 参数位写错不会有任何报错——飞控会去执行另一件完全不同的事。
 */
export type PreflightKind =
  | 'gyro'
  | 'mag'
  | 'accel6'
  | 'accelSimple'
  | 'level'
  | 'baro'
  | 'airspeed'
  /** ArduPilot 的气压/空速共用 param3（QGC: CalibrationAPMPressureAirspeed） */
  | 'apmAirspeed';

export function preflightParams(kind: PreflightKind): Record<string, number> {
  switch (kind) {
    case 'gyro':
      return { param1: 1 };
    case 'mag':
      // PX4 的罗盘；ArduPilot 走 42424（见下面 startMagCal）
      return { param2: 1 };
    case 'accel6':
      // 六面加速度计：**两边都是 param5=1**
      return { param5: 1 };
    case 'accelSimple':
      // 只有 ArduPilot 有「简单」校准
      return { param5: 4 };
    case 'level':
      // 水平（板子安装偏移）：param5=2。**不是 param6！**
      return { param5: 2 };
    case 'baro':
      return { param3: 1 };
    case 'airspeed':
      // PX4 用 param6=2（1 已废弃）
      return { param6: 2 };
    case 'apmAirspeed':
      // ArduPilot 的气压与空速是同一个 param3
      return { param3: 1 };
  }
}

/** 取消正在进行的 PX4 校准：**全 0**（QGC 的 Vehicle::stopCalibration） */
export function cancelParams(): Record<string, number> {
  return { param1: 0, param2: 0, param3: 0, param4: 0, param5: 0, param6: 0, param7: 0 };
}

/**
 * ArduPilot 罗盘校准的掩码。
 *
 * param1 = 位掩码（bit0 = 罗盘 1 … bit2 = 罗盘 3），param3 = 完成后保存。
 * 只校第一个罗盘是最常见的用法，多罗盘时由调用方给掩码。
 */
export function startMagCalParams(mask = 1): Record<string, number> {
  return { param1: mask, param2: 0, param3: 1, param4: 0, param5: 0 };
}

/**
 * ACCELCAL_VEHICLE_POS 的面编号（ArduPilot 方言的枚举值，**不是**我们自己的编号）。
 *
 *   1 LEVEL  2 LEFT  3 RIGHT  4 NOSEDOWN  5 NOSEUP  6 BACK
 *
 * 注意 NOSEUP=5 对应的是「机尾朝下」（机头抬起），Back=6 是倒扣。
 */
export const ACCELCAL_POS: Record<CalSide, number> = {
  level: 1,
  left: 2,
  right: 3,
  nose: 4,
  tail: 5,
  flipped: 6
};

/** 飞控用这两个值代替面编号来收尾 */
export const ACCELCAL_POS_SUCCESS = 16777215;
export const ACCELCAL_POS_FAILED = 16777216;

/** 42429 的 param1 -> 我们的面；不是面编号就返回 null */
export function sideFromAccelcalPos(pos: number): CalSide | null {
  for (const [side, v] of Object.entries(ACCELCAL_POS)) {
    if (v === pos) return side as CalSide;
  }
  return null;
}

/** MAG_CAL_STATUS 的取值（MAG_CAL_REPORT.cal_status） */
export const MAG_CAL_SUCCESS = 4;

/** 罗盘校准的状态文案 **/
export const MAG_CAL_STATUS_LABEL: Record<number, string> = {
  0: zhC('full.full-studio.calibProtocol.accepted'),
  1: zhC('full.full-studio.calibProtocol.rejected'),
  2: zhC('full.full-studio.calibProtocol.failed'),
  3: zhC('full.full-studio.calibProtocol.largeHeadingDeviation'),
  4: zhC('full.full-studio.calibProtocol.success'),
  5: zhC('full.full-studio.calibProtocol.radiusCalibrationFailed')
};

// ---------------------------------------------------------------------------
// PX4 的罗盘校准：**也是六面引导**，不是「转圈转够了就行」
// ---------------------------------------------------------------------------

/**
 * PX4 的 `SENS_MAG_SIDES`（旧名 `CAL_MAG_SIDES`）位掩码 → 六个面。
 *
 * 位定义照 QGC 的 PX4SensorsComponentController（`_handleUASTextMessage`）：
 *
 *   bit0 = tail down      bit1 = nose down    bit2 = left
 *   bit3 = right          bit4 = upside down  bit5 = down
 *
 * 这个参数告诉地面站「这次校准要摆哪几面」。默认值是 0x3F（六面全要），
 * 但用户可以关掉某几面（比如机肚子里那面不好翻），所以界面必须照它显示——
 * 全都画出来会让用户去摆一个飞控根本不等的面，然后永远等不到 done。
 */
export const MAG_SIDE_BITS: { side: CalSide; bit: number }[] = [
  { side: 'tail', bit: 0 },
  { side: 'nose', bit: 1 },
  { side: 'left', bit: 2 },
  { side: 'right', bit: 3 },
  { side: 'flipped', bit: 4 },
  { side: 'level', bit: 5 }
];

/** 位掩码 → 本次要摆的面（按 MAG_SIDE_BITS 的顺序）。mask 为 0/未知时给六面全要 */
export function magSidesFromMask(mask: number): CalSide[] {
  if (!Number.isFinite(mask) || mask <= 0) return SIDE_ORDER.slice();
  const out: CalSide[] = [];
  for (const { side, bit } of MAG_SIDE_BITS) {
    if ((mask & (1 << bit)) !== 0) out.push(side);
  }
  return out.length > 0 ? out : SIDE_ORDER.slice();
}

/**
 * 罗盘每个面的做法。
 *
 * 与加速度计的区别：加速度计是「摆好别动，飞控采一帧重力」；
 * 罗盘是「在这个朝向下绕竖直轴转一圈，飞控要采到各方向的磁场向量」。
 */
export const MAG_SIDE_HINT: Record<CalSide, string> = {
  level: zhC('full.full-studio.calibProtocol.levelWithBellyDownRotate'),
  nose: zhC('full.full-studio.calibProtocol.noseDownRotateAFull'),
  tail: zhC('full.full-studio.calibProtocol.tailDownRotateAFull'),
  left: zhC('full.full-studio.calibProtocol.leftSideDownRotateA'),
  right: zhC('full.full-studio.calibProtocol.rightSideDownRotateA'),
  flipped: zhC('full.full-studio.calibProtocol.flippedBellyUpRotateA')
};

const SIDE_LABEL_KEYS: Record<CalSide, MessageKey> = {
  level: 'full.full-studio.calibProtocol.level',
  nose: 'full.full-studio.calibProtocol.noseDown',
  tail: 'full.full-studio.calibProtocol.tailDown',
  left: 'full.full-studio.calibProtocol.leftSideDown',
  right: 'full.full-studio.calibProtocol.rightSideDown',
  flipped: 'full.full-studio.calibProtocol.flipped'
};
const SIDE_HINT_KEYS: Record<CalSide, MessageKey> = {
  level: 'full.full-studio.calibProtocol.noseForwardFuselageLevel',
  nose: 'full.full-studio.calibProtocol.noseDown90DegreesNose',
  tail: 'full.full-studio.calibProtocol.tailDown90DegreesNose',
  left: 'full.full-studio.calibProtocol.rollLeft90Degrees',
  right: 'full.full-studio.calibProtocol.rollRight90Degrees',
  flipped: 'full.full-studio.calibProtocol.fuselageFlipped180DegreesHardest'
};
const MAG_STATUS_KEYS: Record<number, MessageKey> = {
  0: 'full.full-studio.calibProtocol.accepted',
  1: 'full.full-studio.calibProtocol.rejected',
  2: 'full.full-studio.calibProtocol.failed',
  3: 'full.full-studio.calibProtocol.largeHeadingDeviation',
  4: 'full.full-studio.calibProtocol.success',
  5: 'full.full-studio.calibProtocol.radiusCalibrationFailed'
};
const MAG_SIDE_HINT_KEYS: Record<CalSide, MessageKey> = {
  level: 'full.full-studio.calibProtocol.levelWithBellyDownRotate',
  nose: 'full.full-studio.calibProtocol.noseDownRotateAFull',
  tail: 'full.full-studio.calibProtocol.tailDownRotateAFull',
  left: 'full.full-studio.calibProtocol.leftSideDownRotateA',
  right: 'full.full-studio.calibProtocol.rightSideDownRotateA',
  flipped: 'full.full-studio.calibProtocol.flippedBellyUpRotateA'
};

/** 按 locale 取面的名称（旧 SIDE_LABEL 为 zh-CN 兼容常量）。 */
export function sideLabel(side: CalSide, locale: UiLocale = 'zh-CN'): string {
  return translate(locale, SIDE_LABEL_KEYS[side]);
}

/** 加速度计每个面的摆放提示。 */
export function sideHint(side: CalSide, locale: UiLocale = 'zh-CN'): string {
  return translate(locale, SIDE_HINT_KEYS[side]);
}

/** 罗盘每个面的旋转提示。 */
export function magSideHint(side: CalSide, locale: UiLocale = 'zh-CN'): string {
  return translate(locale, MAG_SIDE_HINT_KEYS[side]);
}

/** 罗盘校准状态；未知状态返回空串，由调用方决定回退文本。 */
export function magCalStatusLabel(status: number, locale: UiLocale = 'zh-CN'): string {
  const key = MAG_STATUS_KEYS[status];
  return key === undefined ? '' : translate(locale, key);
}
