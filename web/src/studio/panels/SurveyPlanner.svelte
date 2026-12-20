<script lang="ts">
  import { onMount } from 'svelte';
  import type { PlanEditor } from '../../render/map';
  import { missionState, type MissionItem } from '../missionFeed';
  import { PointHistory } from '../planning';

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
    ['altitude', '相对高度', 'm'],
    ['angle', '扫描方向', '°'],
    ['focal_mm', '焦距', 'mm'],
    ['sensor_width_mm', '传感器宽度', 'mm'],
    ['sensor_height_mm', '传感器高度', 'mm'],
    ['front_overlap', '航向重叠', '%'],
    ['side_overlap', '旁向重叠', '%']
  ] as const;
  let points = $state.raw<Vertex[]>([]);
  let result = $state.raw<Preview>();
  let error = $state('');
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
    error = '';
    if (points.length < 3) return;
    if (fields.some(([key]) => !Number.isFinite(params[key]))) {
      error = '请填写所有数值';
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
          throw new Error(response.status === 400 ? await response.text() : '测绘服务不可用，请检查后端版本');
        const preview: Preview = await response.json();
        if (!controller.signal.aborted) result = preview;
      } catch (e) {
        if (!controller.signal.aborted) error = e instanceof Error ? e.message : '生成失败';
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
    if (missionState.local.length && !window.confirm('用测绘航线替换当前本地任务？可撤销，不会上传飞控。')) return;
    apply(result.items);
  }
</script>

<section aria-label="多边形测绘">
  <header><b>多边形测绘</b><button onclick={close}>取消</button></header>
  <div class="content">
    <p>点击地图绘制边界，右键删除顶点。至少 3 个顶点，自动闭合。</p>
    {#each fields as [key, name, unit] (key)}
      <label>{name}<input type="number" step="any" bind:value={params[key]} /><span>{unit}</span></label>
    {/each}
    <label class="trigger"><input type="checkbox" bind:checked={params.trigger} />每条扫描线启停相机触发</label>
    {#if params.trigger}<p>每条扫描线起点立即拍一张，终点停止。请核对固件对 MAV_CMD 206 的支持。</p>{/if}
    {#if error}
      <p class="warn" role="alert">{error}</p>
    {:else if result}
      <div class="summary">
        <b>{(result.area / 10000).toFixed(2)} ha</b><b>{result.passes} 条扫描线</b>
        <span>行距 {result.spacing.toFixed(1)} m</span><span>拍照间隔 {result.interval.toFixed(1)} m</span>
        <span>估算 {result.photos} 张</span><span>{result.items.length} 条任务项</span>
        <span>航程 {(result.distance / 1000).toFixed(2)} km</span><span>
          {params.trigger ? '自动触发' : '未生成拍照指令'}
        </span>
      </div>
    {:else if busy}
      <p>正在计算覆盖范围…</p>
    {/if}
    <p>按平地、垂直向下拍摄估算。请核对示例镜头参数。方向从正北顺时针计。</p>
    <p class="warn">转场可能沿边界飞行，实际转弯可能越界。草稿不含起飞、降落或返航。</p>
  </div>
  <footer>
    <button disabled={!points.length} onclick={() => change([])}>重画</button>
    <button class="apply" disabled={!result || busy || transferring} onclick={usePreview}>
      {transferring ? '任务传输中' : '应用到草稿'}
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
