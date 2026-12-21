<script lang="ts">
  import { untrack } from 'svelte';
  import { requestMissionFollowTerrain, type FollowTerrainMode, type TerrainSample } from '../missionFeed';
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
  let error = $state('');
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
  let followNote = $state('');
  let followError = $state('');

  async function applyToRoute(): Promise<void> {
    if (!data || followBusy) return;
    const agl = Number(followAgl);
    const margin = Number(followMargin);
    if (!Number.isFinite(agl) || agl < 1 || agl > 500) {
      followError = '目标离地高度需在 1..500 m';
      return;
    }
    if (!Number.isFinite(margin) || margin < 0 || margin > 200) {
      followError = '安全余量需在 0..200 m';
      return;
    }
    followBusy = true;
    followError = '';
    followNote = '';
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
      followNote =
        '已重算 ' + r.changed + ' 条航点' + (r.missing ? '，' + r.missing + ' 条因缺高程未改' : '') + '。' + r.note;
    } catch (e) {
      followError = e instanceof Error ? e.message : '地形重算失败';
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
      error = '';
      highlight(-1);
      legIndex = -1;
    };
  });

  async function query(offline: boolean, body = queryBody) {
    request?.abort();
    const controller = new AbortController();
    request = controller;
    error = '';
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
        throw new Error(
          r.status === 404 || r.status === 405 ? '请更新 RGCS 后端以支持地形查询' : (await r.text()).slice(0, 120)
        );
      const result: Profile = await r.json();
      if (typeof result.cached !== 'number') throw new Error('请更新 RGCS 后端以支持离线地形查询');
      if (!controller.signal.aborted) data = result;
    } catch (e) {
      if (!controller.signal.aborted) error = e instanceof Error ? e.message : '高程查询失败';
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
    <b>地形剖面</b>
    {#if relative}
      <label>Home 海拔 <input type="number" placeholder={homeAlt?.toFixed(1) ?? '未知'} bind:value={manual} /> m</label>
    {/if}
    <button disabled={!ready || !!request} onclick={() => void query(true)}>读取本机高程</button>
    <button disabled={!ready || !!request} onclick={() => void query(false)}>联网补齐并缓存</button>
    {#if request}<span role="status">查询中…</span>{/if}
    <span>
      仅普通航点间直线 · 联网补齐将缺失采样坐标发送至 <a
        href="https://open-meteo.com/en/docs/elevation-api"
        target="_blank"
        rel="noreferrer"
      >
        Open-Meteo
      </a> · Copernicus DEM 90 m
    </span>
  </header>
  {#if !ready}<p>添加至少两个普通航点后可查看剖面。</p>{/if}
  {#if error}<strong>{error}</strong>{/if}
  {#if data}
    {#if data.legs?.length}
      <header>
        <label>
          查看航段
          <select bind:value={legIndex}>
            <option value={-1}>整条航线</option>
            {#each data.legs as item, i (item.from)}
              <option value={i}>#{item.from} → #{item.to}</option>
            {/each}
          </select>
        </label>
        {#if leg}
          <span>高程覆盖 {leg.covered}/{leg.end - leg.start + 1} 点</span>
          {#if leg.minimum !== null}
            <strong class:warn={leg.minimum <= 0}>本段采样最低离地 {leg.minimum.toFixed(1)} m</strong>
          {:else}
            <strong>本段高程或航线海拔不完整</strong>
          {/if}
        {/if}
      </header>
    {/if}
    <header role="status">
      <span>本机缓存 {data.cached + data.saved}/{data.samples.length} 点</span>
      {#if data.saved}<span>新增 {data.saved} 点</span>{/if}
      {#if data.ground.some((value) => value === null)}
        <strong>缺失 {data.ground.filter((value) => value === null).length} 点</strong>
      {/if}
      {#if data.warning}<strong>{data.warning}</strong>{/if}
    </header>
  {/if}
  {#if data}
    <header>
      <b>地形跟随</b>
      <label>
        离地 AGL
        <input type="number" min="1" max="500" bind:value={followAgl} />
        m
      </label>
      <label>
        余量
        <input type="number" min="0" max="200" bind:value={followMargin} />
        m
      </label>
      <label>
        模式
        <select bind:value={followMode}>
          <option value="baked">抬高海拔（通用）</option>
          <option value="terrain_frame">地形高度基准（飞控跟随）</option>
        </select>
      </label>
      <button disabled={!ready || followBusy || !!request} onclick={() => void applyToRoute()}>
        {followBusy ? '重算中…' : '应用到航线'}
      </button>
    </header>
    <header>
      <span>
        {followMode === 'baked'
          ? '按采样点地面高程抬高航点；只保证采样点处离地，段间凸起不保证'
          : '航点改成地形高度基准，飞控实时跟随地形；需飞控加载地形数据'}
      </span>
    </header>
    {#if followNote}<header role="status"><span>{followNote}</span></header>{/if}
    {#if followError}<header role="alert"><strong class="warn">{followError}</strong></header>{/if}
  {/if}
  {#if chart && data}
    <header>
      <b>航线</b><em>地形</em>
      <span>全长 {chart.length.toFixed(0)} m</span>
      {#if data.minimum !== null}
        <span class:warn={data.minimum <= 0}>采样最低离地 {data.minimum.toFixed(1)} m</span>
      {:else if relative && manual == null && homeAlt == null}
        <strong>请补充 Home 海拔后重新查询</strong>
      {:else}
        <strong>地形数据不完整</strong>
      {/if}
      {#if data.samples[active]}
        {@const p = data.samples[active]!}
        <span>
          距起点 {p.distance.toFixed(0)} m · 航线 {p.altitude?.toFixed(1) ?? '—'} m · 地形 {data.ground[
            active
          ]?.toFixed(1) ?? '—'} m
        </span>
      {/if}
      <span>不含障碍物，不能用于判定通行安全</span>
    </header>
    <div class="chart">
      <aside>{chart.hi} m<span>海拔</span>{chart.lo} m</aside>
      <svg
        role="img"
        aria-label="航线与地形海拔，横轴为沿线距离"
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
