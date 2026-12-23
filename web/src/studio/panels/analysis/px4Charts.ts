/*
 * PX4 飞行回顾（PX4 Review）的曲线 view-model：schema 类型 + 18 张图的纯 builder。
 *
 * 从 Px4ReviewView.svelte 抽出，方便 node --test 直接验证：
 *   - 只依赖传入的 charts，不读组件状态、不碰 DOM；
 *   - 主界面 $derived 与放大弹层 aux 结果共用同一套 builder（口径/颜色/名称一致）。
 */
import type { AnalysisChartSeries } from './chartTypes';

type N = number | null;

export interface AttitudeChart {
  t_s: N[];
  roll_deg: N[];
  pitch_deg: N[];
  yaw_deg: N[];
  roll_sp_deg?: N[] | null;
  pitch_sp_deg?: N[] | null;
  yaw_sp_deg?: N[] | null;
}
export interface AltitudeChart {
  t_s: N[];
  alt_m: N[];
  alt_sp_m?: N[] | null;
  vz_mps: N[];
  vz_sp_mps?: N[] | null;
}
export interface VelocityChart {
  t_s: N[];
  speed_mps: N[];
  vx_mps: N[];
  vy_mps: N[];
  speed_sp_mps?: N[] | null;
}
export interface BatteryChart {
  t_s: N[];
  voltage_v: N[];
  current_a: N[];
  remaining_pct?: N[] | null;
  consumed_mah: N[];
  power_w: N[];
}
export interface ActuatorsChart {
  t_s: N[];
  labels: string[];
  channels: N[][];
  unit: string;
}
export interface VibrationChart {
  t_s: N[];
  accel_x_mps2: N[];
  accel_y_mps2: N[];
  accel_z_mps2: N[];
  gyro_x_rads?: N[] | null;
  gyro_y_rads?: N[] | null;
  gyro_z_rads?: N[] | null;
}
export interface EkfChart {
  t_s: N[];
  ratios: Record<string, N[] | null>;
  over_one?: number[] | null;
}
export interface GpsChart {
  t_s: N[];
  sats: N[];
  eph_m: N[];
  epv_m?: N[] | null;
  fix_type: N[];
}
export interface RcChart {
  t_s: N[];
  labels: string[];
  channels: N[][];
  rssi?: N[] | null;
}
export interface CpuChart {
  t_s: N[];
  load_pct: N[];
  ram_pct: N[];
}
export interface Px4Charts {
  attitude: AttitudeChart | null;
  altitude: AltitudeChart | null;
  velocity: VelocityChart | null;
  battery: BatteryChart | null;
  actuators: ActuatorsChart | null;
  vibration: VibrationChart | null;
  ekf: EkfChart | null;
  gps: GpsChart | null;
  rc: RcChart | null;
  cpu: CpuChart | null;
}

// ---- 小工具（非有限值规则：x 统一转 NaN，序列只在至少有一个有限值时保留） ----

export function isNum(v: unknown): v is number {
  return typeof v === 'number' && Number.isFinite(v);
}

export function xOf(a: (N | undefined)[] | null | undefined): number[] {
  return (a ?? []).map((v) => (isNum(v) ? v : NaN));
}
export function hasFinite(a: (N | undefined)[] | null | undefined): boolean {
  return !!a && a.some((v) => isNum(v));
}

// ---- 曲线 builders（纯函数：主界面用 data.charts，弹层高分辨率用 aux data.charts 走同一套） ----
// 每张图一个纯函数（只依赖传入的 charts，不读组件状态）；同一 key 的 builder 既用于主界面 $derived，
// 也用于 loadRange 里 aux 结果的 series 构造，保证两处口径/颜色/名称完全一致（18 张图一一对应）。
export function buildAttitudeSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.attitude;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.roll_deg)) out.push({ name: '滚转', x, y: c.roll_deg, color: '#4aa3ff' });
  if (hasFinite(c.pitch_deg)) out.push({ name: '俯仰', x, y: c.pitch_deg, color: '#35d07f' });
  if (hasFinite(c.yaw_deg)) out.push({ name: '偏航', x, y: c.yaw_deg, color: '#ffb020' });
  if (hasFinite(c.roll_sp_deg)) out.push({ name: '滚转设定', x, y: c.roll_sp_deg ?? [], color: '#9fd0ff' });
  if (hasFinite(c.pitch_sp_deg)) out.push({ name: '俯仰设定', x, y: c.pitch_sp_deg ?? [], color: '#8fe3b6' });
  if (hasFinite(c.yaw_sp_deg)) out.push({ name: '偏航设定', x, y: c.yaw_sp_deg ?? [], color: '#ffd98a' });
  return out;
}

export function buildAltitudeSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.altitude;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.alt_m)) out.push({ name: '高度', x, y: c.alt_m, color: '#4aa3ff' });
  if (hasFinite(c.alt_sp_m)) out.push({ name: '高度设定', x, y: c.alt_sp_m ?? [], color: '#9fd0ff' });
  return out;
}
export function buildVzSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.altitude;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.vz_mps)) out.push({ name: '垂速', x, y: c.vz_mps, color: '#35d07f' });
  if (hasFinite(c.vz_sp_mps)) out.push({ name: '垂速设定', x, y: c.vz_sp_mps ?? [], color: '#8fe3b6' });
  return out;
}

export function buildVelocitySeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.velocity;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.speed_mps)) out.push({ name: '水平速度', x, y: c.speed_mps, color: '#4aa3ff' });
  if (hasFinite(c.speed_sp_mps)) out.push({ name: '水平速度设定', x, y: c.speed_sp_mps ?? [], color: '#9fd0ff' });
  if (hasFinite(c.vx_mps)) out.push({ name: 'vx 北向', x, y: c.vx_mps, color: '#35d07f' });
  if (hasFinite(c.vy_mps)) out.push({ name: 'vy 东向', x, y: c.vy_mps, color: '#ffb020' });
  return out;
}

export function buildBattVoltSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.battery;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.voltage_v)) out.push({ name: '电压', x, y: c.voltage_v, color: '#4aa3ff' });
  if (hasFinite(c.current_a)) out.push({ name: '电流', x, y: c.current_a, color: '#ffb020' });
  return out;
}
export function buildBattPowerSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.battery;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.power_w)) return [];
  return [{ name: '功率', x: xOf(c.t_s), y: c.power_w, color: '#c77dff' }];
}
export function buildBattRemainSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.battery;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.remaining_pct)) return [];
  return [{ name: '剩余电量', x: xOf(c.t_s), y: c.remaining_pct ?? [], color: '#35d07f' }];
}
export function buildBattConsumedSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.battery;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.consumed_mah)) return [];
  return [{ name: '已消耗电量', x: xOf(c.t_s), y: c.consumed_mah, color: '#e3b96e' }];
}

export function buildActuatorSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.actuators;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !Array.isArray(c.channels)) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  c.channels.forEach((arr, i) => {
    if (!hasFinite(arr)) return;
    out.push({ name: c.labels?.[i] ?? 'M' + (i + 1), x, y: arr });
  });
  return out;
}

export function buildAccelSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.vibration;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.accel_x_mps2)) out.push({ name: 'accel X', x, y: c.accel_x_mps2, color: '#4aa3ff' });
  if (hasFinite(c.accel_y_mps2)) out.push({ name: 'accel Y', x, y: c.accel_y_mps2, color: '#35d07f' });
  if (hasFinite(c.accel_z_mps2)) out.push({ name: 'accel Z', x, y: c.accel_z_mps2, color: '#ffb020' });
  return out;
}
export function buildGyroSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.vibration;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.gyro_x_rads)) out.push({ name: 'gyro X', x, y: c.gyro_x_rads ?? [], color: '#7ad7f0' });
  if (hasFinite(c.gyro_y_rads)) out.push({ name: 'gyro Y', x, y: c.gyro_y_rads ?? [], color: '#c77dff' });
  if (hasFinite(c.gyro_z_rads)) out.push({ name: 'gyro Z', x, y: c.gyro_z_rads ?? [], color: '#e3b96e' });
  return out;
}

// ---- 曲线：EKF 创新比 ----
const EKF_ORDER = ['pos', 'vel', 'hgt', 'hdg', 'mag', 'tas', 'hagl', 'beta'];
const EKF_LABELS: Record<string, string> = {
  pos: 'pos 位置',
  vel: 'vel 速度',
  hgt: 'hgt 高度',
  hdg: 'hdg 航向',
  mag: 'mag 磁力计',
  tas: 'tas 空速',
  hagl: 'hagl 离地',
  beta: 'beta 侧滑'
};
export function buildEkfSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.ekf;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const ratios = c.ratios ?? {};
  const keys = [
    ...EKF_ORDER.filter((k) => Object.prototype.hasOwnProperty.call(ratios, k)),
    ...Object.keys(ratios).filter((k) => !EKF_ORDER.includes(k))
  ];
  const out: AnalysisChartSeries[] = [];
  for (const k of keys) {
    const arr = ratios[k];
    if (hasFinite(arr)) out.push({ name: EKF_LABELS[k] ?? k, x, y: arr ?? [] });
  }
  return out;
}

export function buildGpsSatSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.gps;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.sats)) return [];
  return [{ name: '卫星数', x: xOf(c.t_s), y: c.sats, color: '#4aa3ff' }];
}
export function buildGpsAccSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.gps;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.eph_m)) out.push({ name: 'eph 水平', x, y: c.eph_m, color: '#ffb020' });
  if (hasFinite(c.epv_m)) out.push({ name: 'epv 垂直', x, y: c.epv_m ?? [], color: '#c77dff' });
  return out;
}
export function buildGpsFixSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.gps;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.fix_type)) return [];
  return [{ name: 'fix_type', x: xOf(c.t_s), y: c.fix_type, color: '#35d07f' }];
}

export function buildRcChannelSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.rc;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !Array.isArray(c.channels)) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  c.channels.forEach((arr, i) => {
    if (!hasFinite(arr)) return;
    out.push({ name: c.labels?.[i] ?? 'CH' + (i + 1), x, y: arr });
  });
  return out;
}
export function buildRcRssiSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.rc;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.rssi)) return [];
  return [{ name: 'RSSI', x: xOf(c.t_s), y: c.rssi ?? [], color: '#ffb020' }];
}

export function buildCpuSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
  const c = cs?.cpu;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.load_pct)) out.push({ name: 'CPU 负载', x, y: c.load_pct, color: '#4aa3ff' });
  if (hasFinite(c.ram_pct)) out.push({ name: 'RAM 使用', x, y: c.ram_pct, color: '#c77dff' });
  return out;
}

/** 18 张图的 key（与 AnalysisChart 调用一一对应；loadRange 用它从 aux charts 取同一张图）。 */
export const CHART_KEYS = [
  'attitude',
  'altitude',
  'vz',
  'velocity',
  'battVolt',
  'battPower',
  'battRemain',
  'battConsumed',
  'actuators',
  'accel',
  'gyro',
  'ekf',
  'gpsSat',
  'gpsAcc',
  'gpsFix',
  'rcChannel',
  'rcRssi',
  'cpu'
] as const;

export type ChartKey = (typeof CHART_KEYS)[number];

export const SERIES_BUILDERS: Record<ChartKey, (cs: Px4Charts | null | undefined) => AnalysisChartSeries[]> = {
  attitude: buildAttitudeSeries,
  altitude: buildAltitudeSeries,
  vz: buildVzSeries,
  velocity: buildVelocitySeries,
  battVolt: buildBattVoltSeries,
  battPower: buildBattPowerSeries,
  battRemain: buildBattRemainSeries,
  battConsumed: buildBattConsumedSeries,
  actuators: buildActuatorSeries,
  accel: buildAccelSeries,
  gyro: buildGyroSeries,
  ekf: buildEkfSeries,
  gpsSat: buildGpsSatSeries,
  gpsAcc: buildGpsAccSeries,
  gpsFix: buildGpsFixSeries,
  rcChannel: buildRcChannelSeries,
  rcRssi: buildRcRssiSeries,
  cpu: buildCpuSeries
};

/** 弹层标题（18 张图各自可区分；传给 AnalysisChart 的 label）。 */
export const CHART_LABELS: Record<ChartKey, string> = {
  attitude: '姿态：实测 vs 设定',
  altitude: '高度',
  vz: '垂速',
  velocity: '速度',
  battVolt: '电池电压 / 电流',
  battPower: '电池功率',
  battRemain: '电池剩余电量',
  battConsumed: '电池已消耗电量',
  actuators: '执行器通道',
  accel: '振动：三轴加速度',
  gyro: '振动：三轴角速度',
  ekf: 'EKF 新息测试比',
  gpsSat: 'GPS 卫星数',
  gpsAcc: 'GPS 定位精度 eph / epv',
  gpsFix: 'GPS 定位类型',
  rcChannel: 'RC 遥控通道',
  rcRssi: 'RC RSSI',
  cpu: 'CPU / RAM 占用'
};
