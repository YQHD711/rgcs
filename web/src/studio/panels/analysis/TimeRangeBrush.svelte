<script lang="ts">
  /**
   * 分析页的时间轴框选：在整段日志上直接拖一段区间，或拖动已有选区/两端微调。
   *
   * 时间统一用"日志绝对秒"（与后端 time_start_s/time_end_s 同轴），
   * 界面标签换成"相对飞行起点"的秒数——和日志曲线横轴的口径一致。
   * 真实筛选发生在 analysisFeed：只对支持时间窗的工具注入参数。
   */
  import { fmtWindowS, type TimeRange, type TimeWindow } from '../../analysisWindow.ts';
  import { t } from '../../../lib/i18n/lang.svelte';

  let {
    full,
    range,
    disabled = false,
    onselect,
    onclear
  }: {
    full: TimeRange | null;
    range: TimeWindow | null;
    disabled?: boolean;
    onselect: (startS: number, endS: number) => void;
    onclear?: () => void;
  } = $props();

  let trackEl: HTMLDivElement | undefined = $state();

  type DragMode = 'none' | 'new' | 'left' | 'right' | 'move';
  let mode: DragMode = 'none';
  /** 新建选区时的锚点（归一化 0..1） */
  let anchor = 0;
  /** 拖动开始时的旧选区：拖太短就恢复它，不让"点一下"清掉已有区间 */
  let before: TimeWindow | null = null;
  /** move 模式记录按下时的时刻与选区，避免每帧累积误差 */
  let grabT = 0;

  const span = $derived(full !== null ? full.endS - full.startS : 0);
  const leftPct = $derived(
    full !== null && range !== null && span > 0
      ? Math.max(0, Math.min(100, ((range.startS - full.startS) / span) * 100))
      : 0
  );
  const rightPct = $derived(
    full !== null && range !== null && span > 0
      ? Math.max(0, Math.min(100, ((range.endS - full.startS) / span) * 100))
      : 100
  );
  const widthPct = $derived(Math.max(0, rightPct - leftPct));
  const minSpanS = $derived(Math.max(0.001, span * 0.005));

  function frac(ev: PointerEvent): number {
    if (trackEl === undefined) return 0;
    const r = trackEl.getBoundingClientRect();
    if (r.width <= 0) return 0;
    return Math.max(0, Math.min(1, (ev.clientX - r.left) / r.width));
  }

  function absTime(f: number): number {
    return full === null ? 0 : full.startS + f * span;
  }

  function clampPair(a: number, b: number): [number, number] {
    if (full === null) return [a, b];
    const lo = Math.max(full.startS, Math.min(a, b));
    const hi = Math.min(full.endS, Math.max(a, b));
    return [lo, hi];
  }

  function onPointerDown(ev: PointerEvent): void {
    if (disabled || full === null || span <= 0 || ev.button !== 0) return;
    const f = frac(ev);
    const t = absTime(f);
    before = range;
    grabT = t;
    const edgePx = 8;
    const rect = trackEl?.getBoundingClientRect();
    const w = rect?.width ?? 0;
    const leftDx = range !== null ? Math.abs(f * w - (leftPct / 100) * w) : Number.POSITIVE_INFINITY;
    const rightDx = range !== null ? Math.abs(f * w - (rightPct / 100) * w) : Number.POSITIVE_INFINITY;
    if (range !== null && leftDx <= edgePx && leftDx <= rightDx) mode = 'left';
    else if (range !== null && rightDx <= edgePx) mode = 'right';
    else if (range !== null && t > range.startS && t < range.endS) mode = 'move';
    else {
      mode = 'new';
      anchor = t;
      onselect(...clampPair(t, t));
    }
    trackEl?.setPointerCapture(ev.pointerId);
    ev.preventDefault();
  }

  function onPointerMove(ev: PointerEvent): void {
    if (mode === 'none' || full === null) return;
    const f = frac(ev);
    const t = absTime(f);
    if (mode === 'new') {
      onselect(...clampPair(anchor, t));
    } else if (mode === 'left' && range !== null) {
      onselect(Math.min(t, range.endS - minSpanS), range.endS);
    } else if (mode === 'right' && range !== null) {
      onselect(range.startS, Math.max(t, range.startS + minSpanS));
    } else if (mode === 'move' && range !== null) {
      const dur = range.endS - range.startS;
      const a = clampPair(range.startS + (t - grabT), range.endS + (t - grabT));
      if (a[1] - a[0] < dur) {
        // 撞到边界：保持时长，整体贴到最近的一侧
        const off = a[0] <= full.startS + 1e-9 ? 0 : -(dur - (a[1] - a[0]));
        const b = clampPair(a[0] + off, a[1] + off);
        onselect(b[0], b[1]);
      } else {
        onselect(a[0], a[1]);
      }
    }
    ev.preventDefault();
  }

  function onPointerUp(ev: PointerEvent): void {
    if (trackEl?.hasPointerCapture(ev.pointerId)) trackEl.releasePointerCapture(ev.pointerId);
    if (mode === 'new') {
      // 点击/手抖（拖过的距离不足最小窗）恢复旧选区，不制造一个几乎为零的区间
      if (Math.abs(absTime(frac(ev)) - anchor) < minSpanS) {
        if (before !== null) onselect(before.startS, before.endS);
        else onclear?.();
      }
    }
    mode = 'none';
    before = null;
  }

  function onPointerCancel(ev: PointerEvent): void {
    if (trackEl?.hasPointerCapture(ev.pointerId)) trackEl.releasePointerCapture(ev.pointerId);
    if (before !== null && mode !== 'none') onselect(before.startS, before.endS);
    mode = 'none';
    before = null;
  }
</script>

<div class="brush" class:disabled>
  <div class="row">
    <span class="cap">{t('full.full-analysis-b.timeBrush.title')}</span>
    {#if full !== null && range !== null}
      <span class="val">{fmtWindowS(range.startS - full.startS)} – {fmtWindowS(range.endS - full.startS)} s</span>
      <span class="dur">
        {t('full.full-analysis-b.timeBrush.duration', { d: fmtWindowS(range.endS - range.startS) })}
      </span>
    {:else if full !== null}
      <span class="val">{t('full.full-analysis-b.timeBrush.full', { a: fmtWindowS(0), b: fmtWindowS(span) })}</span>
      <span class="dim">{t('full.full-analysis-b.timeBrush.unselected')}</span>
    {:else}
      <span class="dim">{t('full.full-analysis-b.timeBrush.noField')}</span>
    {/if}
  </div>
  <div
    class="track"
    class:live={full !== null && !disabled}
    bind:this={trackEl}
    role="presentation"
    onpointerdown={onPointerDown}
    onpointermove={onPointerMove}
    onpointerup={onPointerUp}
    onpointercancel={onPointerCancel}
  >
    <div class="ticks"></div>
    {#if full !== null && range !== null}
      <div class="sel" style="left:{leftPct}%;width:{widthPct}%">
        <span class="grip left"></span>
        <span class="grip right"></span>
      </div>
    {/if}
  </div>
  <div class="row foot">
    <span class="hint">{t('full.full-analysis-b.timeBrush.hint')}</span>
  </div>
</div>

<style>
  .brush {
    flex: 0 0 auto;
    padding: 4px 10px 5px;
    background: #0a1219;
    border-bottom: 1px solid #101a24;
    user-select: none;
  }
  .brush.disabled {
    opacity: 0.6;
  }
  .row {
    display: flex;
    align-items: baseline;
    gap: 8px;
    flex-wrap: wrap;
    font-size: 10.5px;
    line-height: 1.5;
  }
  .cap {
    color: #5d7486;
  }
  .val {
    color: #cfe3f5;
    font-variant-numeric: tabular-nums;
    font-family: ui-monospace, Menlo, Consolas, monospace;
  }
  .dur {
    color: #4fd68b;
    font-variant-numeric: tabular-nums;
  }
  .dim,
  .hint {
    color: #5d7486;
  }
  .foot {
    margin-top: 2px;
  }
  .track {
    position: relative;
    height: 18px;
    margin-top: 3px;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    background: #060b10;
    overflow: hidden;
    cursor: default;
    touch-action: none;
  }
  .track.live {
    cursor: crosshair;
  }
  .ticks {
    position: absolute;
    inset: 0;
    background-image: linear-gradient(to right, #16232e 1px, transparent 1px);
    background-size: 10% 100%;
    pointer-events: none;
  }
  .sel {
    position: absolute;
    top: 0;
    bottom: 0;
    min-width: 2px;
    background: rgba(53, 208, 127, 0.22);
    border-left: 1px solid #35d07f;
    border-right: 1px solid #35d07f;
    box-sizing: border-box;
  }
  .grip {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 6px;
    background: rgba(53, 208, 127, 0.45);
    cursor: ew-resize;
  }
  .grip.left {
    left: -3px;
  }
  .grip.right {
    right: -3px;
  }
</style>
