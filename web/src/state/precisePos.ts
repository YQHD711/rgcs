/**
 * 高精度位置（度，f64）—— 优先用 GLOBAL_POSITION_INT，缺失时用 stats。
 *
 * 为什么不直接用遥测字段 7/8：那是 f32，表示经度时的分辨率约 7.6e-6 度 ≈ **0.85 m**，
 * 每帧位置都被量化到接近 1 米的网格上，画成轨迹就是一格一格的锯齿；
 * Mission Planner 用的是 f64，所以线是顺的。
 *
 * 单独放一个模块而不是塞进 telemetry 的 Float32Array：那个数组的精度就是问题本身，
 * 而 `stats` 帧是 1 Hz 的 JSON，天然是 f64。
 */
export const precisePos = {
  lat: Number.NaN,
  lon: Number.NaN,
  /** performance.now() 时刻；超过 5 秒不再采信（链路断了就别把飞机钉在原地） */
  at: 0
};

let rawAt = -Infinity;

export function resetPrecisePos(): void {
  rawAt = -Infinity;
  precisePos.at = 0;
}

export function setPrecisePos(lat: number, lon: number, raw = false): void {
  const now = performance.now();
  if (!raw && now - rawAt < 1200) return;
  if (Math.abs(lat) > 90 || Math.abs(lon) > 180) return;
  if (!Number.isFinite(lat) || !Number.isFinite(lon)) return;
  // (0,0) 是几内亚湾，不是「有效位置」—— 老服务端不发这两个字段时会读到 0
  if (lat === 0 && lon === 0) return;
  precisePos.lat = lat;
  precisePos.lon = lon;
  precisePos.at = now;
  if (raw) rawAt = now;
}

export function precisePosFresh(maxAgeMs = 5000): boolean {
  return precisePos.at > 0 && performance.now() - precisePos.at < maxAgeMs;
}
