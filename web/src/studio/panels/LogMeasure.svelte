<script lang="ts">
  import { measureLog, setCursor, type SeriesGroup } from '../logFeed';
  import type { LogMeasureFrame } from '../../lib/decode';
  import { t, type MessageKey } from '../../lib/i18n/lang.svelte';

  let { path, groups, zoom }: { path: string; groups: SeriesGroup[]; zoom: (start: number, end: number) => void } =
    $props();
  type Mark = { name: string; start: number; end: number };
  let a = $state<number | null>(null);
  let b = $state<number | null>(null);
  let picking = $state(false);
  let marks = $state<Mark[]>([]);
  let name = $state('');
  let rows = $state.raw<LogMeasureFrame['rows']>([]);
  /** 状态提示：存 key（或后端原始消息），切换语言时重新渲染 */
  type Note = { key: MessageKey } | { raw: string };
  let note = $state<Note | null>(null);
  function noteText(n: Note | null): string {
    if (n === null) return '';
    return 'key' in n ? t(n.key) : n.raw;
  }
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
    note = null;
    if (a === null || b === null || fields === '[]') return;
    let active = true;
    note = { key: 'full.full-rest-b.logMeasure.measuring' };
    measureLog(path, start, end, JSON.parse(fields))
      .then((result) => {
        if (!active) return;
        rows = result;
        note = null;
      })
      .catch((e) => {
        if (active) note = { raw: e.message };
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
      {picking
        ? t('full.full-rest-b.logMeasure.cancelPick')
        : b === null
          ? t('full.full-rest-b.logMeasure.measure')
          : t('full.full-rest-b.logMeasure.remeasure')}
    </button>
    {#if picking}<span role="status">
        {t('full.full-rest-b.logMeasure.pickPoint', { point: a === null ? 'A' : 'B' })}
      </span>{/if}
    {#if a !== null}<span class="a">A {seconds(a)} s</span>{/if}
    {#if a !== null && b !== null}
      <span class="b">B {seconds(b)} s</span>
      <strong>Δt {seconds(end - start)} s</strong>
      <button onclick={() => zoom(start, end)}>{t('full.full-rest-b.logMeasure.zoomRange')}</button>
      <input
        aria-label={t('full.full-rest-b.logMeasure.rangeNameAria')}
        placeholder={t('full.full-rest-b.logMeasure.rangeNamePlaceholder')}
        maxlength="40"
        bind:value={name}
      />
      <button
        disabled={marks.some((m) => m.start === start && m.end === end)}
        onclick={() => {
          marks.push({
            start,
            end,
            name: name.trim() || t('full.full-rest-b.logMeasure.defaultMark', { seconds: seconds(start) })
          });
          name = '';
        }}
      >
        {t('full.full-rest-b.logMeasure.markAnomaly')}
      </button>
      <button onclick={clear}>{t('full.full-rest-b.logMeasure.clearCursors')}</button>
    {/if}
    {#if marks.length}
      <select
        aria-label={t('full.full-rest-b.logMeasure.jumpAria')}
        onchange={(e) => {
          const el = e.currentTarget;
          const mark = marks[el.selectedIndex - 1];
          if (mark) jump(mark);
          el.selectedIndex = 0;
        }}
      >
        <option>{t('full.full-rest-b.logMeasure.ranges', { count: marks.length })}</option>
        {#each marks as mark, i (i)}
          <option>{mark.name} · {seconds(mark.start)}–{seconds(mark.end)} s</option>
        {/each}
      </select>
      {#if b !== null && marks.some((m) => m.start === start && m.end === end)}
        <button onclick={() => (marks = marks.filter((m) => m.start !== start || m.end !== end))}>
          {t('full.full-rest-b.logMeasure.removeMark')}
        </button>
      {/if}
      <span>{t('full.full-rest-b.logMeasure.currentLogOnly')}</span>
    {/if}
    {#if note}<span role="status">{noteText(note)}</span>{/if}
  </div>
  {#if rows.length}
    <div class="results">
      <table aria-label={t('full.full-rest-b.logMeasure.tableAria')}>
        <thead>
          <tr>
            <th>{t('full.full-rest-b.logMeasure.col.curve')}</th><th>
              {t('full.full-rest-b.logMeasure.col.samples')}
            </th><th>{t('full.full-rest-b.logMeasure.col.first')}</th><th>
              {t('full.full-rest-b.logMeasure.col.last')}
            </th><th>{t('full.full-rest-b.logMeasure.col.delta')}</th><th>
              {t('full.full-rest-b.logMeasure.col.min')}
            </th><th>{t('full.full-rest-b.logMeasure.col.max')}</th><th>
              {t('full.full-rest-b.logMeasure.col.mean')}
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
              {:else}<td colspan="7">{t('full.full-rest-b.logMeasure.noSamples')}</td>{/if}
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
