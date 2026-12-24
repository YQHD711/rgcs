<script lang="ts">
  /**
   * 空中交通态势面板（对标 QGC 的 ADS-B / MP 的 Traffic）。
   *
   * 数据来自 trafficFeed：ADSB_VEHICLE(246) 与 Remote ID(12901/12900) 的 raw 帧。
   * 交通目标**不会**由飞控主动推给地面站 —— 需要机上装 ADS-B/Remote ID 接收机
   * 并把数据通过 MAVLink 透传（ArduPilot: ADSB_* / PX4: 支持 ADS-B 的链路）。
   * 没有数据不是故障，面板会明说"未收到交通报文"。
   *
   * 面板是低频 UI（1 Hz 镜像），不碰 highFrequency 契约。
   */
  import { onMount } from 'svelte';
  import {
    relativeTo,
    resetTraffic,
    startTraffic,
    stopTraffic,
    trafficStats,
    trafficTargets,
    TRAFFIC_TTL_MS,
    type TrafficTarget
  } from '../trafficFeed';

  import { t } from '../../lib/i18n/lang.svelte';

  const REFRESH_MS = 500;

  interface Row {
    t: TrafficTarget;
    dist: number | null;
    bearing: number | null;
    ageS: number;
  }

  let rows = $state<Row[]>([]);
  let seen = $state(0);
  let lastAt = $state(0);
  let now = $state(Date.now());

  function refresh(): void {
    now = Date.now();
    rows = trafficTargets().map((t) => {
      const rel = relativeTo(t);
      return {
        t,
        dist: rel?.distanceM ?? null,
        bearing: rel?.bearingDeg ?? null,
        ageS: Math.max(0, (now - t.lastSeen) / 1000)
      };
    });
    seen = trafficStats.seen;
    lastAt = trafficStats.lastFrameAt;
  }

  /** 距离染色的阈值（m）：近处高亮提示需要目视留意，但不替用户下避让结论。 */
  function distTone(d: number | null): string {
    if (d === null) return 'muted';
    if (d < 500) return 'near';
    if (d < 2000) return 'mid';
    return 'far';
  }

  function fmtAlt(v: number | null): string {
    return v === null ? '—' : v.toFixed(0) + ' m';
  }
  function fmtSpeed(v: number | null): string {
    return v === null ? '—' : (v * 3.6).toFixed(0) + ' km/h';
  }
  function fmtVs(v: number | null): string {
    if (v === null) return '—';
    const s = v > 0 ? '↑' : v < 0 ? '↓' : '→';
    return s + Math.abs(v).toFixed(1) + ' m/s';
  }
  function fmtDist(v: number | null): string {
    return v === null ? '—' : v < 1000 ? v.toFixed(0) + ' m' : (v / 1000).toFixed(2) + ' km';
  }
  function fmtBearing(v: number | null): string {
    return v === null ? '—' : v.toFixed(0) + '°';
  }

  onMount(() => {
    // startTraffic 声明 raw 订阅（含 GLOBAL_POSITION_INT 取本机位置）并挂观察者。
    // 断线/重连由 App 统一 repushRaw，面板不重复订阅。
    startTraffic();
    refresh();
    const timer = window.setInterval(refresh, REFRESH_MS);
    return () => {
      window.clearInterval(timer);
      stopTraffic();
    };
  });
</script>

<div class="traffic">
  <div class="hdr">
    <b>{t('full.full-rest-b.traffic.title')}</b>
    <span class="dim">ADS-B · Remote ID</span>
    <button class="clr" onclick={resetTraffic} title={t('full.full-rest-b.traffic.clearTitle')}>
      {t('full.full-rest-b.traffic.clear')}
    </button>
  </div>

  <div class="summary">
    <div><span>{t('full.full-rest-b.traffic.targets')}</span><b>{rows.length}</b></div>
    <div><span>{t('full.full-rest-b.traffic.framesTotal')}</span><b>{seen}</b></div>
    <div><span>TTL</span><b>{(TRAFFIC_TTL_MS / 1000).toFixed(0)}s</b></div>
    <div>
      <span>{t('full.full-rest-b.traffic.lastFrame')}</span><b>
        {lastAt === 0 ? '—' : t('full.full-rest-b.traffic.ago', { s: ((now - lastAt) / 1000).toFixed(0) })}
      </b>
    </div>
  </div>

  {#if rows.length === 0}
    <div class="empty">
      <p>{t('full.full-rest-b.traffic.emptyTitle')}</p>
      <p class="dim">{t('full.full-rest-b.traffic.emptyHint')}</p>
    </div>
  {:else}
    <div class="tbl">
      <div class="th">
        <span>{t('full.full-rest-b.traffic.col.target')}</span><span>
          {t('full.full-rest-b.traffic.col.source')}
        </span><span>{t('full.full-rest-b.traffic.col.distance')}</span><span>
          {t('full.full-rest-b.traffic.col.bearing')}
        </span>
        <span>{t('full.full-rest-b.traffic.col.altitude')}</span><span>
          {t('full.full-rest-b.traffic.col.speed')}
        </span><span>{t('full.full-rest-b.traffic.col.verticalSpeed')}</span><span>
          {t('full.full-rest-b.traffic.col.updated')}
        </span>
      </div>
      <div class="tbody">
        {#each rows as r (r.t.id)}
          <div class="tr">
            <span class="call" title={r.t.id}>{r.t.label || r.t.id}</span>
            <span class="src {r.t.source}">{r.t.source === 'adsb' ? 'ADS-B' : 'R-ID'}</span>
            <span class="dist {distTone(r.dist)}">{fmtDist(r.dist)}</span>
            <span>{fmtBearing(r.bearing)}</span>
            <span>{fmtAlt(r.t.altMsl ?? r.t.height)}</span>
            <span>{fmtSpeed(r.t.speed)}</span>
            <span>{fmtVs(r.t.vertSpeed)}</span>
            <span class="age">{r.ageS.toFixed(0)}s</span>
          </div>
        {/each}
      </div>
    </div>
    <div class="note">{t('full.full-rest-b.traffic.note')}</div>
  {/if}
</div>

<style>
  .traffic {
    height: 100%;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .hdr {
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .hdr .clr {
    margin-left: auto;
    padding: 2px 8px;
    font-size: 11px;
    background: #12202c;
    color: #8aa4bb;
    border: 1px solid #24303d;
    border-radius: 3px;
    cursor: pointer;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .summary {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 6px;
  }
  .summary div {
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 6px 8px;
    display: flex;
    flex-direction: column;
  }
  .summary span {
    color: #5d7486;
    font-size: 10px;
  }
  .summary b {
    color: #cfe3f5;
    font-family: ui-monospace, monospace;
    font-size: 14px;
  }
  .empty {
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 12px;
    color: #8aa4bb;
    line-height: 1.6;
  }
  .empty p {
    margin: 0 0 6px;
  }
  .tbl {
    border: 1px solid #16222d;
    border-radius: 4px;
    overflow: hidden;
  }
  .th,
  .tr {
    display: grid;
    grid-template-columns: 1.4fr 0.7fr 1fr 0.7fr 1fr 1fr 1fr 0.6fr;
    gap: 4px;
    padding: 5px 8px;
    align-items: center;
  }
  .th {
    background: #0f1a24;
    color: #5d7486;
    font-size: 10px;
  }
  .tbody {
    max-height: 420px;
    overflow: auto;
  }
  .tr {
    border-top: 1px solid #16222d;
    font-family: ui-monospace, monospace;
    font-size: 11px;
    color: #c9d7e2;
  }
  .tr:hover {
    background: #0f1a24;
  }
  .call {
    color: #cfe3f5;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .src {
    font-size: 10px;
  }
  .src.adsb {
    color: #4aa3ff;
  }
  .src.remoteid {
    color: #b78bff;
  }
  .dist.near {
    color: #ff6b6b;
    font-weight: bold;
  }
  .dist.mid {
    color: #ffb020;
  }
  .dist.far {
    color: #8aa4bb;
  }
  .dist.muted,
  .age {
    color: #5d7486;
  }
  .note {
    font-size: 11px;
    color: #5d7486;
    line-height: 1.6;
  }
</style>
