/**
 * 机架几何与电机旋向 —— **转录自 ArduPilot 自己的电机矩阵**，不是这里凭印象画的。
 *
 * 来源：`libraries/AP_Motors/AP_MotorsMatrix.cpp`（Copter-4.5 分支）的
 * `setup_*_matrix()`，以及 `AP_MotorsMatrix.h` 的
 * `AP_MOTORS_MATRIX_YAW_FACTOR_CW = -1` / `AP_MOTORS_MATRIX_YAW_FACTOR_CCW = 1`。
 * 帧类别 / 帧类型枚举取自 `AP_Motors_Class.h`。
 *
 * ## 为什么必须照抄固件
 *
 * 装机时这张图是**接线依据**：用户照着它确认「几号电机在哪个角、该往哪边转」。
 * 画错一个转向就会装反桨，飞机一起飞就翻。上一版四个电机画成同一个方向
 * （只反映参数极性），就是这个错误。
 *
 * ## 三种表项（对应固件的三种 add_motor 签名）
 *
 *   'a'  MotorDef      [angle, yaw, order]         → x = cos(angle), y = sin(angle)
 *   'r'  MotorDefRaw   [roll_fac, pitch_fac, yaw, order] → x = pitch_fac, y = -roll_fac
 *   'd'  add_motor(5)  [roll_deg, pitch_deg, yaw, order] → x = cos(pitch_deg), y = sin(roll_deg)
 *
 * 坐标系：机体 FRD 的俯视投影，**x 向前、y 向右**。
 * 固件里 `roll_fac = cos(angle + 90)`、`pitch_fac = cos(angle)`，
 * 而正的 roll 系数意味着电机在**左侧**（左侧电机推力让机体右滚），所以 y = -roll_fac。
 *
 * ## testOrder 是 DO_MOTOR_TEST 的 param1
 *
 * 固件的 `output_test_seq(motor_seq, pwm)` 是按 `_test_order` 找电机的，
 * **param1 不是电机号**。Quad X 下测试序号 2 对应的是电机 4。
 * 界面按钮按电机号显示，发送时必须换成这个序号。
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
/** 旋向（俯视）。'NONE' = 该电机不参与偏航差动（固件 yaw 系数为 0） */
export type Spin = 'CW' | 'CCW' | 'NONE';

export interface MotorSpec {
  /** 电机号（1 起，对应 SERVOn_FUNCTION 的 Motor n） */
  no: number;
  /** 前向分量（+ 前 / − 后） */
  x: number;
  /** 右向分量（+ 右 / − 左） */
  y: number;
  /** 旋向 */
  spin: Spin;
  /** 固件测试序号 = `MAV_CMD_DO_MOTOR_TEST` 的 param1 */
  testOrder: number;
}

export interface Airframe {
  /** FRAME_CLASS */
  frameClass: number;
  /** FRAME_TYPE */
  frameType: number;
  /** 显示名，例如「四轴 · X 型」 */
  name: string;
  motors: MotorSpec[];
}

const CW = -1;
const CCW = 1;

type Kind = 'a' | 'r' | 'd';

interface FrameDef {
  name: string;
  kind: Kind;
  /** 每行一个电机，字段含义随 kind 变化；数组下标 + 1 = 电机号 */
  rows: number[][];
}

/** FRAME_CLASS 的中文名（与 AP_Motors::motor_frame_class 一一对应） */
const CLASS_NAMES: Record<number, string> = {
  get 1() {
    return tr('full.full-studio.airframe.quad');
  },
  get 2() {
    return tr('full.full-studio.airframe.hexa');
  },
  get 3() {
    return tr('full.full-studio.airframe.octa');
  },
  get 4() {
    return tr('full.full-studio.airframe.octaX8Coaxial');
  },
  5: 'Y6',
  get 12() {
    return tr('full.full-studio.airframe.dodeca');
  },
  get 14() {
    return tr('full.full-studio.airframe.deca');
  }
};

/** FRAME_TYPE 的中文名（与 AP_Motors::motor_frame_type 一一对应） */
const TYPE_NAMES: Record<number, string> = {
  get 0() {
    return tr('full.full-studio.airframe.plus');
  },
  get 1() {
    return tr('full.full-studio.airframe.x');
  },
  get 2() {
    return tr('full.full-studio.airframe.v');
  },
  get 3() {
    return tr('full.full-studio.airframe.h');
  },
  get 4() {
    return tr('full.full-studio.airframe.vTail');
  },
  get 5() {
    return tr('full.full-studio.airframe.aTail');
  },
  get 6() {
    return tr('full.full-studio.airframe.plusOppositeRotation');
  },
  10: 'Y6B',
  11: 'Y6F',
  get 12() {
    return tr('full.full-studio.airframe.xBetaflightNumbering');
  },
  get 13() {
    return tr('full.full-studio.airframe.xDjiNumbering');
  },
  get 14() {
    return tr('full.full-studio.airframe.xClockwiseNumbering');
  },
  get 15() {
    return tr('full.full-studio.airframe.i');
  },
  get 18() {
    return tr('full.full-studio.airframe.xBetaflightNumberingOppositeRotation');
  },
  19: 'Y4'
};

// ---- 四轴（FRAME_CLASS = 1）----
const QUAD: Record<number, FrameDef> = {
  0: {
    get name() {
      return tr('full.full-studio.airframe.plus');
    },
    kind: 'a',
    rows: [
      [90, CCW, 2],
      [-90, CCW, 4],
      [0, CW, 1],
      [180, CW, 3]
    ]
  },
  1: {
    get name() {
      return tr('full.full-studio.airframe.x');
    },
    kind: 'a',
    rows: [
      [45, CCW, 1],
      [-135, CCW, 3],
      [-45, CW, 4],
      [135, CW, 2]
    ]
  },
  2: {
    get name() {
      return tr('full.full-studio.airframe.v');
    },
    kind: 'a',
    rows: [
      [45, 0.7981, 1],
      [-135, 1.0, 3],
      [-45, -0.7981, 4],
      [135, -1.0, 2]
    ]
  },
  3: {
    get name() {
      return tr('full.full-studio.airframe.h');
    },
    kind: 'a',
    rows: [
      [45, CW, 1],
      [-135, CW, 3],
      [-45, CCW, 4],
      [135, CCW, 2]
    ]
  },
  4: {
    get name() {
      return tr('full.full-studio.airframe.vTail');
    },
    kind: 'd',
    rows: [
      [60, 60, 0, 1],
      [0, -160, CW, 3],
      [-60, -60, 0, 4],
      [0, 160, CCW, 2]
    ]
  },
  5: {
    get name() {
      return tr('full.full-studio.airframe.aTail');
    },
    kind: 'd',
    rows: [
      [60, 60, 0, 1],
      [0, -160, CCW, 3],
      [-60, -60, 0, 4],
      [0, 160, CW, 2]
    ]
  },
  6: {
    get name() {
      return tr('full.full-studio.airframe.plusOppositeRotation');
    },
    kind: 'a',
    rows: [
      [90, CW, 2],
      [-90, CW, 4],
      [0, CCW, 1],
      [180, CCW, 3]
    ]
  },
  12: {
    get name() {
      return tr('full.full-studio.airframe.xBetaflightNumbering');
    },
    kind: 'a',
    rows: [
      [135, CW, 2],
      [45, CCW, 1],
      [-135, CCW, 3],
      [-45, CW, 4]
    ]
  },
  13: {
    get name() {
      return tr('full.full-studio.airframe.xDjiNumbering');
    },
    kind: 'a',
    rows: [
      [45, CCW, 1],
      [-45, CW, 4],
      [-135, CCW, 3],
      [135, CW, 2]
    ]
  },
  14: {
    get name() {
      return tr('full.full-studio.airframe.xClockwiseNumbering');
    },
    kind: 'a',
    rows: [
      [45, CCW, 1],
      [135, CW, 2],
      [-135, CCW, 3],
      [-45, CW, 4]
    ]
  },
  18: {
    get name() {
      return tr('full.full-studio.airframe.xBetaflightNumberingOppositeRotation');
    },
    kind: 'a',
    rows: [
      [135, CCW, 2],
      [45, CW, 1],
      [-135, CW, 3],
      [-45, CCW, 4]
    ]
  },
  19: {
    name: 'Y4',
    kind: 'r',
    rows: [
      [-1.0, 1.0, CCW, 1],
      [0.0, -1.0, CW, 2],
      [0.0, -1.0, CCW, 3],
      [1.0, 1.0, CW, 4]
    ]
  }
};

// ---- 六轴（FRAME_CLASS = 2）----
const HEXA: Record<number, FrameDef> = {
  0: {
    get name() {
      return tr('full.full-studio.airframe.plus');
    },
    kind: 'a',
    rows: [
      [0, CW, 1],
      [180, CCW, 4],
      [-120, CW, 5],
      [60, CCW, 2],
      [-60, CCW, 6],
      [120, CW, 3]
    ]
  },
  1: {
    get name() {
      return tr('full.full-studio.airframe.x');
    },
    kind: 'a',
    rows: [
      [90, CW, 2],
      [-90, CCW, 5],
      [-30, CW, 6],
      [150, CCW, 3],
      [30, CCW, 1],
      [-150, CW, 4]
    ]
  },
  3: {
    get name() {
      return tr('full.full-studio.airframe.h');
    },
    kind: 'r',
    rows: [
      [-1.0, 0.0, CW, 2],
      [1.0, 0.0, CCW, 5],
      [1.0, 1.0, CW, 6],
      [-1.0, -1.0, CCW, 3],
      [-1.0, 1.0, CCW, 1],
      [1.0, -1.0, CW, 4]
    ]
  },
  13: {
    get name() {
      return tr('full.full-studio.airframe.xDjiNumbering');
    },
    kind: 'a',
    rows: [
      [30, CCW, 1],
      [-30, CW, 6],
      [-90, CCW, 5],
      [-150, CW, 4],
      [150, CCW, 3],
      [90, CW, 2]
    ]
  },
  14: {
    get name() {
      return tr('full.full-studio.airframe.xClockwiseNumbering');
    },
    kind: 'a',
    rows: [
      [30, CCW, 1],
      [90, CW, 2],
      [150, CCW, 3],
      [-150, CW, 4],
      [-90, CCW, 5],
      [-30, CW, 6]
    ]
  }
};

// ---- 八轴（FRAME_CLASS = 3）----
const OCTA: Record<number, FrameDef> = {
  0: {
    get name() {
      return tr('full.full-studio.airframe.plus');
    },
    kind: 'a',
    rows: [
      [0, CW, 1],
      [180, CW, 5],
      [45, CCW, 2],
      [135, CCW, 4],
      [-45, CCW, 8],
      [-135, CCW, 6],
      [-90, CW, 7],
      [90, CW, 3]
    ]
  },
  1: {
    get name() {
      return tr('full.full-studio.airframe.x');
    },
    kind: 'a',
    rows: [
      [22.5, CW, 1],
      [-157.5, CW, 5],
      [67.5, CCW, 2],
      [157.5, CCW, 4],
      [-22.5, CCW, 8],
      [-112.5, CCW, 6],
      [-67.5, CW, 7],
      [112.5, CW, 3]
    ]
  },
  2: {
    get name() {
      return tr('full.full-studio.airframe.v');
    },
    kind: 'r',
    rows: [
      [0.83, 0.34, CW, 7],
      [-0.67, -0.32, CW, 3],
      [0.67, -0.32, CCW, 6],
      [-0.5, -1.0, CCW, 4],
      [1.0, 1.0, CCW, 8],
      [-0.83, 0.34, CCW, 2],
      [-1.0, 1.0, CW, 1],
      [0.5, -1.0, CW, 5]
    ]
  },
  3: {
    get name() {
      return tr('full.full-studio.airframe.h');
    },
    kind: 'r',
    rows: [
      [-1.0, 1.0, CW, 1],
      [1.0, -1.0, CW, 5],
      [-1.0, 0.333, CCW, 2],
      [-1.0, -1.0, CCW, 4],
      [1.0, 1.0, CCW, 8],
      [1.0, -0.333, CCW, 6],
      [1.0, 0.333, CW, 7],
      [-1.0, -0.333, CW, 3]
    ]
  },
  13: {
    get name() {
      return tr('full.full-studio.airframe.xDjiNumbering');
    },
    kind: 'a',
    rows: [
      [22.5, CCW, 1],
      [-22.5, CW, 8],
      [-67.5, CCW, 7],
      [-112.5, CW, 6],
      [-157.5, CCW, 5],
      [157.5, CW, 4],
      [112.5, CCW, 3],
      [67.5, CW, 2]
    ]
  },
  14: {
    get name() {
      return tr('full.full-studio.airframe.xClockwiseNumbering');
    },
    kind: 'a',
    rows: [
      [22.5, CCW, 1],
      [67.5, CW, 2],
      [112.5, CCW, 3],
      [157.5, CW, 4],
      [-157.5, CCW, 5],
      [-112.5, CW, 6],
      [-67.5, CCW, 7],
      [-22.5, CW, 8]
    ]
  },
  15: {
    get name() {
      return tr('full.full-studio.airframe.i');
    },
    kind: 'r',
    rows: [
      [0.333, -1.0, CW, 5],
      [-0.333, 1.0, CW, 1],
      [1.0, -1.0, CCW, 6],
      [0.333, 1.0, CCW, 8],
      [-0.333, -1.0, CCW, 4],
      [-1.0, 1.0, CCW, 2],
      [-1.0, -1.0, CW, 3],
      [1.0, 1.0, CW, 7]
    ]
  }
};

// ---- 八轴同轴（FRAME_CLASS = 4）----
const OCTAQUAD: Record<number, FrameDef> = {
  0: {
    get name() {
      return tr('full.full-studio.airframe.plus');
    },
    kind: 'a',
    rows: [
      [0, CCW, 1],
      [-90, CW, 7],
      [180, CCW, 5],
      [90, CW, 3],
      [-90, CCW, 8],
      [0, CW, 2],
      [90, CCW, 4],
      [180, CW, 6]
    ]
  },
  1: {
    get name() {
      return tr('full.full-studio.airframe.x');
    },
    kind: 'a',
    rows: [
      [45, CCW, 1],
      [-45, CW, 7],
      [-135, CCW, 5],
      [135, CW, 3],
      [-45, CCW, 8],
      [45, CW, 2],
      [135, CCW, 4],
      [-135, CW, 6]
    ]
  },
  2: {
    get name() {
      return tr('full.full-studio.airframe.v');
    },
    kind: 'a',
    rows: [
      [45, 0.7981, 1],
      [-45, -0.7981, 7],
      [-135, 1.0, 5],
      [135, -1.0, 3],
      [-45, 0.7981, 8],
      [45, -0.7981, 2],
      [135, 1.0, 4],
      [-135, -1.0, 6]
    ]
  },
  3: {
    get name() {
      return tr('full.full-studio.airframe.h');
    },
    kind: 'a',
    rows: [
      [45, CW, 1],
      [-45, CCW, 7],
      [-135, CW, 5],
      [135, CCW, 3],
      [-45, CW, 8],
      [45, CCW, 2],
      [135, CW, 4],
      [-135, CCW, 6]
    ]
  },
  12: {
    get name() {
      return tr('full.full-studio.airframe.xBetaflightNumbering');
    },
    kind: 'a',
    rows: [
      [135, CW, 3],
      [45, CCW, 1],
      [-135, CCW, 5],
      [-45, CW, 7],
      [135, CCW, 4],
      [45, CW, 2],
      [-135, CW, 6],
      [-45, CCW, 8]
    ]
  },
  14: {
    get name() {
      return tr('full.full-studio.airframe.xClockwiseNumbering');
    },
    kind: 'a',
    rows: [
      [45, CCW, 1],
      [45, CW, 2],
      [135, CW, 3],
      [135, CCW, 4],
      [-135, CCW, 5],
      [-135, CW, 6],
      [-45, CW, 7],
      [-45, CCW, 8]
    ]
  },
  18: {
    get name() {
      return tr('full.full-studio.airframe.xBetaflightNumberingOppositeRotation');
    },
    kind: 'a',
    rows: [
      [135, CCW, 3],
      [45, CW, 1],
      [-135, CW, 5],
      [-45, CCW, 7],
      [135, CW, 4],
      [45, CCW, 2],
      [-135, CCW, 6],
      [-45, CW, 8]
    ]
  }
};

// ---- 十二轴（FRAME_CLASS = 12）----
const DODECAHEXA: Record<number, FrameDef> = {
  0: {
    get name() {
      return tr('full.full-studio.airframe.plus');
    },
    kind: 'a',
    rows: [
      [0, CCW, 1],
      [0, CW, 2],
      [60, CW, 3],
      [60, CCW, 4],
      [120, CCW, 5],
      [120, CW, 6],
      [180, CW, 7],
      [180, CCW, 8],
      [-120, CCW, 9],
      [-120, CW, 10],
      [-60, CW, 11],
      [-60, CCW, 12]
    ]
  },
  1: {
    get name() {
      return tr('full.full-studio.airframe.x');
    },
    kind: 'a',
    rows: [
      [30, CCW, 1],
      [30, CW, 2],
      [90, CW, 3],
      [90, CCW, 4],
      [150, CCW, 5],
      [150, CW, 6],
      [-150, CW, 7],
      [-150, CCW, 8],
      [-90, CCW, 9],
      [-90, CW, 10],
      [-30, CW, 11],
      [-30, CCW, 12]
    ]
  }
};

// ---- Y6（FRAME_CLASS = 5）----
const Y6: Record<number, FrameDef> = {
  10: {
    name: 'Y6B',
    kind: 'r',
    rows: [
      [-1.0, 0.5, CW, 1],
      [-1.0, 0.5, CCW, 2],
      [0.0, -1.0, CW, 3],
      [0.0, -1.0, CCW, 4],
      [1.0, 0.5, CW, 5],
      [1.0, 0.5, CCW, 6]
    ]
  },
  11: {
    name: 'Y6F',
    kind: 'r',
    rows: [
      [0.0, -1.0, CCW, 3],
      [-1.0, 0.5, CCW, 1],
      [1.0, 0.5, CCW, 5],
      [0.0, -1.0, CW, 4],
      [-1.0, 0.5, CW, 2],
      [1.0, 0.5, CW, 6]
    ]
  },
  // 其它帧类型在固件里落到 default 分支
  0: {
    name: 'Y6',
    kind: 'r',
    rows: [
      [-1.0, 0.666, CCW, 2],
      [1.0, 0.666, CW, 5],
      [1.0, 0.666, CCW, 6],
      [0.0, -1.333, CW, 4],
      [-1.0, 0.666, CW, 1],
      [0.0, -1.333, CCW, 3]
    ]
  }
};

// ---- 十轴（FRAME_CLASS = 14）----
const DECA: Record<number, FrameDef> = {
  0: {
    get name() {
      return tr('full.full-studio.airframe.plus');
    },
    kind: 'a',
    rows: [
      [0, CCW, 1],
      [36, CW, 2],
      [72, CCW, 3],
      [108, CW, 4],
      [144, CCW, 5],
      [180, CW, 6],
      [-144, CCW, 7],
      [-108, CW, 8],
      [-72, CCW, 9],
      [-36, CW, 10]
    ]
  },
  1: {
    get name() {
      return tr('full.full-studio.airframe.x');
    },
    kind: 'a',
    rows: [
      [18, CCW, 1],
      [54, CW, 2],
      [90, CCW, 3],
      [126, CW, 4],
      [162, CCW, 5],
      [-162, CW, 6],
      [-126, CCW, 7],
      [-90, CW, 8],
      [-54, CCW, 9],
      [-18, CW, 10]
    ]
  }
};
// 固件里十轴的 CW_X 与 X 走同一张表
DECA[14] = { ...DECA[1], name: tr('full.full-studio.airframe.xClockwiseNumbering') };

const BY_CLASS: Record<number, Record<number, FrameDef>> = {
  1: QUAD,
  2: HEXA,
  3: OCTA,
  4: OCTAQUAD,
  5: Y6,
  12: DODECAHEXA,
  14: DECA
};

const RAD = Math.PI / 180;

function spinOf(yaw: number): Spin {
  if (yaw > 0) return 'CCW';
  if (yaw < 0) return 'CW';
  return 'NONE';
}

/**
 * 取某个机架的电机定义。**没有权威数据就返回 null** ——
 * 宁可让界面说「不知道」，也不能凭空画一张看着很像的图。
 */
export function airframeOf(frameClass: number | null, frameType: number | null): Airframe | null {
  if (frameClass === null || frameType === null) return null;
  const byType = BY_CLASS[frameClass];
  if (byType === undefined) return null;
  const def = byType[frameType];
  if (def === undefined) return null;

  const motors: MotorSpec[] = def.rows.map((row, i) => {
    let x: number;
    let y: number;
    let yaw: number;
    let order: number;
    if (def.kind === 'a') {
      const angle = row[0] * RAD;
      x = Math.cos(angle);
      y = Math.sin(angle);
      yaw = row[1];
      order = row[2];
    } else if (def.kind === 'r') {
      x = row[1];
      y = -row[0];
      yaw = row[2];
      order = row[3];
    } else {
      x = Math.cos(row[1] * RAD);
      y = Math.sin(row[0] * RAD);
      yaw = row[2];
      order = row[3];
    }
    return { no: i + 1, x, y, spin: spinOf(yaw), testOrder: order };
  });

  return {
    frameClass,
    frameType,
    name: `${CLASS_NAMES[frameClass] ?? tr('full.full-studio.airframe.framePrefix', { p0: frameClass })} · ${TYPE_NAMES[frameType] ?? def.name}`,
    motors
  };
}

/** 帧类型的中文名（没有权威数据时返回 null，交给界面显示参数原值） */
export function frameTypeName(frameType: number | null): string | null {
  if (frameType === null) return null;
  return TYPE_NAMES[frameType] ?? null;
}

/** 帧类别的中文名 */
export function frameClassName(frameClass: number | null): string | null {
  if (frameClass === null) return null;
  return CLASS_NAMES[frameClass] ?? null;
}

/**
 * 把同轴电机归组：同一位置上的多个电机（Y6 / X8 / 十二轴）画成内外两圈。
 * 返回每个电机在同轴组里的序号与组大小。
 */
export function stackOf(motors: MotorSpec[]): Map<number, { index: number; size: number }> {
  const groups = new Map<string, number[]>();
  for (const m of motors) {
    const key = `${m.x.toFixed(2)}|${m.y.toFixed(2)}`;
    const g = groups.get(key);
    if (g === undefined) groups.set(key, [m.no]);
    else g.push(m.no);
  }
  const out = new Map<number, { index: number; size: number }>();
  for (const nos of groups.values()) {
    nos.forEach((no, i) => out.set(no, { index: i, size: nos.length }));
  }
  return out;
}

// ---------------------------------------------------------------------------
// PX4：几何与旋向**直接从飞控参数读**，不查表
// ---------------------------------------------------------------------------

/**
 * PX4 把每个旋翼的位置、推力轴向、力矩系数都放在参数里：
 *
 *   CA_ROTOR_COUNT   旋翼数
 *   CA_ROTOR{n}_PX   沿机体 X 轴的位置（+ 前）
 *   CA_ROTOR{n}_PY   沿机体 Y 轴的位置（**+ 右** —— 见下面那段踩坑记录）
 *   CA_ROTOR{n}_AZ   推力轴向的 Z 分量（只用来判断是不是竖直向上推的旋翼）
 *   CA_ROTOR{n}_KM   力矩系数 —— 官方元数据写明：
 *                    「正值 = 逆时针（CCW），负值 = 顺时针（CW）」
 *
 * ## PX4 的 +Y 是右，不是左（2026-12-14 用户报障「机架对不上」）
 *
 * 第一版按「PX4 用 FLU、+Y 朝左」处理，画出来是**文档图的镜像**：
 * 真机 `SYS_AUTOSTART=4001`（Quadrotor x）的四个旋翼在图上全站到了对角另一侧，
 * 电机编号 1/2/3/4 也跟着错位，装桨时按图接线就全反了。
 *
 * 判据不是靠记坐标系，而是**三方交叉验证**（真机参数 / PX4 文档图 / ArduPilot 表）：
 *
 * ```
 * 旋翼  PX     PY     按 PY=+右    按 PY=+左     KM    PX4 文档    ArduPilot QuadX
 *  0   +0.15 +0.15   前右 ✓       前左 ✗      +0.05  1 前右 CCW   1 前右 CCW
 *  1   -0.15 -0.15   后左 ✓       后右 ✗      +0.05  2 后左 CCW   2 后左 CCW
 *  2   +0.15 -0.15   前左 ✓       前右 ✗      -0.05  3 前左 CW    3 前左 CW
 *  3   -0.15 +0.15   后右 ✓       后左 ✗      -0.05  4 后右 CW    4 后右 CW
 * ```
 *
 * 只有「PY = +右」这一种读法能同时对上**位置、编号、旋向**三样；另一种读法
 * 位置全错、旋向全反。PX4 的控制分配几何本来就是机体 FRD（x 前 / y 右 / z 下），
 * 与它的姿态/油门坐标系一致 —— 是那句「PX4 是 FLU」的注释想当然了。
 *
 * 所以**任何** PX4 机架（含自定义）都能画，不依赖内置机架表。
 * 这比 QGC 的做法更进一步：QGC 用随程序分发的机架元数据选图，
 * 我们直接读飞控当前生效的控制分配几何。
 *
 * 只要有一个旋翼不是竖直推力（倾转 / 复合翼），就返回 null ——
 * 俯视图对它们没有意义，画出来只会误导。
 */
export function px4AirframeOf(get: (name: string) => number | null): Airframe | null {
  const countRaw = get('CA_ROTOR_COUNT');
  if (countRaw === null) return null;
  const count = Math.round(countRaw);
  if (!Number.isFinite(count) || count <= 0 || count > 12) return null;

  const motors: MotorSpec[] = [];
  let maxR = 0;
  for (let i = 0; i < count; i++) {
    const px = get(`CA_ROTOR${i}_PX`);
    const py = get(`CA_ROTOR${i}_PY`);
    const az = get(`CA_ROTOR${i}_AZ`);
    const km = get(`CA_ROTOR${i}_KM`);
    if (px === null || py === null) return null;
    // 推力轴必须基本竖直，否则这是倾转旋翼/复合翼，俯视图不适用
    if (az !== null && Math.abs(az) < 0.5) return null;
    const x = px;
    // PY 的 +Y 是**右**（机体 FRD），屏幕的 +y 也是右，所以原样用，不取反
    const y = py;
    maxR = Math.max(maxR, Math.hypot(x, y));
    motors.push({ no: i + 1, x, y, spin: spinOf(km ?? 0), testOrder: i + 1 });
  }
  if (maxR <= 0) return null;

  // 归一化到单位圆内，绘制层不用关心实际是米还是厘米
  for (const m of motors) {
    m.x /= maxR;
    m.y /= maxR;
  }

  return { frameClass: -1, frameType: -1, name: tr('full.full-studio.airframe.px4ControlAllocationGeometry'), motors };
}
