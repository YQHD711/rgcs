/*
 * PX4 飞行回顾（PX4 Review）的曲线 view-model：schema 类型 + 18 张图的纯 builder。
 *
 * 从 Px4ReviewView.svelte 抽出，方便 node --test 直接验证：
 *   - 只依赖传入的 charts，不读组件状态、不碰 DOM；
 *   - 主界面 $derived 与放大弹层 aux 结果共用同一套 builder（口径/颜色/名称一致）。
 */
import type { AnalysisChartSeries } from './chartTypes';
import { translate, type MessageKey, type UiLocale } from '../../../lib/i18n/translate.ts';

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
export function buildAttitudeSeries(
  cs: Px4Charts | null | undefined,
  locale: UiLocale = 'zh-CN'
): AnalysisChartSeries[] {
  const c = cs?.attitude;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.roll_deg))
    out.push({ name: translate(locale, 'full.full-analysis-b.px4.series.roll'), x, y: c.roll_deg, color: '#4aa3ff' });
  if (hasFinite(c.pitch_deg))
    out.push({ name: translate(locale, 'full.full-analysis-b.px4.series.pitch'), x, y: c.pitch_deg, color: '#35d07f' });
  if (hasFinite(c.yaw_deg))
    out.push({ name: translate(locale, 'full.full-analysis-b.px4.series.yaw'), x, y: c.yaw_deg, color: '#ffb020' });
  if (hasFinite(c.roll_sp_deg))
    out.push({
      name: translate(locale, 'full.full-analysis-b.px4.series.rollSp'),
      x,
      y: c.roll_sp_deg ?? [],
      color: '#9fd0ff'
    });
  if (hasFinite(c.pitch_sp_deg))
    out.push({
      name: translate(locale, 'full.full-analysis-b.px4.series.pitchSp'),
      x,
      y: c.pitch_sp_deg ?? [],
      color: '#8fe3b6'
    });
  if (hasFinite(c.yaw_sp_deg))
    out.push({
      name: translate(locale, 'full.full-analysis-b.px4.series.yawSp'),
      x,
      y: c.yaw_sp_deg ?? [],
      color: '#ffd98a'
    });
  return out;
}

export function buildAltitudeSeries(
  cs: Px4Charts | null | undefined,
  locale: UiLocale = 'zh-CN'
): AnalysisChartSeries[] {
  const c = cs?.altitude;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.alt_m))
    out.push({ name: translate(locale, 'full.full-analysis-b.px4.series.altitude'), x, y: c.alt_m, color: '#4aa3ff' });
  if (hasFinite(c.alt_sp_m))
    out.push({
      name: translate(locale, 'full.full-analysis-b.px4.series.altitudeSp'),
      x,
      y: c.alt_sp_m ?? [],
      color: '#9fd0ff'
    });
  return out;
}
export function buildVzSeries(cs: Px4Charts | null | undefined, locale: UiLocale = 'zh-CN'): AnalysisChartSeries[] {
  const c = cs?.altitude;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.vz_mps))
    out.push({ name: translate(locale, 'full.full-analysis-b.px4.series.vz'), x, y: c.vz_mps, color: '#35d07f' });
  if (hasFinite(c.vz_sp_mps))
    out.push({
      name: translate(locale, 'full.full-analysis-b.px4.series.vzSp'),
      x,
      y: c.vz_sp_mps ?? [],
      color: '#8fe3b6'
    });
  return out;
}

export function buildVelocitySeries(
  cs: Px4Charts | null | undefined,
  locale: UiLocale = 'zh-CN'
): AnalysisChartSeries[] {
  const c = cs?.velocity;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.speed_mps))
    out.push({ name: translate(locale, 'full.full-analysis-b.px4.series.speed'), x, y: c.speed_mps, color: '#4aa3ff' });
  if (hasFinite(c.speed_sp_mps))
    out.push({
      name: translate(locale, 'full.full-analysis-b.px4.series.speedSp'),
      x,
      y: c.speed_sp_mps ?? [],
      color: '#9fd0ff'
    });
  if (hasFinite(c.vx_mps))
    out.push({ name: translate(locale, 'full.full-analysis-b.px4.series.vx'), x, y: c.vx_mps, color: '#35d07f' });
  if (hasFinite(c.vy_mps))
    out.push({ name: translate(locale, 'full.full-analysis-b.px4.series.vy'), x, y: c.vy_mps, color: '#ffb020' });
  return out;
}

export function buildBattVoltSeries(
  cs: Px4Charts | null | undefined,
  locale: UiLocale = 'zh-CN'
): AnalysisChartSeries[] {
  const c = cs?.battery;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.voltage_v))
    out.push({
      name: translate(locale, 'full.full-analysis-b.px4.series.voltage'),
      x,
      y: c.voltage_v,
      color: '#4aa3ff'
    });
  if (hasFinite(c.current_a))
    out.push({
      name: translate(locale, 'full.full-analysis-b.px4.series.current'),
      x,
      y: c.current_a,
      color: '#ffb020'
    });
  return out;
}
export function buildBattPowerSeries(
  cs: Px4Charts | null | undefined,
  locale: UiLocale = 'zh-CN'
): AnalysisChartSeries[] {
  const c = cs?.battery;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.power_w)) return [];
  return [
    { name: translate(locale, 'full.full-analysis-b.px4.series.power'), x: xOf(c.t_s), y: c.power_w, color: '#c77dff' }
  ];
}
export function buildBattRemainSeries(
  cs: Px4Charts | null | undefined,
  locale: UiLocale = 'zh-CN'
): AnalysisChartSeries[] {
  const c = cs?.battery;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.remaining_pct)) return [];
  return [
    {
      name: translate(locale, 'full.full-analysis-b.px4.series.remain'),
      x: xOf(c.t_s),
      y: c.remaining_pct ?? [],
      color: '#35d07f'
    }
  ];
}
export function buildBattConsumedSeries(
  cs: Px4Charts | null | undefined,
  locale: UiLocale = 'zh-CN'
): AnalysisChartSeries[] {
  const c = cs?.battery;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.consumed_mah)) return [];
  return [
    {
      name: translate(locale, 'full.full-analysis-b.px4.series.consumed'),
      x: xOf(c.t_s),
      y: c.consumed_mah,
      color: '#e3b96e'
    }
  ];
}

export function buildActuatorSeries(
  cs: Px4Charts | null | undefined,
  locale: UiLocale = 'zh-CN'
): AnalysisChartSeries[] {
  void locale;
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

export function buildAccelSeries(cs: Px4Charts | null | undefined, locale: UiLocale = 'zh-CN'): AnalysisChartSeries[] {
  void locale;
  const c = cs?.vibration;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.accel_x_mps2)) out.push({ name: 'accel X', x, y: c.accel_x_mps2, color: '#4aa3ff' });
  if (hasFinite(c.accel_y_mps2)) out.push({ name: 'accel Y', x, y: c.accel_y_mps2, color: '#35d07f' });
  if (hasFinite(c.accel_z_mps2)) out.push({ name: 'accel Z', x, y: c.accel_z_mps2, color: '#ffb020' });
  return out;
}
export function buildGyroSeries(cs: Px4Charts | null | undefined, locale: UiLocale = 'zh-CN'): AnalysisChartSeries[] {
  void locale;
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
const EKF_LABEL_KEYS: Record<string, MessageKey> = {
  pos: 'full.full-analysis-b.px4.series.ekf.pos',
  vel: 'full.full-analysis-b.px4.series.ekf.vel',
  hgt: 'full.full-analysis-b.px4.series.ekf.hgt',
  hdg: 'full.full-analysis-b.px4.series.ekf.hdg',
  mag: 'full.full-analysis-b.px4.series.ekf.mag',
  tas: 'full.full-analysis-b.px4.series.ekf.tas',
  hagl: 'full.full-analysis-b.px4.series.ekf.hagl',
  beta: 'full.full-analysis-b.px4.series.ekf.beta'
};
export function buildEkfSeries(cs: Px4Charts | null | undefined, locale: UiLocale = 'zh-CN'): AnalysisChartSeries[] {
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
    const lk = EKF_LABEL_KEYS[k];
    if (hasFinite(arr)) out.push({ name: lk ? translate(locale, lk) : k, x, y: arr ?? [] });
  }
  return out;
}

export function buildGpsSatSeries(cs: Px4Charts | null | undefined, locale: UiLocale = 'zh-CN'): AnalysisChartSeries[] {
  const c = cs?.gps;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.sats)) return [];
  return [
    { name: translate(locale, 'full.full-analysis-b.px4.series.sats'), x: xOf(c.t_s), y: c.sats, color: '#4aa3ff' }
  ];
}
export function buildGpsAccSeries(cs: Px4Charts | null | undefined, locale: UiLocale = 'zh-CN'): AnalysisChartSeries[] {
  const c = cs?.gps;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.eph_m))
    out.push({ name: translate(locale, 'full.full-analysis-b.px4.series.eph'), x, y: c.eph_m, color: '#ffb020' });
  if (hasFinite(c.epv_m))
    out.push({ name: translate(locale, 'full.full-analysis-b.px4.series.epv'), x, y: c.epv_m ?? [], color: '#c77dff' });
  return out;
}
export function buildGpsFixSeries(cs: Px4Charts | null | undefined, locale: UiLocale = 'zh-CN'): AnalysisChartSeries[] {
  void locale;
  const c = cs?.gps;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.fix_type)) return [];
  return [{ name: 'fix_type', x: xOf(c.t_s), y: c.fix_type, color: '#35d07f' }];
}

export function buildRcChannelSeries(
  cs: Px4Charts | null | undefined,
  locale: UiLocale = 'zh-CN'
): AnalysisChartSeries[] {
  void locale;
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
export function buildRcRssiSeries(cs: Px4Charts | null | undefined, locale: UiLocale = 'zh-CN'): AnalysisChartSeries[] {
  void locale;
  const c = cs?.rc;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.rssi)) return [];
  return [{ name: 'RSSI', x: xOf(c.t_s), y: c.rssi ?? [], color: '#ffb020' }];
}

export function buildCpuSeries(cs: Px4Charts | null | undefined, locale: UiLocale = 'zh-CN'): AnalysisChartSeries[] {
  const c = cs?.cpu;
  if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
  const x = xOf(c.t_s);
  const out: AnalysisChartSeries[] = [];
  if (hasFinite(c.load_pct))
    out.push({
      name: translate(locale, 'full.full-analysis-b.px4.series.cpuLoad'),
      x,
      y: c.load_pct,
      color: '#4aa3ff'
    });
  if (hasFinite(c.ram_pct))
    out.push({ name: translate(locale, 'full.full-analysis-b.px4.series.ram'), x, y: c.ram_pct, color: '#c77dff' });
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

export type Px4SeriesBuilder = (cs: Px4Charts | null | undefined, locale?: UiLocale) => AnalysisChartSeries[];

export const SERIES_BUILDERS: Record<ChartKey, Px4SeriesBuilder> = {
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

/** 每张图的词典 key（与 CHART_KEYS 一一对应）。 */
export const CHART_LABEL_KEYS: Record<ChartKey, MessageKey> = {
  attitude: 'full.full-analysis-b.px4.chart.attitude',
  altitude: 'full.full-analysis-b.px4.chart.altitude',
  vz: 'full.full-analysis-b.px4.chart.vz',
  velocity: 'full.full-analysis-b.px4.chart.velocity',
  battVolt: 'full.full-analysis-b.px4.chart.battVolt',
  battPower: 'full.full-analysis-b.px4.chart.battPower',
  battRemain: 'full.full-analysis-b.px4.chart.battRemain',
  battConsumed: 'full.full-analysis-b.px4.chart.battConsumed',
  actuators: 'full.full-analysis-b.px4.chart.actuators',
  accel: 'full.full-analysis-b.px4.chart.accel',
  gyro: 'full.full-analysis-b.px4.chart.gyro',
  ekf: 'full.full-analysis-b.px4.chart.ekf',
  gpsSat: 'full.full-analysis-b.px4.chart.gpsSat',
  gpsAcc: 'full.full-analysis-b.px4.chart.gpsAcc',
  gpsFix: 'full.full-analysis-b.px4.chart.gpsFix',
  rcChannel: 'full.full-analysis-b.px4.chart.rcChannel',
  rcRssi: 'full.full-analysis-b.px4.chart.rcRssi',
  cpu: 'full.full-analysis-b.px4.chart.cpu'
};

/** 取一张图的弹层标题（按 locale；缺省 zh-CN 与旧 CHART_LABELS 一致）。 */
export function chartLabel(key: ChartKey, locale: UiLocale = 'zh-CN'): string {
  return translate(locale, CHART_LABEL_KEYS[key]);
}

/** 18 张图的标题表（按 locale；界面调用方应传 currentLocale()）。 */
export function chartLabels(locale: UiLocale = 'zh-CN'): Record<ChartKey, string> {
  const out = {} as Record<ChartKey, string>;
  for (const key of CHART_KEYS) out[key] = chartLabel(key, locale);
  return out;
}

/** 兼容旧调用方：默认 zh-CN 的标题表。英文界面请改用 chartLabels(currentLocale()) / chartLabel(key, locale)。 */
export const CHART_LABELS: Record<ChartKey, string> = chartLabels('zh-CN');
