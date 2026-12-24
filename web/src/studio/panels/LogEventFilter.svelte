<script module lang="ts">
  export type EventFilter = { query: string; severity: string };

  export function matchesLogEvent(level: string, message: string, filter: EventFilter): boolean {
    const severity = level === 'warning' ? 'warn' : level;
    const matchesSeverity =
      filter.severity === '' ||
      (filter.severity === 'alerts' ? severity === 'warn' || severity === 'error' : severity === filter.severity);
    return matchesSeverity && message.toLowerCase().includes(filter.query.trim().toLowerCase());
  }
</script>

<script lang="ts">
  import { t } from '../../lib/i18n/lang.svelte';
  let { filter = $bindable(), count, total }: { filter: EventFilter; count: number; total: number } = $props();
</script>

<div class="filters">
  <input
    type="search"
    aria-label={t('full.full-rest-b.logFilter.searchAria')}
    placeholder={t('full.full-rest-b.logFilter.searchPlaceholder')}
    bind:value={filter.query}
  />
  <select aria-label={t('full.full-rest-b.logFilter.severityAria')} bind:value={filter.severity}>
    <option value="">{t('full.full-rest-b.logFilter.allLevels')}</option>
    <option value="alerts">{t('full.full-rest-b.logFilter.alerts')}</option>
    <option value="error">{t('full.full-rest-b.logFilter.errorsOnly')}</option>
    <option value="warn">{t('full.full-rest-b.logFilter.warningsOnly')}</option>
    <option value="info">{t('full.full-rest-b.logFilter.infoOnly')}</option>
  </select>
  <span role="status">{t('full.full-rest-b.logFilter.count', { count, total })}</span>
  {#if filter.query || filter.severity}
    <button type="button" onclick={() => (filter = { query: '', severity: '' })}>
      {t('full.full-rest-b.logFilter.clear')}
    </button>
  {/if}
</div>

<style>
  .filters {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 8px;
    padding: 4px 0;
    color: #a2bacc;
  }
  input,
  select,
  button {
    padding: 4px 6px;
    font: inherit;
    color: #cfe3f5;
    background: #101c27;
    border: 1px solid #304557;
    border-radius: 4px;
  }
  input {
    width: 12em;
    max-width: 100%;
  }
  button {
    cursor: pointer;
  }
</style>
