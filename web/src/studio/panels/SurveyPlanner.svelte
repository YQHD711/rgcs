<script lang="ts">
  import { onMount } from 'svelte';
  import type { PlanEditor } from '../../render/map';
  import { missionState, type MissionItem } from '../missionFeed';
  import { PointHistory } from '../planning';
  import { t, type MessageKey } from '../../lib/i18n/lang.svelte';

  /** 错误提示：存 key（或后端原始错误），切换语言时重新渲染 */
  type Note = { key: MessageKey } | { raw: string };

  let {
    editor = $bindable(),
    close,
    apply,
    transferring
  }: {
    editor: PlanEditor | undefined;
    close: () => void;
    transferring: boolean;
    apply: (items: MissionItem[]) => void;
  } = $props();

  type Preview = {
    items: MissionItem[];
    area: number;
    distance: number;
    spacing: number;
    interval: number;
    passes: number;
    photos: number;
  };
  type Vertex = { lat: number; lon: number };
  const history = new PointHistory<Vertex>();
  const params = $state({
    altitude: 50,
    angle: 0,
    focal_mm: 8.8,
    sensor_width_mm: 13.2,
    sensor_height_mm: 8.8,
    front_overlap: 75,
    side_overlap: 70,
    trigger: false
  });
  const fields = [
    ['altitude', 'full.full-rest-b.survey.field.altitude', 'm'],
    ['angle', 'full.full-rest-b.survey.field.angle', '°'],
    ['focal_mm', 'full.full-rest-b.survey.field.focal', 'mm'],
    ['sensor_width_mm', 'full.full-rest-b.survey.field.sensorWidth', 'mm'],
    ['sensor_height_mm', 'full.full-rest-b.survey.field.sensorHeight', 'mm'],
    ['front_overlap', 'full.full-rest-b.survey.field.frontOverlap', '%'],
    ['side_overlap', 'full.full-rest-b.survey.field.sideOverlap', '%']
  ] as const;
  let points = $state.raw<Vertex[]>([]);
  let result = $state.raw<Preview>();
  let error = $state<Note | null>(null);
  function errorText(e: Note | null): string {
    if (e === null) return '';
    return 'key' in e ? t(e.key) : e.raw;
  }
  let busy = $state(false);
  const path = $derived(result?.items.filter((it) => it.command === 16) ?? []);

  function change(next: Vertex[], save = true) {
    if (save) history.save(points);
    points = next;
  }

  onMount(() => {
    editor = {
      kind: 'survey',
      get points() {
        return points;
      },
      get preview() {
        return path;
      },
      get dirty() {
        return points.length > 0;
      },
      busy: false,
      add(lat, lon) {
        change([...points, { lat, lon }]);
      },
      move(i, lat, lon, first) {
        change(
          points.map((p, index) => (i === index ? { lat, lon } : p)),
          first
        );
      },
      remove(i) {
        change(points.filter((_, index) => i !== index));
      },
      undo(redo) {
        const next = history.step(points, redo);
        if (next) change(next, false);
      }
    };
  });

  $effect(() => {
    const body = JSON.stringify({ ...params, polygon: points.map((p) => [p.lat, p.lon]) });
    result = undefined;
    busy = false;
    error = null;
    if (points.length < 3) return;
    if (fields.some(([key]) => !Number.isFinite(params[key]))) {
      error = { key: 'full.full-rest-b.survey.errFillAll' };
      return;
    }
    const controller = new AbortController();
    busy = true;
    const timer = setTimeout(async () => {
      try {
        const response = await fetch('/mission/survey', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body,
          signal: controller.signal
        });
        if (!response.ok)
          throw new Error(
            response.status === 400 ? await response.text() : t('full.full-rest-b.survey.errServiceUnavailable')
          );
        const preview: Preview = await response.json();
        if (!controller.signal.aborted) result = preview;
      } catch (e) {
        if (!controller.signal.aborted)
          error =
            e instanceof Error && e.message !== ''
              ? { raw: e.message }
              : { key: 'full.full-rest-b.survey.errGenerate' };
      } finally {
        if (!controller.signal.aborted) busy = false;
      }
    }, 200);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  });

  function usePreview() {
    if (!result || transferring) return;
    if (missionState.local.length && !window.confirm(t('full.full-rest-b.survey.confirmReplace'))) return;
    apply(result.items);
  }
</script>

<section aria-label={t('full.full-rest-b.survey.aria')}>
  <header>
    <b>{t('full.full-rest-b.survey.title')}</b><button onclick={close}>{t('full.full-rest-b.survey.cancel')}</button>
  </header>
  <div class="content">
    <p>{t('full.full-rest-b.survey.drawHint')}</p>
    {#each fields as [key, name, unit] (key)}
      <label>{t(name)}<input type="number" step="any" bind:value={params[key]} /><span>{unit}</span></label>
    {/each}
    <label class="trigger">
      <input type="checkbox" bind:checked={params.trigger} />{t('full.full-rest-b.survey.trigger')}
    </label>
    {#if params.trigger}<p>{t('full.full-rest-b.survey.triggerHint')}</p>{/if}
    {#if error}
      <p class="warn" role="alert">{errorText(error)}</p>
    {:else if result}
      <div class="summary">
        <b>{(result.area / 10000).toFixed(2)} ha</b><b>
          {t('full.full-rest-b.survey.scanLines', { passes: result.passes })}
        </b>
        <span>{t('full.full-rest-b.survey.lineSpacing', { spacing: result.spacing.toFixed(1) })}</span><span>
          {t('full.full-rest-b.survey.photoInterval', { interval: result.interval.toFixed(1) })}
        </span>
        <span>{t('full.full-rest-b.survey.estPhotos', { photos: result.photos })}</span><span>
          {t('full.full-rest-b.survey.missionItems', { count: result.items.length })}
        </span>
        <span>{t('full.full-rest-b.survey.range', { distance: (result.distance / 1000).toFixed(2) })}</span><span>
          {params.trigger ? t('full.full-rest-b.survey.autoTrigger') : t('full.full-rest-b.survey.noTrigger')}
        </span>
      </div>
    {:else if busy}
      <p>{t('full.full-rest-b.survey.calculating')}</p>
    {/if}
    <p>{t('full.full-rest-b.survey.estimateNote')}</p>
    <p class="warn">{t('full.full-rest-b.survey.warn')}</p>
  </div>
  <footer>
    <button disabled={!points.length} onclick={() => change([])}>{t('full.full-rest-b.survey.redraw')}</button>
    <button class="apply" disabled={!result || busy || transferring} onclick={usePreview}>
      {transferring ? t('full.full-rest-b.survey.transferring') : t('full.full-rest-b.survey.apply')}
    </button>
  </footer>
</section>

<style>
  section {
    width: 17rem;
    min-height: 0;
    background: #0c151e;
    display: flex;
    flex-direction: column;
    border-right: 1px solid #253b4b;
    font-size: 12px;
    color: #b7cddd;
  }
  header,
  footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 8px 10px;
    background: #102130;
    gap: 8px;
  }
  header b {
    color: #82caff;
    font-size: 14px;
  }
  .content {
    overflow: auto;
    flex: 1;
    padding: 0 10px;
  }
  button,
  input {
    color: #d7ecfb;
    font: inherit;
    background: #102433;
    border: 1px solid #28465c;
    border-radius: 5px;
    padding: 5px 7px;
  }
  button {
    cursor: pointer;
  }
  button:disabled {
    opacity: 0.48;
    cursor: default;
  }
  .apply {
    flex: 1;
    background: #38ce91;
    color: #072217;
    font-weight: bold;
  }
  p {
    line-height: 1.55;
    margin: 8px 0;
  }
  label {
    display: grid;
    align-items: center;
    grid-template-columns: 1fr 38% 24px;
    gap: 5px;
    padding: 3px 0;
  }
  input {
    min-width: 0;
    font-variant-numeric: tabular-nums;
  }
  .trigger {
    display: flex;
    gap: 6px;
    padding: 7px 0;
  }
  .summary {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 6px;
    background: #112e30;
    color: #79e1c2;
    padding: 8px;
    border-radius: 6px;
  }
  .warn {
    color: #efbe79;
  }
  @container (max-width: 860px) {
    section {
      width: auto;
      max-height: 38%;
    }
    .content {
      display: grid;
      grid-template-columns: 1fr 1fr;
      column-gap: 12px;
    }
    .content > p,
    .summary {
      grid-column: 1/-1;
    }
  }
</style>
