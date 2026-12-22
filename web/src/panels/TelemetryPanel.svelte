<script lang="ts">
  /**
   * 数值表（原 TelemetryPanel）：
   *   1. 快照字段（frames.md §3 的 78 项归一化高频数值，Float32Array，5 Hz 刷新）；
   *   2. 全部消息的原始字段：从 rawFeed.lastFieldsOf() 读取已收到消息的完整 fields，
   *      数组按下标、嵌套对象按路径展开，数值/布尔/字符串/null 全部展示（不再只有 78 项）。
   *
   * rawFeed 是普通对象单例；这里每 200 ms 镜像快照并重建原始字段行。面板自己用
   * setWant(wantId, [], 10) 订阅**全部消息**（10 Hz/消息），卸载时 dropWant；若同时开了
   * Raw/Plot 面板，订阅按 rawFeed 的并集规则生效，不会互相覆盖。
   */
  import { onMount } from 'svelte';
  import { FIELDS, UNKNOWN_SPEC_IDS } from '../lib/fields';
  import { fieldLabel, msgLabel } from '../lib/i18n/fieldLabels';
  import { currentLang } from '../lib/i18n/lang.svelte';
  import { commit, get, hasSeen } from '../state/telemetry';
  import { dropWant, lastFieldsOf, seenNames, setWant } from '../studio/rawFeed';
  import { flattenRawFields, type RawFieldCell } from '../studio/series';

  let { wantId = 'table' }: { wantId?: string } = $props();

  interface Row {
    id: number;
    name: string;
    /** 英文原名，作 tooltip */
    raw: string;
    unit: string;
    text: string;
    unknownSpec: boolean;
  }

  interface MsgGroup {
    msg: string;
    /** 中文消息名（i18n 缺失时退回英文 msg） */
    label: string;
    total: number;
    numeric: number;
    rows: RawFieldCell[];
  }

  const REFRESH_MS = 200;
  const RAW_WANT_HZ = 10;

  let snapRows = $state<Row[]>([]);
  let rawGroups = $state<MsgGroup[]>([]);
  let rawTotal = $state(0);
  let rawNumeric = $state(0);
  let query = $state('');
  let showSnapshot = $state(true);
  let showRaw = $state(true);
  let collapsed = $state<Record<string, boolean>>({});

  /**
   * 快照数值格式化。只按量级做通用处理，不臆造精度；单位是离散量（枚举/位掩码）时显示整数。
   */
  function fmt(id: number, unit: string, value: number): string {
    if (!Number.isFinite(value)) return '—';
    if (unit === '-' || unit === 'bitmask' || unit === '0/1') return String(Math.round(value));
    if (unit === '%') return value.toFixed(1) + '%';
    const a = Math.abs(value);
    if (a >= 1000) return value.toFixed(0);
    if (a >= 100) return value.toFixed(1);
    if (a >= 1) return value.toFixed(2);
    return value.toFixed(3);
  }

  function refresh(): void {
    // 遥测是 values(写端) → snapshot(读端) 的双缓冲，必须自己 commit；否则布局里只有数值表时 snapshot 永远初值。
    commit();
    const snap = get();
    const lang = currentLang();
    snapRows = FIELDS.map((f) => ({
      id: f.id,
      name: fieldLabel(f.name, lang),
      raw: f.name,
      unit: f.unit,
      text: hasSeen(f.id) ? fmt(f.id, f.unit, snap[f.id]!) : '—',
      unknownSpec: UNKNOWN_SPEC_IDS.has(f.id)
    }));

    const groups: MsgGroup[] = [];
    let total = 0;
    let numeric = 0;
    for (const msg of seenNames()) {
      const fields = lastFieldsOf(msg);
      if (fields === null) continue;
      const cells = flattenRawFields(fields);
      if (cells.length === 0) continue;
      let num = 0;
      for (const c of cells) if (c.kind === 'number') num++;
      groups.push({ msg, label: msgLabel(msg, lang), total: cells.length, numeric: num, rows: cells });
      total += cells.length;
      numeric += num;
    }
    rawGroups = groups;
    rawTotal = total;
    rawNumeric = numeric;
  }

  const q = $derived(query.trim().toLowerCase());
  const filteredSnap = $derived.by(() => {
    if (q === '') return snapRows;
    return snapRows.filter((r) => r.raw.toLowerCase().includes(q) || r.name.toLowerCase().includes(q));
  });
  const filteredGroups = $derived.by(() => {
    if (q === '') return rawGroups;
    return rawGroups
      .map((g) => {
        const groupHit = g.msg.toLowerCase().includes(q) || g.label.toLowerCase().includes(q);
        const rows = groupHit ? g.rows : g.rows.filter((c) => c.path.toLowerCase().includes(q));
        return { ...g, rows };
      })
      .filter((g) => g.rows.length > 0);
  });
  const filteredRawCount = $derived(filteredGroups.reduce((n, g) => n + g.rows.length, 0));

  function toggleGroup(msg: string): void {
    collapsed = { ...collapsed, [msg]: !collapsed[msg] };
  }
  function isCollapsed(msg: string): boolean {
    // 搜索时强制展开，避免匹配到的行藏在已收起的组里
    return q === '' && collapsed[msg] === true;
  }

  onMount(() => {
    // 订阅全部消息：names=[] 表示全部（proto/raw.md），10 Hz/消息 足够 5 Hz 数值表刷新。
    setWant(wantId, [], RAW_WANT_HZ);
    refresh();
    const timer = window.setInterval(refresh, REFRESH_MS);
    return () => {
      window.clearInterval(timer);
      dropWant(wantId);
    };
  });
</script>

<div class="panel">
  <div class="head">
    <div class="titlebar">
      <span class="title">数值表</span>
      <span class="note">5 Hz · 全量字段</span>
    </div>
    <input
      class="filter"
      type="search"
      bind:value={query}
      placeholder="过滤消息名 / 字段名（如 ESC、voltages、servo）"
      aria-label="过滤数值表字段"
    />
    <div class="toggles">
      <label class="tog"><input type="checkbox" bind:checked={showSnapshot} /> 快照字段 {FIELDS.length}</label>
      <label class="tog"><input type="checkbox" bind:checked={showRaw} /> 原始消息字段</label>
    </div>
  </div>

  <div class="summary" role="status">
    <span>快照 <b>{FIELDS.length}</b> 项</span>
    <span>原始消息 <b>{rawGroups.length}</b> 种 / <b>{rawTotal}</b> 字段（数值 <b>{rawNumeric}</b>）</span>
    {#if q !== ''}
      <span class="filtered">筛选命中：快照 {filteredSnap.length} 项 · 原始 {filteredRawCount} 项</span>
    {/if}
  </div>

  {#if showSnapshot}
    <section class="section" aria-label="快照字段">
      <div class="shead">
        <span>快照字段</span>
        <span class="dim">后端归一化后的高频数值（固定 {FIELDS.length} 项）</span>
      </div>
      {#if filteredSnap.length === 0}
        <div class="empty">没有匹配「{query.trim()}」的快照字段</div>
      {:else}
        <div class="grid">
          {#each filteredSnap as r (r.id)}
            <div class="row">
              <span class="id">{r.id}</span>
              <span class="name" title={r.unknownSpec ? 'TODO(unknown-spec)：语义未定，恒为 0 属正常' : r.raw}>
                {r.name}{#if r.unknownSpec}<em>*</em>{/if}
              </span>
              <span class="val">{r.text}</span>
              <span class="unit">{r.unit}</span>
            </div>
          {/each}
        </div>
      {/if}
    </section>
  {/if}

  {#if showRaw}
    <section class="section" aria-label="全部消息原始字段">
      <div class="shead">
        <span>全部消息原始字段</span>
        <span class="dim">按消息分组 · 数组逐项展开 · 原始单位不做归一化 · 原始通道 10 Hz</span>
      </div>
      {#if rawGroups.length === 0}
        <div class="empty">等待原始消息…（本面板会自动订阅全部消息；断线或链路无数据时为空）</div>
      {:else if filteredGroups.length === 0}
        <div class="empty">没有匹配「{query.trim()}」的原始字段</div>
      {:else}
        {#each filteredGroups as g (g.msg)}
          <div class="msggrp">
            <button
              class="ghead"
              type="button"
              onclick={() => toggleGroup(g.msg)}
              title="展开 / 收起该消息的全部字段"
              aria-expanded={!isCollapsed(g.msg)}
            >
              <span class="chev">{isCollapsed(g.msg) ? '▸' : '▾'}</span>
              <span class="gname">{g.label}</span>
              <code class="gmsg">{g.msg}</code>
              <span class="gcount">
                {g.rows.length}{#if q === ''}
                  / {g.total}{/if} 字段 · 数值 {g.numeric}
              </span>
            </button>
            {#if !isCollapsed(g.msg)}
              <div class="rawgrid">
                {#each g.rows as c (c.path)}
                  <div class="rawrow" data-kind={c.kind}>
                    <span class="rpath" title={c.path}>{c.path}</span>
                    <span class="rval" title={c.text}>{c.text}</span>
                  </div>
                {/each}
              </div>
            {/if}
          </div>
        {/each}
      {/if}
    </section>
  {/if}

  <div class="foot">
    <div>
      原始字段直接来自各条 MAVLink 消息的 raw fields（原始单位，不做归一化；数组按下标、嵌套对象按路径展开，文本 / 布尔
      / null 一并列出）。字段集按实际收到的消息生成，随固件与飞行状态变化。
    </div>
    <div>
      快照字段是后端归一化后的 {FIELDS.length} 项高频数值；与原始字段有重叠是正常的（例如快照的电池电压为 V，原始 SYS_STATUS.voltage_battery
      为 mV）。
    </div>
    {#if showSnapshot}<div>
        <span class="star">*</span> 标记的是 frames.md §3 明确的不确定项（43/47/48/60），恒为 0 属正常，不代表飞控没数据。
      </div>{/if}
  </div>
</div>

<style>
  .panel {
    border-top: 1px solid #16232e;
    padding: 8px 12px calc(16px + env(safe-area-inset-bottom));
    color: #c9d7e2;
    font-size: 12px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px 12px;
    flex-wrap: wrap;
    padding: 4px 0 6px;
  }
  .titlebar {
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .title {
    font-size: 13px;
    font-weight: 600;
    color: #d6e6f5;
  }
  .note {
    color: #35d07f;
    font-size: 11px;
  }
  .filter {
    flex: 1;
    min-width: 180px;
    max-width: 360px;
    background: #081118;
    color: #d6e6f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    padding: 4px 8px;
    font-size: 11px;
  }
  .filter:focus {
    outline: 1px solid #3a8bb8;
    border-color: #3a8bb8;
  }
  .toggles {
    display: flex;
    gap: 10px;
    flex-wrap: wrap;
    align-items: center;
  }
  .tog {
    display: flex;
    align-items: center;
    gap: 4px;
    color: #8aa4bb;
    font-size: 11px;
    cursor: pointer;
  }
  .tog input {
    margin: 0;
    accent-color: #2f7ea8;
  }
  .summary {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 14px;
    padding: 4px 8px;
    margin-bottom: 8px;
    background: #0d1922;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    color: #8aa4bb;
    font-size: 11px;
  }
  .summary b {
    color: #d6e6f5;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .summary .filtered {
    color: #7fd3ff;
  }
  .section {
    margin-bottom: 10px;
  }
  .shead {
    display: flex;
    align-items: baseline;
    gap: 8px;
    flex-wrap: wrap;
    padding: 3px 0 4px;
    font-size: 12px;
    color: #a9c0d3;
    font-weight: 600;
  }
  .shead .dim {
    color: #536b80;
    font-weight: 400;
    font-size: 10px;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));
    gap: 2px 12px;
  }
  .row {
    display: grid;
    grid-template-columns: 26px minmax(0, 1fr) auto minmax(34px, max-content);
    align-items: baseline;
    gap: 4px;
    font-size: 12px;
    padding: 1px 0;
    border-bottom: 1px solid rgba(22, 35, 46, 0.55);
  }
  .id {
    color: #33475a;
    text-align: right;
  }
  .name {
    color: #8ea4b5;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .name em {
    color: #f0b429;
    font-style: normal;
    margin-left: 2px;
  }
  .val {
    color: #d0e2f0;
    font-variant-numeric: tabular-nums;
    text-align: right;
  }
  .unit {
    color: #4f667b;
    font-size: 11px;
  }
  .msggrp {
    border: 1px solid #1b2a36;
    border-radius: 3px;
    background: #0a131b;
    margin-bottom: 4px;
  }
  .ghead {
    width: 100%;
    display: flex;
    align-items: baseline;
    gap: 6px;
    flex-wrap: wrap;
    text-align: left;
    background: #0f1d28;
    border: none;
    border-bottom: 1px solid #16232e;
    color: #c9d7e2;
    padding: 4px 8px;
    cursor: pointer;
    font-size: 12px;
  }
  .ghead:hover {
    background: #132636;
  }
  .chev {
    color: #6c8399;
    width: 10px;
  }
  .gname {
    color: #d6e6f5;
    font-weight: 600;
  }
  .gmsg {
    color: #7fd3ff;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 11px;
  }
  .gcount {
    margin-left: auto;
    color: #6c8399;
    font-size: 10px;
    white-space: nowrap;
  }
  .rawgrid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(250px, 1fr));
    gap: 0 14px;
    padding: 2px 8px 4px;
  }
  .rawrow {
    display: grid;
    grid-template-columns: minmax(90px, 1fr) minmax(60px, auto);
    gap: 8px;
    align-items: baseline;
    padding: 1px 0;
    border-bottom: 1px solid rgba(22, 35, 46, 0.55);
    font-size: 11px;
  }
  .rpath {
    color: #8ea4b5;
    font-family: ui-monospace, Consolas, monospace;
    overflow-wrap: anywhere;
  }
  .rval {
    color: #d0e2f0;
    text-align: right;
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
    white-space: pre-wrap;
  }
  .rawrow[data-kind='boolean'] .rval {
    color: #7fd3ff;
  }
  .rawrow[data-kind='string'] .rval {
    color: #d6e6f5;
  }
  .rawrow[data-kind='null'] .rval {
    color: #4f667b;
  }
  .empty {
    color: #536b80;
    padding: 6px 0 10px;
    font-size: 11px;
  }
  .foot {
    color: #4f667b;
    font-size: 11px;
    line-height: 1.55;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .star {
    color: #f0b429;
  }
</style>
