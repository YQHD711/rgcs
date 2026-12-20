import type { ItemDef } from './panels/dsl/types';
import type { ParamMetaItem } from '../lib/decode';

export type Axis = 'X' | 'Y' | 'Z' | 'roll' | 'pitch' | 'yaw' | 'rotation';
export type MountField = ItemDef & { axis: Axis };
export interface Mount {
  title: string;
  items: MountField[];
}

const labels = {
  X: 'X · 前',
  Y: 'Y · 右',
  Z: 'Z · 下',
  roll: '横滚',
  pitch: '俯仰',
  yaw: '偏航',
  rotation: '安装朝向'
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
                { value: 0, text: '关闭' },
                { value: 1, text: '启用' }
              ]
            : undefined,
        unit: field?.units || unit || (rotation ? undefined : 'XYZ'.includes(axis) ? 'm' : 'deg'),
        label: param === 'CUST_ROT_ENABLE' ? '启用自定义旋转' : labels[axis]
      });
      groups.set(title, group);
    };
    let m: RegExpMatchArray | null;
    if (px4) {
      if (param === 'SENS_BOARD_ROT') add('飞控板', 'rotation');
      else if ((m = param.match(/^SENS_BOARD_([XYZ])_OFF$/))) add('飞控板', angles[m[1]!]!);
      else if ((m = param.match(/^CAL_(ACC|GYRO|MAG)(\d+)_(ROT|ROLL|PITCH|YAW)$/)))
        add(
          ({ ACC: '加速度计', GYRO: '陀螺仪', MAG: '罗盘' } as Record<string, string>)[m[1]!] + ' ' + m[2],
          angles[m[3]!] ?? 'rotation'
        );
      else if ((m = param.match(/^SENS_GPS(\d+)_OFF([XYZ])$/))) add('GPS ' + m[1], m[2] as Axis);
      else if ((m = param.match(/^EKF2_(IMU|EV|GPS|OF|RNG)_POS_([XYZ])$/)))
        add(
          ({ IMU: 'IMU', EV: '外部视觉', GPS: 'GPS', OF: '光流', RNG: '测距仪' } as Record<string, string>)[m[1]!]!,
          m[2] as Axis
        );
      else if (param === 'EKF2_RNG_PITCH') add('测距仪', 'pitch', 'rad');
      else if (param === 'SENS_FLOW_ROT') add('光流', 'rotation');
      else if (param === 'GPS_YAW_OFFSET' || param === 'EKF2_GPS_YAW_OFF')
        add('双天线航向 · ' + param.split('_')[0], 'yaw');
      else if ((m = param.match(/^LTEST_SENS_(ROT|POS_[XYZ])$/)))
        add('降落目标', m[1] === 'ROT' ? 'rotation' : (param.slice(-1) as Axis));
      else if ((m = param.match(/^UWB_INIT_OFF_([XYZ])$/))) add('UWB', m[1] as Axis);
      else if (param === 'UWB_SENS_ROT') add('UWB', 'rotation');
      else if (/^(SENS_\w+|SF\w+)_ROT$/.test(param)) add(param.slice(0, -4), 'rotation');
    } else {
      if (param === 'CUST_ROT_ENABLE') add('自定义旋转开关', 'rotation');
      else if (param === 'AHRS_ORIENTATION') add('飞控板', 'rotation');
      else if ((m = param.match(/^(AHRS_CUSTOM|CUST_ROT\d+|COMPASS_CUS)_(ROLL|PIT|YAW)$/)))
        add('自定义旋转 · ' + m[1], angles[m[2]!]!);
      else if ((m = param.match(/^COMPASS_ORIENT(\d*)$/))) add('罗盘 ' + (m[1] || 1), 'rotation');
      else if ((m = param.match(/^(INS|GPS)(\d*)_POS(\d*)_([XYZ])$/)))
        add((m[1] === 'INS' ? 'IMU ' : 'GPS ') + (m[2] || m[3] || 1), m[4] as Axis);
      else if ((m = param.match(/^GPS(\d*)_MB(\d*)_OFS_([XYZ])$/)))
        add('天线基线 ' + (m[1] || m[2] || 1), m[3] as Axis);
      else if ((m = param.match(/^(FLOW|VISO|PLND_CAM|WENC\d*|RNGFND[0-9A-Z]?)_POS_([XYZ])$/)))
        add(apTitle(m[1]!), m[2] as Axis);
      else if ((m = param.match(/^(RNGFND[0-9A-Z]?|PRX\d*|VISO|PLND)_ORIENT$/))) add(apTitle(m[1]!), 'rotation');
      else if (param === 'FLOW_ORIENT_YAW') add('光流', 'yaw', 'cdeg');
      else if (param === 'PLND_YAW_ALIGN') add('精准降落', 'yaw', 'cdeg');
      else if (param === 'BCN_ORIENT_YAW') add('定位信标', 'yaw');
      else if (/^PRX\d*_YAW_CORR$/.test(param)) add(apTitle(param.split('_')[0]!), 'yaw');
    }
  }
  const list = [...groups.values()];
  for (const g of list)
    g.items.sort((a, b) => Object.keys(labels).indexOf(a.axis) - Object.keys(labels).indexOf(b.axis));
  return list.sort(
    (a, b) =>
      Number(b.title === '飞控板') - Number(a.title === '飞控板') ||
      a.title.localeCompare(b.title, 'zh', { numeric: true })
  );
}

function apTitle(prefix: string): string {
  if (prefix === 'VISO') return '视觉定位';
  if (prefix === 'FLOW') return '光流';
  if (prefix.startsWith('PLND')) return '精准降落';
  return prefix.replace('RNGFND', '测距仪 ').replace('PRX', '避障 ').replace('WENC', '轮速计 ').trim();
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
