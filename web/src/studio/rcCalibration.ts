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
export interface RcChannel {
  index: number;
  raw: number;
  pct: number;
}
export interface AxisSample {
  channel: number;
  positive: number;
  negative: number;
  trim: number;
}
export type Sample = Record<number, number>;

export function readPwm(fields: Record<string, unknown>, get: (name: string) => number | null): RcChannel[] {
  const result: RcChannel[] = [];
  const count = Math.min(18, Number(fields.chancount ?? 18));
  for (let index = 1; index <= count; index++) {
    const raw = fields['chan' + index + '_raw'];
    if (typeof raw !== 'number' || !Number.isInteger(raw) || raw <= 0 || raw >= 65535) continue;
    const key = 'RC' + index;
    const mid = get(key + '_TRIM') ?? 1500;
    const span = raw < mid ? mid - (get(key + '_MIN') ?? 1000) : (get(key + '_MAX') ?? 2000) - mid;
    result.push({ index, raw, pct: Math.max(-1, Math.min(1, (raw - mid) / Math.max(1, span))) });
  }
  return result;
}

export function identifyAxis(center: Sample, sample: Sample, used: number[]): number {
  const moved = Object.keys(center)
    .map(Number)
    .filter((i) => Math.abs(sample[i] - center[i]) > 120);
  if (moved.length !== 1) throw Error(tr('full.full-studio.rcCalibration.moveOnlyTheRequestedAxis'));
  const channel = moved[0]!;
  if (used.includes(channel)) throw Error(tr('full.full-studio.rcCalibration.thisChannelIsAlreadyAssigned'));
  if (Math.abs(sample[channel] - center[channel]) < 250)
    throw Error(tr('full.full-studio.rcCalibration.movementTooSmallHoldAt'));
  return channel;
}

export const rcAxes = [
  [
    'ROLL',
    tr('full.full-studio.rcCalibration.roll'),
    tr('full.full-studio.rcCalibration.right'),
    tr('full.full-studio.rcCalibration.left')
  ],
  [
    'PITCH',
    tr('full.full-studio.rcCalibration.pitch'),
    tr('full.full-studio.rcCalibration.pushForward'),
    tr('full.full-studio.rcCalibration.pullBack')
  ],
  [
    'THROTTLE',
    tr('full.full-studio.rcCalibration.throttle'),
    tr('full.full-studio.rcCalibration.maximum'),
    tr('full.full-studio.rcCalibration.minimum')
  ],
  [
    'YAW',
    tr('full.full-studio.rcCalibration.yaw'),
    tr('full.full-studio.rcCalibration.right'),
    tr('full.full-studio.rcCalibration.left')
  ]
] as const;

export function calibrationValues(axes: AxisSample[], px4: boolean): Record<string, number> {
  if (axes.length !== 4 || new Set(axes.map((a) => a.channel)).size !== 4)
    throw Error(tr('full.full-studio.rcCalibration.theFourAxesMustNot'));
  const values: Record<string, number> = {};
  axes.forEach(({ channel, positive, negative, trim }, i) => {
    const lo = Math.min(positive, negative),
      hi = Math.max(positive, negative);
    if (
      !Number.isInteger(channel) ||
      channel < 1 ||
      channel > (px4 ? 18 : 16) ||
      ![lo, trim, hi].every(Number.isInteger) ||
      lo < 800 ||
      hi > 2200 ||
      trim - lo < 250 ||
      hi - trim < 250
    ) {
      throw Error('CH' + channel + tr('full.full-studio.rcCalibration.travelOrCentreIsAbnormal'));
    }
    const reversed = positive < negative;
    if (i === 2 && reversed && !px4)
      throw Error(tr('full.full-studio.rcCalibration.reverseThrottleDetectedWriteBlocked'));
    const prefix = 'RC' + channel;
    values[prefix + '_MIN'] = lo;
    values[prefix + '_MAX'] = hi;
    values[prefix + '_TRIM'] = trim;
    // ArduCopter 的俯仰方向与 PX4 相反，两者的反向参数编码也不同。
    if (px4) values[prefix + '_REV'] = reversed ? -1 : 1;
    else values[prefix + '_REVERSED'] = Number(i === 1 ? !reversed : reversed);
  });
  axes.forEach((axis, i) => {
    values[(px4 ? 'RC_MAP_' : 'RCMAP_') + rcAxes[i]![0]] = axis.channel;
  });
  return values;
}
