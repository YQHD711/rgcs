/**
 * 日志曲线绘制（proto/log.md 的 log.series.data）。
 *
 * 为什么另写一份而不复用 render/plot.ts：
 *   - plot.ts 的数据源是"实时环形缓冲 + 每帧追加"，时间轴一直在动；
 *   - 这里是"一次性拿到 N 点 + 可自由缩放平移"，时间轴是用户控制的；
 *   - 两者共享的只有"按像素列取 min/max"这个技巧，接口差异比共性大。
 *
 * ## 交互（2026-12-08 重做）
 *
 *   左键拖拽   —— **框选放大**：画出选区，松手就放大到那一段
 *   右键/Shift 拖拽 —— 平移
 *   滚轮       —— 以鼠标为锚点缩放
 *   双击       —— 回到全览
 *
 * 上一版是"左键拖拽 = 平移，没有框选"，用户拖一段想看细节时界面只是整体挪动，
 * 于是被当成"放大功能有 bug"。波形查看器里拖拽就是框选，这不需要解释。
 *
 * ## 放大后的一个真 bug（这一版修掉）
 *
 * 原来按像素列聚合只画"每列一条竖线"，列与列之间不连线。数据比像素密时看不出
 * 问题（竖线挨着竖线）；一旦放大到点数少于像素宽度，就变成一串断开的点，
 * 看起来像"曲线没了"。现在把列连成折线：密集时仍是竖带，稀疏时是连续曲线。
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
import {
  aggregateColumns,
  panBy,
  pxToTime,
  quantileRange,
  selectionToRange,
  wheelZoom,
  type Range
} from '../lib/plotMath';
import type { LogSeries } from '../studio/logFeed';

const COLORS = [0x4aa3ff, 0x35d07f, 0xffb020, 0xff6b6b, 0xc792ea, 0x7fd6ff];
const COLOR_BG = '#080d13';
const COLOR_GRID = '#16232e';
const COLOR_DIM = '#5d7486';
const COLOR_SEL_FILL = 'rgba(53, 208, 127, 0.14)';
const COLOR_SEL_EDGE = 'rgba(53, 208, 127, 0.65)';

/** 缩放的下限：1 ms 的窗口。再小就有意义地看单个采样点了，但那不是"看趋势"。 */
const MIN_SPAN_US = 1000;
/** 框选至少要拖过这么多像素才算"框选"，否则视为点击（手抖不该把视图放大）。 */
const MIN_SELECT_PX = 6;

export interface LogPlotStats {
  fps: number;
  drawMs: number;
  series: number;
  points: number;
  spanS: number;
  split: boolean;
  /** 有可画的数据点（没有时 all/min/max 是 0..1 的占位值，不能当日志时间范围用） */
  hasData: boolean;
  /** 全览的绝对日志时间（秒），给分析页的时间轴框选做区间基线 */
  allFromS: number;
  allToS: number;
  viewFromS: number;
  viewToS: number;
}

export interface LogPlotHandle {
  start(): void;
  stop(): void;
  resize(): void;
  /**
   * 换数据。`keepView` = 这是**同一个日志的另一个时间窗口**（按视口取数回来的），
   * 不能动 all/view —— 否则用户刚放大到的那一段会被重置回全览。
   */
  setSeries(list: LogSeries[], keepView?: boolean): void;
  setEventFocus(focus: { timeUs: number; t0: number; t1: number } | null): void;
  zoomRange(start: number, end: number): void;
  reset(): void;
  readStats(out: LogPlotStats): void;
  readonly fps: number;
  readonly drawMs: number;
}

/** 视图变化回调（缩放/平移/复位之后触发一次，给上层"按视口重新取数"用） */
export interface LogPlotHooks {
  measurement?: () => { a: number | null; b: number | null; marks: { start: number; end: number }[] } | undefined;
  pickTime?: (time: number) => boolean;
  onViewChange?: (t0: number, t1: number) => void;
  /** 鼠标在绘图区内的时刻（绝对微秒）；移出画布时给 null。地图用它画"那一刻在哪儿" */
  onCursor?: (tUs: number | null) => void;
}

type Mode = 'none' | 'select' | 'pan' | 'pinch';

export function createLogPlot(canvas: HTMLCanvasElement, hooks: LogPlotHooks = {}): LogPlotHandle {
  const got = canvas.getContext('2d', { alpha: false });
  if (got === null) {
    return {
      start() {},
      stop() {},
      resize() {},
      setSeries() {},
      setEventFocus() {},
      zoomRange() {},
      reset() {},
      readStats() {},
      get fps() {
        return 0;
      },
      get drawMs() {
        return 0;
      }
    };
  }
  const ctx: CanvasRenderingContext2D = got;

  let cssW = 1;
  let cssH = 1;
  let dpr = 1;

  let series: LogSeries[] = [];
  const all: Range = { min: 0, max: 1 };
  const view: Range = { min: 0, max: 1 };
  let eventFocus: { timeUs: number; t0: number; t1: number } | null = null;
  let splitAxis = false;
  /**
   * 手动指定的轴归属：`true` = 右轴。
   *
   * 为什么需要：自动分轴只有两个轴，而真机数据经常是**三组量级**
   * （如 BARO：Press≈96000、AltAMSL≈440、Alt≈6、I≈1）。自动把小的都丢到右轴，
   * 结果几条小量级曲线挤在同一个轴里互相压平。点图例可以单独把某条拎到另一根轴。
   */
  const axisOverride = new Map<number, boolean>();
  /** 图例每一项的点击区域（绘制时记录，命中测试用） */
  let legendHits: { x: number; w: number; y: number; h: number; idx: number }[] = [];
  /** 上一次绘制时每条曲线实际用的轴（点击图例时要知道"现在是左还是右"） */
  let lastUseRight: boolean[] = [];

  /** 列的临时缓冲：每帧复用，避免 60 fps 下的 GC 抖动。 */
  let colX = new Int32Array(2);
  let colLo = new Float32Array(2);
  let colHi = new Float32Array(2);

  let fps = 0;
  let fpsFrames = 0;
  let fpsStart = 0;
  let lastTs = 0;
  let drawMs = 0;

  const stats: LogPlotStats = {
    fps: 0,
    drawMs: 0,
    series: 0,
    points: 0,
    spanS: 0,
    split: false,
    hasData: false,
    allFromS: 0,
    allToS: 0,
    viewFromS: 0,
    viewToS: 0
  };

  function resize(): void {
    const rect = canvas.getBoundingClientRect();
    const w = Math.max(1, Math.round(rect.width));
    const h = Math.max(1, Math.round(rect.height));
    const d = Math.min(3, window.devicePixelRatio || 1);
    if (w === cssW && h === cssH && d === dpr) return;
    cssW = w;
    cssH = h;
    dpr = d;
    canvas.width = Math.round(w * d);
    canvas.height = Math.round(h * d);
    // 列缓冲按像素宽度预分配（不再每帧扩容）
    const cap = Math.max(16, cssW + 8);
    if (colX.length < cap) {
      colX = new Int32Array(cap);
      colLo = new Float32Array(cap);
      colHi = new Float32Array(cap);
    }
  }

  /**
   * 觉得比值的"跨度"。常数字段（比如 AEKF 全程 =1）跨度是 0，
   * 直接用它当分母会让比值永远是 1；所以跨度取 max(极差, |最大值|)，
   * 这样一个恒定在 1 的布尔字段与 ±180 度的角度字段比出来才是 355 倍。
   */
  function span(s: LogSeries): number {
    const r = Math.abs(s.max - s.min);
    const m = Math.abs(s.max);
    return Math.max(r, m) === 0 ? 1 : Math.max(r, m);
  }

  function setSeries(list: LogSeries[], keepView = false): void {
    // **同一份数据重复塞进来必须直接返回**：面板每 200 ms 刷一次 mirror，
    // 如果每次都走下面这段，view 会被重置成全览 —— 用户刚框选放大出来的
    // 那一段 200 ms 后就会跳回去，表现就是"放大功能有 bug"（真的踩到过）。
    if (list === series) return;
    // 曲线集合变了，手动指定的轴归属就失效了（索引会张冠李戴）
    if (list.length !== series.length) axisOverride.clear();
    series = list;
    if (keepView && all.max > 1) {
      // 只更新量纲判断（左右轴可能变），视图与全览范围保持不变
      computeSplit(list);
      return;
    }
    let lo = Number.POSITIVE_INFINITY;
    let hi = Number.NEGATIVE_INFINITY;
    for (const s of list) {
      if (s.count === 0) continue;
      if (s.t[0]! < lo) lo = s.t[0]!;
      if (s.t[s.count - 1]! > hi) hi = s.t[s.count - 1]!;
    }
    if (!Number.isFinite(lo) || !Number.isFinite(hi) || hi <= lo) {
      lo = 0;
      hi = 1;
    }
    all.min = lo;
    all.max = hi;
    view.min = eventFocus?.t0 ?? lo;
    view.max = eventFocus?.t1 ?? hi;
    computeSplit(list);
  }

  function setEventFocus(focus: typeof eventFocus): void {
    eventFocus = focus;
    if (focus !== null) {
      view.min = focus.t0;
      view.max = focus.t1;
    }
  }

  /** 量纲判断：跨度相差 100 倍以上就分左右轴（只跟数据有关，与视图无关） */
  function computeSplit(list: LogSeries[]): void {
    let minSpan = Number.POSITIVE_INFINITY;
    let maxSpan = 0;
    for (const s of list) {
      const sp = span(s);
      if (sp < minSpan) minSpan = sp;
      if (sp > maxSpan) maxSpan = sp;
    }
    splitAxis = list.length > 1 && minSpan > 0 && maxSpan / minSpan > 100;
  }

  /** 视图变了就通知上层（按视口重新取数），**每帧不调用**，只在用户操作后调 */
  function notifyView(): void {
    hooks.onViewChange?.(view.min, view.max);
  }

  function reset(): void {
    view.min = all.min;
    view.max = all.max;
    notifyView();
  }

  /** 采样缓冲：每帧复用，避免 60 fps 下的 GC 抖动 */
  let sampleBuf = new Float32Array(8192);
  function ensureScratch(n: number): Float32Array {
    if (sampleBuf.length < n) sampleBuf = new Float32Array(n);
    return sampleBuf;
  }

  /**
   * 把 [a,b) 的取值放进采样缓冲（等间隔取样，最多缓冲长度个）。
   *
   * 为什么不拿全部：窗口里可能有几万个点，每帧排序几万个数字会掉帧；
   * 分位范围只需要有代表性的样本，等间隔取样完全够（极端值本来也要裁）。
   */
  function collectSamples(s: LogSeries, a: number, b: number, buf: Float32Array): number {
    const total = b - a;
    if (total <= buf.length) {
      for (let i = 0; i < total; i++) buf[i] = s.v[a + i]!;
      return total;
    }
    const step = total / buf.length;
    for (let i = 0; i < buf.length; i++) buf[i] = s.v[a + Math.floor(i * step)]!;
    return buf.length;
  }

  /** 二分：第一个 t >= target 的索引 */
  function lowerBound(s: LogSeries, target: number): number {
    let lo = 0;
    let hi = s.count;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (s.t[mid]! < target) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  }

  function hex(c: number): string {
    return '#' + c.toString(16).padStart(6, '0');
  }

  const M_LEFT = 46;
  const M_RIGHT = 46;
  /** 顶部留两行：图例 + 操作提示 */
  const M_TOP = 34;
  const M_BOTTOM = 22;

  function plotRect(): { left: number; width: number; height: number; top: number } {
    return {
      left: M_LEFT,
      top: M_TOP,
      width: Math.max(10, cssW - M_LEFT - M_RIGHT),
      height: Math.max(10, cssH - M_TOP - M_BOTTOM)
    };
  }

  function draw(): void {
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = COLOR_BG;
    ctx.fillRect(0, 0, cssW, cssH);
    stats.hasData = series.some((s) => s.count > 0);

    if (series.length === 0) {
      ctx.fillStyle = COLOR_DIM;
      ctx.font = '12px ui-monospace, SFMono-Regular, Menlo, monospace';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(tr('full.full-studio.logPlot.selectALogFileAnd'), cssW / 2, cssH / 2);
      return;
    }

    const rect = plotRect();
    const plotW = rect.width;
    const plotH = rect.height;
    const x0 = view.min;
    const x1 = view.max;
    const dx = x1 - x0 || 1;

    // ---- 左右轴的取值范围（只统计视图内的点：缩放后纵向刻度要跟着变）----
    let loL = Number.POSITIVE_INFINITY;
    let hiL = Number.NEGATIVE_INFINITY;
    let loR = Number.POSITIVE_INFINITY;
    let hiR = Number.NEGATIVE_INFINITY;
    const useRight: boolean[] = [];
    // 分轴规则：**跨度最大的那条留在左轴，量级明显更小的（差 50 倍以上）走右轴**。
    // 旧规则是"比分母大 100 倍才走右轴"，分母又取自 series[0]——于是 BARO 的
    // Press(≈96 kPa) 与 Alt(≈400 m) 里，Alt 被留在左轴、被 96000 的刻度压成一条线。
    let baseSpan = 0;
    for (const s of series) baseSpan = Math.max(baseSpan, span(s));
    let leftColorIdx = -1;
    let rightColorIdx = -1;
    let anyRight = false;
    let clippedCount = 0;
    const scratch = ensureScratch(8192);
    for (let i = 0; i < series.length; i++) {
      const s = series[i]!;
      const sp = span(s);
      const manual = axisOverride.get(i);
      const right = manual ?? (splitAxis && baseSpan > 0 && sp > 0 && baseSpan / sp > 50);
      useRight.push(right);
      if (right) {
        anyRight = true;
        if (rightColorIdx < 0) rightColorIdx = i;
      } else if (leftColorIdx < 0) {
        leftColorIdx = i;
      }
      const a = lowerBound(s, x0);
      const b = Math.min(s.count, lowerBound(s, x1) + 1);
      if (b <= a) continue;
      // 先取样（最多 8192 个），再用分位裁剪：一个 0 值不会把轴拉爆
      const n = collectSamples(s, a, b, scratch);
      const r = quantileRange(scratch, n);
      clippedCount += r.clipped;
      if (right) {
        if (r.lo < loR) loR = r.lo;
        if (r.hi > hiR) hiR = r.hi;
      } else {
        if (r.lo < loL) loL = r.lo;
        if (r.hi > hiL) hiL = r.hi;
      }
    }
    if (!Number.isFinite(loL)) {
      loL = 0;
      hiL = 1;
    }
    if (hiL === loL) hiL = loL + 1;
    if (!Number.isFinite(loR)) {
      loR = 0;
      hiR = 1;
    }
    if (hiR === loR) hiR = loR + 1;

    // ---- 轴刻度 ----
    const spanS = dx / 1e6;
    // 单位：超过 2 分钟用分钟；低于 0.01 s 用毫秒（放大到毫秒级时标签不能全是 0）
    const useMin = spanS >= 120;
    const useMs = spanS < 0.02;
    const unitDiv = useMin ? 60e6 : useMs ? 1e3 : 1e6;
    const unitLabel = useMin ? 'min' : useMs ? 'ms' : 's';
    // 小数位跟着跨度走：1 秒的窗口给整秒标签会重复（83/83/84），10 分钟给 3 位小数就是噪音
    const tickDigits = useMin ? 1 : useMs ? 1 : spanS < 0.05 ? 3 : spanS < 1 ? 2 : spanS < 20 ? 1 : 0;
    const ticks = 6;

    ctx.strokeStyle = COLOR_GRID;
    ctx.lineWidth = 1;
    ctx.font = '10px ui-monospace, SFMono-Regular, Menlo, monospace';
    ctx.fillStyle = COLOR_DIM;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'top';
    for (let i = 0; i <= ticks; i++) {
      const gx = M_LEFT + (plotW * i) / ticks;
      ctx.beginPath();
      ctx.moveTo(gx, M_TOP);
      ctx.lineTo(gx, M_TOP + plotH);
      ctx.stroke();
      // 时间轴**相对日志起点**（x0 - all.min）：底部状态栏显示的也是相对时间，
      // 两个地方用两套零点会让人以为"轴上的 8.1 分钟"和"0–377 s"不是同一段。
      const tLabel = (x0 - all.min + (dx * i) / ticks) / unitDiv;
      ctx.fillText(tLabel.toFixed(tickDigits), gx, M_TOP + plotH + 4);
    }

    // 纵轴数字的颜色跟随"用这根轴的第一条曲线"，否则会出现"蓝色的刻度配绿色的线"
    const leftHex = hex(COLORS[(leftColorIdx < 0 ? 0 : leftColorIdx) % COLORS.length]!);
    const rightHex = hex(COLORS[(rightColorIdx < 0 ? 2 : rightColorIdx) % COLORS.length]!);
    ctx.textBaseline = 'middle';
    for (let i = 0; i <= 4; i++) {
      const gy = M_TOP + (plotH * i) / 4;
      ctx.beginPath();
      ctx.moveTo(M_LEFT, gy);
      ctx.lineTo(M_LEFT + plotW, gy);
      ctx.stroke();
      const vL = hiL - ((hiL - loL) * i) / 4;
      ctx.fillStyle = leftHex;
      ctx.textAlign = 'right';
      ctx.fillText(formatNum(vL), M_LEFT - 5, gy);
      // 只有真有序列落在右轴时才画右轴刻度：否则会出现 0.0~1.0 这种"假轴"，
      // 用户会以为自己漏看了一条曲线
      if (anyRight) {
        const vR = hiR - ((hiR - loR) * i) / 4;
        ctx.fillStyle = rightHex;
        ctx.textAlign = 'left';
        ctx.fillText(formatNum(vR), M_LEFT + plotW + 5, gy);
        ctx.textAlign = 'right';
      }
    }
    ctx.fillStyle = COLOR_DIM;
    ctx.textAlign = 'right';
    ctx.textBaseline = 'top';
    ctx.fillText('t (' + unitLabel + ')', M_LEFT + plotW, M_TOP + plotH + 4);

    // ---- 曲线 ----
    let totalPoints = 0;
    for (let si = 0; si < series.length; si++) {
      const s = series[si]!;
      if (s.count === 0) continue;
      const a = lowerBound(s, x0);
      const b = Math.min(s.count, lowerBound(s, x1) + 1);
      if (b <= a) continue;
      const lo = useRight[si] === true ? loR : loL;
      const hi = useRight[si] === true ? hiR : hiL;
      const vspan = hi - lo || 1;
      const idxCount = b - a;
      totalPoints += idxCount;

      ctx.strokeStyle = hex(COLORS[si % COLORS.length]!);
      ctx.lineWidth = 1.4;

      // 超出绘图区的部分裁掉（不然尖峰会画到刻度/轴标签上）。
      // 用裁剪而不是把 y 夹到边界：夹边界会让 20 g 的尖峰看起来"顶到某条水平线"，
      // 那是假的——它应该被裁掉，让人知道"超出量程了"。
      ctx.save();
      ctx.beginPath();
      ctx.rect(M_LEFT, M_TOP, plotW, plotH);
      ctx.clip();

      if (idxCount <= plotW * 1.5) {
        // **放大后的常态：可见点数少于像素宽度。**
        // 这时按像素列取 min/max 只会得到一串上下边界（视觉上就是阶梯/方块，
        // 用户会当成"抽稀 bug"）。点对点连折线才是原始采样。
        ctx.beginPath();
        for (let k = a; k < b; k++) {
          const px = M_LEFT + ((s.t[k]! - x0) / dx) * plotW;
          const py = M_TOP + plotH - ((s.v[k]! - lo) / vspan) * plotH;
          if (k === a) ctx.moveTo(px, py);
          else ctx.lineTo(px, py);
        }
        ctx.stroke();
        // 点很少时补小方块：一两条记录画成一条细线不容易看见
        if (idxCount <= 200) {
          ctx.fillStyle = hex(COLORS[si % COLORS.length]!);
          for (let k = a; k < b; k++) {
            const px = M_LEFT + ((s.t[k]! - x0) / dx) * plotW;
            const py = M_TOP + plotH - ((s.v[k]! - lo) / vspan) * plotH;
            ctx.fillRect(px - 1, py - 1, 2, 2);
          }
        }
        ctx.restore();
        continue;
      }

      // 密集：按像素列取 min/max，每列一条竖线，列与列之间连起来。
      const n = aggregateColumns(s.t, s.v, a, b, view, M_LEFT, plotW, colX, colLo, colHi);
      if (n > 0) {
        ctx.beginPath();
        let prevY = Number.NaN;
        for (let c = 0; c < n; c++) {
          const px = colX[c]!;
          const yTop = M_TOP + plotH - ((colHi[c]! - lo) / vspan) * plotH;
          const yBot = M_TOP + plotH - ((colLo[c]! - lo) / vspan) * plotH;
          if (c === 0) {
            ctx.moveTo(px, yTop);
          } else {
            // 从上一列的末端连到本列的顶端：连续，且不会横穿整条曲线
            ctx.lineTo(px, Number.isNaN(prevY) ? yTop : prevY);
            ctx.lineTo(px, yTop);
          }
          if (yBot !== yTop) ctx.lineTo(px, yBot);
          prevY = yBot;
        }
        ctx.stroke();
      }
      ctx.restore();
    }

    const measure = hooks.measurement?.();
    if (measure) {
      const xAt = (t: number) => rect.left + ((t - x0) * plotW) / dx;
      ctx.save();
      ctx.beginPath();
      ctx.rect(rect.left, rect.top, plotW, plotH);
      ctx.clip();
      ctx.fillStyle = 'rgba(255, 101, 95, 0.17)';
      for (const mark of measure.marks) {
        ctx.fillRect(xAt(mark.start), rect.top, xAt(mark.end) - xAt(mark.start), plotH);
      }
      if (measure.a !== null && measure.b !== null) {
        ctx.fillStyle = 'rgba(73, 197, 236, 0.12)';
        ctx.fillRect(xAt(measure.a), rect.top, xAt(measure.b) - xAt(measure.a), plotH);
      }
      for (const [label, t, color] of [
        ['A', measure.a, '#5edfff'],
        ['B', measure.b, '#fbc671']
      ] as const) {
        if (t === null || t < x0 || t > x1) continue;
        const x = xAt(t);
        ctx.fillStyle = color;
        ctx.fillRect(x - 1, rect.top, 2, plotH);
        ctx.font = 'bold 12px sans-serif';
        ctx.textAlign = x > rect.left + plotW - 16 ? 'right' : 'left';
        ctx.fillText(label, x + (ctx.textAlign === 'right' ? -4 : 4), rect.top + plotH - (label === 'A' ? 28 : 12));
      }
      ctx.restore();
    }

    if (eventFocus && eventFocus.timeUs >= x0 && eventFocus.timeUs <= x1) {
      const x = rect.left + ((eventFocus.timeUs - x0) * plotW) / dx;
      ctx.strokeStyle = '#ffcb75';
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.moveTo(x, rect.top);
      ctx.lineTo(x, rect.top + plotH);
      ctx.stroke();
    }

    // ---- 图例 ----
    ctx.textAlign = 'left';
    ctx.textBaseline = 'middle';
    ctx.font = '10px ui-monospace, SFMono-Regular, Menlo, monospace';
    let lx = M_LEFT + 4;
    legendHits = [];
    for (let si = 0; si < series.length; si++) {
      const s = series[si]!;
      const label =
        s.field + (useRight[si] === true ? tr('full.full-studio.logPlot.right') : tr('full.full-studio.logPlot.left'));
      const w = 11 + ctx.measureText(label).width;
      ctx.fillStyle = hex(COLORS[si % COLORS.length]!);
      ctx.fillRect(lx, 8, 8, 8);
      ctx.fillText(label, lx + 11, 12);
      // 点击区域比文字略大一点（8px 高的小字，鼠标很难精准命中）
      legendHits.push({ x: lx - 2, w: w + 8, y: 2, h: 20, idx: si });
      lx += w + 14;
    }

    // ---- 操作提示（第二行，淡色；用户第一次看到"拖拽 = 框选"全靠这一行）----
    ctx.fillStyle = '#37505f';
    ctx.textBaseline = 'middle';
    const hint = tr('full.full-studio.logPlot.dragToZoomRightDrag');
    ctx.fillText(hint, M_LEFT + 4, M_TOP - 8);
    // 有被裁掉的离群值时明说：用户看到"某条曲线贴边/断头"才知道是量程而不是数据没了
    if (clippedCount > 0) {
      const w = ctx.measureText(hint).width;
      ctx.fillStyle = '#5d7486';
      ctx.fillText(
        '· ' + clippedCount + tr('full.full-studio.logPlot.pointsOutsideTheRangeWere'),
        M_LEFT + 12 + w,
        M_TOP - 8
      );
    }

    // ---- 框选中的选区 ----
    if (mode === 'select' && Math.abs(selTo - selFrom) >= 1) {
      const a = Math.min(selFrom, selTo);
      const b = Math.max(selFrom, selTo);
      ctx.fillStyle = COLOR_SEL_FILL;
      ctx.fillRect(a, M_TOP, b - a, plotH);
      ctx.strokeStyle = COLOR_SEL_EDGE;
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(a + 0.5, M_TOP);
      ctx.lineTo(a + 0.5, M_TOP + plotH);
      ctx.moveTo(b - 0.5, M_TOP);
      ctx.lineTo(b - 0.5, M_TOP + plotH);
      ctx.stroke();
      // 选区顶部的起止时刻（相对全览起点，与左下角的时间轴同单位）
      const tA = pxToTime(view, a, M_LEFT, plotW);
      const tB = pxToTime(view, b, M_LEFT, plotW);
      // 选区顶部显示"这一段有多长"（相对），与时间轴同一套表述
      const text = ((tB - tA) / unitDiv).toFixed(tickDigits) + ' ' + unitLabel;
      ctx.fillStyle = COLOR_SEL_EDGE;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'top';
      ctx.fillText(text, (a + b) / 2, M_TOP + 2);
    }

    lastUseRight = useRight;
    stats.series = series.length;
    stats.points = totalPoints;
    stats.spanS = spanS;
    stats.split = splitAxis;
    stats.allFromS = all.min / 1e6;
    stats.allToS = all.max / 1e6;
    stats.viewFromS = (x0 - all.min) / 1e6;
    stats.viewToS = (x1 - all.min) / 1e6;
  }

  function formatNum(v: number): string {
    if (!Number.isFinite(v)) return '—';
    const a = Math.abs(v);
    if (a >= 1e6) return (v / 1e6).toFixed(1) + 'M';
    if (a >= 1000) return v.toFixed(0);
    if (a >= 10) return v.toFixed(1);
    if (a >= 1) return v.toFixed(2);
    if (a >= 0.01) return v.toFixed(3);
    return v.toExponential(1);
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
    drawMs = drawMs === 0 ? dt : drawMs * 0.85 + dt * 0.15;
    stats.fps = fps;
    stats.drawMs = drawMs;
  }

  // ---- 交互 ----
  let mode: Mode = 'none';
  /** 选区两端（canvas 内坐标，像素） */
  let selFrom = 0;
  let selTo = 0;
  /** 平移起点 */
  let panStartX = 0;
  let panFrom: Range = { min: 0, max: 0 };

  // ---- 触屏手势 ----
  //
  // 桌面那套是「左键框选 / 右键平移 / 滚轮缩放」，手机上一条都用不了：
  // 没有右键、没有滚轮、单指拖动只会落到「框选」分支（结果是一拖就放大一段）。
  // 所以触摸单独一套：**单指拖 = 平移，双指 = 缩放 + 跟手平移，双击 = 复位**。
  const touchPts = new Map<number, { x: number; y: number }>();
  /** 捏合开始时的视口与两指距离（缩放与平移都以它为基准，避免逐帧累积误差） */
  let pinchFrom: Range = { min: 0, max: 0 };
  let pinchDist = 0;
  let pinchFrac = 0.5;
  let pinchMidX = 0;
  let lastTapAt = 0;
  let lastTapX = 0;

  function localX(ev: PointerEvent | MouseEvent | WheelEvent): number {
    return ev.clientX - canvas.getBoundingClientRect().left;
  }

  function clampToPlot(x: number): number {
    const rect = plotRect();
    return Math.min(rect.left + rect.width, Math.max(rect.left, x));
  }

  function onWheel(ev: WheelEvent): void {
    ev.preventDefault();
    const rect = plotRect();
    const mx = localX(ev);
    const frac = (mx - rect.left) / rect.width;
    const k = ev.deltaY > 0 ? 1.25 : 0.8;
    const next = wheelZoom(view, all, frac, k, MIN_SPAN_US);
    const changed = next.min !== view.min || next.max !== view.max;
    view.min = next.min;
    view.max = next.max;
    if (changed) notifyView();
  }

  let lastPick = -Infinity;
  function onPointerDown(ev: PointerEvent): void {
    if (series.length === 0) return;
    const x = localX(ev);

    if (ev.button === 0 && !ev.shiftKey && mode === 'none' && hooks.pickTime) {
      const r = plotRect();
      const y = ev.clientY - canvas.getBoundingClientRect().top;
      if (
        x >= r.left &&
        x <= r.left + r.width &&
        y >= r.top &&
        y <= r.top + r.height &&
        hooks.pickTime(Math.round(pxToTime(view, x, r.left, r.width)))
      ) {
        lastPick = performance.now();
        ev.preventDefault();
        return;
      }
    }

    // ---- 触摸：单指平移 / 双指缩放，不进框选分支 ----
    if (ev.pointerType === 'touch') {
      touchPts.set(ev.pointerId, { x: ev.clientX, y: ev.clientY });
      if (touchPts.size === 1) {
        // 双击复位（触摸没有 dblclick 的可靠路径，自己判 300 ms / 24 px）
        const now = performance.now();
        if (now - lastTapAt < 300 && Math.abs(ev.clientX - lastTapX) < 24) {
          lastTapAt = 0;
          reset();
          mode = 'none';
          return;
        }
        lastTapAt = now;
        lastTapX = ev.clientX;
        mode = 'pan';
        panStartX = x;
        panFrom = { min: view.min, max: view.max };
      } else if (touchPts.size === 2) {
        const pts = [...touchPts.values()];
        const a = pts[0]!;
        const b = pts[1]!;
        pinchDist = Math.hypot(a.x - b.x, a.y - b.y);
        const rect = plotRect();
        pinchMidX = (a.x + b.x) / 2 - canvas.getBoundingClientRect().left;
        pinchFrac = Math.min(1, Math.max(0, (pinchMidX - rect.left) / rect.width));
        pinchFrom = { min: view.min, max: view.max };
        mode = 'pinch';
      }
      canvas.setPointerCapture(ev.pointerId);
      ev.preventDefault();
      return;
    }
    const y = ev.clientY - canvas.getBoundingClientRect().top;
    // 先看图例：点一下切换这条曲线的左右轴（不改数据，不用重新取数）
    for (const h of legendHits) {
      if (x >= h.x && x <= h.x + h.w && y >= h.y && y <= h.y + h.h) {
        // 首次点击：按"当前实际归属"取反（而不是按默认值取反，否则第一次点会没反应）
        const nowRight = axisOverride.get(h.idx) ?? lastUseRight[h.idx] ?? false;
        axisOverride.set(h.idx, !nowRight);
        canvas.style.cursor = 'pointer';
        return;
      }
    }
    // 右键 / Shift+左键 = 平移；左键 = 框选
    if (ev.button === 2 || ev.shiftKey || ev.button === 1) {
      mode = 'pan';
      panStartX = x;
      panFrom = { min: view.min, max: view.max };
    } else if (ev.button === 0) {
      mode = 'select';
      selFrom = clampToPlot(x);
      selTo = selFrom;
    } else {
      return;
    }
    canvas.setPointerCapture(ev.pointerId);
    ev.preventDefault();
  }

  function onPointerMove(ev: PointerEvent): void {
    const x = localX(ev);

    // ---- 双指捏合：缩放锚点是两指中点，同时中点位移当平移 ----
    if (ev.pointerType === 'touch' && touchPts.has(ev.pointerId)) {
      touchPts.set(ev.pointerId, { x: ev.clientX, y: ev.clientY });
      if (mode === 'pinch' && touchPts.size >= 2) {
        const pts = [...touchPts.values()];
        const a = pts[0]!;
        const b = pts[1]!;
        const d = Math.hypot(a.x - b.x, a.y - b.y);
        if (pinchDist > 1 && d > 1) {
          // 手指分开 → d 变大 → k<1 → 视口变窄（放大）
          const k = pinchDist / d;
          const zoomed = wheelZoom(pinchFrom, all, pinchFrac, k, MIN_SPAN_US);
          const rect = plotRect();
          const midX = (a.x + b.x) / 2 - canvas.getBoundingClientRect().left;
          const panned = panBy(zoomed, all, midX - pinchMidX, rect.width);
          view.min = panned.min;
          view.max = panned.max;
        }
        ev.preventDefault();
        return;
      }
    }
    // 没在拖动时：把鼠标位置换算成时刻报给上层（时间联动的地图游标）
    if (mode === 'none') {
      const rect = plotRect();
      const inside = x >= rect.left && x <= rect.left + rect.width;
      hooks.onCursor?.(inside ? pxToTime(view, x, rect.left, rect.width) : null);
      return;
    }
    if (mode === 'select') {
      selTo = clampToPlot(x);
    } else {
      const rect = plotRect();
      const next = panBy(panFrom, all, x - panStartX, rect.width);
      view.min = next.min;
      view.max = next.max;
    }
    ev.preventDefault();
  }

  /** 鼠标离开画布：游标失效（否则地图上会一直留着一个"过期的一刻"） */
  function onPointerLeave(): void {
    hooks.onCursor?.(null);
  }

  function onPointerUp(ev: PointerEvent): void {
    if (canvas.hasPointerCapture(ev.pointerId)) canvas.releasePointerCapture(ev.pointerId);

    // 触摸：抬手后按剩余触点决定回到什么状态；捏合结束时统一取一次数
    if (ev.pointerType === 'touch') {
      if (!touchPts.has(ev.pointerId)) return;
      const wasPinch = mode === 'pinch';
      touchPts.delete(ev.pointerId);
      if (touchPts.size === 0) {
        mode = 'none';
        // 拖完/捏完才取数：过程里每帧取会把 WS 打满
        if (wasPinch || view.min !== panFrom.min || view.max !== panFrom.max) notifyView();
      } else if (touchPts.size === 1) {
        // 两指松开一指：继续用剩下那根平移，重新取基准
        mode = 'pan';
        const rest = [...touchPts.values()][0]!;
        panStartX = rest.x - canvas.getBoundingClientRect().left;
        panFrom = { min: view.min, max: view.max };
      }
      return;
    }

    const wasPan = mode === 'pan';
    if (mode === 'select') {
      const rect = plotRect();
      const next = selectionToRange(view, all, rect.left, rect.width, selFrom, selTo, {
        minPx: MIN_SELECT_PX,
        minSpanUs: MIN_SPAN_US
      });
      if (next !== null) {
        view.min = next.min;
        view.max = next.max;
        // 框选放大之后按新视口重新取数：这样放大看到的是**原始采样**
        notifyView();
      }
      // 选区太窄（点击/手抖）：什么都不做。绝不"点一下就跳一下"。
    }
    mode = 'none';
    // 平移松开才通知一次：拖动过程中每帧都取数会把 WS 打满
    if (wasPan) notifyView();
  }

  function onPointerCancel(ev: PointerEvent): void {
    if (canvas.hasPointerCapture(ev.pointerId)) canvas.releasePointerCapture(ev.pointerId);
    touchPts.delete(ev.pointerId);
    mode = 'none';
  }

  function onDblClick(): void {
    if (performance.now() - lastPick > 400) reset();
  }

  function onContextMenu(ev: MouseEvent): void {
    // 右键用来平移，不能弹出浏览器菜单
    ev.preventDefault();
  }

  let raf = 0;
  let running = false;
  let observer: ResizeObserver | null = null;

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
    canvas.addEventListener('pointerdown', onPointerDown);
    canvas.addEventListener('pointermove', onPointerMove);
    canvas.addEventListener('pointerup', onPointerUp);
    canvas.addEventListener('pointercancel', onPointerCancel);
    canvas.addEventListener('wheel', onWheel, { passive: false });
    canvas.addEventListener('dblclick', onDblClick);
    canvas.addEventListener('contextmenu', onContextMenu);
    canvas.addEventListener('pointerleave', onPointerLeave);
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
    canvas.removeEventListener('pointerdown', onPointerDown);
    canvas.removeEventListener('pointermove', onPointerMove);
    canvas.removeEventListener('pointerup', onPointerUp);
    canvas.removeEventListener('pointercancel', onPointerCancel);
    canvas.removeEventListener('wheel', onWheel);
    canvas.removeEventListener('dblclick', onDblClick);
    canvas.removeEventListener('contextmenu', onContextMenu);
    canvas.removeEventListener('pointerleave', onPointerLeave);
  }

  return {
    start,
    stop,
    resize,
    setSeries,
    setEventFocus,
    zoomRange(start, end) {
      view.min = start;
      view.max = end;
      notifyView();
    },
    reset,
    readStats(out: LogPlotStats) {
      out.fps = stats.fps;
      out.drawMs = stats.drawMs;
      out.series = stats.series;
      out.points = stats.points;
      out.spanS = stats.spanS;
      out.split = stats.split;
      out.hasData = stats.hasData;
      out.allFromS = stats.allFromS;
      out.allToS = stats.allToS;
      out.viewFromS = stats.viewFromS;
      out.viewToS = stats.viewToS;
    },
    get fps() {
      return fps;
    },
    get drawMs() {
      return drawMs;
    }
  };
}
