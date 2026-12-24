<script lang="ts">
  /**
   * NMEA 0183 输出面板（proto/nmea.md，GAP 5.7）：对标 MP 的 Ctrl-G。
   *
   * 把本机 GPS 位置按 2 Hz（可配 1..10）编成 GGA/RMC，经 UDP 发给外部设备
   * （天线跟踪器 / 图传 / 第二地面站）。服务端在没有有效定位时不发包，
   * 且默认关闭：不填目标、不点启动，不会向网络发任何东西。
   *
   * 状态是普通对象单例 nmeaFeed.nmeaState，这里每 300 ms 镜像成响应式快照。
   */
  import { onMount } from 'svelte';
  import { configureNmea, nmeaState, requestNmeaGet, type NmeaState } from '../nmeaFeed';
  import { t, type MessageKey } from '../../lib/i18n/lang.svelte';

  /** 提示：存 key（或后端原始错误），切换语言时重新渲染 */
  type Note = { key: MessageKey } | { raw: string };

  type View = NmeaState & { now: number };
  function snapshot(): View {
    return { ...nmeaState, now: Date.now() };
  }

  let view = $state<View>(snapshot());
  let target = $state('127.0.0.1:14560');
  let rate = $state('2');
  let notice = $state<Note | null>(null);
  function noteText(n: Note | null): string {
    if (n === null) return '';
    return 'key' in n ? t(n.key) : n.raw;
  }

  const REFRESH_MS = 300;

  onMount(() => {
    const refresh = (): void => {
      view = snapshot();
      notice = view.error || view.lastError ? { raw: view.error || view.lastError || '' } : null;
    };
    refresh();
    requestNmeaGet();
    const timer = window.setInterval(refresh, REFRESH_MS);
    return () => window.clearInterval(timer);
  });

  function apply(): void {
    const r = Number(rate);
    if (!Number.isInteger(r) || r < 1 || r > 10) {
      notice = { key: 'full.full-rest-b.nmea.invalidRate' };
      return;
    }
    if (target.trim() === '') {
      notice = { key: 'full.full-rest-b.nmea.targetRequired' };
      return;
    }
    configureNmea({ target: target.trim(), rateHz: r });
  }

  function toggle(): void {
    if (!view.enabled) {
      if (target.trim() === '') {
        notice = { key: 'full.full-rest-b.nmea.targetRequired' };
        return;
      }
      // 带上当前表单，确保「填完点启动」即可用（配置缺省自动开启的服务端行为也能兜底）
      const r = Number(rate);
      const rateHz = Number.isInteger(r) && r >= 1 && r <= 10 ? r : 2;
      configureNmea({ enabled: true, target: target.trim(), rateHz });
    } else {
      configureNmea({ enabled: false });
    }
  }

  function ageText(ms: number | null): string {
    if (ms === null) return t('full.full-rest-b.nmea.ageNever');
    if (ms < 1000) return t('full.full-rest-b.nmea.ageMsAgo', { ms: Math.round(ms) });
    return t('full.full-rest-b.nmea.ageSAgo', { s: (ms / 1000).toFixed(1) });
  }
</script>

<div class="nmea">
  <div class="head">
    <b>{t('full.full-rest-b.nmea.title')}</b>
    <span class="dim">{t('full.full-rest-b.nmea.subtitle')}</span>
    <span class="grow"></span>
    <span class="badge" class:on={view.enabled} class:off={!view.enabled}>
      {view.enabled ? t('full.full-rest-b.nmea.running') : t('full.full-rest-b.nmea.stopped')}
    </span>
  </div>

  <div class="row">
    <label for="nmea-target">{t('full.full-rest-b.nmea.targetLabel')}</label>
    <input
      id="nmea-target"
      type="text"
      bind:value={target}
      placeholder="127.0.0.1:14560"
      spellcheck="false"
      disabled={!view.available}
    />
    <label for="nmea-rate">{t('full.full-rest-b.nmea.rateLabel')}</label>
    <select id="nmea-rate" bind:value={rate} disabled={!view.available}>
      {#each [1, 2, 5, 10] as hz (hz)}
        <option value={String(hz)}>{hz} Hz</option>
      {/each}
    </select>
  </div>

  <div class="row buttons">
    <button class="primary" onclick={apply} disabled={!view.available}>{t('full.full-rest-b.nmea.apply')}</button>
    <button onclick={toggle} disabled={!view.available}>
      {view.enabled ? t('full.full-rest-b.nmea.stopOutput') : t('full.full-rest-b.nmea.startOutput')}
    </button>
    <button onclick={() => requestNmeaGet()} disabled={!view.available}>{t('full.full-rest-b.nmea.refresh')}</button>
  </div>

  <div class="status">
    <span>{t('full.full-rest-b.nmea.statusTarget')}<b>{view.target ?? t('full.full-rest-b.nmea.unset')}</b></span>
    <span>{t('full.full-rest-b.nmea.statusRate')}<b>{view.rateHz} Hz</b></span>
    <span>{t('full.full-rest-b.nmea.statusSent')}<b>{view.sentFrames}</b> {t('full.full-rest-b.nmea.frames')}</span>
    <span>{t('full.full-rest-b.nmea.statusLast')}<b>{ageText(view.lastSentAgeMs)}</b></span>
  </div>

  {#if notice !== null}
    <div class="err">{noteText(notice)}</div>
  {:else}
    <div class="hint">
      {t('full.full-rest-b.nmea.hintBefore')}<code>host:port</code>{t('full.full-rest-b.nmea.hintAfter')}
    </div>
  {/if}
</div>

<style>
  .nmea {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px;
    height: 100%;
    box-sizing: border-box;
    overflow: auto;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .head b {
    font-size: 14px;
  }
  .grow {
    flex: 1;
  }
  .dim {
    opacity: 0.65;
    font-size: 12px;
  }
  .badge {
    font-size: 11px;
    padding: 2px 8px;
    border-radius: 10px;
    border: 1px solid transparent;
  }
  .badge.on {
    color: #0a0;
    border-color: #0a0;
  }
  .badge.off {
    opacity: 0.6;
    border-color: #888;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .row label {
    font-size: 12px;
    opacity: 0.8;
    white-space: nowrap;
  }
  .row input[type='text'] {
    flex: 1;
    min-width: 160px;
    padding: 4px 8px;
    font-family: monospace;
  }
  .row select {
    padding: 4px 6px;
  }
  .buttons button {
    padding: 4px 10px;
    cursor: pointer;
  }
  .buttons button.primary {
    font-weight: 600;
  }
  .buttons button:disabled,
  .row input:disabled,
  .row select:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }
  .status {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 16px;
    font-size: 12px;
    padding: 8px 10px;
    background: rgba(127, 127, 127, 0.08);
    border-radius: 6px;
  }
  .status b {
    font-variant-numeric: tabular-nums;
  }
  .hint,
  .err {
    font-size: 12px;
    line-height: 1.5;
  }
  .hint {
    opacity: 0.7;
  }
  .err {
    color: #d32f2f;
  }
  code {
    font-family: monospace;
  }
</style>
