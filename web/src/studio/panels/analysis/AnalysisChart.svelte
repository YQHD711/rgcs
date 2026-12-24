<script module lang="ts">
  export type { AnalysisChartRange } from './chartZoom';
</script>

<script lang="ts">
  /**
   * 原生分析工具共用的轻量折线/散点图（Canvas）。
   *
   * 不引绘图库、不依赖 WebTools 的 Plotly：坐标轴/网格/图例/抽稀数据由工具算法给出，
   * 这里只负责把 (x, y, name) 画清楚。曲线很多时也能用（每序列 ≤2000 点）。
   *
   * 每张图右上角的 ⤢ 打开全应用视口遮罩弹层（.chart-modal）：可框选放大、平移、滚轮缩放、
   * 双击复位、触屏单指平移/双指缩放，Y 按当前可见 x 自动适配。纯数学在 chartZoom.ts。
   * 弹层只读取 props 的快照，主图的数据/范围/绘制完全不变（主图仍用原 props）。
   * 传 loadRange 时（PX4 回顾），缩放/平移/框选释放后防抖请求当前可见区间的高分辨率数据，
   * 只替换弹层内显示 series；不传则纯本地缩放（AP 工具）。
   */
  import { onDestroy } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import type { AnalysisChartSeries } from './chartTypes';
  import {
    boxSelectionToRange,
    dataDomain,
    domainToPixel,
    formatRange,
    formatReadout,
    formatTick,
    fromDomainX,
    isFullRange,
    minSpanFor,
    narrowDomain,
    nearestSampleIndex,
    panBy,
    pixelToDomain,
    toDomainX,
    visibleYRange,
    zoomAround,
    type AnalysisChartRange,
    type ZoomRange
  } from './chartZoom';
  import { t } from '../../../lib/i18n/lang.svelte';

  let {
    series,
    title = '',
    xLabel = '',
    yLabel = '',
    height = 170,
    xMin,
    xMax,
    yMin,
    yMax,
    xLog = false,
    label = '',
    loadRange,
    onmodalclose,
    onreset
  }: {
    series: AnalysisChartSeries[];
    title?: string;
    xLabel?: string;
    yLabel?: string;
    height?: number;
    xMin?: number;
    xMax?: number;
    yMin?: number;
    yMax?: number;
    /** 横轴按对数（Bode/频谱） */
    xLog?: boolean;
    /** 弹层标题；缺省 title / (xLabel·yLabel) / '图表' */
    label?: string;
    /** 高分辨率区间请求（仅 PX4 回顾传）；返回 null/抛错 → 保留本地缩放并提示失败 */
    loadRange?: (start: number, end: number) => Promise<AnalysisChartRange | null>;
    /** 弹层关闭（× / Esc / 点遮罩 / series prop 变化）时回调，可用于取消在途高分辨率请求 */
    onmodalclose?: () => void;
    /** 视图回到全范围主数据时回调（复位按钮 / 双击 / 缩回全范围） */
    onreset?: () => void;
  } = $props();

  const PALETTE = ['#4aa3ff', '#35d07f', '#ffb020', '#ff6b6b', '#c77dff', '#7ad7f0', '#e3b96e', '#a9bbc9'];
  let canvas: HTMLCanvasElement | undefined = $state();
  let wrap: HTMLDivElement | undefined = $state();
  let boxW = $state(0);
  const heightPx = $derived(height);

  const colored = $derived(series.map((s, i) => ({ ...s, color: s.color ?? PALETTE[i % PALETTE.length] })));
  const hasData = $derived(colored.some((s) => s.y.some((v) => v !== null && Number.isFinite(v))));

  function draw(): void {
    const cv = canvas;
    if (!cv || boxW <= 0) return;
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    const w = Math.max(80, boxW);
    const h = Math.max(60, heightPx);
    cv.width = Math.round(w * dpr);
    cv.height = Math.round(h * dpr);
    const ctx = cv.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    const ml = 46;
    const mr = 8;
    const mt = 6;
    const mb = xLabel !== '' ? 30 : 18;
    const pw = w - ml - mr;
    const ph = h - mt - mb;
    if (pw <= 10 || ph <= 10) return;

    // 计算范围（跳过 null/NaN）。xLog 时在 log10 空间算范围/映射，刻度仍显示线性值。
    const xf = (x: number) => (xLog ? Math.log10(Math.max(x, 1e-12)) : x);
    let xlo = xMin !== undefined ? xf(xMin) : Infinity;
    let xhi = xMax !== undefined ? xf(xMax) : -Infinity;
    let ylo = yMin ?? Infinity;
    let yhi = yMax ?? -Infinity;
    for (const s of colored) {
      s.y.forEach((v, i) => {
        if (v === null || !Number.isFinite(v)) return;
        const rawX = s.x?.[i] ?? i;
        if (!Number.isFinite(rawX)) return;
        const x = xf(rawX);
        if (xMin === undefined) xlo = Math.min(xlo, x);
        if (xMax === undefined) xhi = Math.max(xhi, x);
        if (yMin === undefined) ylo = Math.min(ylo, v);
        if (yMax === undefined) yhi = Math.max(yhi, v);
      });
    }
    if (!Number.isFinite(xlo) || !Number.isFinite(xhi) || !Number.isFinite(ylo) || !Number.isFinite(yhi)) return;
    if (xhi === xlo) {
      xlo -= 1;
      xhi += 1;
    }
    if (yhi === ylo) {
      ylo -= Math.abs(ylo || 1) * 0.05;
      yhi += Math.abs(yhi || 1) * 0.05;
    }
    const padY = (yhi - ylo) * 0.06;
    if (yMin === undefined) ylo -= padY;
    if (yMax === undefined) yhi += padY;
    if (xMax === undefined) xhi = xhi + (xhi - xlo) * 0.01;
    const X = (x: number) => ml + ((xf(x) - xlo) / (xhi - xlo)) * pw;
    const Y = (y: number) => mt + (1 - (y - ylo) / (yhi - ylo)) * ph;

    // 网格 + y 刻度
    ctx.font = '10px ui-monospace, Consolas, monospace';
    ctx.textBaseline = 'middle';
    ctx.textAlign = 'right';
    ctx.lineWidth = 1;
    for (let i = 0; i <= 4; i++) {
      const v = ylo + ((yhi - ylo) * i) / 4;
      const y = Y(v);
      ctx.strokeStyle = '#17242f';
      ctx.beginPath();
      ctx.moveTo(ml, y);
      ctx.lineTo(ml + pw, y);
      ctx.stroke();
      ctx.fillStyle = '#5d7486';
      ctx.fillText(fmtTick(v), ml - 4, y);
    }
    // x 刻度
    ctx.textAlign = 'center';
    ctx.textBaseline = 'top';
    const nx = Math.max(2, Math.min(6, Math.floor(pw / 80)));
    for (let i = 0; i <= nx; i++) {
      const tv = xlo + ((xhi - xlo) * i) / nx;
      const x = ml + ((tv - xlo) / (xhi - xlo)) * pw;
      const v = xLog ? Math.pow(10, tv) : tv;
      ctx.strokeStyle = '#17242f';
      ctx.beginPath();
      ctx.moveTo(x, mt);
      ctx.lineTo(x, mt + ph);
      ctx.stroke();
      ctx.fillStyle = '#5d7486';
      ctx.fillText(fmtTick(v), x, mt + ph + 3);
    }
    if (xLabel !== '') {
      ctx.fillStyle = '#5d7486';
      ctx.textAlign = 'right';
      ctx.fillText(xLabel, ml + pw, h - 2);
    }
    if (yLabel !== '') {
      ctx.save();
      ctx.translate(10, mt + ph / 2);
      ctx.rotate(-Math.PI / 2);
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillStyle = '#5d7486';
      ctx.fillText(yLabel, 0, 0);
      ctx.restore();
    }

    // 数据（裁剪在绘图区）
    ctx.save();
    ctx.beginPath();
    ctx.rect(ml, mt, pw, ph);
    ctx.clip();
    for (const s of colored) {
      ctx.strokeStyle = s.color;
      ctx.fillStyle = s.color;
      ctx.lineWidth = 1.35;
      if (s.kind === 'dots') {
        s.y.forEach((v, i) => {
          if (v === null || !Number.isFinite(v)) return;
          const x = s.x?.[i] ?? i;
          if (!Number.isFinite(x)) return;
          ctx.beginPath();
          ctx.arc(X(x), Y(v), 1.5, 0, Math.PI * 2);
          ctx.fill();
        });
      } else {
        ctx.beginPath();
        let started = false;
        s.y.forEach((v, i) => {
          if (v === null || !Number.isFinite(v)) {
            started = false;
            return;
          }
          const x = s.x?.[i] ?? i;
          if (!Number.isFinite(x)) {
            started = false;
            return;
          }
          if (started) ctx.lineTo(X(x), Y(v));
          else {
            ctx.moveTo(X(x), Y(v));
            started = true;
          }
        });
        ctx.stroke();
      }
    }
    ctx.restore();
  }

  function fmtTick(v: number): string {
    if (v === 0) return '0';
    const a = Math.abs(v);
    if (a >= 10000 || a < 0.001) return v.toExponential(1);
    if (a >= 100) return v.toFixed(0);
    if (a >= 10) return v.toFixed(1);
    return v.toFixed(a >= 1 ? 2 : 3);
  }

  $effect(() => {
    // 追踪数据/尺寸；变化就重画（draw 只读，不写 state，不会成环）。
    void colored;
    void xMin;
    void xMax;
    void yMin;
    void yMax;
    void boxW;
    void heightPx;
    void xLabel;
    void yLabel;
    void xLog;
    draw();
  });

  $effect(() => {
    const el = wrap;
    if (!el) return;
    const ro = new ResizeObserver((entries) => {
      const w = entries[0]?.contentRect.width ?? 0;
      if (Math.abs(w - boxW) > 0.5) boxW = w;
    });
    ro.observe(el);
    boxW = el.clientWidth;
    return () => ro.disconnect();
  });

  // ===================== 弹层：单独放大 / 缩放 / 高分辨率 =====================

  interface HoverSample {
    name: string;
    color: string;
    value: number | null;
    /** 在弹层当前显示 series 里的下标；未命中为 -1 */
    index: number;
    /** 原始 x（与主图同单位）；未命中为 null */
    x: number | null;
  }
  interface HoverState {
    px: number;
    py: number;
    rawX: number;
    samples: HoverSample[];
  }
  interface PlotGeom {
    left: number;
    top: number;
    width: number;
    height: number;
    right: number;
    bottom: number;
  }

  const LOAD_DEBOUNCE_MS = 220;
  const MIN_SELECT_PX = 5;
  const HOVER_PX = 18;

  let modalOpen = $state(false);
  let modalPlot: HTMLDivElement | undefined = $state();
  let modalCanvas: HTMLCanvasElement | undefined = $state();
  let modalW = $state(0);
  let modalH = $state(0);
  /** 打开时的主数据快照（复位 / 全范围判定用；不修改 prop 指向的数组） */
  let baseSeries = $state.raw<AnalysisChartSeries[]>([]);
  /** 弹层当前显示的 series：初始 = baseSeries；高分辨率成功后 = loadRange 返回的 series */
  let modalSeries = $state.raw<AnalysisChartSeries[]>([]);
  /** 弹层允许的全范围（初始 view；xMin/xMax 会收窄初始范围） */
  let baseDomain = $state.raw<ZoomRange>({ min: 0, max: 1 });
  /** 当前视图（domain 坐标；xLog 图为 log10(Hz)） */
  let modalView = $state.raw<ZoomRange>({ min: 0, max: 1 });
  let modalStatus = $state<'local' | 'loading' | 'highres' | 'error'>('local');
  let dragSel = $state<{ from: number; to: number } | null>(null);
  let hover = $state<HoverState | null>(null);

  const modalColored = $derived(modalSeries.map((s, i) => ({ ...s, color: s.color ?? PALETTE[i % PALETTE.length] })));
  const minSpan = $derived(minSpanFor(baseDomain));
  const modalTitle = $derived(
    label.trim() ||
      title.trim() ||
      [xLabel.trim(), yLabel.trim()].filter((t) => t !== '').join(' · ') ||
      t('full.full-analysis-b.analysisChart.unknownTitle')
  );
  const modalPointCount = $derived(
    modalSeries.reduce<number>(
      (n, s) => n + s.y.reduce<number>((m, v) => m + (v !== null && Number.isFinite(v) ? 1 : 0), 0),
      0
    )
  );
  const statusText = $derived.by(() => {
    if (modalStatus === 'loading') return t('full.full-analysis-b.analysisChart.status.loading');
    if (modalStatus === 'highres')
      return t('full.full-analysis-b.analysisChart.status.highres', { n: modalPointCount });
    if (modalStatus === 'error') return t('full.full-analysis-b.analysisChart.status.error');
    return t('full.full-analysis-b.analysisChart.status.local');
  });
  const rangeText = $derived.by(() => {
    const r = formatRange(modalView, xLog);
    const range = `${r.start} – ${r.end}${xLabel !== '' ? ` · ${xLabel}` : ''}`;
    return t('full.full-analysis-b.analysisChart.range', { range });
  });
  const hoverReadout = $derived(hover ? formatReadout(hover.rawX, hover.samples) : null);

  // 非响应式的手势 / 请求状态（不参与绘制）。
  let opSeq = 0;
  let loadTimer: ReturnType<typeof setTimeout> | null = null;
  let leftFull = false;
  let snapIdentity: AnalysisChartSeries[] | null = null;
  type DragMode = 'none' | 'select' | 'pan' | 'pinch';
  let dragMode: DragMode = 'none';
  let panStartX = 0;
  let panFrom: ZoomRange = { min: 0, max: 0 };
  let selFromPx = 0;
  let selToPx = 0;
  let viewChanged = false;
  const touchPts = new SvelteMap<number, { x: number; y: number }>();
  let pinchFrom: ZoomRange = { min: 0, max: 0 };
  let pinchDist = 0;
  let pinchFrac = 0.5;
  let pinchMidX = 0;
  let lastTapAt = 0;
  let lastTapX = 0;

  function invalidatePending(): void {
    opSeq++;
    if (loadTimer !== null) {
      clearTimeout(loadTimer);
      loadTimer = null;
    }
  }

  function resetGesture(): void {
    dragMode = 'none';
    touchPts.clear();
    viewChanged = false;
    dragSel = null;
  }

  function openModal(): void {
    if (!hasData) return;
    const d = dataDomain(series, xLog);
    if (!d) return;
    invalidatePending();
    const base = narrowDomain(d, xMin, xMax, xLog);
    snapIdentity = series;
    baseSeries = series;
    modalSeries = series;
    baseDomain = base;
    modalView = { ...base };
    modalStatus = 'local';
    leftFull = false;
    hover = null;
    resetGesture();
    modalOpen = true;
  }

  function closeModal(): void {
    if (!modalOpen) return;
    invalidatePending();
    modalOpen = false;
    hover = null;
    resetGesture();
    leftFull = false;
    snapIdentity = null;
    modalSeries = [];
    baseSeries = [];
    onmodalclose?.();
  }

  function resetView(): void {
    if (!modalOpen) return;
    invalidatePending();
    modalView = { ...baseDomain };
    modalSeries = baseSeries;
    modalStatus = 'local';
    leftFull = false;
    hover = null;
    resetGesture();
    onreset?.();
  }

  function settleView(): void {
    if (!modalOpen) return;
    if (isFullRange(modalView, baseDomain)) {
      // 缩回 / 拖回全范围：恢复主数据、取消在途请求，不再请求高分辨率。
      const needNotify = leftFull || modalSeries !== baseSeries || modalStatus !== 'local';
      invalidatePending();
      modalSeries = baseSeries;
      modalStatus = 'local';
      leftFull = false;
      if (needNotify) onreset?.();
      return;
    }
    leftFull = true;
    if (typeof loadRange !== 'function') {
      modalStatus = 'local';
      return;
    }
    scheduleLoad();
  }

  function scheduleLoad(): void {
    if (typeof loadRange !== 'function') return;
    invalidatePending();
    const seq = opSeq;
    // 请求期间先显示本地数据（baseSeries 按当前 view 裁剪），成功后整体换高分辨率；失败也就保留本地缩放。
    modalSeries = baseSeries;
    modalStatus = 'loading';
    loadTimer = setTimeout(() => {
      loadTimer = null;
      void runLoad(seq);
    }, LOAD_DEBOUNCE_MS);
  }

  async function runLoad(seq: number): Promise<void> {
    const lr = loadRange;
    if (typeof lr !== 'function' || !modalOpen || seq !== opSeq) return;
    const start = fromDomainX(modalView.min, xLog);
    const end = fromDomainX(modalView.max, xLog);
    let res: AnalysisChartRange | null;
    try {
      res = await lr(start, end);
    } catch {
      if (seq !== opSeq || !modalOpen) return;
      modalSeries = baseSeries;
      modalStatus = 'error';
      return;
    }
    // 迟到结果（关闭 / 复位 / 再次操作 / 回到全范围）一律丢弃。
    if (seq !== opSeq || !modalOpen) return;
    if (
      !res ||
      !Array.isArray(res.series) ||
      !res.series.some((s) => s.y.some((v) => v !== null && Number.isFinite(v)))
    ) {
      modalSeries = baseSeries;
      modalStatus = 'error';
      return;
    }
    modalSeries = res.series;
    modalStatus = 'highres';
  }

  function plotGeom(w: number, h: number): PlotGeom {
    const left = w < 360 ? 42 : 56;
    const right = 14;
    const top = 10;
    const mb = xLabel !== '' ? 34 : 20;
    const width = Math.max(10, w - left - right);
    const height = Math.max(10, h - top - mb);
    return { left, top, width, height, right: left + width, bottom: top + height };
  }

  function clampPlotX(px: number, g: PlotGeom): number {
    return Math.min(g.right, Math.max(g.left, px));
  }

  function onModalWheel(ev: WheelEvent): void {
    if (!modalOpen || !modalCanvas) return;
    ev.preventDefault();
    if (ev.deltaY === 0) return;
    const cv = modalCanvas;
    const rect = cv.getBoundingClientRect();
    const g = plotGeom(cv.clientWidth, cv.clientHeight);
    const mx = ev.clientX - rect.left;
    const frac = Math.min(1, Math.max(0, (mx - g.left) / g.width));
    const factor = ev.deltaY > 0 ? 1.25 : 0.8;
    const next = zoomAround(modalView, baseDomain, frac, factor, minSpan);
    if (next.min === modalView.min && next.max === modalView.max) return;
    modalView = next;
    hover = null;
    settleView();
  }

  function onModalPointerDown(ev: PointerEvent): void {
    if (!modalOpen || !modalCanvas) return;
    const cv = modalCanvas;
    const rect = cv.getBoundingClientRect();
    const g = plotGeom(cv.clientWidth, cv.clientHeight);
    const px = ev.clientX - rect.left;
    hover = null;
    if (ev.pointerType === 'touch') {
      touchPts.set(ev.pointerId, { x: ev.clientX, y: ev.clientY });
      try {
        cv.setPointerCapture(ev.pointerId);
      } catch {
        /* 捕获失败不影响后续 pointermove/up */
      }
      if (touchPts.size === 1) {
        // 触摸没有可靠的 dblclick 路径：自己按 300ms / 24px 判双击复位
        const now = performance.now();
        if (now - lastTapAt < 300 && Math.abs(ev.clientX - lastTapX) < 24) {
          lastTapAt = 0;
          touchPts.delete(ev.pointerId);
          dragMode = 'none';
          resetView();
          return;
        }
        lastTapAt = now;
        lastTapX = ev.clientX;
        dragMode = 'pan';
        panStartX = px;
        panFrom = { ...modalView };
        viewChanged = false;
      } else if (touchPts.size === 2) {
        const pts = [...touchPts.values()];
        const a = pts[0]!;
        const b = pts[1]!;
        pinchDist = Math.hypot(a.x - b.x, a.y - b.y);
        pinchMidX = (a.x + b.x) / 2 - rect.left;
        pinchFrac = Math.min(1, Math.max(0, (pinchMidX - g.left) / g.width));
        pinchFrom = { ...modalView };
        dragMode = 'pinch';
      }
      ev.preventDefault();
      return;
    }
    // 右键 / Shift+左键 / 中键 = 平移；左键 = 框选。
    if (ev.button === 2 || ev.shiftKey || ev.button === 1) {
      dragMode = 'pan';
      panStartX = px;
      panFrom = { ...modalView };
      viewChanged = false;
    } else if (ev.button === 0) {
      dragMode = 'select';
      selFromPx = clampPlotX(px, g);
      selToPx = selFromPx;
      dragSel = { from: selFromPx, to: selToPx };
      viewChanged = false;
    } else {
      return;
    }
    try {
      cv.setPointerCapture(ev.pointerId);
    } catch {
      /* 捕获失败时仍可在 canvas 内收到 pointerup */
    }
    ev.preventDefault();
  }

  function onModalPointerMove(ev: PointerEvent): void {
    if (!modalOpen || !modalCanvas) return;
    const cv = modalCanvas;
    const rect = cv.getBoundingClientRect();
    const g = plotGeom(cv.clientWidth, cv.clientHeight);
    const px = ev.clientX - rect.left;
    const py = ev.clientY - rect.top;
    if (ev.pointerType === 'touch') {
      if (!touchPts.has(ev.pointerId)) return;
      touchPts.set(ev.pointerId, { x: ev.clientX, y: ev.clientY });
      if (dragMode === 'pinch' && touchPts.size >= 2) {
        const pts = [...touchPts.values()];
        const a = pts[0]!;
        const b = pts[1]!;
        const d = Math.hypot(a.x - b.x, a.y - b.y);
        if (pinchDist > 1 && d > 1) {
          // 手指分开 → d 变大 → k<1 → 视口变窄（放大）；中点位移当平移。
          const k = pinchDist / d;
          const zoomed = zoomAround(pinchFrom, baseDomain, pinchFrac, k, minSpan);
          const midX = (a.x + b.x) / 2 - rect.left;
          const next = panBy(zoomed, baseDomain, midX - pinchMidX, g.width);
          if (next.min !== modalView.min || next.max !== modalView.max) {
            modalView = { ...next };
            viewChanged = true;
          }
        }
        ev.preventDefault();
        return;
      }
      if (dragMode === 'pan') {
        const next = panBy(panFrom, baseDomain, px - panStartX, g.width);
        if (next.min !== modalView.min || next.max !== modalView.max) {
          modalView = { ...next };
          viewChanged = true;
        }
        ev.preventDefault();
        return;
      }
      return;
    }
    if (dragMode === 'select') {
      selToPx = clampPlotX(px, g);
      dragSel = { from: selFromPx, to: selToPx };
      ev.preventDefault();
      return;
    }
    if (dragMode === 'pan') {
      const next = panBy(panFrom, baseDomain, px - panStartX, g.width);
      if (next.min !== modalView.min || next.max !== modalView.max) {
        modalView = { ...next };
        viewChanged = true;
      }
      ev.preventDefault();
      return;
    }
    updateHover(px, py, g);
  }

  function updateHover(px: number, py: number, g: PlotGeom): void {
    if (px < g.left || px > g.right || py < g.top || py > g.bottom) {
      hover = null;
      return;
    }
    const rawX = fromDomainX(pixelToDomain(modalView, px, g.left, g.width), xLog);
    const samples: HoverSample[] = modalColored.map((s) => {
      const idx = nearestSampleIndex(s, rawX, { xLog, view: modalView, left: g.left, width: g.width, maxPx: HOVER_PX });
      if (idx < 0) return { name: s.name, color: s.color, value: null, index: -1, x: null };
      return { name: s.name, color: s.color, value: s.y[idx] ?? null, index: idx, x: s.x?.[idx] ?? idx };
    });
    hover = { px, py, rawX, samples };
  }

  function onModalPointerUp(ev: PointerEvent): void {
    if (!modalOpen || !modalCanvas) return;
    const cv = modalCanvas;
    if (cv.hasPointerCapture(ev.pointerId)) {
      try {
        cv.releasePointerCapture(ev.pointerId);
      } catch {
        /* noop */
      }
    }
    const rect = cv.getBoundingClientRect();
    const g = plotGeom(cv.clientWidth, cv.clientHeight);
    if (ev.pointerType === 'touch') {
      touchPts.delete(ev.pointerId);
      if (touchPts.size === 0) {
        dragMode = 'none';
        if (viewChanged) settleView();
        viewChanged = false;
      } else if (touchPts.size === 1) {
        // 两指松开一指：剩下那根继续平移，重新取基准（保留 viewChanged，最终抬手时统一 settle）。
        dragMode = 'pan';
        const rest = [...touchPts.values()][0]!;
        panStartX = rest.x - rect.left;
        panFrom = { ...modalView };
      }
      return;
    }
    if (dragMode === 'select') {
      const next = boxSelectionToRange(modalView, baseDomain, g.left, g.width, selFromPx, selToPx, {
        minPx: MIN_SELECT_PX,
        minSpan
      });
      dragMode = 'none';
      dragSel = null;
      // 选区太窄（点击/手抖）→ next === null，不放大、不请求。
      if (next !== null) {
        modalView = { ...next };
        hover = null;
        settleView();
      }
      return;
    }
    if (dragMode === 'pan') {
      dragMode = 'none';
      if (viewChanged) settleView();
      viewChanged = false;
      return;
    }
  }

  function onModalPointerCancel(ev: PointerEvent): void {
    if (!modalCanvas) return;
    if (modalCanvas.hasPointerCapture(ev.pointerId)) {
      try {
        modalCanvas.releasePointerCapture(ev.pointerId);
      } catch {
        /* noop */
      }
    }
    const wasDragging = dragMode !== 'none';
    touchPts.delete(ev.pointerId);
    dragMode = 'none';
    dragSel = null;
    if (wasDragging && viewChanged && modalOpen) settleView();
    viewChanged = false;
  }

  function onModalLostPointerCapture(ev: PointerEvent): void {
    // 正常 pointerup 已处理时 dragMode 已是 none；这里只兜底捕获意外丢失。
    if (dragMode === 'none') return;
    touchPts.delete(ev.pointerId);
    dragMode = 'none';
    dragSel = null;
    if (viewChanged && modalOpen) settleView();
    viewChanged = false;
  }

  function onModalPointerLeave(): void {
    if (dragMode === 'none') hover = null;
  }

  function onModalDblClick(ev: MouseEvent): void {
    ev.preventDefault();
    resetView();
  }

  function onModalContextMenu(ev: MouseEvent): void {
    // 右键用于平移，不弹浏览器菜单。
    ev.preventDefault();
  }

  function tipTop(h: HoverState): number {
    return Math.min(Math.max(h.py - 14, 6), Math.max(6, modalH - 170));
  }

  // ---- 弹层绘制（独立于主图 draw；主图绘制保持原样） ----
  function drawModal(): void {
    const cv = modalCanvas;
    if (!cv || modalW <= 0 || modalH <= 0) return;
    const w = cv.clientWidth || Math.round(modalW);
    const h = cv.clientHeight || Math.round(modalH);
    if (w <= 0 || h <= 0) return;
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    cv.width = Math.round(w * dpr);
    cv.height = Math.round(h * dpr);
    const ctx = cv.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    const g = plotGeom(w, h);
    if (g.width <= 10 || g.height <= 10) return;

    const view = modalView;
    const yr = visibleYRange(modalSeries, view, xLog, yMin, yMax) ?? { min: 0, max: 1, count: 0 };
    const ylo = yr.min;
    const yhi = yr.max;
    const X = (rawX: number) => domainToPixel(view, toDomainX(rawX, xLog), g.left, g.width);
    const Y = (v: number) => g.top + (1 - (v - ylo) / (yhi - ylo)) * g.height;

    // 绘图区底色
    ctx.fillStyle = '#0a121a';
    ctx.fillRect(g.left, g.top, g.width, g.height);

    // 网格 + y 刻度
    ctx.font = '11px ui-monospace, Consolas, monospace';
    ctx.textBaseline = 'middle';
    ctx.textAlign = 'right';
    ctx.lineWidth = 1;
    for (let i = 0; i <= 4; i++) {
      const v = ylo + ((yhi - ylo) * i) / 4;
      const y = Y(v);
      ctx.strokeStyle = '#17242f';
      ctx.beginPath();
      ctx.moveTo(g.left, y);
      ctx.lineTo(g.right, y);
      ctx.stroke();
      ctx.fillStyle = '#6b8499';
      ctx.fillText(formatTick(v), g.left - 6, y);
    }
    // x 刻度：在 domain 域等分；xLog 换回原始 Hz 显示
    ctx.textAlign = 'center';
    ctx.textBaseline = 'top';
    const nx = Math.max(2, Math.min(8, Math.floor(g.width / 90)));
    for (let i = 0; i <= nx; i++) {
      const tv = view.min + ((view.max - view.min) * i) / nx;
      const x = g.left + ((tv - view.min) / (view.max - view.min)) * g.width;
      ctx.strokeStyle = '#17242f';
      ctx.beginPath();
      ctx.moveTo(x, g.top);
      ctx.lineTo(x, g.bottom);
      ctx.stroke();
      ctx.fillStyle = '#6b8499';
      ctx.fillText(formatTick(fromDomainX(tv, xLog)), x, g.bottom + 5);
    }
    if (xLabel !== '') {
      ctx.fillStyle = '#6b8499';
      ctx.textAlign = 'right';
      ctx.textBaseline = 'bottom';
      ctx.fillText(xLabel, g.right, h - 3);
    }
    if (yLabel !== '') {
      ctx.save();
      ctx.translate(12, g.top + g.height / 2);
      ctx.rotate(-Math.PI / 2);
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillStyle = '#6b8499';
      ctx.fillText(yLabel, 0, 0);
      ctx.restore();
    }

    // 数据（裁剪在绘图区）
    ctx.save();
    ctx.beginPath();
    ctx.rect(g.left, g.top, g.width, g.height);
    ctx.clip();
    for (const s of modalColored) {
      ctx.strokeStyle = s.color;
      ctx.fillStyle = s.color;
      ctx.lineWidth = 1.4;
      if (s.kind === 'dots') {
        s.y.forEach((v, i) => {
          if (v === null || !Number.isFinite(v)) return;
          const x = s.x?.[i] ?? i;
          if (!Number.isFinite(x)) return;
          ctx.beginPath();
          ctx.arc(X(x), Y(v), 1.7, 0, Math.PI * 2);
          ctx.fill();
        });
      } else {
        ctx.beginPath();
        let started = false;
        s.y.forEach((v, i) => {
          if (v === null || !Number.isFinite(v)) {
            started = false;
            return;
          }
          const x = s.x?.[i] ?? i;
          if (!Number.isFinite(x)) {
            started = false;
            return;
          }
          if (started) ctx.lineTo(X(x), Y(v));
          else {
            ctx.moveTo(X(x), Y(v));
            started = true;
          }
        });
        ctx.stroke();
      }
    }
    ctx.restore();

    if (yr.count === 0) {
      ctx.fillStyle = '#6b8499';
      ctx.font = '12px ui-sans-serif, system-ui, sans-serif';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(t('full.full-analysis-b.analysisChart.noDataInRange'), g.left + g.width / 2, g.top + g.height / 2);
      ctx.font = '11px ui-monospace, Consolas, monospace';
    }

    // 框选矩形
    if (dragSel) {
      const a = Math.max(g.left, Math.min(g.right, Math.min(dragSel.from, dragSel.to)));
      const b = Math.max(g.left, Math.min(g.right, Math.max(dragSel.from, dragSel.to)));
      if (b - a >= 1) {
        ctx.fillStyle = 'rgba(74, 163, 255, 0.16)';
        ctx.fillRect(a, g.top, b - a, g.height);
        ctx.strokeStyle = 'rgba(74, 163, 255, 0.85)';
        ctx.lineWidth = 1;
        ctx.strokeRect(a + 0.5, g.top + 0.5, Math.max(0, b - a - 1), g.height - 1);
      }
    }

    // 悬浮十字线 + 样本点高亮
    if (hover) {
      const hx = Math.max(g.left, Math.min(g.right, hover.px));
      ctx.save();
      ctx.strokeStyle = 'rgba(170, 196, 214, 0.5)';
      ctx.lineWidth = 1;
      ctx.setLineDash([4, 3]);
      ctx.beginPath();
      ctx.moveTo(hx, g.top);
      ctx.lineTo(hx, g.bottom);
      ctx.stroke();
      ctx.setLineDash([]);
      for (const smp of hover.samples) {
        if (smp.index < 0 || smp.x === null || smp.value === null || !Number.isFinite(smp.value)) continue;
        const sx = X(smp.x);
        const sy = Y(smp.value);
        if (sx < g.left - 1 || sx > g.right + 1 || sy < g.top - 1 || sy > g.bottom + 1) continue;
        ctx.beginPath();
        ctx.arc(sx, sy, 3.4, 0, Math.PI * 2);
        ctx.fillStyle = smp.color;
        ctx.fill();
        ctx.lineWidth = 1.4;
        ctx.strokeStyle = '#0a121a';
        ctx.stroke();
      }
      ctx.restore();
    }
  }

  // series prop 变化（主分析重跑 / 切换日志 / 时间区间变化）→ 自动关闭弹层，避免显示旧图。
  $effect(() => {
    const s = series;
    if (modalOpen && s !== snapIdentity) closeModal();
  });

  // 打开期间：锁背景滚动 + Esc 关闭；卸载 / 关闭时恢复并移除 listener。
  $effect(() => {
    if (!modalOpen) return;
    const prevOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape' || ev.key === 'Esc') {
        ev.preventDefault();
        ev.stopPropagation();
        closeModal();
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      document.body.style.overflow = prevOverflow;
    };
  });

  // 弹层绘图区尺寸跟随窗口大小。
  $effect(() => {
    if (!modalOpen) return;
    const el = modalPlot;
    if (!el) return;
    const ro = new ResizeObserver((entries) => {
      const r = entries[0]?.contentRect;
      if (!r) return;
      if (Math.abs(r.width - modalW) > 0.5) modalW = r.width;
      if (Math.abs(r.height - modalH) > 0.5) modalH = r.height;
    });
    ro.observe(el);
    modalW = el.clientWidth;
    modalH = el.clientHeight;
    return () => ro.disconnect();
  });

  // 弹层 canvas 的交互 listener（wheel 需要 passive:false；用代码挂载便于精确清理）。
  $effect(() => {
    if (!modalOpen) return;
    const cv = modalCanvas;
    if (!cv) return;
    cv.addEventListener('wheel', onModalWheel, { passive: false });
    cv.addEventListener('pointerdown', onModalPointerDown);
    cv.addEventListener('pointermove', onModalPointerMove);
    cv.addEventListener('pointerup', onModalPointerUp);
    cv.addEventListener('pointercancel', onModalPointerCancel);
    cv.addEventListener('pointerleave', onModalPointerLeave);
    cv.addEventListener('lostpointercapture', onModalLostPointerCapture);
    cv.addEventListener('dblclick', onModalDblClick);
    cv.addEventListener('contextmenu', onModalContextMenu);
    return () => {
      cv.removeEventListener('wheel', onModalWheel);
      cv.removeEventListener('pointerdown', onModalPointerDown);
      cv.removeEventListener('pointermove', onModalPointerMove);
      cv.removeEventListener('pointerup', onModalPointerUp);
      cv.removeEventListener('pointercancel', onModalPointerCancel);
      cv.removeEventListener('pointerleave', onModalPointerLeave);
      cv.removeEventListener('lostpointercapture', onModalLostPointerCapture);
      cv.removeEventListener('dblclick', onModalDblClick);
      cv.removeEventListener('contextmenu', onModalContextMenu);
    };
  });

  // 弹层重绘：view / series / 尺寸 / 悬浮 / 框选变化时重画。
  $effect(() => {
    if (!modalOpen) return;
    void modalW;
    void modalH;
    void modalSeries;
    void modalView;
    void hover;
    void dragSel;
    void xLabel;
    void yLabel;
    void yMin;
    void yMax;
    void xLog;
    void modalColored;
    drawModal();
  });

  onDestroy(() => {
    // 组件卸载：作废在途请求 + 清定时器（listener / 滚动锁由上面 effect 的 cleanup 负责）。
    opSeq++;
    if (loadTimer !== null) {
      clearTimeout(loadTimer);
      loadTimer = null;
    }
    touchPts.clear();
  });
</script>

<div class="chart">
  {#if title !== '' || colored.length > 0}
    <div class="chead" class:has-expand={hasData}>
      {#if title !== ''}<span class="ctitle">{title}</span>{/if}
      <span class="legend">
        {#each colored as s (s.name + s.color)}<span class="lg">
            <i style="background:{s.color}"></i>{s.name}
          </span>{/each}
      </span>
      {#if hasData}
        <button
          type="button"
          class="chart-expand"
          aria-label={t('full.full-analysis-b.analysisChart.expand.aria')}
          title={t('full.full-analysis-b.analysisChart.expand.title')}
          onclick={(e) => {
            e.stopPropagation();
            openModal();
          }}
        >
          ⤢
        </button>
      {/if}
    </div>
  {/if}
  <div class="cwrap" bind:this={wrap} style="height:{heightPx}px">
    {#if hasData}
      <canvas bind:this={canvas} aria-label={title || t('full.full-analysis-b.analysisChart.chart.aria')}></canvas>
    {:else}
      <div class="cno">{t('full.full-analysis-b.analysisChart.noData')}</div>
    {/if}
  </div>
</div>

{#if modalOpen}
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <div
    class="chart-modal"
    role="dialog"
    aria-modal="true"
    aria-label={modalTitle}
    tabindex="-1"
    onclick={(ev) => {
      if (ev.target === ev.currentTarget) closeModal();
    }}
  >
    <button
      type="button"
      class="chart-modal-backdrop"
      aria-label={t('full.full-analysis-b.analysisChart.modal.closeBackdrop')}
      tabindex="-1"
      onclick={closeModal}
    ></button>
    <div class="chart-modal-panel">
      <div class="chart-modal-head">
        <div class="chart-modal-heading">
          <span class="chart-modal-title">{modalTitle}</span>
          <span class="legend chart-modal-legend">
            {#each modalColored as s (s.name + s.color)}<span class="lg">
                <i style="background:{s.color}"></i>{s.name}
              </span>{/each}
          </span>
        </div>
        <div class="chart-modal-meta">
          <span class="chart-range">{rangeText}</span>
          <button
            type="button"
            class="chart-modal-reset"
            title={t('full.full-analysis-b.analysisChart.modal.resetTitle')}
            onclick={resetView}
          >
            {t('full.full-analysis-b.analysisChart.modal.reset')}
          </button>
          <button
            type="button"
            class="chart-modal-close"
            aria-label={t('full.full-analysis-b.analysisChart.modal.closeAria')}
            title={t('full.full-analysis-b.analysisChart.modal.closeTitle')}
            onclick={closeModal}
          >
            ×
          </button>
        </div>
      </div>
      <div class="chart-modal-plot" bind:this={modalPlot}>
        <canvas
          bind:this={modalCanvas}
          class="chart-modal-canvas"
          aria-label={t('full.full-analysis-b.analysisChart.modal.canvasAria', { title: modalTitle })}
        ></canvas>
        {#if hover && hoverReadout}
          <div class="chart-tip" class:flip={hover.px > modalW * 0.62} style="left:{hover.px}px; top:{tipTop(hover)}px">
            <div class="tip-x">x = {hoverReadout.x}</div>
            {#each hoverReadout.rows as row (row.name + row.color)}
              <div class="tip-row">
                <i style="background:{row.color}"></i>
                <span class="tip-name">{row.name}:</span>
                <span class="tip-val">{row.text}</span>
              </div>
            {/each}
          </div>
        {/if}
      </div>
      <div class="chart-modal-foot">
        <span class="chart-modal-hint">
          {t('full.full-analysis-b.analysisChart.modal.hint')}
        </span>
        <span
          class="chart-zoom-status"
          class:loading={modalStatus === 'loading'}
          class:ok={modalStatus === 'highres'}
          class:err={modalStatus === 'error'}
        >
          {statusText}
        </span>
      </div>
    </div>
  </div>
{/if}

<style>
  .chart {
    min-width: 0;
  }
  .chead {
    position: relative;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    flex-wrap: wrap;
    margin-bottom: 2px;
  }
  .chead.has-expand {
    padding-right: 23px;
  }
  .ctitle {
    color: #c9d5e1;
    font-size: 11px;
    font-weight: 600;
  }
  .legend {
    display: inline-flex;
    flex-wrap: wrap;
    gap: 3px 8px;
  }
  .lg {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    color: #8ea4b5;
    font-size: 10px;
    white-space: nowrap;
  }
  .lg i {
    display: inline-block;
    width: 8px;
    height: 2px;
    border-radius: 1px;
  }
  .chart-expand {
    position: absolute;
    right: 0;
    top: 50%;
    transform: translateY(-50%);
    width: 19px;
    height: 19px;
    padding: 0;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: transparent;
    color: #6b8499;
    border: 1px solid transparent;
    border-radius: 4px;
    font-size: 13px;
    line-height: 1;
    cursor: pointer;
  }
  .chart-expand:hover,
  .chart-expand:focus-visible {
    color: #e8f2fb;
    background: #12202d;
    border-color: #24405a;
    outline: none;
  }
  .cwrap {
    position: relative;
    width: 100%;
    min-width: 0;
  }
  canvas {
    display: block;
    width: 100%;
    height: 100%;
  }
  .cno {
    height: 100%;
    display: flex;
    align-items: center;
    justify-content: center;
    color: #5d7486;
    font-size: 11px;
    border: 1px dashed #1b2a36;
    border-radius: 4px;
  }

  /* ---- 放大弹层（全应用视口遮罩） ---- */
  .chart-modal {
    position: fixed;
    inset: 0;
    z-index: 1000;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 12px;
    box-sizing: border-box;
  }
  .chart-modal-backdrop {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    margin: 0;
    padding: 0;
    border: 0;
    border-radius: 0;
    background: rgba(2, 6, 10, 0.78);
    cursor: default;
  }
  .chart-modal-panel {
    position: relative;
    z-index: 1;
    width: 92vw;
    height: 86vh;
    max-width: 92vw;
    max-height: 86vh;
    min-width: 0;
    min-height: 0;
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 12px 8px;
    background: #0c1620;
    border: 1px solid #24405a;
    border-radius: 8px;
    box-shadow: 0 18px 50px rgba(0, 0, 0, 0.65);
  }
  .chart-modal-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 4px 12px;
    flex-wrap: wrap;
    min-width: 0;
  }
  .chart-modal-heading {
    display: flex;
    align-items: center;
    gap: 4px 10px;
    flex-wrap: wrap;
    flex: 1 1 auto;
    min-width: 0;
  }
  .chart-modal-title {
    color: #e8f2fb;
    font-size: 13px;
    font-weight: 600;
    line-height: 1.3;
  }
  .chart-modal-legend {
    display: flex;
    flex-wrap: wrap;
    max-height: 36px;
    overflow-y: auto;
    min-width: 0;
  }
  .chart-modal-meta {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    margin-left: auto;
  }
  .chart-range {
    color: #9fc2da;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 11px;
    white-space: nowrap;
    background: #0a121a;
    border: 1px solid #1b2a36;
    border-radius: 4px;
    padding: 3px 6px;
  }
  .chart-modal-reset,
  .chart-modal-close {
    background: #12202d;
    color: #c9d5e1;
    border: 1px solid #24405a;
    border-radius: 4px;
    font-size: 11px;
    line-height: 1;
    padding: 4px 8px;
    cursor: pointer;
  }
  .chart-modal-close {
    font-size: 15px;
    padding: 2px 7px 4px;
  }
  .chart-modal-reset:hover,
  .chart-modal-close:hover,
  .chart-modal-reset:focus-visible,
  .chart-modal-close:focus-visible {
    background: #1b3043;
    color: #fff;
    outline: none;
  }
  .chart-modal-plot {
    position: relative;
    flex: 1 1 auto;
    min-height: 0;
    min-width: 0;
    width: 100%;
    overflow: hidden;
  }
  .chart-modal-canvas {
    display: block;
    width: 100%;
    height: 100%;
    cursor: crosshair;
    touch-action: none;
    user-select: none;
    -webkit-user-select: none;
  }
  .chart-modal-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 4px 12px;
    flex-wrap: wrap;
    min-width: 0;
  }
  .chart-modal-hint {
    color: #7d95a8;
    font-size: 11px;
    line-height: 1.4;
    min-width: 0;
  }
  .chart-zoom-status {
    color: #9fc2da;
    font-size: 11px;
    line-height: 1.4;
    white-space: nowrap;
    margin-left: auto;
  }
  .chart-zoom-status.loading {
    color: #ffd08a;
  }
  .chart-zoom-status.ok {
    color: #35d07f;
  }
  .chart-zoom-status.err {
    color: #ff8a8a;
  }
  .chart-tip {
    position: absolute;
    z-index: 5;
    left: 0;
    top: 0;
    transform: translate(14px, 0);
    min-width: 120px;
    max-width: min(320px, 60%);
    max-height: 170px;
    overflow: auto;
    padding: 6px 8px;
    background: rgba(8, 16, 24, 0.95);
    border: 1px solid #24405a;
    border-radius: 5px;
    box-shadow: 0 8px 22px rgba(0, 0, 0, 0.5);
    color: #c9d5e1;
    font-size: 11px;
    line-height: 1.5;
    pointer-events: none;
  }
  .chart-tip.flip {
    transform: translate(calc(-100% - 14px), 0);
  }
  .tip-x {
    color: #9fc2da;
    font-family: ui-monospace, Consolas, monospace;
    margin-bottom: 2px;
    white-space: nowrap;
  }
  .tip-row {
    display: flex;
    align-items: center;
    gap: 5px;
    white-space: nowrap;
  }
  .tip-row i {
    display: inline-block;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    flex: none;
  }
  .tip-name {
    color: #9fb4c6;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .tip-val {
    color: #e8f2fb;
    font-family: ui-monospace, Consolas, monospace;
    margin-left: auto;
  }

  @media (max-width: 640px) {
    .chart-modal {
      padding: 4px;
    }
    .chart-modal-panel {
      width: 96vw;
      height: 88vh;
      max-width: 96vw;
      max-height: 88vh;
      padding: 8px 8px 6px;
    }
    .chart-modal-hint {
      font-size: 10px;
    }
  }
</style>
