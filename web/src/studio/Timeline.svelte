<script lang="ts">
  /**
   * 回放时间轴（S4，契约 proto/replay.md）。
   *
   * 只在回放模式下渲染（App 用 replay.isReplayMode() 决定）。
   *
   * 三个要点：
   *   1. 时间读数**不用 progress 的原值**（1 Hz，会每秒跳一次），而是每 100 ms
   *      调一次 replay.currentPosition() 拿外推值；
   *   2. 拖动时暂停外推，松手才发 replay.seek（拖动中发请求只会刷屏）；
   *   3. 键盘：空格播放/暂停、左右箭头 ±1 秒；输入框聚焦时不拦截。
   */
  import { onMount } from 'svelte';
  import { currentPosition, replay, seekTo, setRate, toggle } from './replay';
  import { t } from '../lib/i18n/lang.svelte';

  const RATES = [0.25, 0.5, 1, 2, 4];

  let pos = $state(0);
  let dragging = $state(false);
  let dragRatio = $state(0);
  let trackEl: HTMLDivElement | undefined = $state();

  // 10 Hz 刷新显示值：外推本身是纯计算，10 Hz 的步进肉眼已经连续
  onMount(() => {
    const timer = window.setInterval(() => {
      if (!dragging) pos = currentPosition();
    }, 100);
    pos = currentPosition();
    return () => window.clearInterval(timer);
  });

  // progress/state 到达时这里不会立刻变——靠 100 ms 的定时器接上，
  // 但"播放/暂停/倍速"这类用户操作要立刻反映，所以用一个独立的同步 effect。
  $effect(() => {
    const playing = replay.playing;
    const rate = replay.rate;
    void playing;
    void rate;
    if (!dragging) pos = currentPosition();
  });

  const shown = $derived(dragging ? dragRatio * Math.max(0, replay.duration) : pos);
  const ratio = $derived(replay.duration > 0 ? Math.min(1, Math.max(0, shown / replay.duration)) : 0);

  function fmt(s: number): string {
    if (!Number.isFinite(s)) return '—';
    return s.toFixed(2);
  }

  function ratioFromEvent(ev: PointerEvent): number {
    if (trackEl === undefined) return 0;
    const r = trackEl.getBoundingClientRect();
    if (r.width <= 0) return 0;
    return Math.min(1, Math.max(0, (ev.clientX - r.left) / r.width));
  }

  function onTrackDown(ev: PointerEvent): void {
    if (replay.duration <= 0) return;
    // 必须在 pointerdown 期间就把元素取出来存好：ev.currentTarget 只在事件派发期间有效，
    // 在 pointerup 回调里读它已经是 null（实测直接抛 "cannot read properties of null"，
    // 而且是在 seek 之前抛的 —— 表面上看进度条动了，实际上请求一条都没发出去）。
    const el = ev.currentTarget as HTMLElement;
    dragging = true;
    dragRatio = ratioFromEvent(ev);
    el.setPointerCapture(ev.pointerId);

    const move = (e: PointerEvent) => {
      dragRatio = ratioFromEvent(e);
    };
    const up = (e: PointerEvent) => {
      if (el.hasPointerCapture(e.pointerId)) el.releasePointerCapture(e.pointerId);
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
      // 松手才发 seek：拖动中每帧发请求只会让服务端反复重定位
      const t = dragRatio * replay.duration;
      dragging = false;
      seekTo(t);
      pos = t;
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
  }

  function onKey(ev: KeyboardEvent): void {
    const el = ev.target as HTMLElement | null;
    const tag = el?.tagName;
    // 输入框/下拉里按空格是打字，不是播放
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || el?.isContentEditable === true) return;
    if (ev.code === 'Space') {
      ev.preventDefault();
      toggle();
    } else if (ev.code === 'ArrowLeft') {
      ev.preventDefault();
      seekTo(Math.max(0, currentPosition() - 1));
    } else if (ev.code === 'ArrowRight') {
      ev.preventDefault();
      seekTo(Math.min(replay.duration, currentPosition() + 1));
    }
  }

  onMount(() => {
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });
</script>

<div class="timeline">
  <button class="play" onclick={() => toggle()} title={t('full.full-studio.timeline.space')}>
    {replay.playing ? '❚❚' : '▶'}
  </button>

  <span class="time"><b>{fmt(shown)}</b> / {fmt(replay.duration)} s</span>

  <div
    class="track"
    bind:this={trackEl}
    role="slider"
    aria-valuemin={0}
    aria-valuemax={replay.duration}
    aria-valuenow={shown}
    tabindex="-1"
    onpointerdown={onTrackDown}
  >
    <div class="fill" style="width:{ratio * 100}%"></div>
    <div class="knob" style="left:{ratio * 100}%"></div>
  </div>

  <div class="rates">
    {#each RATES as r (r)}
      <button class="rate" class:on={replay.rate === r} onclick={() => setRate(r)}>{r}x</button>
    {/each}
  </div>

  <span class="meta">
    replay · {replay.frames}
    {t('full.full-studio.timeline.frames')}{#if replay.endpoint}
      · {replay.endpoint}{/if}
  </span>
</div>

<style>
  .timeline {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 3px 10px calc(3px + env(safe-area-inset-bottom));
    background: #0a1219;
    border-top: 1px solid #16232e;
    font-size: 11px;
    color: #8ea4b5;
    flex: 0 0 auto;
    height: 34px;
  }
  .play {
    font: inherit;
    font-size: 12px;
    line-height: 1;
    width: 26px;
    height: 22px;
    color: #06090d;
    background: #35d07f;
    border: none;
    border-radius: 3px;
    cursor: pointer;
    flex: 0 0 auto;
  }
  .play:hover {
    background: #4ae092;
  }
  .time {
    color: #5d7486;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
    flex: 0 0 auto;
  }
  .time b {
    color: #c9d7e2;
  }
  .track {
    position: relative;
    flex: 1 1 auto;
    height: 14px;
    background: #0d1922;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    cursor: pointer;
    touch-action: none;
    min-width: 80px;
  }
  .track:hover {
    border-color: #2f4553;
  }
  .fill {
    position: absolute;
    inset: 0 auto 0 0;
    background: linear-gradient(90deg, #1d6b47, #35d07f);
    border-radius: 2px;
    pointer-events: none;
  }
  .knob {
    position: absolute;
    top: -2px;
    width: 8px;
    height: 16px;
    margin-left: -4px;
    background: #c9d7e2;
    border-radius: 2px;
    pointer-events: none;
  }
  .rates {
    display: flex;
    gap: 2px;
    flex: 0 0 auto;
  }
  .rate {
    font: inherit;
    font-size: 10px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 1px 4px;
    cursor: pointer;
  }
  .rate.on {
    color: #06090d;
    background: #35d07f;
    border-color: #35d07f;
  }
  .meta {
    color: #3f5567;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 30%;
    flex: 0 1 auto;
  }
</style>
