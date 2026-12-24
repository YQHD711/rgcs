/**
 * PX4 的机架编号表（SYS_AUTOSTART）。
 *
 * **为什么是静态表**：PX4 的参数元数据里 SYS_AUTOSTART 只有 min/max，没有枚举，
 * 所以下拉的选项不可能从飞控读出来。这份表由 PX4 固件的机架定义文件名生成：
 *   ROMFS/px4fmu_common/init.d/airframes/<编号>_<名字>
 * 生成时取自 PX4-Autopilot main 分支，共 62 项。
 * 固件里没有的编号飞控会忽略（表现为机架没变），换固件版本后重跑生成脚本即可。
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
export interface Px4Airframe {
  id: number;
  name: string;
}

export const PX4_AIRFRAMES: readonly Px4Airframe[] = [
  { id: 1001, name: tr('full.full-studio.px4Airframes.rcQuadXSim') },
  { id: 1002, name: tr('full.full-studio.px4Airframes.standardVtolSim') },
  { id: 1100, name: tr('full.full-studio.px4Airframes.rcQuadXSihSim') },
  { id: 1101, name: tr('full.full-studio.px4Airframes.rcPlaneSihSim') },
  { id: 1102, name: tr('full.full-studio.px4Airframes.tailsitterDuoSihSim') },
  { id: 1103, name: tr('full.full-studio.px4Airframes.standardVtolSihSim') },
  { id: 1104, name: tr('full.full-studio.px4Airframes.standardAckermannSihSim') },
  { id: 1105, name: tr('full.full-studio.px4Airframes.rcHexaXSihSim') },
  { id: 2100, name: 'Standard Plane' },
  { id: 2106, name: 'Albatross' },
  { id: 2500, name: 'Generic Airship' },
  { id: 2507, name: 'Cloudship' },
  { id: 3000, name: 'Generic Wing' },
  { id: 4001, name: 'Quad X' },
  { id: 4014, name: 'S500' },
  { id: 4015, name: 'Holybro S500' },
  { id: 4016, name: 'Holybro Px4vision' },
  { id: 4017, name: 'Nxp Hovergames' },
  { id: 4019, name: 'X500 V2' },
  { id: 4020, name: 'Holybro Px4vision V1 5' },
  { id: 4041, name: 'Beta75x' },
  { id: 4050, name: 'Generic 250' },
  { id: 4052, name: 'Holybro Qav250' },
  { id: 4053, name: 'Holybro Kopis2' },
  { id: 4061, name: 'Atl Mantis Edu' },
  { id: 4071, name: 'Ifo' },
  { id: 4073, name: 'Ifo-S' },
  { id: 4500, name: 'Clover4' },
  { id: 4601, name: 'Droneblocks Dexi 5' },
  { id: 4901, name: 'Crazyflie21' },
  { id: 5001, name: 'Quad +' },
  { id: 6001, name: 'Hexa X' },
  { id: 6002, name: 'Draco R' },
  { id: 7001, name: 'Hexa +' },
  { id: 8001, name: 'Octo X' },
  { id: 9001, name: 'Octo +' },
  { id: 11001, name: 'Hexa Cox' },
  { id: 12001, name: 'Octo Cox' },
  { id: 13000, name: 'Generic Vtol Standard' },
  { id: 13030, name: 'Generic Vtol Quad Tiltrotor' },
  { id: 13100, name: 'Generic Vtol Tiltrotor' },
  { id: 13200, name: 'Generic Vtol Tailsitter' },
  { id: 14001, name: 'Generic Mc With Tilt' },
  { id: 16001, name: 'Helicopter' },
  { id: 17002, name: 'TF-AutoG2' },
  { id: 17003, name: 'TF-G2' },
  { id: 18001, name: 'TF-B1' },
  { id: 24001, name: 'Dodeca Cox' },
  { id: 50000, name: 'Generic Rover Differential' },
  { id: 50001, name: 'Aion Robotics R1 Rover' },
  { id: 50002, name: 'Hiwonder Tracked' },
  { id: 51000, name: 'Generic Rover Ackermann' },
  { id: 51001, name: 'Axial Scx10 2 Trail Honcho' },
  { id: 51002, name: 'Nxp B3rb' },
  { id: 51003, name: 'Hiwonder Ackermann' },
  { id: 52000, name: 'Generic Rover Mecanum' },
  { id: 52001, name: 'Hiwonder Mecanum' },
  { id: 60000, name: 'Uuv Generic' },
  { id: 60001, name: 'Uuv Hippocampus' },
  { id: 60002, name: 'Uuv Bluerov2 Heavy' },
  { id: 70000, name: 'Atmos' },
  { id: 70001, name: 'Atmos Dual' }
];

/** 按编号找一个机架名；找不到就返回编号本身 */
export function px4AirframeName(id: number): string {
  return PX4_AIRFRAMES.find((f) => f.id === id)?.name ?? String(id);
}
