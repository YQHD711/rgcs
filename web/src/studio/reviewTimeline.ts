type ReviewEvent = { t_s: number; level: string } & ({ text: string; time_us?: number } | { message: string });
type ReviewMode = { name: string } & ({ t_s: number; time_us?: number } | { start_s: number });

// DataFlash 的 t_s 已经相对日志起点。ULog 的秒数与原始时间戳同源。
export function reviewTimeline(
  events: readonly ReviewEvent[],
  modes: readonly ReviewMode[],
  start: number,
  duration: number,
  failsafeUs?: number | null
) {
  const points: { seconds: number; timeUs: number; label: string; level: string }[] = [];
  function add(seconds: number, timeUs: number | undefined, label: string, level: string) {
    if (!timeUs || timeUs < 0 || !Number.isSafeInteger(timeUs) || !Number.isFinite(seconds)) return;
    if (seconds < -0.005 || seconds > duration + 0.005) return;
    points.push({ seconds: Math.max(0, seconds), timeUs, label, level: level === 'warning' ? 'warn' : level });
  }
  for (const e of events) {
    if ('text' in e) add(e.t_s, e.time_us, e.text, e.level);
    else add(e.t_s - start, Math.round(e.t_s * 1e6), e.message, e.level);
  }
  for (const m of modes) {
    if ('t_s' in m) add(m.t_s, m.time_us, m.name, 'mode');
    else add(m.start_s - start, Math.round(m.start_s * 1e6), m.name, 'mode');
  }
  if (failsafeUs) add(failsafeUs / 1e6 - start, failsafeUs, '失效保护', 'error');
  return points.sort((a, b) => a.timeUs - b.timeUs);
}
