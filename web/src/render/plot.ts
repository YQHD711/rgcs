/**
 * 时序曲线渲染（Canvas2D）。
 *
 * 性能约束（和 hud.ts / map.ts 同一套纪律）：
 *   - 每帧只读 Float32Array，绘制路径上不 new 对象；
 *   - 抽稀用"按像素列取 min/max"，这是画曲线**不丢尖峰**的正确做法：
 *     直接按步长跳点会把单点毛刺抹平，而按列取极值保证每一列的真实上下界都被画出来。
 *
 * 双 Y 轴：roll(rad, ~0.3) 与 alt_msl(m, ~140) 差 3–4 个数量级，
 * 不分组的话小信号会被压成一条直线。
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
import { getSeries, indexAt, latestTime, type SeriesBuffer } from '../studio/plotBuffer';

export interface PlotSeriesConfig {
  /** 序列键：`s:<field_id>` 或 `r:<MSG>:<field>`，见 studio/series.ts */
  key: string;
  /** 显示名（已按当前语言解析好）。渲染器只管画，不做翻译 */
  label: string;
  /**
   * 单位，仅用于判断**角度回绕要不要断线**。
   * raw 字段一律空串：raw 通道是原始单位（同一个 `alt` 在毫米/厘米/米之间），
   * 猜一个单位会导致"该断线的地方不断线"，画出贯穿全屏的锯齿。
   */
  unit: string;
  /** 左轴还是右轴 */
  axis: 'left' | 'right';
  color: string;
  visible: boolean;
}

export interface PlotStats {
  fps: number;
  /** 最近一帧的绘制耗时（ms），滚动平均 */
  drawMs: number;
  /** 本帧实际参与绘制的样点数 */
  points: number;
  windowS: number;
  follow: boolean;
  paused: boolean;
  locked: boolean;
}

export interface PlotHandle {
  start(): void;
  stop(): void;
  resize(): void;
  setSeries(list: PlotSeriesConfig[]): void;
  setPaused(v: boolean): void;
  setFollow(v: boolean): void;
  setWindowSec(s: number): void;
  /** 锁定量程：把当前自动量程冻结；解锁恢复自动 */
  setLocked(v: boolean): void;
  readStats(out: PlotStats): void;
  readonly fps: number;
  readonly drawMs: number;
  /** 最近一帧实际参与绘制的样点数（多条曲线之和） */
  readonly points: number;
  readonly paused: boolean;
  readonly follow: boolean;
  readonly windowSec: number;
  readonly locked: boolean;
}

const PAD_L = 42;
const PAD_R = 46;
const PAD_T = 16;
const PAD_B = 18;

const COLOR_BG = '#080d13';
const COLOR_GRID = '#141f2b';
const COLOR_AXIS = '#2f4553';
const COLOR_DIM = '#5d7486';
const COLOR_CURSOR = 'rgba(201,215,226,0.45)';

const MIN_WINDOW_S = 0.5;
const MAX_WINDOW_S = 600;

export function createPlot(canvas: HTMLCanvasElement, initialSeries: PlotSeriesConfig[]): PlotHandle {
  const got = canvas.getContext('2d', { alpha: false });
  if (got === null) {
    return {
      start() {},
      stop() {},
      resize() {},
      setSeries() {},
      setPaused() {},
      setFollow() {},
      setWindowSec() {},
      setLocked() {},
      readStats() {},
      get fps() {
        return 0;
      },
      get drawMs() {
        return 0;
      },
      get points() {
        return 0;
      },
      get paused() {
        return false;
      },
      get follow() {
        return true;
      },
      get windowSec() {
        return 30;
      },
      get locked() {
        return false;
      }
    };
  }
  const ctx: CanvasRenderingContext2D = got;

  let series: PlotSeriesConfig[] = initialSeries.slice();
  let cssW = 1;
  let cssH = 1;
  let dpr = 1;

  let windowSec = 30;
  let follow = true;
  let paused = false;
  /** 暂停/脱离跟随后冻结的视图右端时间 */
  let frozenT1 = Number.NaN;
  let locked = false;
  let lockedLeft: [number, number] = [0, 1];
  let lockedRight: [number, number] = [0, 1];
  /** 自动量程的当前值（锁定时会冻结在它上面） */
  let autoLeft: [number, number] = [0, 1];
  let autoRight: [number, number] = [0, 1];

  let raf = 0;
  let running = false;
  let observer: ResizeObserver | null = null;

  let fps = 0;
  let fpsFrames = 0;
  let fpsStart = 0;
  let lastTs = 0;
  let drawMs = 0;
  /** 最近一帧实际参与绘制的样点数（多条曲线之和） */
  let lastPoints = 0;

  // 十字光标（屏幕 x，NaN = 没有光标）
  let cursorX = Number.NaN;
  let cursorActive = false;

  // ---- 预分配的绘制暂存区（不在 draw 里 new）----
  /** 每像素列的 min/max 竖线段：x, y1, x, y2 */
  let segs = new Float32Array(4096);
  let segCount = 0;

  function ensureSegs(n: number): void {
    if (segs.length >= n * 4) return;
    segs = new Float32Array(Math.max(n, 512) * 4 * 2);
  }

  function resize(): void {
    const rect = canvas.getBoundingClientRect();
    const w = Math.max(1, Math.round(rect.width));
    const h = Math.max(1, Math.round(rect.height));
    const d = Math.min(3, window.devicePixelRatio || 1);
    if (w === cssW && h === cssH && d === dpr) return;
    cssW = w;
    cssH = h;
    dpr = d;
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
    ensureSegs(Math.max(1, Math.round(cssW)));
  }

  /** 一条曲线在当前时间窗内的值域（用于自动量程） */
  /**
   * 角度类字段的解缠绕阈值与步长。
   *
   * yaw/roll/pitch 是周期量：真实数据里 yaw 会从 ~2π 跳回 0。
   * 直接连线会在图上画出一道贯穿全屏的垂直锯齿，看起来像数据错误。
   * 判定完全依据 fields.ts 里的单位（rad / deg），不猜字段名。
   */
  function isAngle(unit: string): boolean {
    return unit === 'rad' || unit === 'deg';
  }

  function computeRange(cfg: PlotSeriesConfig, t0: number, t1: number, out: [number, number]): boolean {
    const s: SeriesBuffer | undefined = getSeries(cfg.key);
    if (s === undefined || s.count === 0) return false;
    let lo = Infinity;
    let hi = -Infinity;
    const n = s.count;
    for (let i = 0; i < n; i++) {
      const idx = indexAt(s, i);
      const t = s.t[idx]!;
      if (t < t0) continue;
      if (t > t1) break;
      const v = s.v[idx]!;
      if (v < lo) lo = v;
      if (v > hi) hi = v;
    }
    if (!(lo <= hi)) return false;
    out[0] = lo;
    out[1] = hi;
    return true;
  }

  function padRange(r: [number, number]): void {
    const span = r[1] - r[0];
    if (span <= 0) {
      const base = Math.abs(r[0]) > 0 ? Math.abs(r[0]) * 0.1 : 1;
      r[0] -= base;
      r[1] += base;
      return;
    }
    const p = span * 0.08;
    r[0] -= p;
    r[1] += p;
  }

  /**
   * 画一条曲线（抽稀）。
   * 折线走"每列最后一个点"，另加每列的 min/max 竖线段——两者叠加既不丢尖峰也不锯齿。
   */
  function drawSeries(cfg: PlotSeriesConfig, t0: number, t1: number, lo: number, hi: number): number {
    const s = getSeries(cfg.key);
    if (s === undefined || s.count < 2) return 0;
    const plotW = cssW - PAD_L - PAD_R;
    const plotH = cssH - PAD_T - PAD_B;
    if (plotW <= 2 || plotH <= 2) return 0;

    const sx = plotW / (t1 - t0);
    const sy = plotH / (hi - lo);
    const yOf = (v: number): number => PAD_T + plotH - (v - lo) * sy;
    // 角度类字段在回绕处**断线**（而不是 unwrap）。
    // 为什么不 unwrap：unwrap 会把轴范围拉大到"累积转角"（yaw 能到 12 rad），
    // 同轴的 roll/pitch（±0.3）会被压成一条直线。断线的代价只是缺口，
    // 但轴标签、光标读数全部保持原始物理量，不骗人。
    const unit = cfg.unit;
    const wrap = isAngle(unit) ? (unit === 'deg' ? 180 : Math.PI) : 0;
    let prevRaw = Number.NaN;
    let breakBefore = false;

    segCount = 0;
    let curCol = -1;
    let minY = 0;
    let maxY = 0;
    let lastY = 0;
    let haveCol = false;
    let drew = 0;

    ctx.beginPath();
    let started = false;

    const n = s.count;
    for (let i = 0; i < n; i++) {
      const idx = indexAt(s, i);
      const t = s.t[idx]!;
      if (t < t0) continue;
      if (t > t1) break;
      const raw = s.v[idx]!;
      const wrapped = wrap > 0 && !Number.isNaN(prevRaw) && Math.abs(raw - prevRaw) > wrap;
      prevRaw = raw;
      const x = PAD_L + (t - t0) * sx;
      const y = yOf(raw);
      const col = x | 0;
      drew++;

      // 回绕发生在**同一像素列内**时，等到列切换再断线已经晚了：
      // lastY 已经是回绕后的值，会从上一列直接连下来，画出一道陡线。
      // 所以这里当场收段、另起一段。
      if (wrapped) {
        if (started) ctx.lineTo(curCol, lastY);
        ctx.moveTo(col, y);
        started = true;
        curCol = col;
        minY = y;
        maxY = y;
        lastY = y;
        haveCol = true;
        breakBefore = false;
        continue;
      }

      if (!haveCol) {
        curCol = col;
        minY = y;
        maxY = y;
        lastY = y;
        haveCol = true;
        continue;
      }
      if (col !== curCol) {
        // 收前一列：折线连到列尾，竖线记录 min/max。
        // breakBefore = 这一段跨过了角度回绕，只能另起一段（否则就是那道垂直锯齿）。
        if (started && !breakBefore) ctx.lineTo(curCol, lastY);
        else {
          ctx.moveTo(curCol, lastY);
          started = true;
        }
        breakBefore = false;
        // 阈值 2.5px：1.5px 时密集采样会画出一片竖线，视觉上像"第二条曲线"。
        // 真正需要保留的是**跨度明显的尖峰**，不是每个像素列的亚像素抖动。
        if (maxY - minY >= 2.5 && segCount * 4 + 4 <= segs.length) {
          const q = segCount * 4;
          segs[q] = curCol;
          segs[q + 1] = minY;
          segs[q + 2] = curCol;
          segs[q + 3] = maxY;
          segCount++;
        }
        curCol = col;
        minY = y;
        maxY = y;
      } else {
        if (y < minY) minY = y;
        if (y > maxY) maxY = y;
      }
      lastY = y;
    }
    if (haveCol) {
      if (started) ctx.lineTo(curCol, lastY);
      else ctx.moveTo(curCol, lastY);
      // 阈值 2.5px（与列内那处一致）：1.5px 时密集采样会画出一片竖线，
      // 视觉上像"第二条曲线"，用户会以为数据坏了。
      if (maxY - minY >= 2.5 && segCount * 4 + 4 <= segs.length) {
        const q = segCount * 4;
        segs[q] = curCol;
        segs[q + 1] = minY;
        segs[q + 2] = curCol;
        segs[q + 3] = maxY;
        segCount++;
      }
    }

    ctx.strokeStyle = cfg.color;
    ctx.lineWidth = 1.2;
    ctx.lineJoin = 'round';
    ctx.stroke();

    // 尖峰竖线（同一像素列的上下界）
    if (segCount > 0) {
      ctx.beginPath();
      for (let k = 0; k < segCount; k++) {
        const q = k * 4;
        ctx.moveTo(segs[q]!, segs[q + 1]!);
        ctx.lineTo(segs[q + 2]!, segs[q + 3]!);
      }
      ctx.strokeStyle = cfg.color;
      ctx.lineWidth = 1;
      ctx.stroke();
    }
    return drew;
  }

  /**
   * 刻度文字。**小数位必须由 span 决定，不能按数值大小猜**。
   *
   * 之前的写法对 span < 1 一律 toFixed(3)：roll 的量级是 0.0015 rad，
   * 三个刻度会全部显示成 0.001 / 0.000 / -0.000，看起来"轴坏了"。
   * 现在按 10 的幂次自动给足位数（最多 8 位，再多多半是噪声）。
   */
  function fmtTick(v: number, span: number): string {
    const s = Math.abs(span);
    if (!Number.isFinite(s) || s === 0) return v.toFixed(2);
    const digits = Math.min(8, Math.max(0, Math.ceil(-Math.log10(s)) + 1));
    return v.toFixed(digits);
  }

  function draw(): void {
    const plotW = cssW - PAD_L - PAD_R;
    const plotH = cssH - PAD_T - PAD_B;

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = COLOR_BG;
    ctx.fillRect(0, 0, cssW, cssH);

    const newest = latestTime();
    if (Number.isNaN(newest)) {
      ctx.fillStyle = COLOR_DIM;
      ctx.font = '12px ui-monospace, SFMono-Regular, Menlo, monospace';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(tr('full.full-studio.plot.waitingForDataChartSampling'), cssW / 2, cssH / 2);
      return;
    }

    // 暂停优先：暂停时视图右端恒为冻结值，follow 不能把它带走
    const t1 = paused ? frozenT1 : follow ? newest : frozenT1;
    const t0 = t1 - windowSec;

    if (plotW <= 4 || plotH <= 4) return;

    // ---- 自动量程（两轴分开）----
    let haveL = false;
    let haveR = false;
    let loL = Infinity;
    let hiL = -Infinity;
    let loR = Infinity;
    let hiR = -Infinity;
    for (const cfg of series) {
      if (!cfg.visible) continue;
      const out: [number, number] = cfg.axis === 'left' ? [0, 0] : [0, 0];
      if (!computeRange(cfg, t0, t1, out)) continue;
      if (cfg.axis === 'left') {
        haveL = true;
        if (out[0] < loL) loL = out[0];
        if (out[1] > hiL) hiL = out[1];
      } else {
        haveR = true;
        if (out[0] < loR) loR = out[0];
        if (out[1] > hiR) hiR = out[1];
      }
    }
    if (haveL) {
      autoLeft = [loL, hiL];
      padRange(autoLeft);
    }
    if (haveR) {
      autoRight = [loR, hiR];
      padRange(autoRight);
    }
    const useLeft = locked ? lockedLeft : autoLeft;
    const useRight = locked ? lockedRight : autoRight;

    // ---- 网格 ----
    ctx.strokeStyle = COLOR_GRID;
    ctx.lineWidth = 1;
    ctx.beginPath();
    for (let i = 0; i <= 4; i++) {
      const y = PAD_T + (plotH * i) / 4;
      ctx.moveTo(PAD_L, y);
      ctx.lineTo(PAD_L + plotW, y);
    }
    for (let i = 0; i <= 6; i++) {
      const x = PAD_L + (plotW * i) / 6;
      ctx.moveTo(x, PAD_T);
      ctx.lineTo(x, PAD_T + plotH);
    }
    ctx.stroke();

    // ---- 轴刻度文字 ----
    ctx.font = '10px ui-monospace, SFMono-Regular, Menlo, monospace';
    ctx.fillStyle = COLOR_DIM;
    const spanL = useLeft[1] - useLeft[0];
    const spanR = useRight[1] - useRight[0];
    for (let i = 0; i <= 4; i++) {
      const y = PAD_T + (plotH * i) / 4;
      ctx.textAlign = 'right';
      ctx.textBaseline = 'middle';
      if (haveL) ctx.fillText(fmtTick(useLeft[1] - (spanL * i) / 4, spanL), PAD_L - 4, y);
      ctx.textAlign = 'left';
      if (haveR) ctx.fillText(fmtTick(useRight[1] - (spanR * i) / 4, spanR), PAD_L + plotW + 4, y);
    }
    // 时间刻度（相对最新时刻的秒数）
    ctx.textAlign = 'center';
    ctx.textBaseline = 'top';
    for (let i = 0; i <= 3; i++) {
      const x = PAD_L + (plotW * i) / 3;
      const dt = (t1 - t0) * (1 - i / 3);
      ctx.fillText(dt === 0 ? 'now' : '-' + dt.toFixed(dt < 10 ? 1 : 0) + 's', x, PAD_T + plotH + 3);
    }

    // ---- 曲线 ----
    let drewPoints = 0;
    ctx.save();
    ctx.beginPath();
    ctx.rect(PAD_L, PAD_T, plotW, plotH);
    ctx.clip();
    for (const cfg of series) {
      if (!cfg.visible) continue;
      if (cfg.axis === 'left' && !haveL) continue;
      if (cfg.axis === 'right' && !haveR) continue;
      drewPoints += drawSeries(
        cfg,
        t0,
        t1,
        cfg.axis === 'left' ? useLeft[0] : useRight[0],
        cfg.axis === 'left' ? useLeft[1] : useRight[1]
      );
    }
    ctx.restore();
    lastPoints = drewPoints;

    // ---- 末端读数（没有光标时贴在右端）----
    ctx.font = '10px ui-monospace, SFMono-Regular, Menlo, monospace';
    if (!cursorActive) {
      let ty = PAD_T + 10;
      for (const cfg of series) {
        if (!cfg.visible) continue;
        const s = getSeries(cfg.key);
        if (s === undefined || s.count === 0) continue;
        const idx = indexAt(s, s.count - 1);
        ctx.fillStyle = cfg.color;
        ctx.textAlign = 'left';
        ctx.textBaseline = 'middle';
        const txt = cfg.label + ' ' + fmtTick(s.v[idx]!, Math.abs(s.v[idx]!) + 1);
        ctx.fillText(txt, PAD_L + plotW + 4, ty);
        ty += 11;
        if (ty > PAD_T + plotH - 6) break;
      }
    }

    // ---- 十字光标 ----
    if (cursorActive && cursorX >= PAD_L && cursorX <= PAD_L + plotW) {
      ctx.strokeStyle = COLOR_CURSOR;
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(cursorX, PAD_T);
      ctx.lineTo(cursorX, PAD_T + plotH);
      ctx.stroke();

      const tc = t0 + ((cursorX - PAD_L) / plotW) * (t1 - t0);
      let ty = PAD_T + 10;
      for (const cfg of series) {
        if (!cfg.visible) continue;
        const s = getSeries(cfg.key);
        if (s === undefined || s.count === 0) continue;
        // 找最接近 tc 的样点（线性扫描：每帧一次，3000 点上限，够快）
        let bestIdx = -1;
        let bestDt = Infinity;
        for (let i = 0; i < s.count; i++) {
          const idx = indexAt(s, i);
          const d = Math.abs(s.t[idx]! - tc);
          if (d < bestDt) {
            bestDt = d;
            bestIdx = idx;
          }
        }
        if (bestIdx < 0) continue;
        const v = s.v[bestIdx]!;
        const lo2 = cfg.axis === 'left' ? useLeft : useRight;
        const y = PAD_T + plotH - ((v - lo2[0]) / Math.max(1e-12, lo2[1] - lo2[0])) * plotH;
        ctx.fillStyle = cfg.color;
        ctx.beginPath();
        ctx.arc(cursorX, Math.max(PAD_T, Math.min(PAD_T + plotH, y)), 2.5, 0, Math.PI * 2);
        ctx.fill();
        ctx.textAlign = 'left';
        ctx.textBaseline = 'middle';
        ctx.fillText(cfg.label + ' ' + fmtTick(v, Math.abs(v) + 1), cursorX + 6, ty);
        ty += 11;
        if (ty > PAD_T + plotH - 6) break;
      }
    }

    // ---- 左上角状态 ----
    ctx.font = '10px ui-monospace, SFMono-Regular, Menlo, monospace';
    ctx.fillStyle = COLOR_DIM;
    ctx.textAlign = 'left';
    ctx.textBaseline = 'top';
    ctx.fillText(
      (paused ? 'PAUSED ' : '') +
        (follow ? 'follow' : 'hold') +
        ' · ' +
        windowSec.toFixed(windowSec < 10 ? 1 : 0) +
        's · ' +
        drewPoints +
        ' pts',
      PAD_L,
      2
    );

    // 边框
    ctx.strokeStyle = COLOR_AXIS;
    ctx.lineWidth = 1;
    ctx.strokeRect(PAD_L + 0.5, PAD_T + 0.5, plotW - 1, plotH - 1);
  }

  function frame(now: number): void {
    raf = requestAnimationFrame(frame);

    if (lastTs !== 0 && now - lastTs > 1000) {
      fpsStart = now;
      fpsFrames = 0;
    }
    lastTs = now;
    fpsFrames++;
    if (fpsStart === 0) fpsStart = now;
    const win = now - fpsStart;
    if (win >= 500) {
      fps = (fpsFrames * 1000) / win;
      fpsStart = now;
      fpsFrames = 0;
    }

    const t0 = performance.now();
    draw();
    const dt = performance.now() - t0;
    // 指数平滑：单帧抖动大，直接显示原始值会闪
    drawMs = drawMs === 0 ? dt : drawMs * 0.85 + dt * 0.15;
  }

  // -------------------------------------------------------------------------
  // 交互
  // -------------------------------------------------------------------------

  function timeAtX(x: number): number {
    const plotW = cssW - PAD_L - PAD_R;
    const newest = latestTime();
    const t1 = follow ? (Number.isNaN(newest) ? 0 : newest) : frozenT1;
    const t0 = t1 - windowSec;
    return t0 + ((x - PAD_L) / Math.max(1, plotW)) * (t1 - t0);
  }

  function setT1(v: number): void {
    follow = false;
    frozenT1 = v;
  }

  function onWheel(ev: WheelEvent): void {
    ev.preventDefault();
    const rect = canvas.getBoundingClientRect();
    const mx = ev.clientX - rect.left;
    const my = ev.clientY - rect.top;
    if (mx < PAD_L || mx > cssW - PAD_R || my < PAD_T || my > cssH - PAD_B) return;

    const anchorT = timeAtX(mx);
    const ratio = ev.deltaY > 0 ? 1.25 : 0.8;
    const next = Math.max(MIN_WINDOW_S, Math.min(MAX_WINDOW_S, windowSec * ratio));

    // 以光标为锚：缩放后让 anchorT 仍落在同一个屏幕位置
    const newest = latestTime();
    const baseT1 = follow ? (Number.isNaN(newest) ? 0 : newest) : frozenT1;
    const plotW = cssW - PAD_L - PAD_R;
    const frac = (mx - PAD_L) / Math.max(1, plotW);
    const t1New = anchorT + (1 - frac) * next;
    windowSec = next;
    follow = false;
    frozenT1 = t1New === baseT1 && follow ? baseT1 : t1New;
  }

  let dragging = false;
  let dragStartX = 0;
  let dragStartT1 = 0;

  function onPointerDown(ev: PointerEvent): void {
    const rect = canvas.getBoundingClientRect();
    dragging = true;
    dragStartX = ev.clientX - rect.left;
    const newest = latestTime();
    dragStartT1 = follow ? (Number.isNaN(newest) ? 0 : newest) : frozenT1;
    canvas.setPointerCapture(ev.pointerId);
  }

  function onPointerMove(ev: PointerEvent): void {
    const rect = canvas.getBoundingClientRect();
    const mx = ev.clientX - rect.left;
    cursorX = mx;
    cursorActive = mx >= PAD_L && mx <= cssW - PAD_R;

    if (!dragging) return;
    const plotW = cssW - PAD_L - PAD_R;
    const dT = ((dragStartX - mx) / Math.max(1, plotW)) * windowSec;
    setT1(dragStartT1 + dT);
  }

  function onPointerUp(ev: PointerEvent): void {
    dragging = false;
    if (canvas.hasPointerCapture(ev.pointerId)) canvas.releasePointerCapture(ev.pointerId);
  }

  function onLeave(): void {
    cursorActive = false;
    cursorX = Number.NaN;
    dragging = false;
  }

  function onDblClick(): void {
    // "回跟随最新"在暂停状态下是空操作，所以双击同时解除暂停——
    // 用户双击的意图就是"我要看现在"。
    paused = false;
    follow = true;
    frozenT1 = Number.NaN;
  }

  function start(): void {
    if (running) return;
    running = true;
    resize();
    if (typeof ResizeObserver !== 'undefined') {
      observer = new ResizeObserver(() => resize());
      observer.observe(canvas);
    } else {
      window.addEventListener('resize', resize);
    }
    canvas.addEventListener('wheel', onWheel, { passive: false });
    canvas.addEventListener('pointerdown', onPointerDown);
    canvas.addEventListener('pointermove', onPointerMove);
    canvas.addEventListener('pointerup', onPointerUp);
    canvas.addEventListener('pointercancel', onPointerUp);
    canvas.addEventListener('pointerleave', onLeave);
    canvas.addEventListener('dblclick', onDblClick);
    raf = requestAnimationFrame(frame);
  }

  function stop(): void {
    running = false;
    if (raf !== 0) cancelAnimationFrame(raf);
    raf = 0;
    if (observer !== null) {
      observer.disconnect();
      observer = null;
    } else {
      window.removeEventListener('resize', resize);
    }
    canvas.removeEventListener('wheel', onWheel);
    canvas.removeEventListener('pointerdown', onPointerDown);
    canvas.removeEventListener('pointermove', onPointerMove);
    canvas.removeEventListener('pointerup', onPointerUp);
    canvas.removeEventListener('pointercancel', onPointerUp);
    canvas.removeEventListener('pointerleave', onLeave);
    canvas.removeEventListener('dblclick', onDblClick);
  }

  return {
    start,
    stop,
    resize,
    setSeries(list: PlotSeriesConfig[]) {
      series = list.slice();
    },
    setPaused(v: boolean) {
      paused = v;
      // 暂停时冻结视图右端，这样缓冲继续写、画面不动
      if (v) {
        const newest = latestTime();
        if (Number.isNaN(frozenT1)) frozenT1 = Number.isNaN(newest) ? 0 : newest;
        follow = false;
      }
    },
    setFollow(v: boolean) {
      follow = v;
      if (v) frozenT1 = Number.NaN;
    },
    setWindowSec(s: number) {
      windowSec = Math.max(MIN_WINDOW_S, Math.min(MAX_WINDOW_S, s));
    },
    setLocked(v: boolean) {
      if (v) {
        lockedLeft = [autoLeft[0], autoLeft[1]];
        lockedRight = [autoRight[0], autoRight[1]];
      }
      locked = v;
    },
    readStats(out: PlotStats) {
      out.fps = fps;
      out.drawMs = drawMs;
      out.points = lastPoints;
      out.windowS = windowSec;
      out.follow = follow;
      out.paused = paused;
      out.locked = locked;
    },
    get fps() {
      return fps;
    },
    get drawMs() {
      return drawMs;
    },
    get points() {
      return lastPoints;
    },
    get paused() {
      return paused;
    },
    get follow() {
      return follow;
    },
    get windowSec() {
      return windowSec;
    },
    get locked() {
      return locked;
    }
  };
}
