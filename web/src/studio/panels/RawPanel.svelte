<script lang="ts">
  /**
   * Raw Messages 面板（S3，契约 proto/raw.md）。
   *
   * 与 hud/map/plot 的区别：**这是调试面板**，默认**不限流**（服务端 max_hz: 0），
   * 所以允许走 Svelte 响应式（PITFALLS F2 约束的是 20–50 Hz 定长二进制通路）。
   * 限流是给用户自己省带宽的旋钮，不是默认行为。
   * 但两条护栏必须有：
   *   1. 缓冲上限 20000 条（studio/rawFeed.ts）；
   *   2. 列表虚拟化 —— 只渲染可见的那十几行，DOM 节点数不随数据增长。
   *
   * 刷新策略：数据最多 68 msg/s 进来，UI **10 Hz** 刷新一次。每来一条就 setState 会让
   * 整表重建把主线程占满，掉到 40 fps 以下。
   */
  import { onMount } from 'svelte';
  import {
    clearRaw,
    dropWant,
    getWant,
    rawAt,
    msgStats,
    RAW_CAPACITY,
    rawStats,
    relativeSeconds,
    setWant,
    type MsgStat,
    type RawEntry
  } from '../rawFeed';
  import { seenNames } from '../rawFeed';
  import { commandState, sendCommand } from '../commandFeed';
  import JsonTree from './JsonTree.svelte';
  import { t, type MessageKey } from '../../lib/i18n/lang.svelte';

  /** 请求一条消息的提示：存 key + 参数，切换语言时重新渲染 */
  type Note = { key: MessageKey; params?: Record<string, string | number> };

  /** 行高（px）。虚拟化靠它算,必须与 CSS 里的 .row 高度一致 */
  const ROW_H = 20;
  /** 视口外多渲染几行，滚动时不会露白 */
  const OVERSCAN = 6;

  // 这个面板不读 config/panelId，所以不声明 $props()（外壳多传的 props 会被忽略）。
  // 与 TablePanel 同一处理，注册表里对组件类型做了一次断言。
  let listEl: HTMLDivElement | undefined = $state();

  // ---- 筛选条件（低频，用户操作才变）----
  const WANT_ID = 'raw-panel';
  const saved = getWant(WANT_ID);
  let names = $state<string[]>(saved?.names ?? ['ATTITUDE']);
  let maxHz = $state(saved?.maxHz ?? -1);
  /** 'stream' = 原始帧流；'stats' = 按消息名的频率表（MP 的 MAVLink 检查器） */
  let view = $state<'stream' | 'stats'>('stream');
  let stats = $state<MsgStat[]>([]);

  /**
   * 切换视图时**同时改订阅**：
   *   - 帧流：按用户选的消息名 + 用户选的限流（默认只订 ATTITUDE，省带宽）
   *   - 统计：订阅**全部**消息 + **不限流** —— 统计的目的就是"看谁在发"，
   *           只订一种消息的话这张表永远只有一行；限流会把高频消息的频率削到上限值，
   *           量出来的就不是飞控的真实发送率了。
   */
  function switchView(next: 'stream' | 'stats'): void {
    view = next;
    if (next === 'stats') {
      setWant(WANT_ID, [], -1);
      stats = msgStats(performance.now());
    } else {
      setWant(WANT_ID, names, maxHz);
    }
  }
  let filterText = $state('');

  // ---- 列表状态 ----
  let rows = $state<RawEntry[]>([]);
  let paused = $state(false);
  let follow = $state(true);
  let selected = $state<RawEntry | null>(null);
  let scrollTop = $state(0);
  let viewportH = $state(320);

  // ---- 统计（10 Hz 刷新）----
  let stat = $state({ received: 0, dropped: 0, buffered: 0, pausedNew: 0 });
  let pausedBase = 0;
  let lastRefreshReceived = -1;

  /** 订阅按钮的消息名：链路上真实收到过的那些（合成源已删，不再有硬编码名单） */
  let availableNames = $state<string[]>([]);

  function snapshot(): RawEntry[] {
    const kw = filterText.trim().toLowerCase();
    const out: RawEntry[] = [];
    const n = rawStats.buffered;
    for (let i = 0; i < n; i++) {
      const e = rawAt(i);
      if (e === null) continue;
      if (kw !== '' && !e.search.includes(kw)) continue;
      out.push(e);
    }
    return out;
  }

  function refresh(): void {
    if (paused) {
      // 暂停：列表冻结，但缓冲继续写；这里只更新"已缓存 N 条"
      const delta = Math.max(0, rawStats.received - pausedBase);
      stat = { received: rawStats.received, dropped: rawStats.dropped, buffered: rawStats.buffered, pausedNew: delta };
      return;
    }
    // 没有新数据就不重建数组（10 Hz × 上限 20000 条的过滤虽然不贵，但白做也没意义）
    if (rawStats.received !== lastRefreshReceived || rows.length === 0) {
      lastRefreshReceived = rawStats.received;
      rows = snapshot();
    }
    // 统计只在统计视图下算：遍历 perMsg 是 O(消息种类)，约 40 个，代价可忽略，
    // 但没必要在流视图下做。
    if (view === 'stats') stats = msgStats(performance.now());
    // 消息名按钮跟着链路走：换一架飞机、换个固件，发的消息集合就不一样
    availableNames = seenNames();
    stat = { received: rawStats.received, dropped: rawStats.dropped, buffered: rawStats.buffered, pausedNew: 0 };
  }

  /**
   * 跟随到底部。
   * 为什么放 $effect 而不是在 refresh() 里直接赋值：refresh 跑的时候新行还没进 DOM，
   * scrollHeight 还是旧值；滚下去之后 scroll 事件会用旧值算出"不在底部"，
   * follow 被永久置 false（界面一直显示"已脱离跟随"）。$effect 在 DOM 更新后运行，这时才对。
   */
  $effect(() => {
    const n = rows.length; // 建立依赖：行数变化才需要滚动
    if (!follow || paused || n === 0) return;
    if (listEl) listEl.scrollTop = listEl.scrollHeight;
  });

  onMount(() => {
    setWant(WANT_ID, names, maxHz);

    const timer = window.setInterval(refresh, 100);
    refresh();

    let ro: ResizeObserver | null = null;
    if (listEl !== undefined && typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(() => {
        viewportH = listEl?.clientHeight ?? 320;
      });
      ro.observe(listEl);
      viewportH = listEl.clientHeight;
    }

    return () => {
      window.clearInterval(timer);
      ro?.disconnect();
      dropWant(WANT_ID);
    };
  });

  function applySubscription(): void {
    setWant(WANT_ID, names, maxHz);
    rows = snapshot();
  }

  function toggleName(n: string): void {
    names = names.includes(n) ? names.filter((x) => x !== n) : [...names, n];
    applySubscription();
  }

  function setMaxHz(hz: number): void {
    maxHz = hz;
    applySubscription();
  }

  function setAllNames(): void {
    // 空数组 = 全部消息（proto/raw.md §2）
    names = [];
    applySubscription();
  }

  /**
   * 「按 msgid 请求一条」—— MAV_CMD_REQUEST_MESSAGE (512)。
   *
   * ArduPilot 4.0+ 支持；官方文档把它列为四种取数方式之一：
   * 让飞控**立刻发一条**指定消息、不改持续流。
   * 用来临时看一条平时根本不发的消息（比如 MESSAGE_INTERVAL），
   * 比为了一眼把它的频率顶上去干净得多。
   */
  let reqId = $state('');
  let reqMsg = $state<Note | null>(null);

  function requestOne(): void {
    const id = Number(reqId.trim());
    if (!Number.isInteger(id) || id < 1 || id > 65535) {
      reqMsg = { key: 'full.full-rest-b.raw.reqInvalid' };
      return;
    }
    const ok = sendCommand(512, { param1: id }, t('full.full-rest-b.raw.reqLabel', { id }));
    reqMsg = ok ? { key: 'full.full-rest-b.raw.reqRequested', params: { id } } : { key: 'full.full-rest-b.raw.noLink' };
  }

  function setPaused(v: boolean): void {
    paused = v;
    if (v) {
      pausedBase = rawStats.received;
    } else {
      // 恢复：一次性补上暂停期间攒下的全部条目
      lastRefreshReceived = -1;
      refresh();
    }
  }

  function onScroll(): void {
    if (!listEl) return;
    scrollTop = listEl.scrollTop;
    viewportH = listEl.clientHeight;
    // 贴到底部 = 继续跟随；用户往上滚就停住不动
    follow = scrollTop + viewportH >= listEl.scrollHeight - 4;
  }

  function onFilterInput(v: string): void {
    filterText = v;
    rows = snapshot();
  }

  // ---- 虚拟化（固定行高）----
  const startIndex = $derived(Math.max(0, Math.floor(scrollTop / ROW_H) - OVERSCAN));
  const endIndex = $derived(Math.min(rows.length, Math.ceil((scrollTop + viewportH) / ROW_H) + OVERSCAN));
  const visible = $derived(rows.slice(startIndex, endIndex));

  function relTime(e: RawEntry): string {
    const r = relativeSeconds(e.t);
    return Number.isFinite(r) ? r.toFixed(3) : '—';
  }

  function fieldCount(e: RawEntry): number {
    return Object.keys(e.fields).length;
  }
</script>

<div class="raw">
  <div class="tools">
    <!-- 视图切换：流 = 逐帧；统计 = 按消息名的频率表（MP 的 MAVLink 检查器） -->
    <button class="tb" class:on={view === 'stream'} onclick={() => switchView('stream')}>
      {t('full.full-rest-b.raw.stream')}
    </button>
    <button class="tb" class:on={view === 'stats'} onclick={() => switchView('stats')}>
      {t('full.full-rest-b.raw.stats')}
    </button>
    <span class="sep"></span>
    {#if view === 'stream'}
      <span class="lbl">{t('full.full-rest-b.raw.messages')}</span>
      {#each availableNames as n (n)}
        <button class="chip" class:on={names.includes(n)} onclick={() => toggleName(n)}>{n}</button>
      {/each}
      <button class="chip" class:on={names.length === 0} onclick={setAllNames}>{t('full.full-rest-b.raw.all')}</button>

      <span class="lbl">{t('full.full-rest-b.raw.rateLimit')}</span>
      <!-- 限流用按钮组而不是 <select>：
         实测在 Svelte 5 里 select 的选中态（value 属性 / option.selected / bind:value）
         都没能正确反映，select.value 读回空串、界面永远显示第一项，用户会以为限流是 5 Hz。
         按钮组既没有这个问题，iPad 上也更好点。
         -1 = 不限流：地面站是本机回环，全量 68 msg/s 不到 40 KB/s，没理由替用户砍数据。 -->
      {#each [20, 50, 100, -1] as hz (hz)}
        <button class="chip" class:on={maxHz === hz} onclick={() => setMaxHz(hz)}>
          {hz > 0 ? hz + ' Hz' : t('full.full-rest-b.raw.unlimited')}
        </button>
      {/each}

      <input
        class="kw"
        type="search"
        placeholder={t('full.full-rest-b.raw.filterPlaceholder')}
        value={filterText}
        oninput={(e) => onFilterInput((e.currentTarget as HTMLInputElement).value)}
      />

      <button class="tb" class:on={paused} onclick={() => setPaused(!paused)}>
        {paused ? t('full.full-rest-b.raw.resume') : t('full.full-rest-b.raw.pause')}
      </button>
      <!-- REQUEST_MESSAGE：临时要一条平时不发的消息，不改流 -->
      <input
        class="kw id"
        type="text"
        inputmode="numeric"
        placeholder="msgid"
        value={reqId}
        oninput={(e) => (reqId = (e.currentTarget as HTMLInputElement).value)}
        onkeydown={(e) => {
          if (e.key === 'Enter') requestOne();
        }}
      />
      <button class="tb" onclick={requestOne} title={t('full.full-rest-b.raw.requestTitle')}>
        {t('full.full-rest-b.raw.requestOne')}
      </button>
      {#if reqMsg !== null}<span class="reqmsg">{t(reqMsg.key, reqMsg.params)}</span>{/if}
      {#if commandState.last !== null && commandState.last.command === 512}
        <span class="reqmsg">
          {commandState.last.error === ''
            ? t('full.full-rest-b.raw.acked')
            : t('full.full-rest-b.raw.failed') + commandState.last.error}
        </span>
      {/if}
    {/if}
    <button
      class="tb"
      onclick={() => {
        clearRaw();
        rows = [];
        stats = [];
        availableNames = [];
        selected = null;
        lastRefreshReceived = -1;
      }}
    >
      {t('full.full-rest-b.raw.clear')}
    </button>
  </div>

  <div class="stats">
    <span>{t('full.full-rest-b.raw.received')} <b>{stat.received}</b></span>
    <span class:danger={stat.dropped > 0}>{t('full.full-rest-b.raw.dropped')} <b>{stat.dropped}</b></span>
    <!-- 上限读的是真常量。这里原来写死 /2000，而缓冲其实早就是 20000 条：
         用户看到「缓冲 16798/2000」会以为已经超了四倍、迟早把内存撑爆，实则正常。 -->
    <span>{t('full.full-rest-b.raw.buffered')} <b>{stat.buffered}</b>/{RAW_CAPACITY}</span>
    <span>{t('full.full-rest-b.raw.showing')} <b>{rows.length}</b> {t('full.full-rest-b.raw.rowSuffix')}</span>
    {#if paused}
      <span class="paused">{t('full.full-rest-b.raw.pausedCount', { count: stat.pausedNew })}</span>
    {/if}
    {#if !follow && !paused}
      <span class="warn">{t('full.full-rest-b.raw.detached')}</span>
    {/if}
  </div>

  {#if view === 'stats'}
    <!-- 频率统计：MP 的 MAVLink 检查器核心视图 —— 看谁在狂发、谁没发 -->
    <div class="shint">
      {t('full.full-rest-b.raw.statsHintA')}<strong>{t('full.full-rest-b.raw.statsHintNoLimit')}</strong>{t(
        'full.full-rest-b.raw.statsHintB'
      )}
    </div>
    <div class="slist">
      <div class="shead">
        <span class="sm">{t('full.full-rest-b.raw.col.message')}</span>
        <span class="shz">{t('full.full-rest-b.raw.col.rate')}</span>
        <span class="sn">{t('full.full-rest-b.raw.col.total')}</span>
        <span class="sn">{t('full.full-rest-b.raw.col.recent')}</span>
      </div>
      {#if stats.length === 0}
        <div class="empty">{t('full.full-rest-b.raw.noStats')}</div>
      {:else}
        {#each stats as s (s.msg)}
          <div class="srow" title={t('full.full-rest-b.raw.totalTitle', { count: s.count })}>
            <span class="sm">{s.msg}</span>
            <span class="shz" class:hot={s.hz > 50} class:cold={s.hz < 1}>
              {s.hz >= 0.05 ? s.hz.toFixed(1) : '—'} Hz
            </span>
            <span class="sn">{s.count}</span>
            <span class="sn">{s.recent}</span>
          </div>
        {/each}
      {/if}
    </div>
  {:else}
    <div class="list" bind:this={listEl} onscroll={onScroll}>
      {#if rows.length === 0}
        <div class="empty">{t('full.full-rest-b.raw.noMessages')}</div>
      {:else}
        <div style="height:{startIndex * ROW_H}px"></div>
        {#each visible as e (e.id)}
          <button class="row" class:sel={selected?.id === e.id} style="height:{ROW_H}px" onclick={() => (selected = e)}>
            <span class="t">{relTime(e)}</span>
            <span class="m">{e.msg}</span>
            <span class="id">{e.sysid}/{e.compid}</span>
            <span class="n">{t('full.full-rest-b.raw.fieldCount', { count: fieldCount(e) })}</span>
          </button>
        {/each}
        <div style="height:{Math.max(0, (rows.length - endIndex) * ROW_H)}px"></div>
      {/if}
    </div>
  {/if}

  {#if selected !== null && view === 'stream'}
    <div class="detail">
      <div class="dhead">
        <b>{selected.msg}</b>
        <span>t={selected.t.toFixed(3)}</span>
        <span>seq={selected.seq}</span>
        <span>sysid={selected.sysid} compid={selected.compid}</span>
        <span class="grow"></span>
        <button class="tb" onclick={() => (selected = null)}>{t('full.full-rest-b.raw.close')}</button>
      </div>
      <div class="json">
        <JsonTree value={selected.fields} keyName="" />
      </div>
    </div>
  {/if}
</div>

<style>
  .raw {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    font-size: 11px;
  }
  .tools {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-wrap: wrap;
    padding: 3px 5px;
    border-bottom: 1px solid #101a24;
    flex: 0 0 auto;
  }
  .lbl {
    color: #4d6373;
  }
  .chip {
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 9px;
    padding: 1px 7px;
    cursor: pointer;
  }
  .chip.on {
    color: #06090d;
    background: #35d07f;
    border-color: #35d07f;
  }
  .sel {
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 1px 3px;
  }
  .kw {
    font: inherit;
    font-size: 11px;
    color: #c9d7e2;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 1px 5px;
    width: 130px;
  }
  /* msgid 输入框只放 5 位数，别占工具栏的宽度 */
  .kw.id {
    width: 62px;
  }
  .reqmsg {
    font-size: 11px;
    color: #8aa4bb;
    white-space: nowrap;
  }
  .tb {
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 7px;
    cursor: pointer;
    flex: 0 0 auto;
  }
  .tb.on {
    color: #06090d;
    background: #ffb020;
    border-color: #ffb020;
  }
  /* ---- 频率统计视图 ---- */
  .sep {
    width: 1px;
    height: 16px;
    background: #1b2733;
    margin: 0 2px;
  }
  .shint {
    padding: 3px 8px;
    font-size: 11px;
    color: #6c8399;
    background: #0d151d;
    border-bottom: 1px solid #16222d;
  }
  .slist {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    /* 窄屏兜底：四列里只有一列是弹性的，压到 160px 以下就没法读，
       宁可让整行横向滚动，也不要它把每格都挤成一两个字 */
    overflow-x: auto;
    font-size: 11px;
  }
  /*
    固定列从 5.5/4.5/4rem（=224px）收到 4.2/3.6/3.2rem（=176px）：
    390px 宽下面原来的弹性列只剩 166px，现在有 214px。
    这几列装的都是数字（RSSI、长度、计数），缩到 67/57/51px 仍然放得下 4-5 位数。
  */
  .shead,
  .srow {
    display: grid;
    grid-template-columns: 1fr 4.2rem 3.6rem 3.2rem;
    gap: 6px;
    padding: 2px 8px;
    align-items: center;
  }
  .shead {
    color: #5d7486;
    border-bottom: 1px solid #16222d;
    position: sticky;
    top: 0;
    background: #0a1017;
  }
  .srow {
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    color: #c9d7e2;
  }
  .srow:nth-child(even) {
    background: #0d151d;
  }
  .sm {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .shz {
    text-align: right;
    color: #35d07f;
  }
  .shz.hot {
    color: #ffb020;
  }
  .shz.cold {
    color: #5d7486;
  }
  .sn {
    text-align: right;
    color: #8aa4bb;
  }

  .stats {
    display: flex;
    gap: 12px;
    padding: 2px 6px;
    color: #5d7486;
    font-size: 11px;
    border-bottom: 1px solid #101a24;
    flex: 0 0 auto;
    overflow-x: auto;
    white-space: nowrap;
  }
  .stats b {
    color: #c9d7e2;
  }
  .stats .danger b {
    color: #ff6b6b;
  }
  .stats .paused {
    color: #ffb020;
  }
  .stats .warn {
    color: #ffb020;
  }
  .list {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    /* 原来是 hidden：横向一旦放不下就直接裁掉，用户看不到被裁的部分也没有任何提示。
       改成 auto 后至少能滑出来。 */
    overflow-x: auto;
    contain: strict;
  }
  /* 68/52/62px（=182）收到 56/44/52（=152），给中间的字段名多留 30px */
  .row {
    display: grid;
    grid-template-columns: 56px 1fr 44px 52px;
    gap: 6px;
    align-items: center;
    width: 100%;
    font: inherit;
    font-size: 11px;
    text-align: left;
    color: #8ea4b5;
    background: transparent;
    border: none;
    border-bottom: 1px solid #0d161e;
    padding: 0 6px;
    cursor: pointer;
  }
  .row:hover {
    background: #0d1822;
  }
  .row.sel {
    background: #10202c;
    color: #c9d7e2;
  }
  .row .t {
    color: #4d6373;
    font-variant-numeric: tabular-nums;
  }
  .row .m {
    color: #79c0ff;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .row .id,
  .row .n {
    color: #4d6373;
    text-align: right;
  }
  .empty {
    padding: 12px;
    color: #4d6373;
  }
  .detail {
    flex: 0 0 40%;
    min-height: 80px;
    display: flex;
    flex-direction: column;
    border-top: 1px solid #1b2a36;
    background: #070d13;
  }
  .dhead {
    display: flex;
    gap: 10px;
    align-items: center;
    padding: 2px 6px;
    color: #5d7486;
    font-size: 11px;
    border-bottom: 1px solid #101a24;
  }
  .dhead b {
    color: #79c0ff;
  }
  .grow {
    flex: 1 1 auto;
  }
  .json {
    flex: 1 1 auto;
    overflow: auto;
    padding: 3px 6px;
  }
</style>
