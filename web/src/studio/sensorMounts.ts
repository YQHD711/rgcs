import { translate, type MessageKey, type UiLocale } from '../lib/i18n/translate.ts';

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
import type { ItemDef } from './panels/dsl/types';
import type { ParamMetaItem } from '../lib/decode';

export type Axis = 'X' | 'Y' | 'Z' | 'roll' | 'pitch' | 'yaw' | 'rotation';
export type MountField = ItemDef & { axis: Axis };
export interface Mount {
  title: string;
  items: MountField[];
}

const labels = {
  get X() {
    return tr('full.full-studio.sensorMounts.xFront');
  },
  get Y() {
    return tr('full.full-studio.sensorMounts.yRight');
  },
  get Z() {
    return tr('full.full-studio.sensorMounts.zDown');
  },
  get roll() {
    return tr('full.full-studio.sensorMounts.roll');
  },
  get pitch() {
    return tr('full.full-studio.sensorMounts.pitch');
  },
  get yaw() {
    return tr('full.full-studio.sensorMounts.yaw');
  },
  get rotation() {
    return tr('full.full-studio.sensorMounts.mountingOrientation');
  }
};
const angles: Record<string, Axis> = {
  ROLL: 'roll',
  PIT: 'pitch',
  PITCH: 'pitch',
  YAW: 'yaw',
  X: 'roll',
  Y: 'pitch',
  Z: 'yaw'
};

export function sensorMounts(names: string[], px4: boolean, meta: (name: string) => ParamMetaItem | null): Mount[] {
  const groups = new Map<string, Mount>();
  for (const param of names) {
    const add = (title: string, axis: Axis, unit?: string) => {
      const field = meta(param);
      const group = groups.get(title) ?? { title, items: [] as MountField[] };
      const rotation = axis === 'rotation';
      group.items.push({
        param,
        axis,
        type: rotation ? 'enum' : 'number',
        values:
          param === 'CUST_ROT_ENABLE'
            ? [
                { value: 0, text: tr('full.full-studio.sensorMounts.off') },
                { value: 1, text: tr('full.full-studio.sensorMounts.enabled') }
              ]
            : undefined,
        unit: field?.units || unit || (rotation ? undefined : 'XYZ'.includes(axis) ? 'm' : 'deg'),
        label: param === 'CUST_ROT_ENABLE' ? tr('full.full-studio.sensorMounts.enableCustomRotation') : labels[axis]
      });
      groups.set(title, group);
    };
    let m: RegExpMatchArray | null;
    if (px4) {
      if (param === 'SENS_BOARD_ROT') add(tr('full.full-studio.sensorMounts.flightControllerBoard'), 'rotation');
      else if ((m = param.match(/^SENS_BOARD_([XYZ])_OFF$/)))
        add(tr('full.full-studio.sensorMounts.flightControllerBoard'), angles[m[1]!]!);
      else if ((m = param.match(/^CAL_(ACC|GYRO|MAG)(\d+)_(ROT|ROLL|PITCH|YAW)$/)))
        add(
          (
            {
              get ACC() {
                return tr('full.full-studio.sensorMounts.accelerometer');
              },
              get GYRO() {
                return tr('full.full-studio.sensorMounts.gyroscope');
              },
              get MAG() {
                return tr('full.full-studio.sensorMounts.compass');
              }
            } as Record<string, string>
          )[m[1]!] +
            ' ' +
            m[2],
          angles[m[3]!] ?? 'rotation'
        );
      else if ((m = param.match(/^SENS_GPS(\d+)_OFF([XYZ])$/))) add('GPS ' + m[1], m[2] as Axis);
      else if ((m = param.match(/^EKF2_(IMU|EV|GPS|OF|RNG)_POS_([XYZ])$/)))
        add(
          (
            {
              IMU: 'IMU',
              get EV() {
                return tr('full.full-studio.sensorMounts.externalVision');
              },
              GPS: 'GPS',
              get OF() {
                return tr('full.full-studio.sensorMounts.opticalFlow');
              },
              get RNG() {
                return tr('full.full-studio.sensorMounts.rangefinder');
              }
            } as Record<string, string>
          )[m[1]!]!,
          m[2] as Axis
        );
      else if (param === 'EKF2_RNG_PITCH') add(tr('full.full-studio.sensorMounts.rangefinder'), 'pitch', 'rad');
      else if (param === 'SENS_FLOW_ROT') add(tr('full.full-studio.sensorMounts.opticalFlow'), 'rotation');
      else if (param === 'GPS_YAW_OFFSET' || param === 'EKF2_GPS_YAW_OFF')
        add(tr('full.full-studio.sensorMounts.dualAntennaHeading') + param.split('_')[0], 'yaw');
      else if ((m = param.match(/^LTEST_SENS_(ROT|POS_[XYZ])$/)))
        add(tr('full.full-studio.sensorMounts.landingTarget'), m[1] === 'ROT' ? 'rotation' : (param.slice(-1) as Axis));
      else if ((m = param.match(/^UWB_INIT_OFF_([XYZ])$/))) add('UWB', m[1] as Axis);
      else if (param === 'UWB_SENS_ROT') add('UWB', 'rotation');
      else if (/^(SENS_\w+|SF\w+)_ROT$/.test(param)) add(param.slice(0, -4), 'rotation');
    } else {
      if (param === 'CUST_ROT_ENABLE') add(tr('full.full-studio.sensorMounts.customRotationSwitch'), 'rotation');
      else if (param === 'AHRS_ORIENTATION') add(tr('full.full-studio.sensorMounts.flightControllerBoard'), 'rotation');
      else if ((m = param.match(/^(AHRS_CUSTOM|CUST_ROT\d+|COMPASS_CUS)_(ROLL|PIT|YAW)$/)))
        add(tr('full.full-studio.sensorMounts.customRotation') + m[1], angles[m[2]!]!);
      else if ((m = param.match(/^COMPASS_ORIENT(\d*)$/)))
        add(tr('full.full-studio.sensorMounts.compass2') + (m[1] || 1), 'rotation');
      else if ((m = param.match(/^(INS|GPS)(\d*)_POS(\d*)_([XYZ])$/)))
        add((m[1] === 'INS' ? 'IMU ' : 'GPS ') + (m[2] || m[3] || 1), m[4] as Axis);
      else if ((m = param.match(/^GPS(\d*)_MB(\d*)_OFS_([XYZ])$/)))
        add(tr('full.full-studio.sensorMounts.antennaBaseline') + (m[1] || m[2] || 1), m[3] as Axis);
      else if ((m = param.match(/^(FLOW|VISO|PLND_CAM|WENC\d*|RNGFND[0-9A-Z]?)_POS_([XYZ])$/)))
        add(apTitle(m[1]!), m[2] as Axis);
      else if ((m = param.match(/^(RNGFND[0-9A-Z]?|PRX\d*|VISO|PLND)_ORIENT$/))) add(apTitle(m[1]!), 'rotation');
      else if (param === 'FLOW_ORIENT_YAW') add(tr('full.full-studio.sensorMounts.opticalFlow'), 'yaw', 'cdeg');
      else if (param === 'PLND_YAW_ALIGN') add(tr('full.full-studio.sensorMounts.precisionLanding'), 'yaw', 'cdeg');
      else if (param === 'BCN_ORIENT_YAW') add(tr('full.full-studio.sensorMounts.positionBeacon'), 'yaw');
      else if (/^PRX\d*_YAW_CORR$/.test(param)) add(apTitle(param.split('_')[0]!), 'yaw');
    }
  }
  const list = [...groups.values()];
  for (const g of list)
    g.items.sort((a, b) => Object.keys(labels).indexOf(a.axis) - Object.keys(labels).indexOf(b.axis));
  return list.sort(
    (a, b) =>
      Number(b.title === tr('full.full-studio.sensorMounts.flightControllerBoard')) -
        Number(a.title === tr('full.full-studio.sensorMounts.flightControllerBoard')) ||
      a.title.localeCompare(b.title, 'zh', { numeric: true })
  );
}

function apTitle(prefix: string): string {
  if (prefix === 'VISO') return tr('full.full-studio.sensorMounts.visualPositioning');
  if (prefix === 'FLOW') return tr('full.full-studio.sensorMounts.opticalFlow');
  if (prefix.startsWith('PLND')) return tr('full.full-studio.sensorMounts.precisionLanding');
  return prefix
    .replace('RNGFND', tr('full.full-studio.sensorMounts.rangefinder2'))
    .replace('PRX', tr('full.full-studio.sensorMounts.obstacleAvoidance'))
    .replace('WENC', tr('full.full-studio.sensorMounts.wheelEncoder'))
    .trim();
}

export function toDegrees(value: number, unit?: string): number {
  return unit === 'rad' ? (value * 180) / Math.PI : unit === 'cdeg' || unit === 'cd' ? value / 100 : value;
}

export function mountPoint(top: boolean, dx: number, dy: number, radius: number) {
  const metres = (pixels: number) => Math.round(Math.max(-1, Math.min(1, pixels / 76)) * radius * 1000) / 1000;
  return top ? { X: metres(-dy), Y: metres(dx) } : { X: metres(dx), Z: metres(dy) };
}

// FRD 坐标下，传感器前向和右向分别为姿态旋转矩阵的第一、第二列。
export function mountAxes(roll: number, pitch: number, yaw: number) {
  const rad = Math.PI / 180;
  const cr = Math.cos(roll * rad),
    sr = Math.sin(roll * rad);
  const cp = Math.cos(pitch * rad),
    sp = Math.sin(pitch * rad);
  const cy = Math.cos(yaw * rad),
    sy = Math.sin(yaw * rad);
  return [
    { x: cy * cp, y: sy * cp, z: -sp, color: '#61f0bd' },
    { x: cy * sp * sr - sy * cr, y: sy * sp * sr + cy * cr, z: cp * sr, color: '#60baff' }
  ];
}
