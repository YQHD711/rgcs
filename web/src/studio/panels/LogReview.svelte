<script lang="ts">
  import RateTracking from './RateTracking.svelte';
  import type { reviewTimeline } from '../reviewTimeline';

  let {
    source,
    availability,
    checks,
    points,
    duration,
    onLocate
  }: {
    source: string;
    availability?: Record<string, boolean>;
    checks: { id?: string; timeUs?: number; level: string; title: string; message: string }[];
    points: ReturnType<typeof reviewTimeline>;
    duration: number;
    onLocate?: (timeUs: number, label: string, checkId?: string) => void;
  } = $props();

  const metrics = [
    ['gps', 'GPS'],
    ['battery', '电池'],
    ['vibration', '振动'],
    ['ekf_innovation', 'EKF']
  ];
  const labels: Record<string, string> = {
    ok: '通过',
    warn: '警告',
    warning: '警告',
    error: '错误',
    info: '参考',
    missing: '缺数据',
    unchecked: '未检查'
  };
  const priority = ['error', 'warn', 'warning'];
  const alerts = $derived(
    checks
      .filter((c) => priority.includes(c.level))
      .sort((a, b) => priority.indexOf(a.level) - priority.indexOf(b.level))
  );
  let alertsOnly = $state(false);
  const visible = $derived(alertsOnly ? points.filter((e) => priority.includes(e.level)) : points);
  let selected = $state(0);
  const index = $derived(Math.min(selected, Math.max(0, visible.length - 1)));
  const current = $derived(visible[index]);
</script>

<section aria-label="飞行复盘">
  <header>
    <strong>飞行复盘 · {source}</strong>
    <span>{checks.length ? '检查 ' + checks.length + ' 项 · 异常 ' + alerts.length + ' 项' : '暂无检查结果'}</span>
    <label><input type="checkbox" bind:checked={alertsOnly} onchange={() => (selected = 0)} />仅警告和错误</label>
  </header>
  <div class="health">
    {#each metrics as [id, name] (id)}
      {@const check = checks.find((c) => c.id === id)}
      {@const level = !check
        ? 'unchecked'
        : availability?.[id] === false && check.level === 'info'
          ? 'missing'
          : check.level}
      <article>
        <header>
          <strong>{name}</strong>
          <span class={level}>{labels[level] ?? '参考'}</span>
          {#if check?.timeUs && onLocate}
            <button onclick={() => onLocate?.(check.timeUs!, check.message, id)} aria-label={'定位' + name + '样本'}>
              定位
            </button>
          {/if}
        </header>
        {check?.message ?? '本次分析未提供该项'}
      </article>
    {/each}
  </div>
  <RateTracking />
  {#if alerts.length}
    <details>
      <summary>{alerts[0].title} · {alerts[0].message}</summary>
      {#each alerts as c, i (i)}
        <div class={c.level}>{c.level === 'error' ? '错误' : '警告'} · {c.title} · {c.message}</div>
      {/each}
    </details>
  {/if}
  {#if current}
    <div class="track" aria-hidden="true">
      {#each visible as point, i (i)}
        <i
          class={point.level}
          class:active={index === i}
          style:left={Math.min(100, (point.seconds / (duration || 1)) * 100) + '%'}
        ></i>
      {/each}
    </div>
    <div class="nav">
      <button disabled={!index} onclick={() => (selected = index - 1)}>上一条</button>
      <select aria-label="复盘时间轴事件" value={index} onchange={(e) => (selected = Number(e.currentTarget.value))}>
        {#each visible as point, i (i)}
          <option value={i}>
            {i + 1}/{visible.length} · +{point.seconds.toFixed(2)} s · {point.level === 'mode'
              ? '模式 '
              : ''}{point.label}
          </option>
        {/each}
      </select>
      <button disabled={index >= visible.length - 1} onclick={() => (selected = index + 1)}>下一条</button>
      {#if onLocate}
        <button class="jump" onclick={() => onLocate?.(current.timeUs, current.label)}>定位地图与曲线</button>
      {/if}
    </div>
  {:else}
    <span>{alertsOnly ? '没有可定位的警告或错误' : '当前区间没有可定位事件'}</span>
  {/if}
</section>

<style>
  section {
    flex: none;
    border: 1px solid #274355;
    background: #0c1923;
    color: #bed1e1;
    border-radius: 6px;
    padding: 9px 12px;
    display: grid;
    gap: 7px;
    min-width: 0;
    font-size: 12px;
    overflow-wrap: anywhere;
  }
  header,
  .nav {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px 12px;
  }
  strong {
    color: #71d7ff;
  }
  label {
    margin-left: auto;
  }
  summary,
  .warn,
  .warning {
    color: #ffc265;
  }
  summary,
  button {
    cursor: pointer;
  }
  .health {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 15em), 1fr));
    gap: 6px;
  }
  article {
    background: #132533;
    border-radius: 4px;
    padding: 7px;
    line-height: 1.5;
  }
  article header {
    margin-bottom: 4px;
  }
  article button {
    margin-left: auto;
    padding: 1px 6px;
  }
  .ok {
    color: #55e1ad;
  }
  .missing,
  .unchecked {
    color: #a0b3c3;
  }
  .track {
    position: relative;
    margin: 0 3px;
    height: 14px;
    background: #213647;
  }
  i {
    position: absolute;
    height: 100%;
    width: 2px;
    background: currentColor;
    color: #80a6bd;
  }
  .mode {
    color: #62c6ff;
  }
  .error {
    color: #ff807b;
  }
  .active {
    outline: 2px solid white;
    z-index: 1;
  }
  button,
  select {
    background: #132837;
    border: 1px solid #365267;
    border-radius: 4px;
    padding: 5px;
    font: inherit;
    color: inherit;
  }
  select {
    flex: 1 1 12em;
    min-width: 0;
    max-width: 100%;
  }
  button:disabled {
    opacity: 0.45;
  }
  .jump {
    color: #55e1ad;
  }
</style>
