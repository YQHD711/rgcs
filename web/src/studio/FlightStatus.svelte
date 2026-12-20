<script lang="ts">
  import { onMount } from 'svelte';
  import { FIELDS_BY_NAME } from '../lib/fields';
  import { F_ARMED, F_BATT_REMAIN, F_BATT_VOLTAGE, F_CUSTOM_MODE, modeName, readAutopilot } from '../lib/vehicleMode';
  import { commit, get, hasSeen } from '../state/telemetry';
  import { messages, onMessages, severityColor, severityName } from './messagesFeed';
  import type { MessageEntry } from './messagesFeed';

  let { live }: { live: boolean } = $props();
  const gpsFix = FIELDS_BY_NAME.get('gps_fix')?.id ?? -1;
  const gpsSats = FIELDS_BY_NAME.get('gps_sats')?.id ?? -1;
  let status = $state({
    mode: '—',
    armed: null as number | null,
    battery: '—',
    fix: null as number | null,
    sats: null as number | null
  });
  let warnings = $state<MessageEntry[]>([]);
  let open = $state(false);

  onMount(() => {
    function refresh() {
      commit();
      const values = get();
      const read = (id: number) => (hasSeen(id) && Number.isFinite(values[id]) ? values[id]! : null);
      const mode = read(F_CUSTOM_MODE);
      const remain = read(F_BATT_REMAIN);
      const voltage = read(F_BATT_VOLTAGE);
      status = {
        mode: mode === null ? '—' : modeName(readAutopilot(), mode),
        armed: read(F_ARMED),
        battery:
          remain !== null && remain >= 0 && remain <= 100
            ? Math.round(remain) + '%'
            : voltage !== null && voltage > 0
              ? voltage.toFixed(1) + ' V'
              : '—',
        fix: read(gpsFix),
        sats: read(gpsSats)
      };
    }

    function refreshWarnings() {
      warnings = messages()
        .filter((entry) => entry.severity >= 0 && entry.severity <= 4)
        .slice(-20)
        .reverse();
    }

    refresh();
    refreshWarnings();
    const timer = setInterval(refresh, 200);
    const unsubscribe = onMessages(refreshWarnings);
    return () => {
      clearInterval(timer);
      unsubscribe();
    };
  });
</script>

<div class="summary" aria-label="飞行状态">
  <span title="飞行模式">{live ? status.mode : '模式 —'}</span>
  <span class:armed={live && status.armed === 1}>
    {live && status.armed !== null ? (status.armed === 1 ? '已解锁' : '已锁定') : '锁定 —'}
  </span>
  <span>电池 <b>{live ? status.battery : '—'}</b></span>
  <span class:warning={live && status.fix !== null && status.fix < 3}>
    GPS <b>{live && status.fix !== null ? (status.fix >= 3 ? '已定位' : status.fix === 2 ? '2D' : '未定位') : '—'}</b>
    {#if live && status.sats !== null && status.sats >= 0 && status.sats < 255}
      · {status.sats} 星{/if}
  </span>
  <button
    type="button"
    class:warning={warnings.length > 0}
    aria-expanded={open}
    aria-controls="flight-warnings"
    onclick={() => (open = !open)}
  >
    告警 {warnings.length || ''}
  </button>
</div>
{#if open}
  <section id="flight-warnings" aria-label="飞控告警">
    <header>
      <b>最近飞控告警</b>
      <button type="button" onclick={() => (open = false)}>关闭</button>
    </header>
    {#each warnings as warning (warning.id)}
      <p><b style:color={severityColor(warning.severity)}>{severityName(warning.severity)}</b> {warning.text}</p>
    {:else}
      <p>暂无告警</p>
    {/each}
  </section>
{/if}

<style>
  .summary {
    display: flex;
    flex: none;
    align-items: center;
    gap: 5px;
    white-space: nowrap;
  }
  .summary span,
  button {
    padding: 3px 6px;
    border: 1px solid #25394b;
    border-radius: 5px;
    background: #101c27;
    color: #b6cadd;
    font: inherit;
  }
  .summary b {
    color: inherit;
    font-variant-numeric: tabular-nums;
  }
  .armed,
  .warning {
    color: #ffcb75 !important;
  }
  button {
    cursor: pointer;
  }
  section {
    position: fixed;
    z-index: 301;
    top: 38px;
    left: 50%;
    transform: translateX(-50%);
    width: min(390px, 85vw);
    max-height: 65vh;
    overflow: auto;
    padding: 8px;
    background: #0e1620;
    border: 1px solid #24303d;
    border-radius: 5px;
    box-shadow: 0 8px 24px #0008;
  }
  header {
    display: flex;
    justify-content: space-between;
    align-items: center;
  }
  p {
    margin: 0;
    padding: 6px 0;
    border-bottom: 1px solid #24303d;
    overflow-wrap: anywhere;
  }
</style>
