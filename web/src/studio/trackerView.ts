/**
 * 天线跟踪器面板的纯展示逻辑（罗盘/俯仰/距离格式化），无 DOM 依赖便于单测。
 * 指向角度由服务端解算，这里只做归一化与格式化，不重复实现测地算法。
 */

/** 罗盘 16 方位中文标签。 */
const COMPASS: readonly string[] = [
  '北',
  '北东北',
  '东北',
  '东东北',
  '东',
  '东东南',
  '东南',
  '南东南',
  '南',
  '南西南',
  '西南',
  '西西南',
  '西',
  '西西北',
  '西北',
  '北西北'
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
