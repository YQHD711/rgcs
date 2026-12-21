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
  let { filter = $bindable(), count, total }: { filter: EventFilter; count: number; total: number } = $props();
</script>

<div class="filters">
  <input type="search" aria-label="搜索日志事件" placeholder="搜索事件" bind:value={filter.query} />
  <select aria-label="事件严重程度" bind:value={filter.severity}>
    <option value="">全部级别</option>
    <option value="alerts">警告与错误</option>
    <option value="error">仅错误</option>
    <option value="warn">仅警告</option>
    <option value="info">仅信息</option>
  </select>
  <span role="status">{count} / {total} 条</span>
  {#if filter.query || filter.severity}
    <button type="button" onclick={() => (filter = { query: '', severity: '' })}>清除筛选</button>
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
