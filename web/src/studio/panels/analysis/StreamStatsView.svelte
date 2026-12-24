<script lang="ts">
  /**
   * StreamStats 原生视图：DataFlash 消息流统计（条数 / 平均 Hz / 带宽 B/s / 总量占比 + 分窗速率曲线）。
   *
   * 数据来自 log.analyze("stream_stats") 的 Rust 模块（crates/logtools/src/stream_stats.rs）：
   * - rows：每个消息名一行（含 FMT 定义行与零记录定义；min_hz 过滤后），count/msg_size/total_bytes/hz/bytes_per_s/占比；
   * - composition：按 bits 或 messages 的构成（全量，不受 min_hz 影响）；
   * - rate：按 window_s 分箱的速率序列（总曲线 + 每条含 TimeUS 的消息），每序列 ≤2000 点（超过则等距抽稀）；
   * - warnings：解析不完整、时间窗排除 FMT/无时间戳记录、抽稀、无 TimeUS 等说明。
   *
   * 本视图只做参数输入、结果表格/卡片/曲线展示与 JSON/CSV 导出；不产生飞控参数，不提供“送入参数”。
   */
  import { onDestroy } from 'svelte';
  import { analysisState, runAnalysis, cancelAnalysis } from '../../analysisFeed.svelte.ts';
  import AnalysisChart from './AnalysisChart.svelte';
  import { copyText, downloadText } from './analysisExport';
  import { t, type MessageKey, type MessageParams } from '../../../lib/i18n/lang.svelte';

  let { logPath, logKind }: { logPath: string; logKind: string } = $props();

  interface RateSeries {
    name: string;
    time: number[];
    values: number[];
    raw_bins: number;
    decimated: boolean;
  }
  interface RateData {
    window_s: number;
    unit: string;
    max_points: number;
    total: RateSeries | null;
    messages: RateSeries[];
  }
  interface StatsRow {
    type_id: number;
    name: string;
    is_fmt: boolean;
    count: number;
    msg_size: number;
    total_bytes: number;
    total_bits: number;
    hz: number | null;
    bytes_per_s: number | null;
    bits_per_s: number | null;
    share_bytes_pct: number;
    share_count_pct: number;
    has_time: boolean;
    rate_eligible: boolean;
    first_time_s: number | null;
    last_time_s: number | null;
    span_s: number | null;
  }
  interface CompItem {
    name: string;
    value: number;
    pct: number;
  }
  interface StatsData {
    schema: number;
    kind: string;
    params: {
      window_s: number;
      unit: string;
      time_start_s: number | null;
      time_end_s: number | null;
      min_hz: number;
      include_series: boolean;
    };
    summary: {
      duration_s: number;
      data_start_s: number | null;
      data_end_s: number | null;
      window_start_s: number | null;
      window_end_s: number | null;
      windowed: boolean;
      total_messages: number;
      total_bytes: number;
      total_bits: number;
      data_records: number;
      records_in_window: number;
      fmt_records: number;
      format_count: number;
      row_count: number;
      excluded_by_min_hz: number;
      rate_message_count: number;
    };
    rows: StatsRow[];
    composition: { unit: string; total: number; items: CompItem[] };
    rate: RateData | null;
    warnings: string[];
  }

  const COMP_TOP = 12;

  let windowS = $state<string | number>(10);
  let unit = $state('bits');
  let timeStart = $state<string | number>('');
  let timeEnd = $state<string | number>('');
  let minHz = $state<string | number>(0);
  let includeSeries = $state(true);
  type UiNote = { key: MessageKey; params?: MessageParams };
  let note = $state<UiNote | null>(null);
  let expNote = $state<UiNote | null>(null);
  let nameFilter = $state('');
  let sortKey = $state('bytes_per_s');
  let sortDir = $state<'asc' | 'desc'>('desc');
  let selectedName = $state('');
  let showAllComp = $state(false);

  const job = $derived(
    analysisState.current['stream_stats'] ? analysisState.jobs[analysisState.current['stream_stats']] : undefined
  );
  const data = $derived(job && job.status === 'done' ? (job.result as unknown as StatsData) : null);
  const canRun = $derived(logKind === 'dataflash' && logPath !== '');
  const running = $derived(job?.status === 'running');

  const rate = $derived(data?.rate ?? null);
  const rateMessages = $derived(rate?.messages ?? []);
  const rateNameSet = $derived(new Set(rateMessages.map((m) => m.name)));
  const rowMap = $derived(new Map((data?.rows ?? []).map((r) => [r.name, r])));

  const defaultRateName = $derived.by(() => {
    let best = '';
    let bestSum = -Infinity;
    for (const m of rateMessages) {
      const sum = m.values.reduce((a, b) => a + b, 0);
      if (sum > bestSum) {
        bestSum = sum;
        best = m.name;
      }
    }
    return best;
  });
  const activeName = $derived(
    selectedName !== '' && rateMessages.some((m) => m.name === selectedName) ? selectedName : defaultRateName
  );
  const activeSeries = $derived(rateMessages.find((m) => m.name === activeName) ?? null);

  const unitText = $derived(data?.params.unit === 'messages' ? 'messages/s' : 'bits/s');
  const totalSeries = $derived.by(() => {
    const rt = rate?.total;
    if (!rt || rt.time.length === 0) return [];
    return [{ name: t('full.full-analysis-b.stream.series.total'), x: rt.time, y: rt.values as (number | null)[] }];
  });
  const msgSeries = $derived.by(() => {
    if (!activeSeries || activeSeries.time.length === 0) return [];
    return [{ name: activeSeries.name, x: activeSeries.time, y: activeSeries.values as (number | null)[] }];
  });

  const compSorted = $derived.by(() =>
    [...(data?.composition.items ?? [])].filter((i) => i.value > 0).sort((a, b) => b.value - a.value)
  );
  const compShown = $derived(showAllComp ? compSorted : compSorted.slice(0, COMP_TOP));
  const compRest = $derived.by(() => {
    if (showAllComp || compSorted.length <= COMP_TOP) return null;
    const rest = compSorted.slice(COMP_TOP);
    return {
      count: rest.length,
      value: rest.reduce((a, b) => a + b.value, 0),
      pct: rest.reduce((a, b) => a + b.pct, 0)
    };
  });
  const compMaxPct = $derived(compShown.length > 0 ? Math.max(...compShown.map((i) => i.pct)) : 0);
  const zeroCompCount = $derived((data?.composition.items ?? []).filter((i) => i.value === 0).length);

  const rowsView = $derived.by(() => {
    const all = data?.rows ?? [];
    const q = nameFilter.trim().toLowerCase();
    const filtered = q === '' ? all : all.filter((r) => r.name.toLowerCase().includes(q));
    const dir = sortDir === 'asc' ? 1 : -1;
    const out = [...filtered];
    out.sort((a, b) => {
      const c = compareRows(a, b, sortKey);
      return c !== 0 ? c * dir : a.type_id - b.type_id;
    });
    return out;
  });

  onDestroy(() => cancelAnalysis('stream_stats'));

  function num(v: string | number): number | null {
    if (v === '') return null;
    const n = Number(v);
    return Number.isFinite(n) ? n : null;
  }
  function fmtInt(v: number | null | undefined): string {
    if (v === null || v === undefined || !Number.isFinite(v)) return '—';
    return Math.round(v).toLocaleString('en-US');
  }
  function fmtNum(v: number | null | undefined, d = 2): string {
    if (v === null || v === undefined || !Number.isFinite(v)) return '—';
    return v.toLocaleString('en-US', { minimumFractionDigits: d, maximumFractionDigits: d });
  }
  function fmtHz(v: number | null | undefined): string {
    if (v === null || v === undefined || !Number.isFinite(v)) return '—';
    const a = Math.abs(v);
    const d = a >= 100 ? 1 : a >= 1 ? 2 : 3;
    return v.toLocaleString('en-US', { minimumFractionDigits: d, maximumFractionDigits: d });
  }
  function fmtBps(v: number | null | undefined): string {
    if (v === null || v === undefined || !Number.isFinite(v)) return '—';
    return v.toLocaleString('en-US', { minimumFractionDigits: 1, maximumFractionDigits: 1 });
  }
  function fmtBytesShort(v: number): string {
    if (!Number.isFinite(v)) return '—';
    if (v >= 1024 * 1024 * 1024) return (v / (1024 * 1024 * 1024)).toFixed(2) + ' GB';
    if (v >= 1024 * 1024) return (v / (1024 * 1024)).toFixed(2) + ' MB';
    if (v >= 1024) return (v / 1024).toFixed(1) + ' kB';
    return fmtInt(v) + ' B';
  }
  function fmtCompValue(value: number): string {
    if (data?.composition.unit === 'messages')
      return t('full.full-analysis-b.stream.unit.messages', { n: fmtInt(value) });
    return fmtInt(value) + ' bits';
  }
  function sortValue(r: StatsRow, key: string): number {
    switch (key) {
      case 'count':
        return r.count;
      case 'msg_size':
        return r.msg_size;
      case 'total_bytes':
        return r.total_bytes;
      case 'hz':
        return r.hz ?? -1;
      case 'bytes_per_s':
        return r.bytes_per_s ?? -1;
      case 'share_bytes_pct':
        return r.share_bytes_pct;
      case 'share_count_pct':
        return r.share_count_pct;
      default:
        return r.type_id;
    }
  }
  function compareRows(a: StatsRow, b: StatsRow, key: string): number {
    if (key === 'name') return a.name.localeCompare(b.name);
    return sortValue(a, key) - sortValue(b, key);
  }
  function sortBy(key: string): void {
    if (sortKey === key) {
      sortDir = sortDir === 'asc' ? 'desc' : 'asc';
    } else {
      sortKey = key;
      sortDir = key === 'name' ? 'asc' : 'desc';
    }
  }
  function arrow(key: string): string {
    return sortKey === key ? (sortDir === 'asc' ? ' ▲' : ' ▼') : '';
  }
  function pickRow(r: StatsRow): void {
    if (rateNameSet.has(r.name)) selectedName = r.name;
  }
  function resetParams(): void {
    windowS = 10;
    unit = 'bits';
    timeStart = '';
    timeEnd = '';
    minHz = 0;
    includeSeries = true;
    note = null;
  }
  function start(): void {
    note = null;
    expNote = null;
    const w = num(windowS);
    if (w === null || w < 0.1 || w > 3600) {
      note = { key: 'full.full-analysis-b.stream.err.window' };
      return;
    }
    const ts = num(timeStart);
    const te = num(timeEnd);
    if (ts !== null && ts < 0) {
      note = { key: 'full.full-analysis-b.stream.err.startNeg' };
      return;
    }
    if (te !== null && te < 0) {
      note = { key: 'full.full-analysis-b.stream.err.endNeg' };
      return;
    }
    if (ts !== null && te !== null && te <= ts) {
      note = { key: 'full.full-analysis-b.stream.err.endGt' };
      return;
    }
    const mh = num(minHz);
    if (mh !== null && mh < 0) {
      note = { key: 'full.full-analysis-b.stream.err.minHz' };
      return;
    }
    const p: Record<string, unknown> = { window_s: w, unit, min_hz: mh ?? 0, include_series: includeSeries };
    if (ts !== null) p.time_start_s = ts;
    if (te !== null) p.time_end_s = te;
    selectedName = '';
    showAllComp = false;
    runAnalysis('stream_stats', p);
  }

  function jsonText(): string {
    return data ? JSON.stringify(data, null, 2) : '';
  }
  function csvCell(v: string | number): string {
    const s = String(v);
    return /[",\r\n]/.test(s) ? '"' + s.replace(/"/g, '""') + '"' : s;
  }
  function rawNum(v: number | null | undefined): string {
    return v === null || v === undefined || !Number.isFinite(v) ? '' : String(v);
  }
  function rowsCsv(): string {
    const header = [
      t('full.full-analysis-b.stream.csv.message'),
      'type_id',
      t('full.full-analysis-b.stream.csv.isFmt'),
      t('full.full-analysis-b.stream.csv.count'),
      t('full.full-analysis-b.stream.csv.msgSize'),
      t('full.full-analysis-b.stream.csv.totalBytes'),
      t('full.full-analysis-b.stream.csv.totalBits'),
      t('full.full-analysis-b.stream.csv.avgHz'),
      t('full.full-analysis-b.stream.csv.bytesPerSec'),
      t('full.full-analysis-b.stream.csv.bitsPerSec'),
      t('full.full-analysis-b.stream.csv.shareBytesPct'),
      t('full.full-analysis-b.stream.csv.shareCountPct'),
      t('full.full-analysis-b.stream.csv.hasTimeUs'),
      t('full.full-analysis-b.stream.csv.rateEligible'),
      t('full.full-analysis-b.stream.csv.firstTime'),
      t('full.full-analysis-b.stream.csv.lastTime')
    ];
    const lines = [header.join(',')];
    for (const r of data?.rows ?? []) {
      lines.push(
        [
          csvCell(r.name),
          r.type_id,
          r.is_fmt ? 1 : 0,
          r.count,
          r.msg_size,
          r.total_bytes,
          r.total_bits,
          rawNum(r.hz),
          rawNum(r.bytes_per_s),
          rawNum(r.bits_per_s),
          rawNum(r.share_bytes_pct),
          rawNum(r.share_count_pct),
          r.rate_eligible ? 1 : 0,
          r.rate_eligible ? 1 : 0,
          rawNum(r.first_time_s),
          rawNum(r.last_time_s)
        ].join(',')
      );
    }
    return '\ufeff' + lines.join('\r\n') + '\r\n';
  }
  async function copyJson(): Promise<void> {
    if (!data) return;
    expNote = (await copyText(jsonText()))
      ? { key: 'full.full-analysis-b.stream.exp.copiedJson' }
      : { key: 'full.full-analysis-b.stream.exp.copyFail' };
  }
  function downloadJson(): void {
    if (!data) return;
    downloadText('stream_stats.json', jsonText(), 'application/json;charset=utf-8');
    expNote = { key: 'full.full-analysis-b.stream.exp.downloadedJson' };
  }
  async function copyCsv(): Promise<void> {
    if (!data) return;
    expNote = (await copyText(rowsCsv()))
      ? { key: 'full.full-analysis-b.stream.exp.copiedCsv' }
      : { key: 'full.full-analysis-b.stream.exp.copyFail' };
  }
  function downloadCsv(): void {
    if (!data) return;
    downloadText('stream_stats_rows.csv', rowsCsv(), 'text/csv;charset=utf-8');
    expNote = { key: 'full.full-analysis-b.stream.exp.downloadedCsv' };
  }
</script>

<div class="xv">
  {#if !canRun}
    <div class="hint">
      {logPath === ''
        ? t('full.full-analysis-b.stream.noLog')
        : t('full.full-analysis-b.stream.unsupported', { kind: logKind || t('full.full-analysis-b.stream.unknown') })}
    </div>
    <div class="hint dim small">
      {t('full.full-analysis-b.stream.intro')}
    </div>
  {:else}
    <div class="bar">
      <label>
        {t('full.full-analysis-b.stream.form.window')}<input
          type="number"
          min="0.1"
          max="3600"
          step="1"
          bind:value={windowS}
        />
      </label>
      <label>
        {t('full.full-analysis-b.stream.form.unit')}<select
          bind:value={unit}
          aria-label={t('full.full-analysis-b.stream.form.unitAria')}
        >
          <option value="bits">bits/s</option><option value="messages">messages/s</option>
        </select>
      </label>
      <label>
        {t('full.full-analysis-b.stream.form.timeStart')}<input
          type="number"
          min="0"
          step="1"
          placeholder={t('full.full-analysis-b.stream.form.timeStartPh')}
          bind:value={timeStart}
        />
      </label>
      <label>
        {t('full.full-analysis-b.stream.form.timeEnd')}<input
          type="number"
          min="0"
          step="1"
          placeholder={t('full.full-analysis-b.stream.form.timeEndPh')}
          bind:value={timeEnd}
        />
      </label>
      <label>
        {t('full.full-analysis-b.stream.form.minHz')}<input
          type="number"
          min="0"
          step="0.1"
          placeholder="0"
          bind:value={minHz}
        />
      </label>
      <label class="chk">
        <input type="checkbox" bind:checked={includeSeries} />{t('full.full-analysis-b.stream.form.includeSeries')}
      </label>
      <button class="btn primary" onclick={start} disabled={running}>
        {running ? t('full.full-analysis-b.stream.run.running') : t('full.full-analysis-b.stream.run.run')}
      </button>
      <button class="btn" onclick={resetParams} disabled={running}>{t('full.full-analysis-b.stream.run.reset')}</button>
      {#if job?.status === 'done'}<span class="ok">
          {t('full.full-analysis-b.stream.run.done', { ms: job.elapsedMs })}
        </span>{/if}
      {#if note}<span class="note">{t(note.key, note.params)}</span>{/if}
    </div>

    {#if running}
      <div class="runline">
        <span class="stage">
          {t('full.full-analysis-b.stream.running', {
            stage: job?.stage ?? t('full.full-analysis-b.stream.queued'),
            pct: (job?.pct ?? 0).toFixed(0)
          })}
        </span>
        <div class="prog"><div class="pfill" style="width:{Math.max(2, job?.pct ?? 0)}%"></div></div>
      </div>
    {/if}

    {#if job?.status === 'error'}
      <div class="errbox">
        {t('full.full-analysis-b.stream.failed', { error: job.error || t('full.full-analysis-b.stream.unknownError') })}
        <span class="dim">({job.code || 'error'})</span>
      </div>
    {/if}

    {#if data}
      <div class="summary">
        <span><b>{t('full.full-analysis-b.stream.summary.log')}</b> {logPath}</span>
        <span><b>{t('full.full-analysis-b.stream.summary.window')}</b> {fmtNum(data.params.window_s, 1)} s</span>
        <span><b>{t('full.full-analysis-b.stream.summary.unit')}</b> {unitText}</span>
        {#if data.params.min_hz > 0}<span>
            <b>{t('full.full-analysis-b.stream.summary.minHz')}</b> ≥ {fmtNum(data.params.min_hz, 2)} Hz
          </span>{/if}
        {#if data.summary.windowed}<span>
            <b>{t('full.full-analysis-b.stream.summary.timeWindow')}</b>
            {t('full.full-analysis-b.stream.summary.enabled')}
          </span>{/if}
        <span><b>{t('full.full-analysis-b.stream.summary.elapsed')}</b> {job?.elapsedMs ?? 0} ms</span>
      </div>

      {#if data.warnings?.length}
        <div class="warnbox">
          {#each data.warnings as w, i (i)}<div>· {w}</div>{/each}
        </div>
      {/if}

      <div class="cards">
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.stream.card.range')}</span>
          <span class="cv">
            {fmtNum(data.summary.window_start_s, 2)}–{fmtNum(data.summary.window_end_s, 2)} <i>s</i>
          </span>
          <span class="cs">
            {t('full.full-analysis-b.stream.card.rangeDetail', {
              duration: fmtNum(data.summary.duration_s, 3),
              scope: data.summary.windowed
                ? t('full.full-analysis-b.stream.scope.windowed')
                : t('full.full-analysis-b.stream.scope.full')
            })}
          </span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.stream.card.totalRecords')}</span>
          <span class="cv">
            {fmtInt(data.summary.total_messages)} <i>{t('full.full-analysis-b.stream.unit.records')}</i>
          </span>
          <span class="cs">
            {t('full.full-analysis-b.stream.card.dataFmt', {
              data: fmtInt(data.summary.records_in_window),
              fmt: fmtInt(data.summary.fmt_records)
            })}
          </span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.stream.card.totalTraffic')}</span>
          <span class="cv">{fmtBytesShort(data.summary.total_bytes)}</span>
          <span class="cs">
            {t('full.full-analysis-b.stream.card.trafficDetail', {
              bytes: fmtInt(data.summary.total_bytes),
              bits: fmtInt(data.summary.total_bits),
              records: fmtInt(data.summary.data_records)
            })}
          </span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.stream.card.streams')}</span>
          <span class="cv">{fmtInt(data.summary.row_count)} <i>{t('full.full-analysis-b.stream.unit.rows')}</i></span>
          <span class="cs">
            {t('full.full-analysis-b.stream.card.streamsDetail', {
              curves: fmtInt(data.summary.rate_message_count),
              hidden: fmtInt(data.summary.excluded_by_min_hz)
            })}
          </span>
        </div>
      </div>

      <div class="acts export">
        <button class="btn" onclick={() => void copyJson()}>{t('full.full-analysis-b.stream.export.copyJson')}</button>
        <button class="btn" onclick={downloadJson}>{t('full.full-analysis-b.stream.export.downloadJson')}</button>
        <button class="btn" onclick={() => void copyCsv()}>{t('full.full-analysis-b.stream.export.copyCsv')}</button>
        <button class="btn" onclick={downloadCsv}>{t('full.full-analysis-b.stream.export.downloadCsv')}</button>
        {#if expNote}<span class="ok small">{t(expNote.key, expNote.params)}</span>{/if}
      </div>

      <div class="panel">
        <div class="phrow">
          <span class="ph">
            {t('full.full-analysis-b.stream.total.title', { window: fmtNum(data.params.window_s, 1), unit: unitText })}
          </span>
          {#if rate}
            <span class="dim small">
              {t('full.full-analysis-b.stream.total.sub', {
                series: rate.messages.length,
                points: rate.max_points
              })}{rate.total?.decimated ? t('full.full-analysis-b.stream.total.decimatedSuffix') : ''}
            </span>
          {/if}
        </div>
        {#if rate && rate.total && totalSeries.length > 0}
          <AnalysisChart
            title=""
            xLabel={t('full.full-analysis-b.stream.chart.xTime')}
            yLabel={unitText}
            series={totalSeries}
            height={200}
          />
          {#if rate.total.decimated}
            <div class="dim small">
              {t('full.full-analysis-b.stream.total.decimatedNote', {
                raw: fmtInt(rate.total.raw_bins),
                points: rate.max_points
              })}
            </div>
          {/if}
        {:else if !data.params.include_series}
          <div class="dim small">{t('full.full-analysis-b.stream.total.noSeries')}</div>
        {:else}
          <div class="dim small">{t('full.full-analysis-b.stream.total.noTimeUs')}</div>
        {/if}
      </div>

      {#if rate && rate.messages.length > 0}
        <div class="panel">
          <div class="phrow">
            <span class="ph">{t('full.full-analysis-b.stream.perMessage.title')}</span>
            <label class="sel">
              {t('full.full-analysis-b.stream.perMessage.label')}
              <select
                value={activeName}
                onchange={(e) => (selectedName = e.currentTarget.value)}
                aria-label={t('full.full-analysis-b.stream.perMessage.aria')}
              >
                {#each rate.messages as m (m.name)}<option value={m.name}>{m.name}</option>{/each}
              </select>
            </label>
          </div>
          {#if activeSeries}
            <AnalysisChart
              title=""
              xLabel={t('full.full-analysis-b.stream.chart.xTime')}
              yLabel={unitText}
              series={msgSeries}
              height={165}
            />
            <div class="dim small">
              {t('full.full-analysis-b.stream.perMessage.stats', {
                name: activeSeries.name,
                hz: fmtHz(rowMap.get(activeSeries.name)?.hz),
                peak: fmtBps(Math.max(...activeSeries.values)),
                unit: unitText,
                raw: fmtInt(activeSeries.raw_bins)
              })}
              {activeSeries.decimated
                ? t('full.full-analysis-b.stream.perMessage.decimated', { points: rate.max_points })
                : t('full.full-analysis-b.stream.perMessage.notDecimated')}
            </div>
          {:else}
            <div class="dim small">{t('full.full-analysis-b.stream.perMessage.empty')}</div>
          {/if}
        </div>
      {/if}

      <div class="panel">
        <div class="phrow">
          <span class="ph">
            {t('full.full-analysis-b.stream.comp.title', {
              unit:
                data.composition.unit === 'messages'
                  ? t('full.full-analysis-b.stream.comp.unitMessages')
                  : t('full.full-analysis-b.stream.comp.unitBits'),
              count: fmtInt(data.composition.items.length),
              zeros: zeroCompCount > 0 ? t('full.full-analysis-b.stream.comp.zeros', { n: zeroCompCount }) : '',
              total: fmtCompValue(data.composition.total)
            })}
          </span>
          {#if compSorted.length > COMP_TOP}
            <button class="btn tiny" onclick={() => (showAllComp = !showAllComp)}>
              {showAllComp
                ? t('full.full-analysis-b.stream.comp.showTop', { n: COMP_TOP })
                : t('full.full-analysis-b.stream.comp.showAll', { n: compSorted.length })}
            </button>
          {/if}
        </div>
        {#if compShown.length === 0}
          <div class="dim small">{t('full.full-analysis-b.stream.comp.empty')}</div>
        {:else}
          <div class="comp">
            {#each compShown as it (it.name)}
              <div
                class="crow"
                class:sel={rateNameSet.has(it.name) && it.name === activeName}
                title={t('full.full-analysis-b.stream.comp.itemTitle', {
                  name: it.name,
                  value: fmtCompValue(it.value),
                  pct: it.pct.toFixed(3)
                })}
              >
                <span class="cname mono">{it.name}</span>
                <span class="ctrack">
                  <span class="cfill" style="width:{Math.max(2, compMaxPct > 0 ? (it.pct / compMaxPct) * 100 : 0)}%"
                  ></span>
                </span>
                <span class="cval">{fmtCompValue(it.value)}</span>
                <span class="cpct">{it.pct.toFixed(2)}%</span>
              </div>
            {/each}
            {#if compRest}
              <div
                class="crow rest"
                title={t('full.full-analysis-b.stream.comp.restTitle', {
                  count: compRest.count,
                  pct: compRest.pct.toFixed(2)
                })}
              >
                <span class="cname">{t('full.full-analysis-b.stream.comp.rest', { count: compRest.count })}</span>
                <span class="ctrack"><span class="cfill rest"></span></span>
                <span class="cval">{fmtCompValue(compRest.value)}</span>
                <span class="cpct">{compRest.pct.toFixed(2)}%</span>
              </div>
            {/if}
          </div>
          <div class="dim small">
            {t('full.full-analysis-b.stream.comp.note')}
          </div>
        {/if}
      </div>

      <div class="panel">
        <div class="phrow">
          <span class="ph">{t('full.full-analysis-b.stream.streams.title')}</span>
          <span class="tbltools">
            <input
              type="search"
              placeholder={t('full.full-analysis-b.stream.streams.filterPh')}
              bind:value={nameFilter}
              aria-label={t('full.full-analysis-b.stream.streams.filterAria')}
            />
            <span class="dim small">
              {t('full.full-analysis-b.stream.streams.showing', {
                shown: rowsView.length,
                total: data.rows.length
              })}{data.summary.excluded_by_min_hz > 0
                ? t('full.full-analysis-b.stream.streams.hiddenByMin', { n: data.summary.excluded_by_min_hz })
                : ''}
            </span>
          </span>
        </div>
        <div class="tblwrap">
          <table class="tbl">
            <thead>
              <tr>
                <th>
                  <button class="thbtn" onclick={() => sortBy('name')}>
                    {t('full.full-analysis-b.stream.th.message')}{arrow('name')}
                  </button>
                </th>
                <th class="num">
                  <button class="thbtn num" onclick={() => sortBy('count')}>
                    {t('full.full-analysis-b.stream.th.count')}{arrow('count')}
                  </button>
                </th>
                <th class="num">
                  <button class="thbtn num" onclick={() => sortBy('msg_size')}>
                    {t('full.full-analysis-b.stream.th.msgSize')}{arrow('msg_size')}
                  </button>
                </th>
                <th class="num">
                  <button class="thbtn num" onclick={() => sortBy('total_bytes')}>
                    {t('full.full-analysis-b.stream.th.totalBytes')}{arrow('total_bytes')}
                  </button>
                </th>
                <th class="num">
                  <button class="thbtn num" onclick={() => sortBy('hz')}>
                    {t('full.full-analysis-b.stream.th.avgHz')}{arrow('hz')}
                  </button>
                </th>
                <th class="num">
                  <button class="thbtn num" onclick={() => sortBy('bytes_per_s')}>B/s{arrow('bytes_per_s')}</button>
                </th>
                <th class="num">
                  <button class="thbtn num" onclick={() => sortBy('share_bytes_pct')}>
                    {t('full.full-analysis-b.stream.th.shareBytes')}{arrow('share_bytes_pct')}
                  </button>
                </th>
                <th class="num">
                  <button class="thbtn num" onclick={() => sortBy('share_count_pct')}>
                    {t('full.full-analysis-b.stream.th.shareCount')}{arrow('share_count_pct')}
                  </button>
                </th>
              </tr>
            </thead>
            <tbody>
              {#each rowsView as r (r.name)}
                <tr
                  class:sel={activeSeries !== null && r.name === activeName}
                  class:fmt={r.is_fmt}
                  class:clickable={rateNameSet.has(r.name)}
                  onclick={() => pickRow(r)}
                  title={rateNameSet.has(r.name)
                    ? t('full.full-analysis-b.stream.row.titleCurve', { name: r.name })
                    : r.rate_eligible
                      ? t('full.full-analysis-b.stream.row.titleNoSeries', { name: r.name })
                      : t('full.full-analysis-b.stream.row.titleNoTimeUs', { name: r.name })}
                >
                  <td class="mono nm">
                    {r.name}{#if r.is_fmt}<span class="tag">FMT</span>{/if}{#if rateNameSet.has(r.name)}<span
                        class="tag curve"
                      >
                        {t('full.full-analysis-b.stream.tag.curve')}
                      </span>{/if}
                  </td>
                  <td class="num">{fmtInt(r.count)}</td>
                  <td class="num">{fmtInt(r.msg_size)}</td>
                  <td class="num">{fmtInt(r.total_bytes)}</td>
                  <td class="num">{fmtHz(r.hz)}</td>
                  <td class="num">{fmtBps(r.bytes_per_s)}</td>
                  <td class="num">{fmtNum(r.share_bytes_pct, 2)}%</td>
                  <td class="num">{fmtNum(r.share_count_pct, 2)}%</td>
                </tr>
              {:else}
                <tr><td colspan="8" class="dim">{t('full.full-analysis-b.stream.table.empty')}</td></tr>
              {/each}
            </tbody>
          </table>
        </div>
        <div class="dim small">
          {t('full.full-analysis-b.stream.foot.a')} <span class="mono">TimeUS</span>
          {t('full.full-analysis-b.stream.foot.b')}
        </div>
      </div>
    {:else if !running && job?.status !== 'error'}
      <div class="hint">
        {t('full.full-analysis-b.stream.intro.empty')}
      </div>
    {/if}
  {/if}
</div>

<style>
  .xv {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    padding: 8px 10px 16px;
    color: #c9d5e1;
    font-size: 11px;
    display: flex;
    flex-direction: column;
    gap: 7px;
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 5px 9px;
    padding: 6px 8px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 5px;
  }
  .bar label {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: #8ea4b5;
    white-space: nowrap;
  }
  .bar label.chk {
    gap: 3px;
    cursor: pointer;
  }
  .bar input[type='number'] {
    width: 70px;
    font: inherit;
    font-size: 11px;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 4px;
  }
  .bar input[type='checkbox'] {
    accent-color: #4aa3ff;
    margin: 0;
  }
  .bar select,
  .sel select,
  .tbltools input {
    font: inherit;
    font-size: 11px;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 4px;
  }
  .btn {
    font: inherit;
    font-size: 11px;
    color: #b8c7d6;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 4px;
    padding: 3px 9px;
    cursor: pointer;
    white-space: nowrap;
  }
  .btn:hover:not(:disabled) {
    color: #e6eef7;
    border-color: #2f6fa8;
  }
  .btn:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }
  .btn.primary {
    color: #06090d;
    background: #4aa3ff;
    border-color: #4aa3ff;
    font-weight: 600;
  }
  .btn.tiny {
    font-size: 10px;
    padding: 1px 6px;
  }
  .runline {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 2px 2px;
  }
  .stage {
    color: #8ea4b5;
  }
  .prog {
    flex: 1 1 auto;
    max-width: 260px;
    height: 6px;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    overflow: hidden;
  }
  .pfill {
    height: 100%;
    background: #4aa3ff;
    transition: width 0.2s;
  }
  .ok {
    color: #35d07f;
  }
  .note {
    color: #ffb020;
  }
  .dim {
    color: #5d7486;
  }
  .small {
    font-size: 10px;
    line-height: 1.6;
  }
  .hint {
    color: #8ea4b5;
    line-height: 1.7;
    padding: 6px 2px;
  }
  .errbox {
    padding: 5px 7px;
    color: #ffb3b3;
    background: #1a0a0a;
    border: 1px solid #4a1212;
    border-radius: 4px;
    line-height: 1.6;
  }
  .warnbox {
    padding: 5px 7px;
    color: #e3c98e;
    background: #1a1307;
    border: 1px solid #38290f;
    border-radius: 4px;
    line-height: 1.6;
  }
  .summary {
    display: flex;
    flex-wrap: wrap;
    gap: 3px 12px;
    color: #8ea4b5;
    line-height: 1.6;
  }
  .summary b {
    color: #c9d5e1;
  }
  .cards {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
  }
  .card {
    flex: 1 1 170px;
    min-width: 150px;
    padding: 4px 7px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .cl {
    color: #5d7486;
    font-size: 10px;
  }
  .cv {
    color: #e6eef7;
    font-size: 13px;
    font-weight: 600;
  }
  .cv i {
    font-style: normal;
    font-weight: 400;
    font-size: 9px;
    color: #5d7486;
  }
  .cs {
    color: #5d7486;
    font-size: 9.5px;
    line-height: 1.5;
  }
  .acts {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 5px;
  }
  .panel {
    min-width: 0;
    padding: 6px 8px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
  }
  .phrow {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 3px 8px;
    margin-bottom: 4px;
  }
  .ph {
    color: #8ea4b5;
    font-size: 10.5px;
    line-height: 1.5;
  }
  .sel {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: #8ea4b5;
    font-size: 10.5px;
    white-space: nowrap;
  }
  .comp {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .crow {
    display: grid;
    grid-template-columns: 96px minmax(40px, 1fr) 104px 58px;
    align-items: center;
    gap: 6px;
    padding: 1px 3px;
    border-radius: 3px;
    line-height: 1.6;
  }
  .crow.sel {
    background: #0d1c29;
  }
  .crow.rest {
    color: #8ea4b5;
  }
  .cname {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: #c9d5e1;
  }
  .crow.sel .cname {
    color: #9fd0ff;
  }
  .ctrack {
    height: 7px;
    background: #070d13;
    border: 1px solid #14222d;
    border-radius: 3px;
    overflow: hidden;
  }
  .cfill {
    display: block;
    height: 100%;
    min-width: 2px;
    background: #4aa3ff;
  }
  .cfill.rest {
    width: 100%;
    background: #2c4a60;
  }
  .cval {
    text-align: right;
    color: #9db1c2;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .cpct {
    text-align: right;
    color: #8ea4b5;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .tbltools {
    display: inline-flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 6px;
  }
  .tbltools input {
    width: 130px;
  }
  .tblwrap {
    max-height: 310px;
    overflow: auto;
    border: 1px solid #101a24;
    border-radius: 3px;
  }
  .tbl {
    width: 100%;
    border-collapse: collapse;
    font-size: 10.5px;
  }
  .tbl th {
    position: sticky;
    top: 0;
    z-index: 1;
    text-align: left;
    color: #5d7486;
    font-weight: 400;
    padding: 2px 6px 2px 5px;
    background: #0a1219;
    border-bottom: 1px solid #1b2a36;
    white-space: nowrap;
  }
  .tbl th .thbtn {
    font: inherit;
    color: inherit;
    background: none;
    border: none;
    padding: 0;
    cursor: pointer;
    white-space: nowrap;
  }
  .tbl th .thbtn:hover {
    color: #b8c7d6;
  }
  .tbl th .thbtn.num {
    text-align: right;
  }
  .tbl td {
    padding: 2px 6px 2px 5px;
    border-bottom: 1px solid #0f1c27;
    color: #9db1c2;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }
  .tbl td.num,
  .tbl th.num {
    text-align: right;
  }
  .tbl .mono {
    font-family: ui-monospace, Consolas, monospace;
    color: #b8c7d6;
  }
  .tbl .nm {
    color: #dbe2ee;
  }
  .tbl tr.clickable {
    cursor: pointer;
  }
  .tbl tbody tr:hover {
    background: #0d1822;
  }
  .tbl tr.sel {
    background: #0d1c29;
  }
  .tbl tr.sel td {
    color: #c9d5e1;
  }
  .tbl tr.sel .mono {
    color: #9fd0ff;
  }
  .tbl tr.fmt td {
    color: #6d8294;
  }
  .tag {
    display: inline-block;
    margin-left: 4px;
    font-size: 8.5px;
    line-height: 1.5;
    color: #9c8253;
    background: #1a1307;
    border: 1px solid #38290f;
    border-radius: 3px;
    padding: 0 3px;
    vertical-align: 1px;
  }
  .tag.curve {
    color: #6fa8d8;
    background: #0e1d2b;
    border-color: #1e3a52;
  }
  @media (max-width: 600px) {
    .crow {
      grid-template-columns: 72px minmax(30px, 1fr) 86px 50px;
      gap: 4px;
    }
    .tblwrap {
      max-height: 250px;
    }
  }
</style>
