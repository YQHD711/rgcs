<script lang="ts">
  /**
   * 天线跟踪器面板（proto/tracker.md，GAP 5.8）：对标 MP Antenna Tracker。
   *
   * 配置跟踪器（天线安装点）经纬度/海拔后，服务端每 200ms 用飞行器实时位置解算
   * 方位角/俯仰角/斜距并广播 tracker.state。本面板显示罗盘指针、俯仰刻度与距离，
   * 并允许"用当前本机 GPS 作为天线位置"一键填入。
   *
   * 只显示目标角度，不驱动任何舵机：真正的跟踪器由外部硬件/固件执行。
   */
  import { onMount } from 'svelte';
  import { trackerState, requestTrackerConfigure, requestTrackerGet, type TrackerState } from '../trackerFeed';
  import { bearingDeg, distanceText, angleText, elevationFraction } from '../trackerView';
  import { t, type MessageKey } from '../../lib/i18n/lang.svelte';

  /** 提示：存 key（或后端原始错误），切换语言时重新渲染 */
  type Note = { key: MessageKey } | { raw: string };

  /** 罗盘 16 方位标签（随语言切换） */
  const COMPASS_KEYS: MessageKey[] = [
    'full.full-rest-b.tracker.dir.N',
    'full.full-rest-b.tracker.dir.NNE',
    'full.full-rest-b.tracker.dir.NE',
    'full.full-rest-b.tracker.dir.ENE',
    'full.full-rest-b.tracker.dir.E',
    'full.full-rest-b.tracker.dir.ESE',
    'full.full-rest-b.tracker.dir.SE',
    'full.full-rest-b.tracker.dir.SSE',
    'full.full-rest-b.tracker.dir.S',
    'full.full-rest-b.tracker.dir.SSW',
    'full.full-rest-b.tracker.dir.SW',
    'full.full-rest-b.tracker.dir.WSW',
    'full.full-rest-b.tracker.dir.W',
    'full.full-rest-b.tracker.dir.WNW',
    'full.full-rest-b.tracker.dir.NW',
    'full.full-rest-b.tracker.dir.NNW'
  ];
  function bearingLabel(deg: number | null): string {
    if (deg === null || !Number.isFinite(deg)) return '--';
    const norm = ((deg % 360) + 360) % 360;
    return t(COMPASS_KEYS[Math.round(norm / 22.5) % 16]!);
  }
  import * as telemetry from '../../state/telemetry';

  type View = TrackerState & { now: number };
  function snapshot(): View {
    return { ...trackerState, now: Date.now() };
  }

  let view = $state<View>(snapshot());
  let latInput = $state('30.0000');
  let lonInput = $state('110.0000');
  let altInput = $state('50');
  let notice = $state<Note | null>(null);
  function noteText(n: Note | null): string {
    if (n === null) return '';
    return 'key' in n ? t(n.key) : n.raw;
  }

  const REFRESH_MS = 250;

  const az = $derived(view.available ? view.azimuthDeg : null);
  const el = $derived(view.available ? view.elevationDeg : null);
  const stale = $derived(view.available && view.solvedAt !== null && Date.now() / 1000 - view.solvedAt > 3);

  onMount(() => {
    const refresh = (): void => {
      view = snapshot();
      notice = view.error || view.lastError ? { raw: view.error || view.lastError || '' } : null;
    };
    refresh();
    requestTrackerGet();
    const timer = window.setInterval(refresh, REFRESH_MS);
    return () => window.clearInterval(timer);
  });

  /** 用当前遥测的本机 GPS 作为天线安装点（GPS_RAW_INT 优先，回落 GLOBAL_POSITION_INT）。 */
  function useCurrentPosition(): void {
    const pick = (primary: number, fallback: number): number => {
      if (telemetry.hasSeen(primary)) return telemetry.get()[primary] ?? 0;
      if (telemetry.hasSeen(fallback)) return telemetry.get()[fallback] ?? 0;
      return NaN;
    };
    const lat = pick(31, 7);
    const lon = pick(32, 8);
    const alt = pick(33, 9);
    if (!Number.isFinite(lat) || !Number.isFinite(lon) || (Math.abs(lat) < 1e-6 && Math.abs(lon) < 1e-6)) {
      notice = { key: 'full.full-rest-b.tracker.noGps' };
      return;
    }
    latInput = lat.toFixed(6);
    lonInput = lon.toFixed(6);
    altInput = (Number.isFinite(alt) ? alt : 0).toFixed(1);
    notice = null;
  }

  function applyConfig(enable: boolean): void {
    const lat = Number(latInput);
    const lon = Number(lonInput);
    const alt = Number(altInput);
    if (!Number.isFinite(lat) || !Number.isFinite(lon) || !Number.isFinite(alt)) {
      notice = { key: 'full.full-rest-b.tracker.invalidInput' };
      return;
    }
    if ((Math.abs(lat) < 1e-6 && Math.abs(lon) < 1e-6) || Math.abs(lat) > 90 || Math.abs(lon) > 180) {
      notice = { key: 'full.full-rest-b.tracker.invalidCoords' };
      return;
    }
    if (!requestTrackerConfigure({ enabled: enable, lat, lon, alt })) return;
    notice = {
      key: enable ? 'full.full-rest-b.tracker.enabled' : 'full.full-rest-b.tracker.saved'
    };
  }

  function toggle(): void {
    if (view.enabled) {
      requestTrackerConfigure({ enabled: false });
      notice = { key: 'full.full-rest-b.tracker.pausedNotice' };
    } else {
      applyConfig(true);
    }
  }
</script>

<div class="tp">
  <div class="hdr">
    <b>{t('full.full-rest-b.tracker.title')}</b>
    <span class="st" data-on={view.enabled}>
      {view.enabled ? t('full.full-rest-b.tracker.running') : t('full.full-rest-b.tracker.paused')}
    </span>
    <span class="grow"></span>
    <button class="tb" onclick={() => requestTrackerGet()} title={t('full.full-rest-b.tracker.refreshTitle')}>
      {t('full.full-rest-b.tracker.refresh')}
    </button>
  </div>

  {#if notice !== null}<div class="notice">{noteText(notice)}</div>{/if}
  {#if !view.linkReady}<div class="notice">{t('full.full-rest-b.tracker.linkNotReady')}</div>{/if}
  {#if view.enabled && !view.configured}<div class="notice">{t('full.full-rest-b.tracker.needCoords')}</div>{/if}
  {#if view.enabled && view.configured && !view.available}
    <div class="notice dim-note">{t('full.full-rest-b.tracker.waitingGps')}</div>
  {/if}

  <div class="body">
    <div class="compass-wrap">
      <svg class="compass" viewBox="0 0 200 200" aria-label={t('full.full-rest-b.tracker.compassAria')}>
        <circle cx="100" cy="100" r="92" class="ring" />
        <circle cx="100" cy="100" r="70" class="ring-inner" />
        <text x="100" y="20" class="cardinal">N</text>
        <text x="186" y="104" class="cardinal">E</text>
        <text x="100" y="192" class="cardinal">S</text>
        <text x="14" y="104" class="cardinal">W</text>
        {#each [0, 45, 90, 135, 180, 225, 270, 315] as tick (tick)}
          <line x1="100" y1="12" x2="100" y2="20" class="tick" transform={`rotate(${tick} 100 100)`} />
        {/each}
        {#if az !== null}
          <g transform={`rotate(${bearingDeg(az)} 100 100)`}>
            <path d="M100 30 L94 100 L100 88 L106 100 Z" class="needle" />
          </g>
        {/if}
        <circle cx="100" cy="100" r="4" class="hub" />
      </svg>
      <div class="az-readout">
        <span class="big">{angleText(az)}</span>
        <span class="sub">{bearingLabel(az)}</span>
      </div>
    </div>

    <div class="metrics">
      <div class="metric">
        <span class="k">{t('full.full-rest-b.tracker.elevation')}</span>
        <span class="v">{angleText(el)}</span>
        <div class="elev-bar">
          <div class="elev-fill" style={`height:${(elevationFraction(el) * 100).toFixed(1)}%`}></div>
          <div class="elev-zero"></div>
        </div>
      </div>
      <div class="metric">
        <span class="k">{t('full.full-rest-b.tracker.groundDistance')}</span>
        <span class="v">{distanceText(view.available ? view.groundM : null)}</span>
      </div>
      <div class="metric">
        <span class="k">{t('full.full-rest-b.tracker.slantRange')}</span>
        <span class="v">{distanceText(view.available ? view.slantM : null)}</span>
      </div>
      {#if stale}<div class="metric"><span class="k warn">{t('full.full-rest-b.tracker.stale')}</span></div>{/if}
    </div>
  </div>

  <div class="cfg">
    <div class="cfg-title">{t('full.full-rest-b.tracker.siteTitle')}</div>
    <div class="row">
      <label>
        {t('full.full-rest-b.tracker.lat')} <input bind:value={latInput} placeholder="30.0000" spellcheck="false" />
      </label>
      <label>
        {t('full.full-rest-b.tracker.lon')} <input bind:value={lonInput} placeholder="110.0000" spellcheck="false" />
      </label>
      <label>
        {t('full.full-rest-b.tracker.alt')} <input bind:value={altInput} placeholder="50" spellcheck="false" />
      </label>
    </div>
    <div class="row">
      <button class="tb" onclick={useCurrentPosition} title={t('full.full-rest-b.tracker.useGpsTitle')}>
        {t('full.full-rest-b.tracker.useGps')}
      </button>
      <button class="tb" onclick={() => applyConfig(false)} disabled={!view.linkReady}>
        {t('full.full-rest-b.tracker.saveCoords')}
      </button>
      <button class="tb primary" onclick={toggle} disabled={!view.linkReady}>
        {view.enabled ? t('full.full-rest-b.tracker.pause') : t('full.full-rest-b.tracker.enableTracking')}
      </button>
    </div>
    <p class="hint">{t('full.full-rest-b.tracker.hint')}</p>
  </div>
</div>

<style>
  .tp {
    height: 100%;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    gap: 7px;
  }
  .hdr {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .grow {
    flex: 1;
  }
  .st {
    padding: 1px 6px;
    border-radius: 3px;
    font-size: 11px;
    background: #16222e;
    border: 1px solid #24303d;
    color: #9fb6c8;
  }
  .st[data-on='true'] {
    background: #173a2a;
    border-color: #24503a;
    color: #b8f0cf;
  }
  .notice {
    font-size: 11px;
    color: #ff8f8f;
    background: #2a1414;
    border: 1px solid #4a1d1d;
    border-radius: 3px;
    padding: 4px 7px;
  }
  .notice.dim-note {
    color: #9fb6c8;
    background: #0b131a;
    border-color: #16222d;
  }
  .body {
    display: flex;
    gap: 14px;
    align-items: center;
    flex-wrap: wrap;
  }
  .compass-wrap {
    position: relative;
    width: 190px;
    height: 190px;
    flex: 0 0 auto;
  }
  .compass {
    width: 100%;
    height: 100%;
  }
  .ring {
    fill: #0a1218;
    stroke: #24303d;
    stroke-width: 2;
  }
  .ring-inner {
    fill: none;
    stroke: #16222e;
    stroke-width: 1;
  }
  .cardinal {
    fill: #7f9ab0;
    font-size: 13px;
    font-weight: 700;
    text-anchor: middle;
  }
  .tick {
    stroke: #2f4553;
    stroke-width: 2;
  }
  .needle {
    fill: #35d07f;
    stroke: #1c7a49;
    stroke-width: 1;
  }
  .hub {
    fill: #cfe3f5;
  }
  .az-readout {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 30px;
    text-align: center;
    pointer-events: none;
  }
  .az-readout .big {
    display: block;
    font-size: 20px;
    font-weight: 700;
    color: #eaf4ff;
    font-family: ui-monospace, monospace;
  }
  .az-readout .sub {
    font-size: 11px;
    color: #7f9ab0;
  }
  .metrics {
    flex: 1;
    min-width: 150px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .metric {
    display: flex;
    align-items: center;
    gap: 8px;
    position: relative;
  }
  .metric .k {
    color: #7f9ab0;
    min-width: 60px;
  }
  .metric .v {
    font-family: ui-monospace, monospace;
    color: #eaf4ff;
    font-size: 14px;
  }
  .metric .warn {
    color: #ff8f8f;
  }
  .elev-bar {
    width: 8px;
    height: 44px;
    background: #0a1218;
    border: 1px solid #24303d;
    position: relative;
    margin-left: auto;
  }
  .elev-fill {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    background: #2b7ab8;
    transition: height 0.2s;
  }
  .elev-zero {
    position: absolute;
    left: -3px;
    right: -3px;
    top: 50%;
    height: 1px;
    background: #4a6072;
  }
  .cfg {
    border-top: 1px solid #16222d;
    padding-top: 6px;
  }
  .cfg-title {
    color: #9fb6c8;
    font-size: 11px;
    margin-bottom: 5px;
  }
  .row {
    display: flex;
    gap: 6px;
    align-items: center;
    flex-wrap: wrap;
    margin-bottom: 5px;
  }
  .row label {
    color: #7f9ab0;
    display: inline-flex;
    align-items: center;
    gap: 3px;
  }
  .row input {
    width: 92px;
    padding: 3px 5px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-family: ui-monospace, monospace;
    font-size: 12px;
  }
  .tb {
    padding: 3px 8px;
    background: #16222e;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    cursor: pointer;
  }
  .tb.primary {
    background: #173a2a;
    border-color: #24503a;
    color: #b8f0cf;
  }
  .tb:disabled {
    opacity: 0.45;
    cursor: default;
  }
  .hint {
    margin: 4px 0 0;
    font-size: 10px;
    color: #5d7486;
    line-height: 1.5;
  }
</style>
