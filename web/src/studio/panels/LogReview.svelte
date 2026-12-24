<script lang="ts">
  import RateTracking from './RateTracking.svelte';
  import type { reviewTimeline } from '../reviewTimeline';
  import { t, type MessageKey } from '../../lib/i18n/lang.svelte';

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

  const metrics: [string, MessageKey][] = [
    ['gps', 'full.full-rest-b.logReview.metric.gps'],
    ['battery', 'full.full-rest-b.logReview.metric.battery'],
    ['vibration', 'full.full-rest-b.logReview.metric.vibration'],
    ['ekf_innovation', 'full.full-rest-b.logReview.metric.ekf']
  ];
  const labelKeys: Record<string, MessageKey> = {
    ok: 'full.full-rest-b.logReview.level.ok',
    warn: 'full.full-rest-b.logReview.level.warn',
    warning: 'full.full-rest-b.logReview.level.warn',
    error: 'full.full-rest-b.logReview.level.error',
    info: 'full.full-rest-b.logReview.level.info',
    missing: 'full.full-rest-b.logReview.level.missing',
    unchecked: 'full.full-rest-b.logReview.level.unchecked'
  };
  function levelText(level: string | undefined): string {
    return t(labelKeys[level ?? ''] ?? 'full.full-rest-b.logReview.level.info');
  }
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

<section aria-label={t('full.full-rest-b.logReview.aria')}>
  <header>
    <strong>{t('full.full-rest-b.logReview.title', { source })}</strong>
    <span>
      {checks.length
        ? t('full.full-rest-b.logReview.summary', { checks: checks.length, alerts: alerts.length })
        : t('full.full-rest-b.logReview.noChecks')}
    </span>
    <label>
      <input type="checkbox" bind:checked={alertsOnly} onchange={() => (selected = 0)} />{t(
        'full.full-rest-b.logReview.alertsOnly'
      )}
    </label>
  </header>
  <div class="health">
    {#each metrics as [id, nameKey] (id)}
      {@const check = checks.find((c) => c.id === id)}
      {@const level = !check
        ? 'unchecked'
        : availability?.[id] === false && check.level === 'info'
          ? 'missing'
          : check.level}
      <article>
        <header>
          <strong>{t(nameKey)}</strong>
          <span class={level}>{levelText(level)}</span>
          {#if check?.timeUs && onLocate}
            <button
              onclick={() => onLocate?.(check.timeUs!, check.message, id)}
              aria-label={t('full.full-rest-b.logReview.locateSample', { name: t(nameKey) })}
            >
              {t('full.full-rest-b.logReview.locate')}
            </button>
          {/if}
        </header>
        {check?.message ?? t('full.full-rest-b.logReview.notProvided')}
      </article>
    {/each}
  </div>
  <RateTracking />
  {#if alerts.length}
    <details>
      <summary>{alerts[0].title} · {alerts[0].message}</summary>
      {#each alerts as c, i (i)}
        <div class={c.level}>
          {c.level === 'error' ? t('full.full-rest-b.logReview.sevError') : t('full.full-rest-b.logReview.sevWarning')}
          · {c.title} · {c.message}
        </div>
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
      <button disabled={!index} onclick={() => (selected = index - 1)}>{t('full.full-rest-b.logReview.prev')}</button>
      <select
        aria-label={t('full.full-rest-b.logReview.timelineAria')}
        value={index}
        onchange={(e) => (selected = Number(e.currentTarget.value))}
      >
        {#each visible as point, i (i)}
          <option value={i}>
            {i + 1}/{visible.length} · +{point.seconds.toFixed(2)} s · {point.level === 'mode'
              ? t('full.full-rest-b.logReview.modePrefix')
              : ''}{point.label}
          </option>
        {/each}
      </select>
      <button disabled={index >= visible.length - 1} onclick={() => (selected = index + 1)}>
        {t('full.full-rest-b.logReview.next')}
      </button>
      {#if onLocate}
        <button class="jump" onclick={() => onLocate?.(current.timeUs, current.label)}>
          {t('full.full-rest-b.logReview.locateMap')}
        </button>
      {/if}
    </div>
  {:else}
    <span>{alertsOnly ? t('full.full-rest-b.logReview.noAlerts') : t('full.full-rest-b.logReview.noEvents')}</span>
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
