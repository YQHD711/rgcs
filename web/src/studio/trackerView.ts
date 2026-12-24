/**
 * 天线跟踪器面板的纯展示逻辑（罗盘/俯仰/距离格式化），无 DOM 依赖便于单测。
 * 指向角度由服务端解算，这里只做归一化与格式化，不重复实现测地算法。
 */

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
/** 罗盘 16 方位中文标签。 */
const COMPASS: readonly string[] = [
  tr('full.full-studio.trackerView.n'),
  tr('full.full-studio.trackerView.nne'),
  tr('full.full-studio.trackerView.ne'),
  tr('full.full-studio.trackerView.ene'),
  tr('full.full-studio.trackerView.e'),
  tr('full.full-studio.trackerView.ese'),
  tr('full.full-studio.trackerView.se'),
  tr('full.full-studio.trackerView.sse'),
  tr('full.full-studio.trackerView.s'),
  tr('full.full-studio.trackerView.ssw'),
  tr('full.full-studio.trackerView.sw'),
  tr('full.full-studio.trackerView.wsw'),
  tr('full.full-studio.trackerView.w'),
  tr('full.full-studio.trackerView.wnw'),
  tr('full.full-studio.trackerView.nw'),
  tr('full.full-studio.trackerView.nnw')
];

/** 方位角 → 中文16方位名（非法/NaN 返回 '--'）。 */
export function bearingName(deg: number | null): string {
  if (deg === null || !Number.isFinite(deg)) return '--';
  const norm = ((deg % 360) + 360) % 360;
  return COMPASS[Math.round(norm / 22.5) % 16]!;
}

/** 方位角 → 罗盘指针旋转角（0=上/北，顺时针），归一化到 [0,360)。 */
export function bearingDeg(deg: number | null): number {
  if (deg === null || !Number.isFinite(deg)) return 0;
  return ((deg % 360) + 360) % 360;
}

/** 距离格式化：<1000 显示米，否则公里（1 位小数）。 */
export function distanceText(meters: number | null): string {
  if (meters === null || !Number.isFinite(meters) || meters < 0) return '--';
  if (meters < 1000) return meters.toFixed(0) + ' m';
  return (meters / 1000).toFixed(1) + ' km';
}

/** 角度格式化（1 位小数 + °）。 */
export function angleText(deg: number | null): string {
  if (deg === null || !Number.isFinite(deg)) return '--';
  return deg.toFixed(1) + '°';
}

/** 俯仰角 → 可视化指针纵向位置比例 [0,1]（-90°=底部/0，+90°=顶部/1）。 */
export function elevationFraction(deg: number | null): number {
  if (deg === null || !Number.isFinite(deg)) return 0.5;
  const clamped = Math.max(-90, Math.min(90, deg));
  return (clamped + 90) / 180;
}
