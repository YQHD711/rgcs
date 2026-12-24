<script lang="ts">
  /**
   * 时序曲线面板（S2 / S6）。
   *
   * 数据通路（PITFALLS F2）：曲线缓冲区在 studio/plotBuffer.ts，是每序列一条 Float32Array
   * 环形缓冲，数据帧一到就按"该序列真正更新的时刻"打点（不同序列时刻不同）。
   * 这里**只做两件事**：低频的 UI（选曲线、暂停、窗口）用 Svelte；
   * 绘制完全交给 render/plot.ts 的 rAF 循环，一帧都不碰响应式状态。
   *
   * ## 字段从哪来（2026-12 扩展）
   *
   * 以前只能画快照里的 78 个字段。现在分两层，与 QGC 的 Inspector 对齐：
   *
   *   1. **快照字段**（`s:<id>`）：`frames.md §3` 那 78 个，走二进制遥测帧，
   *      单位已归一、50 Hz、不用订阅；
   *   2. **任意消息字段**（`r:<MSG>:<field>`）：飞控发什么就能画什么
   *      （`SERVO_OUTPUT_RAW.servo1_raw`、`RC_CHANNELS.chan3_raw`、
   *      `ESC_STATUS.rpm`、`BATTERY_STATUS.voltages[3]`…），走 raw JSON 通道，
   *      **原始单位**、按需订阅。
   *
   * 第二层的清单来自**链路上真的收到过的字段**（`seenNames` / `lastFieldsOf`），
   * 不是方言定义的全集 —— 否则下拉里一半选项选了永远没数据。
   *
   * 但「收到过」有个前提：**raw 通道未订阅就一条都不推**（`proto/raw.md` §4 规则 1）。
   * 所以清单不能等用户先开「原始消息」面板凑出来 —— 那是「控件依赖另一个面板的数据」，
   * 表现为"字段下拉里只有 ATTITUDE 一条，想看别的必须先开原始消息"。
   * 做法是面板自己开一段**盘点窗口**：挂载时与每次点开来源下拉时，订阅全部消息、
   * 不限流，几秒后自动收回（见 `openInventory`）。
   *
   * ## 命名
   *
   * 快照字段有中文名（lib/i18n/fieldLabels.ts），raw 字段是「消息中文名 · 字段原名」，
   * 字段名保留英文：它是 MAVLink 方言的标识符，译了就搜不到源码了。
   * 顶栏「中文 / EN」切换会同时改这里的下拉、芯片与光标读数。
   */
  import { onMount, untrack } from 'svelte';
  import { downloadBlob } from '../../lib/fileDownload';
  import { createPlot, type PlotHandle, type PlotSeriesConfig } from '../../render/plot';
  import { installPlotSampler, oldestTime, seriesToCsv, subscribeSeries, unsubscribeSeries } from '../plotBuffer';
  import { FIELDS } from '../../lib/fields';
  import { fieldLabel, msgLabel } from '../../lib/i18n/fieldLabels';
  import { currentLang, t, type MessageKey } from '../../lib/i18n/lang.svelte';
  import { lastFieldsOf, seenNames, dropWant, setWant } from '../rawFeed';
  import { parseKey, plottableRawFields, rawKey, seriesLabel, seriesUnit, snapKey, type SeriesKey } from '../series';
  import { registerPanelFps } from '../fpsBus';
  import type { PanelProps } from '../registry';

  const PALETTE = ['#35d07f', '#4aa3ff', '#ffb020', '#ff6b6b', '#c792ea', '#7ee787', '#ff9ac1', '#79c0ff'];

  /** 持久化的那部分：只有键与呈现方式，**不存名字与单位**（它们随语言变，存下去就会过期） */
  interface SeriesCfg {
    key: SeriesKey;
    axis: 'left' | 'right';
    color: string;
    visible: boolean;
  }

  let { config, panelId, updateConfig }: PanelProps = $props();

  /**
   * 把配置喂成 SeriesCfg。认不出的条目直接丢，不要让它把整个面板搞崩。
   *
   * 兼容三代格式：
   *   * `1` / `'roll'`  —— 早期直接写 id 或字段名；
   *   * `{id: 1, ...}`  —— 上一版（快照字段）；
   *   * `{key: 's:1'}`  —— 现在。
   */
  function normalizeSeries(raw: unknown): SeriesCfg[] {
    const out: SeriesCfg[] = [];
    if (!Array.isArray(raw)) return out;
    for (let i = 0; i < raw.length; i++) {
      const it = raw[i];
      let key = '';
      let axis: 'left' | 'right' = 'left';
      let color = PALETTE[i % PALETTE.length];
      let visible = true;
      if (typeof it === 'number') key = snapKey(it);
      else if (typeof it === 'string') {
        // 旧格式：['roll','pitch'] —— 按名字查 id（名字来自 fields.ts，不是硬编码表）
        const hit = FIELDS.find((f) => f.name === it);
        key = hit !== undefined ? snapKey(hit.id) : it.startsWith('s:') || it.startsWith('r:') ? it : '';
      } else if (it !== null && typeof it === 'object') {
        const o = it as Record<string, unknown>;
        if (typeof o.key === 'string') key = o.key;
        else if (typeof o.id === 'number') key = snapKey(o.id);
        if (o.axis === 'right') axis = 'right';
        if (typeof o.color === 'string') color = o.color;
        if (o.visible === false) visible = false;
      }
      if (key === '' || parseKey(key) === null) continue;
      out.push({ key, axis, color, visible });
    }
    return out;
  }

  // 面板自己维护曲线集合，改完通过 updateConfig 写回布局。
  // 这里**刻意只读一次 config 的初始值**（untrack 明确表达这个意图），
  // 因为后续的真相是组件状态，config 只是持久化载体——否则两边会互相覆盖。
  const initialSeries = untrack(() => normalizeSeries(config.series));
  const initialWindow = untrack(() => (typeof config.window_s === 'number' ? config.window_s : 30));

  let series = $state<SeriesCfg[]>(initialSeries);
  let paused = $state(false);
  let follow = $state(true);
  let locked = $state(false);
  let windowS = $state(initialWindow);
  let drawMs = $state(0);
  let fps = $state(0);
  let points = $state(0);

  /** 选字段的两级：先选"看哪个来源"，再选具体字段 */
  let pickSource = $state<string>('snap');
  /** 链路上真实收到过的消息名（低频刷新，下拉用） */
  let messages = $state<string[]>([]);
  /**
   * 当前来源可画的字段。
   *
   * 单独拿状态存着，而不是在模板里直接 `rawFieldsOf(pickSource)`：
   * `lastFieldsOf` 读的是普通 Map，Svelte 看不到它的变化，
   * 模板里的函数调用只会在别的依赖变化时重算 —— 表现是"选了消息，字段下拉永远是空的"。
   */
  let rawFields = $state<string[]>([]);

  let canvasEl: HTMLCanvasElement | undefined = $state();
  let plot: PlotHandle | null = null;
  // 原生 Set：这是渲染层的记账（哪些序列已经 subscribe 过），
  // 变化时不需要触发重渲染——真正的重绘由 rAF 循环负责。
  // eslint-disable-next-line svelte/prefer-svelte-reactivity
  const subscribed = new Set<SeriesKey>();

  /** 导出提示（低频用户反馈）：存 key + 参数，切换语言时重新渲染 */
  let exportNote = $state<{ key: MessageKey; params?: Record<string, string | number> } | null>(null);

  /**
   * 显示名随语言变，所以**渲染时才解析**，不写进 config。
   * 读 currentLang() 会在模板与 effect 里建立响应式依赖，切语言即重算。
   */
  function labelOf(key: SeriesKey): string {
    return seriesLabel(key, currentLang());
  }

  /** 当前选中消息里可画的字段（来自最近一帧的真实字段） */
  function rawFieldsOf(msg: string): string[] {
    const f = lastFieldsOf(msg);
    return f === null ? [] : plottableRawFields(f);
  }

  /**
   * 盘点窗口：订阅**全部消息、不限流**，用来把「飞控在发什么」这份清单凑出来。
   *
   * 为什么必须订阅：raw 通道未订阅就一条不推（`proto/raw.md` §4 规则 1），
   * 而字段下拉的候选来自「真的收到过的消息」。不订阅的话，冷启动时下拉里
   * 只有别的面板（原始消息 / 频谱 / rc）恰好订阅的那几条 —— 用户会以为
   * 曲线只支持这几种消息，得先开原始消息面板才能看到全的。
   *
   * 为什么要有窗口、还要自动收回：
   *   * 限流不能代替它 —— 服务端的 `max_hz` 是**每秒总量**（`RawGate::accept`），
   *     压到 20 Hz 时预算全被 ATTITUDE 这类高频消息吃掉，1 Hz 的 SYS_STATUS 一条都进不来，
   *     盘点出来的清单会缺一大半。所以只能不限流。
   *   * 不限流 = 288 帧/s × 435 B ≈ 125 KB/s 的 JSON 解析 + 18 MB 环形缓冲。
   *     这一步"看一眼就行"，长期开着等于让每个曲线面板都在做全量解码（移动端会烫）。
   *     几秒后 `dropWant`，`perMsg` 里的消息名与最近字段**留着**，清单不会消失。
   */
  const WANT_INVENTORY = 'plot-inventory';
  const INVENTORY_MS = 8000;
  let inventoryTimer: number | undefined;
  /** 盘点窗口已经关过一轮了（用来把提示语从「正在盘点」换成「没收到」） */
  let inventoryDone = $state(false);

  function openInventory(): void {
    setWant(WANT_INVENTORY, [], -1);
    messages = seenNames();
    inventoryDone = false;
    if (inventoryTimer !== undefined) window.clearTimeout(inventoryTimer);
    inventoryTimer = window.setTimeout(() => {
      inventoryTimer = undefined;
      dropWant(WANT_INVENTORY);
      messages = seenNames();
      // 一整轮下来一条都没有：多半是链路没连上，别一直挂着「正在盘点」
      inventoryDone = messages.length === 0;
      if (pickSource !== 'snap') rawFields = rawFieldsOf(pickSource);
    }, INVENTORY_MS);
  }

  /**
   * 导出当前可见曲线为 CSV。
   *
   * 用**相对秒**而不是绝对时间戳：曲线缓冲里的 t 是本地到达时钟，
   * 直接写出去是一串没有意义的数字（而且回放时会跳）。
   * 各序列的时间轴可能不完全对齐（采样时刻不同），所以按"最旧时间"对齐后再分别输出——
   * 列数不同的 CSV 不好用，所以取所有序列里最短的长度，保证每行完整。
   *
   * 列名用**序列键**而不是显示名：键是稳定的（`r:SERVO_OUTPUT_RAW:servo1_raw`），
   * 显示名会随语言变，用它做表头会让同一个文件在中文/英文下导出成两种表头。
   */
  function exportCsv(): void {
    const visible = series.filter((s) => s.visible);
    if (visible.length === 0) {
      exportNote = { key: 'full.full-rest-b.plot.exportNoVisible' };
      return;
    }
    const cols = visible.map((s) => {
      const t0 = oldestTime(s.key);
      const data = Number.isFinite(t0) ? seriesToCsv(s.key, t0) : null;
      const unit = seriesUnit(s.key);
      return { name: unit === '' ? s.key : s.key + '(' + unit + ')', data };
    });
    const usable = cols.filter((c): c is { name: string; data: { t: number[]; v: number[] } } => c.data !== null);
    if (usable.length === 0) {
      exportNote =
        series.length === 0
          ? { key: 'full.full-rest-b.plot.exportNoSeries' }
          : { key: 'full.full-rest-b.plot.exportNoSamples' };
      return;
    }
    // 取最短长度，保证每行都完整（各序列采样时刻不同，长度通常差几条）
    const n = Math.min(...usable.map((c) => c.data.t.length));
    const lines: string[] = [];
    lines.push(['t_s', ...usable.map((c) => c.name)].join(','));
    for (let i = 0; i < n; i++) {
      const row = [usable[0]!.data.t[i]!.toFixed(3)];
      for (const c of usable) row.push(String(c.data.v[i]));
      lines.push(row.join(','));
    }
    const stamp = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19);
    const name = 'rgcs-plot-' + stamp + '.csv';
    const blob = new Blob([lines.join('\n')], { type: 'text/csv;charset=utf-8' });
    downloadBlob(name, blob);
    exportNote = { key: 'full.full-rest-b.plot.exported', params: { rows: n, cols: usable.length } };
  }

  function pushConfig(): void {
    updateConfig?.({ series: series.map((s) => ({ ...s })), window_s: windowS });
  }

  onMount(() => {
    installPlotSampler();
    // 挂载就先盘点一轮：这样用户第一次点开「来源」下拉时清单已经是全的
    // （等他自己点开再订阅的话，原生下拉是打开状态，新选项不会立即出现在弹层里）
    openInventory();
    if (canvasEl === undefined) return;
    const p = createPlot(canvasEl, []);
    p.setWindowSec(windowS);
    p.start();
    plot = p;
    const unregister = registerPanelFps(panelId, () => plot?.fps ?? 0);

    const poll = window.setInterval(() => {
      fps = Math.round(p.fps);
      drawMs = Math.round(p.drawMs * 10) / 10;
      points = p.points;
      // follow 的真相源在渲染器里（滚轮/拖拽会把它置 false），
      // 不把状态搬回来，按钮就会一直显示"跟随"而实际已经脱离。
      follow = p.follow;
      paused = p.paused;
      // 消息清单只在拿到新消息时变。每 400 ms 拍一次快照比给 rawFeed 加订阅便宜，
      // 而且这是面板里唯一读 seenNames() 的地方。
      // 比较用逐项相等而不是只看长度：换一架飞机后消息种类数可能不变，
      // 只看长度会让下拉一直停在旧的那几种。
      const seen = seenNames();
      if (seen.length !== messages.length || seen.some((n, i) => n !== messages[i])) messages = seen;
      // 字段清单跟着真实数据走：同一条消息的字段集在固件/机型之间不一样，
      // 而且首帧到达之前是空的，所以每次轮询都重算一次（几十项的数组，不值得优化）
      if (pickSource !== 'snap') rawFields = rawFieldsOf(pickSource);
    }, 400);

    return () => {
      window.clearInterval(poll);
      if (inventoryTimer !== undefined) window.clearTimeout(inventoryTimer);
      dropWant(WANT_INVENTORY);
      unregister();
      for (const key of subscribed) unsubscribeSeries(key);
      subscribed.clear();
      p.stop();
      plot = null;
    };
  });

  // 曲线变化 → 同步订阅集合 + 推给渲染器（低频，只在用户操作或切语言时跑）
  $effect(() => {
    // 解析显示名要读 currentLang()，所以切语言会让这个 effect 重跑一次，
    // 把新的 label/unit 推给渲染器 —— 否则画布上的光标读数会一直停在旧语言。
    const resolved: PlotSeriesConfig[] = series.map((s) => ({
      key: s.key,
      label: seriesLabel(s.key, currentLang()),
      unit: seriesUnit(s.key),
      axis: s.axis,
      color: s.color,
      visible: s.visible
    }));
    const wanted = resolved.filter((s) => s.visible).map((s) => s.key);
    for (const key of wanted) {
      if (!subscribed.has(key)) {
        subscribeSeries(key);
        subscribed.add(key);
      }
    }
    for (const key of Array.from(subscribed)) {
      if (!wanted.includes(key)) {
        unsubscribeSeries(key);
        subscribed.delete(key);
      }
    }
    plot?.setSeries(resolved);
  });

  function addField(key: string): void {
    if (key === '' || parseKey(key) === null || series.some((s) => s.key === key)) return;
    const color = PALETTE[series.length % PALETTE.length];
    series = [...series, { key, axis: 'left', color, visible: true }];
    pushConfig();
  }

  function removeAt(i: number): void {
    series = series.filter((_, k) => k !== i);
    pushConfig();
  }

  function toggleVisible(i: number): void {
    series = series.map((s, k) => (k === i ? { ...s, visible: !s.visible } : s));
    pushConfig();
  }

  function toggleAxis(i: number): void {
    series = series.map((s, k) => (k === i ? { ...s, axis: s.axis === 'left' ? 'right' : 'left' } : s));
    pushConfig();
  }

  function setPaused(v: boolean): void {
    paused = v;
    plot?.setPaused(v);
    if (!v) {
      follow = true;
      plot?.setFollow(true);
    }
  }

  function setFollow(v: boolean): void {
    follow = v;
    plot?.setFollow(v);
  }

  function setWindow(s: number): void {
    windowS = s;
    plot?.setWindowSec(s);
    pushConfig();
  }

  function setLocked(v: boolean): void {
    locked = v;
    plot?.setLocked(v);
  }
</script>

<div class="plot">
  <div class="tools">
    <!-- 两级选择：先挑来源（快照 / 某条消息），再挑字段。
         78 个快照字段 + 任意消息字段全平铺在一个下拉里，是找不到东西的。 -->
    <select
      class="add"
      title={t('full.full-rest-b.plot.sourceTitle')}
      onpointerdown={openInventory}
      onfocus={openInventory}
      onchange={(e) => {
        pickSource = (e.currentTarget as HTMLSelectElement).value;
        rawFields = pickSource === 'snap' ? [] : rawFieldsOf(pickSource);
      }}
    >
      <option value="snap">{t('full.full-rest-b.plot.snapFields', { count: FIELDS.length })}</option>
      {#each messages as m (m)}
        <option value={m}>{m} · {msgLabel(m, currentLang())}</option>
      {/each}
    </select>
    {#if messages.length === 0}
      <!-- 清单为空只有一种原因：raw 通道还没收到任何帧。盘点窗口已经开了，
           告诉用户"它会自己长出来"，别让人以为面板坏了。 -->
      <span class="hint">
        {inventoryDone ? t('full.full-rest-b.plot.inventoryDone') : t('full.full-rest-b.plot.inventoryActive')}
      </span>
    {/if}

    <select
      class="add"
      title={t('full.full-rest-b.plot.addTitle')}
      onchange={(e) => {
        const el = e.currentTarget as HTMLSelectElement;
        addField(el.value);
        el.value = '';
      }}
    >
      <option value="">{t('full.full-rest-b.plot.addField')}</option>
      {#if pickSource === 'snap'}
        {#each FIELDS as f (f.id)}
          <option value={snapKey(f.id)}>{f.id} {fieldLabel(f.name, currentLang())} ({f.unit})</option>
        {/each}
      {:else}
        {#if rawFields.length === 0}
          <!-- 选了消息但一个可画的数值字段都没有：给一句原因，别让下拉是空的。
               两种情形——还没收到过这条（盘点刚开）或它只有字符串/布尔字段。 -->
          <option value="">{t('full.full-rest-b.plot.noNumericFields')}</option>
        {/if}
        {#each rawFields as fd (fd)}
          <option value={rawKey(pickSource, fd)}>{fd}</option>
        {/each}
      {/if}
    </select>

    <button class="tb" class:on={paused} onclick={() => setPaused(!paused)}>
      {paused ? t('full.full-rest-b.plot.resume') : t('full.full-rest-b.plot.pause')}
    </button>
    <button class="tb" class:on={follow} onclick={() => setFollow(!follow)}>
      {follow ? t('full.full-rest-b.plot.follow') : t('full.full-rest-b.plot.hold')}
    </button>
    <button class="tb" class:on={locked} onclick={() => setLocked(!locked)}>
      {t('full.full-rest-b.plot.lockScale')}
    </button>
    <select
      class="add"
      title={t('full.full-rest-b.plot.timeWindow')}
      value={String(windowS)}
      onchange={(e) => setWindow(Number(e.currentTarget.value))}
    >
      <option value="10">10s</option>
      <option value="30">30s</option>
      <option value="60">60s</option>
      <option value="120">120s</option>
    </select>
    <button class="tb" title={t('full.full-rest-b.plot.exportTitle')} onclick={exportCsv}>
      {t('full.full-rest-b.plot.exportCsv')}
    </button>
    {#if exportNote !== null}<span class="note">{t(exportNote.key, exportNote.params)}</span>{/if}
    <span class="stat">{fps} fps · {drawMs} ms · {points} pts</span>
  </div>

  <div class="chips">
    {#each series as s, i (s.key)}
      <div class="chip" class:off={!s.visible} style="--c:{s.color}">
        <button class="dot" title={t('full.full-rest-b.plot.toggleVisible')} onclick={() => toggleVisible(i)}></button>
        <span class="name" title={s.key}>{labelOf(s.key)}<span class="unit">{seriesUnit(s.key)}</span></span>
        <button class="ax" title={t('full.full-rest-b.plot.toggleAxis')} onclick={() => toggleAxis(i)}>
          {s.axis === 'left' ? 'L' : 'R'}
        </button>
        <button class="x" title={t('full.full-rest-b.plot.remove')} onclick={() => removeAt(i)}>×</button>
      </div>
    {/each}
    {#if series.length === 0}
      <span class="empty">{t('full.full-rest-b.plot.noCurves')}</span>
    {/if}
  </div>

  <div class="canvas-wrap">
    <canvas bind:this={canvasEl}></canvas>
  </div>
</div>

<style>
  .plot {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .tools {
    display: flex;
    align-items: center;
    gap: 5px;
    padding: 3px 5px;
    flex: 0 0 auto;
    border-bottom: 1px solid #101a24;
    flex-wrap: wrap;
  }
  .add {
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 1px 3px;
    max-width: 150px;
  }
  .tb {
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 6px;
    cursor: pointer;
  }
  .tb.on {
    color: #06090d;
    background: #35d07f;
    border-color: #35d07f;
  }
  .note {
    font-size: 11px;
    color: #35d07f;
  }
  .hint {
    font-size: 11px;
    color: #ffb020;
  }
  .stat {
    font-size: 11px;
    color: #35d07f;
    margin-left: auto;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .chips {
    display: flex;
    gap: 4px;
    overflow-x: auto;
    padding: 3px 5px;
    flex: 0 0 auto;
    min-height: 22px;
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 1px 3px;
    font-size: 11px;
    color: #c9d7e2;
    background: #0a1219;
    white-space: nowrap;
  }
  .chip.off {
    opacity: 0.4;
  }
  .dot {
    width: 9px;
    height: 9px;
    border-radius: 2px;
    border: none;
    background: var(--c);
    cursor: pointer;
    padding: 0;
  }
  .unit {
    color: #5d7486;
    margin-left: 2px;
  }
  .ax,
  .x {
    font: inherit;
    font-size: 11px;
    color: #5d7486;
    background: transparent;
    border: 1px solid #1b2a36;
    border-radius: 2px;
    padding: 0 3px;
    cursor: pointer;
  }
  .ax:hover,
  .x:hover {
    color: #35d07f;
    border-color: #35d07f;
  }
  .empty {
    font-size: 11px;
    color: #4d6373;
  }
  .canvas-wrap {
    flex: 1 1 auto;
    min-height: 0;
    position: relative;
  }
  canvas {
    display: block;
    width: 100%;
    height: 100%;
    touch-action: none;
    cursor: crosshair;
  }
</style>
