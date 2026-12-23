<script lang="ts">
  import { measureLog, setCursor, type SeriesGroup } from '../logFeed';
  import type { LogMeasureFrame } from '../../lib/decode';

  let { path, groups, zoom }: { path: string; groups: SeriesGroup[]; zoom: (start: number, end: number) => void } =
    $props();
  type Mark = { name: string; start: number; end: number };
  let a = $state<number | null>(null);
  let b = $state<number | null>(null);
  let picking = $state(false);
  let marks = $state<Mark[]>([]);
  let name = $state('');
  let rows = $state.raw<LogMeasureFrame['rows']>([]);
  let note = $state('');
  const fields = $derived(JSON.stringify(groups.flatMap((g) => g.fields.map((field) => ({ msg: g.msg, field })))));
  const start = $derived(Math.min(a ?? 0, b ?? 0));
  const end = $derived(Math.max(a ?? 0, b ?? 0));
  const seconds = (t: number) => (t / 1e6).toFixed(4);
  const fmt = (v: number) => Number(v.toPrecision(6)).toString();

  export function overlay() {
    return { a, b, marks };
  }

  export function pick(t: number) {
    if (!picking) return false;
    if (a === null) a = t;
    else if (a !== t) {
      b = t;
      picking = false;
    }
    setCursor(t);
    return true;
  }

  function clear() {
    picking = false;
    a = b = null;
    name = '';
    setCursor(null);
  }

  function jump(mark: Mark) {
    clear();
    a = mark.start;
    b = mark.end;
    zoom(mark.start, mark.end);
    setCursor(mark.start);
  }

  $effect(() => {
    rows = [];
    note = '';
    if (a === null || b === null || fields === '[]') return;
    let active = true;
    note = '正在统计原始样本…';
    measureLog(path, start, end, JSON.parse(fields))
      .then((result) => {
        if (!active) return;
        rows = result;
        note = '';
      })
      .catch((e) => {
        if (active) note = e.message;
      });
    return () => {
      active = false;
    };
  });
</script>

<div class="measure" hidden={!groups.length}>
  <div class="tools">
    <button
      class:on={picking}
      onclick={() => {
        const next = !picking;
        clear();
        picking = next;
      }}
    >
      {picking ? '取消测量' : b === null ? '测量' : '重新测量'}
    </button>
    {#if picking}<span role="status">请在曲线上点选 {a === null ? 'A' : 'B'} 点</span>{/if}
    {#if a !== null}<span class="a">A {seconds(a)} s</span>{/if}
    {#if a !== null && b !== null}
      <span class="b">B {seconds(b)} s</span>
      <strong>Δt {seconds(end - start)} s</strong>
      <button onclick={() => zoom(start, end)}>放大区间</button>
      <input aria-label="异常区间名称" placeholder="异常名称" maxlength="40" bind:value={name} />
      <button
        disabled={marks.some((m) => m.start === start && m.end === end)}
        onclick={() => {
          marks.push({ start, end, name: name.trim() || '异常 ' + seconds(start) + ' s' });
          name = '';
        }}
      >
        标为异常
      </button>
      <button onclick={clear}>清除游标</button>
    {/if}
    {#if marks.length}
      <select
        aria-label="跳转异常区间"
        onchange={(e) => {
          const el = e.currentTarget;
          const mark = marks[el.selectedIndex - 1];
          if (mark) jump(mark);
          el.selectedIndex = 0;
        }}
      >
        <option>异常区间 · {marks.length}</option>
        {#each marks as mark, i (i)}
          <option>{mark.name} · {seconds(mark.start)}–{seconds(mark.end)} s</option>
        {/each}
      </select>
      {#if b !== null && marks.some((m) => m.start === start && m.end === end)}
        <button onclick={() => (marks = marks.filter((m) => m.start !== start || m.end !== end))}>移除标记</button>
      {/if}
      <span>仅当前日志</span>
    {/if}
    {#if note}<span role="status">{note}</span>{/if}
  </div>
  {#if rows.length}
    <div class="results">
      <table aria-label="原始样本区间统计">
        <thead>
          <tr>
            <th>曲线</th><th>样本数</th><th>首值</th><th>末值</th><th>末 − 首</th><th>最小</th><th>最大</th><th>
              均值
            </th>
          </tr>
        </thead>
        <tbody>
          {#each rows as row, i (i)}
            {@const s = row.stats}
            <tr>
              <td>{row.msg}.{row.field}</td>
              {#if s}
                <td>{s.count}</td><td>{fmt(s.first)}</td><td>{fmt(s.last)}</td><td>{fmt(s.last - s.first)}</td>
                <td>{fmt(s.min)}</td><td>{fmt(s.max)}</td><td>{fmt(s.mean)}</td>
              {:else}<td colspan="7">区间内无有效样本</td>{/if}
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</div>

<style>
  .measure {
    flex: none;
    font-size: 12px;
    color: #aeccdf;
    font-variant-numeric: tabular-nums;
  }
  .tools {
    display: flex;
    flex-wrap: wrap;
    gap: 5px 9px;
    align-items: center;
    padding: 4px;
  }
  button,
  input,
  select {
    background: #102232;
    border: 1px solid #315065;
    color: inherit;
    border-radius: 4px;
    font: inherit;
    padding: 4px 7px;
    max-width: 16em;
  }
  input {
    width: 9em;
  }
  button {
    cursor: pointer;
  }
  button:disabled {
    opacity: 0.5;
  }
  .on,
  strong {
    color: #66e4ae;
  }
  .a {
    color: #5edfff;
  }
  .b {
    color: #fbc671;
  }
  .results {
    overflow: auto;
    max-height: min(150px, 22vh);
  }
  table {
    width: 100%;
    border-collapse: collapse;
    white-space: nowrap;
  }
  th,
  td {
    text-align: right;
    padding: 3px 7px;
    border-bottom: 1px solid #203444;
  }
  th {
    position: sticky;
    top: 0;
    background: #142638;
  }
  th:first-child,
  td:first-child {
    text-align: left;
  }

  @media (orientation: landscape) and (pointer: coarse) {
    .tools {
      flex-wrap: nowrap;
      overflow-x: auto;
      white-space: nowrap;
      padding: 2px;
    }
    .tools > * {
      flex-shrink: 0;
    }
    .results {
      max-height: 17vh;
    }
  }
</style>
