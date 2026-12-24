<script lang="ts">
  /**
   * GPS 完整性面板（proto/gnss.md，GAP 5.9）：展示接收机上报的 GNSS_INTEGRITY。
   * 数据源是普通对象单例 gnssFeed.gnssState（不走响应式），这里每 250 ms 镜像一次快照，
   * 再用纯函数 classifyGnss 计算总体徽标/摘要/告警列表。
   */
  import { onMount } from 'svelte';
  import {
    classifyGnss,
    fomText,
    formatGnssErrors,
    gnssState,
    isGnssReportOverdue,
    qualityText,
    type GnssAlert,
    type GnssClassification,
    type GnssState
  } from '../gnssFeed';
  import { currentLocale, t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';

  const REFRESH_MS = 250;

  interface View extends GnssState {
    now: number;
  }

  function snapshot(): View {
    return { ...gnssState, now: Date.now() };
  }

  let view = $state<View>(snapshot());
  let cls = $state<GnssClassification>(classifyGnss(gnssState));

  onMount(() => {
    const refresh = (): void => {
      view = snapshot();
      cls = classifyGnss(gnssState);
    };
    refresh();
    const timer = window.setInterval(refresh, REFRESH_MS);
    return () => window.clearInterval(timer);
  });

  type Tone = 'ok' | 'warn' | 'bad' | 'muted';

  interface Row {
    text: string;
    tone: Tone;
  }

  function jammingRow(v: number): Row {
    switch (v) {
      case 0:
        return { text: t('full.full-rest-a.gnss.row.unknown'), tone: 'muted' };
      case 1:
        return { text: t('full.full-rest-a.gnss.jam.notJammed'), tone: 'ok' };
      case 2:
        return { text: t('full.full-rest-a.gnss.jam.mitigated'), tone: 'warn' };
      case 3:
        return { text: t('full.full-rest-a.gnss.jam.detected'), tone: 'bad' };
      default:
        return { text: t('full.full-rest-a.gnss.undefined', { value: v }), tone: 'warn' };
    }
  }

  function spoofingRow(v: number): Row {
    switch (v) {
      case 0:
        return { text: t('full.full-rest-a.gnss.row.unknown'), tone: 'muted' };
      case 1:
        return { text: t('full.full-rest-a.gnss.spoof.notSpoofed'), tone: 'ok' };
      case 2:
        return { text: t('full.full-rest-a.gnss.spoof.mitigated'), tone: 'warn' };
      case 3:
        return { text: t('full.full-rest-a.gnss.spoof.detected'), tone: 'bad' };
      default:
        return { text: t('full.full-rest-a.gnss.undefined', { value: v }), tone: 'warn' };
    }
  }

  function authRow(v: number): Row {
    switch (v) {
      case 0:
        return { text: t('full.full-rest-a.gnss.row.unknown'), tone: 'muted' };
      case 1:
        return { text: t('full.full-rest-a.gnss.auth.initializing'), tone: 'warn' };
      case 2:
        return { text: t('full.full-rest-a.gnss.auth.error'), tone: 'bad' };
      case 3:
        return { text: t('full.full-rest-a.gnss.auth.ok'), tone: 'ok' };
      case 4:
        return { text: t('full.full-rest-a.gnss.disabled'), tone: 'warn' };
      default:
        return { text: t('full.full-rest-a.gnss.undefined', { value: v }), tone: 'warn' };
    }
  }

  function raimRow(v: number): Row {
    switch (v) {
      case 0:
        return { text: t('full.full-rest-a.gnss.row.unknown'), tone: 'muted' };
      case 1:
        return { text: t('full.full-rest-a.gnss.disabled'), tone: 'warn' };
      case 2:
        return { text: t('full.full-rest-a.gnss.raim.ok'), tone: 'ok' };
      case 3:
        return { text: t('full.full-rest-a.gnss.raim.failed'), tone: 'bad' };
      default:
        return { text: t('full.full-rest-a.gnss.undefined', { value: v }), tone: 'warn' };
    }
  }

  const QUALITY_ROWS: ReadonlyArray<{
    key: 'corrections_quality' | 'system_status_summary' | 'gnss_signal_quality' | 'post_processing_quality';
    labelKey: MessageKey;
  }> = [
    { key: 'corrections_quality', labelKey: 'full.full-rest-a.gnss.quality.corrections' },
    { key: 'system_status_summary', labelKey: 'full.full-rest-a.gnss.quality.systemStatus' },
    { key: 'gnss_signal_quality', labelKey: 'full.full-rest-a.gnss.quality.signal' },
    { key: 'post_processing_quality', labelKey: 'full.full-rest-a.gnss.quality.post' }
  ];

  const noReport = $derived(isGnssReportOverdue(view, view.now));
  const ageS = $derived(view.hasData ? Math.max(0, Math.floor((view.now - view.lastAt) / 1000)) : 0);
  const lastAtText = $derived(
    view.lastAt > 0 ? new Date(view.lastAt).toLocaleTimeString(currentLocale(), { hour12: false }) : '—'
  );

  function alertTone(level: GnssAlert['level']): Tone | 'info' {
    return level;
  }
</script>

<div class="gnss">
  <div class="head">
    <span class="title">{t('full.full-rest-a.gnss.title')}</span>
    <span class="badge" data-tone={cls.level}>{cls.label}</span>
    <span class="id" title={t('full.full-rest-a.gnss.id.title')}>
      {t('full.full-rest-a.gnss.id', { id: view.hasData ? view.id : '—' })}
    </span>
  </div>

  <div class="summary" data-tone={cls.level}>{cls.summary}</div>
  <div class="meta">
    {#if view.hasData}
      <span>{t('full.full-rest-a.gnss.updated', { time: lastAtText, age: ageS })}</span>
      {#if cls.stale}
        <span class="stale">{t('full.full-rest-a.gnss.stale')}</span>
      {:else}
        <span class="fresh">{t('full.full-rest-a.gnss.fresh')}</span>
      {/if}
    {:else}
      <span>{t('full.full-rest-a.gnss.updatedNone')}</span>
      <span class="stale">{t('full.full-rest-a.gnss.noData')}</span>
    {/if}
  </div>

  {#if noReport}
    <div class="warnbox">
      {#if !view.available}
        <div>{t('full.full-rest-a.gnss.warn.notConnected')}</div>
      {:else if view.hasData}
        <div>{t('full.full-rest-a.gnss.warn.overdue')}</div>
      {/if}
      <div>{t('full.full-rest-a.gnss.warn.noReport')}</div>
    </div>
  {/if}

  <div class="rows">
    <div class="row">
      <span class="k">{t('full.full-rest-a.gnss.row.jamming')}</span>
      <span class="v" data-tone={jammingRow(view.jamming_state).tone}>
        {jammingRow(view.jamming_state).text}
      </span>
    </div>
    <div class="row">
      <span class="k">{t('full.full-rest-a.gnss.row.spoofing')}</span>
      <span class="v" data-tone={spoofingRow(view.spoofing_state).tone}>
        {spoofingRow(view.spoofing_state).text}
      </span>
    </div>
    <div class="row">
      <span class="k">{t('full.full-rest-a.gnss.row.auth')}</span>
      <span class="v" data-tone={authRow(view.authentication_state).tone}>
        {authRow(view.authentication_state).text}
      </span>
    </div>
    <div class="row">
      <span class="k">{t('full.full-rest-a.gnss.row.raim')}</span>
      <span class="v" data-tone={raimRow(view.raim_state).tone}>{raimRow(view.raim_state).text}</span>
    </div>
    <div class="row">
      <span class="k">{t('full.full-rest-a.gnss.row.raimFom')}</span>
      <span class="v" data-tone={view.raim_hfom === 65535 || view.raim_vfom === 65535 ? 'muted' : 'plain'}>
        {t('full.full-rest-a.gnss.fom', { h: fomText(view.raim_hfom), v: fomText(view.raim_vfom) })}
      </span>
    </div>
    <div class="row">
      <span class="k">{t('full.full-rest-a.gnss.row.errors')}</span>
      {#if view.system_errors >>> 0 === 0}
        <span class="v" data-tone="ok">{t('full.full-rest-a.gnss.errors.none')}</span>
      {:else}
        <span class="v" data-tone="bad">
          {t('full.full-rest-a.gnss.errors.some', { errors: formatGnssErrors(view.system_errors) })}
        </span>
      {/if}
    </div>
    {#each QUALITY_ROWS as q (q.key)}
      <div class="row">
        <span class="k">{t(q.labelKey)} {q.key}</span>
        <span class="v" data-tone={view[q.key] === 255 ? 'muted' : 'plain'}>
          {qualityText(view[q.key])}
        </span>
      </div>
    {/each}
  </div>

  {#if cls.alerts.length > 0}
    <div class="alerts">
      {#each cls.alerts as a, i (i)}
        <div class="alert" data-tone={alertTone(a.level)}>{a.text}</div>
      {/each}
    </div>
  {/if}

  <div class="notes">
    <div>
      {t('full.full-rest-a.gnss.note.source')}
    </div>
    <div>{t('full.full-rest-a.gnss.note.disclaimer')}</div>
  </div>
</div>

<style>
  .gnss {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px;
    height: 100%;
    overflow: auto;
    font-size: 11px;
    color: #c9d7e2;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .title {
    font-size: 12px;
    color: #d6e6f5;
    font-weight: 600;
  }
  .id {
    margin-left: auto;
    color: #6c8399;
  }
  .badge {
    padding: 1px 8px;
    border: 1px solid #24303d;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 600;
  }
  [data-tone='ok'] {
    color: #35d07f;
  }
  .badge[data-tone='ok'] {
    border-color: #1f6b43;
    background: #0f2419;
  }
  [data-tone='warn'] {
    color: #f0b429;
  }
  .badge[data-tone='warn'] {
    border-color: #6b5421;
    background: #241d0f;
  }
  [data-tone='bad'] {
    color: #ff6b6b;
  }
  .badge[data-tone='bad'] {
    border-color: #6b2128;
    background: #2a1216;
  }
  [data-tone='muted'],
  [data-tone='info'] {
    color: #7b8fa1;
  }
  .badge[data-tone='muted'] {
    border-color: #2a3845;
    background: #121b24;
  }
  .summary {
    font-size: 12px;
    line-height: 1.5;
    font-weight: 600;
  }
  .meta {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
    color: #6c8399;
  }
  .stale {
    color: #f0b429;
  }
  .fresh {
    color: #35d07f;
  }
  .warnbox {
    font-size: 11px;
    line-height: 1.5;
    padding: 4px 6px;
    color: #f0b429;
    background: #1f1a0d;
    border: 1px solid #4a3d1c;
    border-radius: 3px;
  }
  .rows {
    display: flex;
    flex-direction: column;
    gap: 2px;
    background: #0d1922;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 4px 6px;
  }
  .row {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    gap: 8px;
    padding: 2px 0;
    border-bottom: 1px solid #15222d;
  }
  .row:last-child {
    border-bottom: none;
  }
  .k {
    color: #5d7486;
    white-space: nowrap;
  }
  .v {
    color: #cfe3f5;
    text-align: right;
    overflow-wrap: anywhere;
  }
  .alerts {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 4px 6px;
    background: #0d1922;
    border: 1px solid #1b2a36;
    border-radius: 3px;
  }
  .alert {
    line-height: 1.5;
  }
  .notes {
    display: flex;
    flex-direction: column;
    gap: 3px;
    font-size: 10px;
    line-height: 1.5;
    color: #5d7486;
  }
</style>
