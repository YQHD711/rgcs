<script lang="ts">
  import { onDestroy } from 'svelte';
  import type { MapHandle } from '../../render/map';
  import { t, currentLocale, type MessageKey } from '../../lib/i18n/lang.svelte';
  import { providerName } from '../../lib/providers';

  /** 提示：存 key + 参数，切换语言时重新渲染 */
  type Note = { key: MessageKey; params?: Record<string, string | number> };

  let { map, close }: { map: MapHandle; close: () => void } = $props();
  const provider = $derived(map.provider);
  const limit = 512;
  type Point = { x: number; y: number };
  type Bounds = NonNullable<ReturnType<NonNullable<MapHandle['tileBounds']>>>;
  type Tile = { z: number; url: string };
  type Level = { z: number; total: number; cached: number; checked: number };

  let start = $state<Point | null>(null);
  let end = $state<Point | null>(null);
  let selecting = $state(false);
  let bounds = $state<Bounds | null>(null);
  let minZoom = $state<number | undefined>();
  let maxZoom = $state<number | undefined>();
  let levels = $state<Level[]>([]);
  let note = $state<Note | null>(null);
  let busy = $state(false);
  let controller: AbortController | null = null;
  const tiles = $derived(
    makeTiles(bounds, minZoom, maxZoom, provider.id, provider.maxZoom, !!provider.overlayTemplate)
  );

  function makeTiles(
    area: Bounds | null,
    first: number | undefined,
    last: number | undefined,
    source: string,
    max: number,
    overlay: boolean
  ): Tile[] | null {
    if (
      !area ||
      first === undefined ||
      last === undefined ||
      !Number.isInteger(first) ||
      !Number.isInteger(last) ||
      first < 0 ||
      last > max ||
      first > last
    )
      return [];
    const result: Tile[] = [];
    for (let z = first; z <= last; z++) {
      const size = 2 ** z;
      const [left, top, right, bottom] = area;
      const x0 = Math.max(0, Math.floor(left * size));
      const x1 = Math.min(size - 1, Math.ceil(right * size) - 1);
      const y0 = Math.max(0, Math.floor(top * size));
      const y1 = Math.min(size - 1, Math.ceil(bottom * size) - 1);
      const count = Math.max(0, x1 - x0 + 1) * Math.max(0, y1 - y0 + 1) * (overlay ? 2 : 1);
      if (result.length + count > limit) return null;
      for (let x = x0; x <= x1; x++) {
        for (let y = y0; y <= y1; y++) {
          const url = '/tiles/offline/' + encodeURIComponent(source) + '/' + z + '/' + x + '/' + y;
          result.push({ z, url: url + '?ov=0' });
          if (overlay) result.push({ z, url: url + '?ov=1' });
        }
      }
    }
    return result;
  }

  function point(event: PointerEvent): Point {
    const target = event.currentTarget as HTMLElement;
    const rect = target.getBoundingClientRect();
    return {
      x: Math.max(0, Math.min(target.clientWidth, ((event.clientX - rect.left) * target.clientWidth) / rect.width)),
      y: Math.max(0, Math.min(target.clientHeight, ((event.clientY - rect.top) * target.clientHeight) / rect.height))
    };
  }

  function begin(event: PointerEvent) {
    if (event.button !== 0 || start) return;
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    start = end = point(event);
  }

  function finish(event: PointerEvent) {
    if (!start) return;
    const last = point(event);
    if (Math.abs(last.x - start.x) >= 8 && Math.abs(last.y - start.y) >= 8) {
      bounds = map.tileBounds?.(start.x, start.y, last.x, last.y) ?? null;
      const zoom = Math.min(provider.maxZoom, Math.max(0, Math.floor(map.zoom)));
      minZoom ??= Math.max(0, zoom - 2);
      maxZoom ??= zoom;
      levels = [];
      note = null;
      selecting = false;
    }
    start = end = null;
  }

  async function run(download: boolean) {
    if (!tiles?.length || busy) return;
    const queue = [...tiles];
    const job = new AbortController();
    controller = job;
    busy = true;
    note = null;
    levels = [];
    const options = { cache: 'no-store' as const, signal: job.signal };
    try {
      const access = await fetch(queue[0]!.url + (download ? '&download=1&check=1' : ''), options);
      if (access.headers.get('x-rgcs-offline-tiles') !== '1') {
        note = { key: 'full.full-rest-b.offmap.needNewBackend' };
      } else if (access.status !== 204 && access.status !== 404) {
        note =
          access.status === 403
            ? { key: 'full.full-rest-b.offmap.batchDisabled' }
            : { key: 'full.full-rest-b.offmap.tileServiceDown' };
      }
    } catch {
      note = {
        key: job.signal.aborted ? 'full.full-rest-b.offmap.stopped' : 'full.full-rest-b.offmap.tileServiceDown'
      };
    }
    if (note) {
      busy = false;
      controller = null;
      return;
    }
    for (const { z } of queue) {
      const level = levels.find((row) => row.z === z);
      if (level) level.total++;
      else levels.push({ z, total: 1, cached: 0, checked: 0 });
    }
    let errors = 0;
    async function worker() {
      while (queue.length && !job.signal.aborted) {
        const { z, url } = queue.shift()!;
        const level = levels.find((row) => row.z === z)!;
        try {
          let result = await fetch(url, options);
          if (download && result.status === 404) {
            const image = await fetch(url + '&download=1', options);
            await image.body?.cancel();
            result = image.ok ? await fetch(url, options) : image;
          }
          if (result.status === 204) level.cached++;
          else if (result.status !== 404) errors++;
        } catch {
          if (!job.signal.aborted) errors++;
        }
        if (!job.signal.aborted) level.checked++;
      }
    }
    await Promise.all(Array.from({ length: 3 }, worker));
    busy = false;
    controller = null;
    note = job.signal.aborted
      ? { key: 'full.full-rest-b.offmap.stoppedCanContinue' }
      : errors > 0
        ? { key: 'full.full-rest-b.offmap.failedRequests', params: { count: errors } }
        : { key: 'full.full-rest-b.offmap.checkComplete' };
  }

  onDestroy(() => controller?.abort());
</script>

{#if selecting}
  <div
    class="select-area"
    role="presentation"
    onpointerdown={begin}
    onpointermove={(event) => {
      if (start) end = point(event);
    }}
    onpointerup={finish}
    onpointercancel={() => {
      start = end = null;
    }}
  >
    {#if start && end}
      <div
        class="box"
        style:left={Math.min(start.x, end.x) + 'px'}
        style:top={Math.min(start.y, end.y) + 'px'}
        style:width={Math.abs(start.x - end.x) + 'px'}
        style:height={Math.abs(start.y - end.y) + 'px'}
      ></div>
    {/if}
  </div>
{/if}

<section aria-label={t('full.full-rest-b.offmap.aria')}>
  <header>
    <b>{t('full.full-rest-b.offmap.title')}</b><button onclick={close}>{t('full.full-rest-b.offmap.close')}</button>
  </header>
  {#if selecting}
    <p>{t('full.full-rest-b.offmap.dragHint')}</p>
    <button onclick={() => (selecting = false)}>{t('full.full-rest-b.offmap.cancelSelection')}</button>
  {:else}
    <p>
      {providerName(provider, currentLocale())} · {bounds
        ? t('full.full-rest-b.offmap.areaSelected')
        : t('full.full-rest-b.offmap.panZoomHint')}
    </p>
    <button
      disabled={busy}
      onclick={() => {
        map.setFollow(false);
        selecting = true;
      }}
    >
      {t('full.full-rest-b.offmap.selectArea')}
    </button>
    {#if bounds}
      <fieldset
        disabled={busy}
        oninput={() => {
          levels = [];
          note = null;
        }}
      >
        <label>
          {t('full.full-rest-b.offmap.minZoom')}
          <input type="number" min="0" max={provider.maxZoom} bind:value={minZoom} />
        </label>
        <label>
          {t('full.full-rest-b.offmap.maxZoom')}
          <input type="number" min="0" max={provider.maxZoom} bind:value={maxZoom} />
        </label>
      </fieldset>
      <p>
        {tiles === null
          ? t('full.full-rest-b.offmap.tooManyTiles', { limit })
          : tiles.length
            ? t('full.full-rest-b.offmap.tileCount', { count: tiles.length })
            : t('full.full-rest-b.offmap.invalidZoom')}
      </p>
      <button disabled={busy || !tiles?.length} onclick={() => void run(false)}>
        {t('full.full-rest-b.offmap.checkCoverage')}
      </button>
      <button disabled={busy || !tiles?.length} onclick={() => void run(true)}>
        {t('full.full-rest-b.offmap.downloadMissing')}
      </button>
      {#if busy}<button onclick={() => controller?.abort()}>{t('full.full-rest-b.offmap.stop')}</button>{/if}
      {#each levels as level (level.z)}
        <p>
          {t('full.full-rest-b.offmap.level', {
            z: level.z,
            cached: level.cached,
            total: level.total,
            checked: level.checked
          })}{#if level.checked > level.cached}{t('full.full-rest-b.offmap.unconfirmed', {
              count: level.checked - level.cached
            })}{/if}
        </p>
      {/each}
      {#if note}<p role="status">{t(note.key, note.params)}</p>{/if}
    {/if}
  {/if}
</section>

<style>
  .select-area {
    position: absolute;
    inset: 0;
    z-index: 20;
    cursor: crosshair;
    touch-action: none;
  }
  .box {
    position: absolute;
    box-sizing: border-box;
    border: 2px solid #65dfbd;
    background: #65dfbd30;
    pointer-events: none;
  }
  section {
    position: absolute;
    z-index: 21;
    top: 8px;
    right: 8px;
    width: min(320px, 42%);
    max-height: calc(100% - 16px);
    overflow: auto;
    box-sizing: border-box;
    padding: 8px;
    background: #101923;
    color: #b6cadd;
    border: 1px solid #25394b;
    border-radius: 6px;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  p {
    margin: 6px 0;
  }
  fieldset {
    display: flex;
    gap: 8px;
    border: 0;
    padding: 6px 0 0;
    margin: 0;
  }
  button,
  input {
    background: #182634;
    color: inherit;
    border: 1px solid #31495d;
    border-radius: 4px;
    padding: 4px;
  }
  input {
    width: 3em;
  }
  button:disabled {
    opacity: 0.55;
  }
</style>
