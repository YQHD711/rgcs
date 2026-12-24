<script lang="ts">
  import { untrack } from 'svelte';
  import { requestMissionFollowTerrain, type FollowTerrainMode, type TerrainSample } from '../missionFeed';
  import { t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';

  /** 界面提示：存 key(+params) 以便切换语言后重新渲染；后端原文放进 raw。 */
  type UiText = { key: MessageKey; params?: Record<string, string | number> } | { raw: string };
  function uiText(x: UiText | null): string {
    if (x === null) return '';
    return 'key' in x ? t(x.key, x.params) : x.raw;
  }
  class MessageError extends Error {
    ui: UiText;
    constructor(ui: UiText) {
      super('key' in ui ? ui.key : ui.raw);
      this.ui = ui;
    }
  }
  type Point = { lat: number; lon: number };
  type Sample = Point & { distance: number; altitude: number | null; waypoint: number | null };
  type Leg = { from: number; to: number; start: number; end: number; covered: number; minimum: number | null };
  type Profile = {
    samples: Sample[];
    ground: (number | null)[];
    minimum: number | null;
    cached: number;
    saved: number;
    warning: string | null;
    legs?: Leg[];
  };
  let {
    items,
    homeAlt,
    mark,
    markLeg
  }: {
    items: (Point & { frame: number; command: number; alt: number })[];
    homeAlt?: number | undefined;
    mark: (point: Point | null) => void;
    markLeg: (points: readonly Point[]) => void;
  } = $props();

  let manual = $state<number>();
  let data = $state.raw<Profile>();
  let error = $state<UiText | null>(null);
  let active = $state(-1);
  let legIndex = $state(-1);
  const leg = $derived(data?.legs?.[legIndex]);
  $effect(() => {
    markLeg(leg && data ? data.samples.slice(leg.start, leg.end + 1) : []);
    return () => markLeg([]);
  });
  let request = $state<AbortController>();

  // ---- 地形跟随重算：把剖面里的地面高程应用到航线高度 ----
  let followAgl = $state('30');
  let followMargin = $state('5');
  let followMode = $state<FollowTerrainMode>('baked');
  let followBusy = $state(false);
  let followNote = $state<UiText | null>(null);
  let followError = $state<UiText | null>(null);

  async function applyToRoute(): Promise<void> {
    if (!data || followBusy) return;
    const agl = Number(followAgl);
    const margin = Number(followMargin);
    if (!Number.isFinite(agl) || agl < 1 || agl > 500) {
      followError = { key: 'full.full-rest-a.terrain.follow.errAgl' };
      return;
    }
    if (!Number.isFinite(margin) || margin < 0 || margin > 200) {
      followError = { key: 'full.full-rest-a.terrain.follow.errMargin' };
      return;
    }
    followBusy = true;
    followError = null;
    followNote = null;
    try {
      const samples: TerrainSample[] = data.samples.map((s) => ({
        lat: s.lat,
        lon: s.lon,
        distance: s.distance,
        altitude: s.altitude,
        waypoint: s.waypoint
      }));
      const r = await requestMissionFollowTerrain({
        samples,
        ground: data.ground,
        homeAlt: homeAlt ?? (manual !== undefined ? Number(manual) : null),
        agl,
        margin,
        mode: followMode
      });
      followNote = {
        key: r.missing ? 'full.full-rest-a.terrain.follow.doneMissing' : 'full.full-rest-a.terrain.follow.done',
        params: r.missing
          ? { changed: r.changed, missing: r.missing, note: r.note }
          : { changed: r.changed, note: r.note }
      };
    } catch (e) {
      followError =
        e instanceof MessageError
          ? e.ui
          : e instanceof Error && e.message !== ''
            ? { raw: e.message }
            : { key: 'full.full-rest-a.terrain.follow.failed' };
    } finally {
      followBusy = false;
    }
  }

  const relative = $derived(items.some((p) => p.command === 16 && (p.frame === 3 || p.frame === 6)));
  const ready = $derived(items.filter((item) => item.command === 16).length >= 2);
  const queryBody = $derived(
    JSON.stringify({
      items: items.map(({ lat, lon, command, frame, alt }) => ({ lat, lon, command, frame, alt })),
      home: relative ? (manual ?? homeAlt) : undefined
    })
  );
  $effect(() => {
    const body = queryBody;
    if (ready) untrack(() => void query(true, body));
    return () => {
      request?.abort();
      request = undefined;
      data = undefined;
      error = null;
      highlight(-1);
      legIndex = -1;
    };
  });

  async function query(offline: boolean, body = queryBody) {
    request?.abort();
    const controller = new AbortController();
    request = controller;
    error = null;
    data = undefined;
    highlight(-1);
    try {
      const r = await fetch(offline ? '/tiles/profile/cached' : '/tiles/profile', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body,
        signal: controller.signal
      });
      if (!r.ok)
        throw new MessageError(
          r.status === 404 || r.status === 405
            ? { key: 'full.full-rest-a.terrain.err.updateBackend' }
            : { raw: (await r.text()).slice(0, 120) }
        );
      const result: Profile = await r.json();
      if (typeof result.cached !== 'number')
        throw new MessageError({ key: 'full.full-rest-a.terrain.err.updateOffline' });
      if (!controller.signal.aborted) data = result;
    } catch (e) {
      if (!controller.signal.aborted)
        error =
          e instanceof MessageError
            ? e.ui
            : e instanceof Error && e.message !== ''
              ? { raw: e.message }
              : { key: 'full.full-rest-a.terrain.err.queryFailed' };
    } finally {
      if (request === controller) request = undefined;
    }
  }

  const chart = $derived.by(() => {
    if (!data) return null;
    const heights = [...data.ground, ...data.samples.map((p) => p.altitude)].filter((v) => v !== null);
    if (!heights.length) return null;
    const lo = Math.floor(Math.min(...heights)) - 2;
    const hi = Math.ceil(Math.max(...heights)) + 2;
    const length = data.samples.at(-1)?.distance ?? 0;
    if (!(length > 0)) return null;
    const x = data.samples.map((p) => (1000 * p.distance) / length);
    function line(values: (number | null)[]) {
      return values
        .map((v, i) =>
          v === null ? '' : (values[i - 1] == null ? 'M' : 'L') + x[i] + ',' + (5 + (90 * (hi - v)) / (hi - lo))
        )
        .join(' ');
    }
    return { x, lo, hi, length, ground: line(data.ground), route: line(data.samples.map((p) => p.altitude)) };
  });

  function highlight(index: number) {
    active = index;
    mark(data?.samples[index] ?? null);
  }

  function hover(e: PointerEvent & { currentTarget: SVGSVGElement }) {
    if (!chart) return;
    const rect = e.currentTarget.getBoundingClientRect();
    const x = (1000 * (e.clientX - rect.left)) / rect.width;
    highlight(chart.x.reduce((best, v, i, xs) => (Math.abs(v - x) < Math.abs(xs[best]! - x) ? i : best), 0));
  }
</script>

<section>
  <header>
    <b>{t('full.full-rest-a.terrain.title')}</b>
    {#if relative}
      <label>
        {t('full.full-rest-a.terrain.homeAlt')}
        <input
          type="number"
          placeholder={homeAlt?.toFixed(1) ?? t('full.full-rest-a.terrain.unknown')}
          bind:value={manual}
        /> m
      </label>
    {/if}
    <button disabled={!ready || !!request} onclick={() => void query(true)}>
      {t('full.full-rest-a.terrain.queryLocal')}
    </button>
    <button disabled={!ready || !!request} onclick={() => void query(false)}>
      {t('full.full-rest-a.terrain.queryOnline')}
    </button>
    {#if request}<span role="status">{t('full.full-rest-a.terrain.querying')}</span>{/if}
    <span>
      {t('full.full-rest-a.terrain.source')}<a
        href="https://open-meteo.com/en/docs/elevation-api"
        target="_blank"
        rel="noreferrer"
      >
        Open-Meteo
      </a>{t('full.full-rest-a.terrain.sourceTail')}
    </span>
  </header>
  {#if !ready}<p>{t('full.full-rest-a.terrain.needTwo')}</p>{/if}
  {#if error}<strong>{uiText(error)}</strong>{/if}
  {#if data}
    {#if data.legs?.length}
      <header>
        <label>
          {t('full.full-rest-a.terrain.legs.label')}
          <select bind:value={legIndex}>
            <option value={-1}>{t('full.full-rest-a.terrain.legs.all')}</option>
            {#each data.legs as item, i (item.from)}
              <option value={i}>#{item.from} → #{item.to}</option>
            {/each}
          </select>
        </label>
        {#if leg}
          <span>
            {t('full.full-rest-a.terrain.legs.covered', {
              covered: leg.covered,
              n: leg.end - leg.start + 1
            })}
          </span>
          {#if leg.minimum !== null}
            <strong class:warn={leg.minimum <= 0}>
              {t('full.full-rest-a.terrain.legs.min', { v: leg.minimum.toFixed(1) })}
            </strong>
          {:else}
            <strong>{t('full.full-rest-a.terrain.legs.incomplete')}</strong>
          {/if}
        {/if}
      </header>
    {/if}
    <header role="status">
      <span>
        {t('full.full-rest-a.terrain.cache.covered', {
          cached: data.cached + data.saved,
          n: data.samples.length
        })}
      </span>
      {#if data.saved}<span>{t('full.full-rest-a.terrain.cache.added', { n: data.saved })}</span>{/if}
      {#if data.ground.some((value) => value === null)}
        <strong>
          {t('full.full-rest-a.terrain.cache.missing', {
            n: data.ground.filter((value) => value === null).length
          })}
        </strong>
      {/if}
      {#if data.warning}<strong>{data.warning}</strong>{/if}
    </header>
  {/if}
  {#if data}
    <header>
      <b>{t('full.full-rest-a.terrain.follow.title')}</b>
      <label>
        {t('full.full-rest-a.terrain.follow.agl')}
        <input type="number" min="1" max="500" bind:value={followAgl} />
        m
      </label>
      <label>
        {t('full.full-rest-a.terrain.follow.margin')}
        <input type="number" min="0" max="200" bind:value={followMargin} />
        m
      </label>
      <label>
        {t('full.full-rest-a.terrain.follow.mode')}
        <select bind:value={followMode}>
          <option value="baked">{t('full.full-rest-a.terrain.follow.modeBaked')}</option>
          <option value="terrain_frame">{t('full.full-rest-a.terrain.follow.modeTerrain')}</option>
        </select>
      </label>
      <button disabled={!ready || followBusy || !!request} onclick={() => void applyToRoute()}>
        {followBusy ? t('full.full-rest-a.terrain.follow.recalculating') : t('full.full-rest-a.terrain.follow.apply')}
      </button>
    </header>
    <header>
      <span>
        {followMode === 'baked'
          ? t('full.full-rest-a.terrain.follow.bakedHint')
          : t('full.full-rest-a.terrain.follow.frameHint')}
      </span>
    </header>
    {#if followNote}<header role="status"><span>{uiText(followNote)}</span></header>{/if}
    {#if followError}<header role="alert"><strong class="warn">{uiText(followError)}</strong></header>{/if}
  {/if}
  {#if chart && data}
    <header>
      <b>{t('full.full-rest-a.terrain.chart.route')}</b><em>{t('full.full-rest-a.terrain.chart.terrain')}</em>
      <span>{t('full.full-rest-a.terrain.chart.length', { n: chart.length.toFixed(0) })}</span>
      {#if data.minimum !== null}
        <span class:warn={data.minimum <= 0}>
          {t('full.full-rest-a.terrain.chart.min', { v: data.minimum.toFixed(1) })}
        </span>
      {:else if relative && manual == null && homeAlt == null}
        <strong>{t('full.full-rest-a.terrain.chart.needHome')}</strong>
      {:else}
        <strong>{t('full.full-rest-a.terrain.chart.incomplete')}</strong>
      {/if}
      {#if data.samples[active]}
        {@const p = data.samples[active]!}
        <span>
          {t('full.full-rest-a.terrain.chart.point', {
            d: p.distance.toFixed(0),
            a: p.altitude?.toFixed(1) ?? '—',
            g: data.ground[active]?.toFixed(1) ?? '—'
          })}
        </span>
      {/if}
      <span>{t('full.full-rest-a.terrain.chart.disclaimer')}</span>
    </header>
    <div class="chart">
      <aside>{chart.hi} m<span>{t('full.full-rest-a.terrain.chart.altitude')}</span>{chart.lo} m</aside>
      <svg
        role="img"
        aria-label={t('full.full-rest-a.terrain.chart.aria')}
        viewBox="0 0 1000 100"
        preserveAspectRatio="none"
        onpointermove={hover}
        onpointerleave={() => highlight(-1)}
      >
        <path d="M0 5H1000 M0 50H1000 M0 95H1000" stroke="#294053" />
        {#if leg}
          <rect
            x={chart.x[leg.start]}
            width={chart.x[leg.end]! - chart.x[leg.start]!}
            y="0"
            height="100"
            fill="#58efff26"
          />
        {/if}
        <path d={chart.ground} stroke="#f4bb68" />
        <path d={chart.route} stroke="#52dfc4" />
        {#if active >= 0}<path d={'M' + chart.x[active] + ' 0v100'} stroke="#99ecff" />{/if}
      </svg>
    </div>
  {/if}
</section>

<style>
  section {
    flex: none;
    max-height: 40%;
    overflow: auto;
    background: #0b151f;
    border-top: 1px solid #304557;
    padding: 6px 12px;
    color: #a2bacc;
    font-size: 0.82rem;
  }
  header,
  div {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 14px;
  }
  header + header {
    margin-top: 5px;
  }
  button,
  input,
  select {
    color: #d1e6f5;
    background: #152635;
    border: 1px solid #345166;
    border-radius: 5px;
    padding: 4px 8px;
  }
  input {
    width: 6rem;
  }
  button {
    cursor: pointer;
  }
  button:hover,
  a,
  b {
    color: #52dfc4;
  }
  .chart {
    flex-wrap: nowrap;
  }
  em,
  strong {
    color: #f4bb68;
    font-style: normal;
  }
  .warn {
    color: #ff8879;
  }
  aside {
    display: grid;
    text-align: right;
    gap: 1rem;
  }
  svg {
    flex: 1;
    min-width: 0;
    height: 96px;
    display: block;
    fill: none;
    cursor: crosshair;
  }
  path {
    vector-effect: non-scaling-stroke;
    stroke-width: 2;
  }
</style>
