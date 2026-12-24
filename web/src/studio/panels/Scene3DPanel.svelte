<script lang="ts">
  /**
   * 3D 场景面板（S6）。
   *
   * 高频路径不经过 Svelte：canvas 上的东西全部由 render/scene3d.ts 的 rAF 循环画，
   * 面板只负责挂载、视角按钮、以及把 fps/单帧耗时 5 Hz 读出来显示。
   *
   * 航点：阶段 3 之前没有任务数据，所以支持显式给坐标
   *   ?wps=lat,lon;lat,lon;...          显式给坐标（alt 取 0）
   */
  import { onMount } from 'svelte';
  import { createScene3D, type CameraMode, type Scene3DHandle, type Scene3DStats } from '../../render/scene3d';
  import { registerPanelFps } from '../fpsBus';
  import type { PanelProps } from '../registry';
  import { t } from '../../lib/i18n/lang.svelte';

  let { panelId }: PanelProps = $props();
  let el: HTMLCanvasElement | undefined = $state();

  let fps = $state(0);
  let drawMs = $state(0);
  let prims = $state(0);
  let trackPts = $state(0);
  let wpCount = $state(0);
  let mode = $state<CameraMode>('follow');
  let camDist = $state(60);

  let scene: Scene3DHandle | null = null;

  /** 航点数组：[lat, lon, alt] 交错 */
  function parseWps(raw: string | null): Float32Array | null {
    if (raw === null || raw.trim() === '') return null;
    const parts = raw.split(';').filter((s) => s.trim() !== '');
    const out = new Float32Array(parts.length * 3);
    let n = 0;
    for (const p of parts) {
      const bits = p.split(',').map((x) => Number(x.trim()));
      if (bits.length < 2 || !Number.isFinite(bits[0]) || !Number.isFinite(bits[1])) continue;
      out[n * 3] = bits[0]!;
      out[n * 3 + 1] = bits[1]!;
      out[n * 3 + 2] = Number.isFinite(bits[2]) ? bits[2]! : 0;
      n++;
    }
    return n > 0 ? out.subarray(0, n * 3) : null;
  }

  onMount(() => {
    if (el === undefined) return;
    const s = createScene3D(el);
    scene = s;
    s.start();
    const unregister = registerPanelFps(panelId, () => s.fps);

    const params = new URLSearchParams(location.search);
    const explicit = parseWps(params.get('wps'));
    if (explicit !== null) {
      const n = explicit.length / 3;
      s.setWaypoints(explicit, n);
      wpCount = n;
    }

    const stats: Scene3DStats = {
      fps: 0,
      drawMs: 0,
      prims: 0,
      trackPoints: 0,
      waypoints: 0,
      mode: 'follow',
      distance: 60,
      yawDeg: 0,
      pitchDeg: 0,
      offsetM: 0,
      altM: 0
    };
    const poll = window.setInterval(() => {
      s.readStats(stats);
      fps = Math.round(stats.fps);
      drawMs = Math.round(stats.drawMs * 10) / 10;
      prims = stats.prims;
      trackPts = stats.trackPoints;
      wpCount = stats.waypoints;
      mode = stats.mode;
      camDist = Math.round(stats.distance);
    }, 200);

    return () => {
      window.clearInterval(poll);
      unregister();
      s.stop();
      scene = null;
    };
  });

  function pick(m: CameraMode): void {
    scene?.setMode(m);
    mode = m;
  }
</script>

<div class="scene">
  <div class="tools">
    <button class="tb" class:on={mode === 'follow'} onclick={() => pick('follow')}>
      {t('full.full-rest-b.scene3d.follow')}
    </button>
    <button class="tb" class:on={mode === 'top'} onclick={() => pick('top')}>
      {t('full.full-rest-b.scene3d.top')}
    </button>
    <button class="tb" class:on={mode === 'free'} onclick={() => pick('free')}>
      {t('full.full-rest-b.scene3d.free')}
    </button>
    <button class="tb" onclick={() => scene?.reset()}>{t('full.full-rest-b.scene3d.reset')}</button>
    <span class="grow"></span>
    <span class="stat">{t('full.full-rest-b.scene3d.stat', { fps, drawMs, prims })}</span>
  </div>
  <div class="sub">
    <span>{t('full.full-rest-b.scene3d.waypoints')} <b>{wpCount}</b></span>
    <span>{t('full.full-rest-b.scene3d.track')} <b>{trackPts}</b></span>
    <span>{t('full.full-rest-b.scene3d.camera')} <b>{camDist} m</b></span>
    <span class="dim">{t('full.full-rest-b.scene3d.hint')}</span>
  </div>
  <div class="wrap">
    <canvas bind:this={el}></canvas>
  </div>
</div>

<style>
  .scene {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .tools {
    display: flex;
    align-items: center;
    gap: 5px;
    padding: 3px 5px;
    border-bottom: 1px solid #101a24;
    flex: 0 0 auto;
  }
  .tb {
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 8px;
    cursor: pointer;
  }
  .tb.on {
    color: #06090d;
    background: #35d07f;
    border-color: #35d07f;
  }
  .grow {
    flex: 1 1 auto;
  }
  .stat {
    font-size: 11px;
    color: #35d07f;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .sub {
    display: flex;
    gap: 12px;
    padding: 1px 6px 2px;
    color: #5d7486;
    font-size: 11px;
    flex: 0 0 auto;
  }
  .sub b {
    color: #c9d7e2;
  }
  .sub .dim {
    color: #3f5567;
    margin-left: auto;
  }
  .wrap {
    flex: 1 1 auto;
    min-height: 0;
    position: relative;
  }
  canvas {
    display: block;
    width: 100%;
    height: 100%;
    touch-action: none;
    cursor: grab;
  }
  canvas:active {
    cursor: grabbing;
  }
</style>
