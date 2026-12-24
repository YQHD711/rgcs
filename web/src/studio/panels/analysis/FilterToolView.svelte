<script lang="ts">
  /** FilterTool 原生视图：低通/陷波 Bode + 速率 PID 响应 + .param 导出（无日志也可用）。 */
  import { onDestroy } from 'svelte';
  import { analysisState, runAnalysis, cancelAnalysis } from '../../analysisFeed.svelte.ts';
  import AnalysisChart from './AnalysisChart.svelte';
  import { copyText, downloadText } from './analysisExport';
  import { t, type MessageKey, type MessageParams } from '../../../lib/i18n/lang.svelte';

  let { logPath, logKind }: { logPath: string; logKind: string } = $props();
  let axis = $state('roll');
  let filtering = $state('pre');
  let useLog = $state(false);
  let gyroFilter = $state<string | number>(20);
  let n1on = $state(false);
  let n1freq = $state<string | number>(80);
  let n1bw = $state<string | number>(40);
  let n1att = $state<string | number>(40);
  let n1hm = $state<string | number>(1);
  let n2on = $state(false);
  let n2freq = $state<string | number>(160);
  let n2bw = $state<string | number>(20);
  let n2att = $state<string | number>(40);
  let n2hm = $state<string | number>(1);
  type UiNote = { key: MessageKey; params?: MessageParams };
  let note = $state<UiNote | null>(null);

  interface FTData {
    filters?: {
      name?: string;
      enabled?: boolean;
      freq_hz?: number[];
      magnitude_db?: (number | null)[];
      phase_deg?: (number | null)[];
    }[];
    combined?: { freq_hz?: number[]; magnitude_db?: (number | null)[]; phase_deg?: (number | null)[] };
    pid_response?: {
      axis?: string;
      filtering?: string;
      freq_hz?: number[];
      magnitude_db?: (number | null)[];
      phase_deg?: (number | null)[];
    };
    export?: { param_text?: string };
    warnings?: string[];
  }
  const job = $derived(
    analysisState.current['filter_tool'] ? analysisState.jobs[analysisState.current['filter_tool']] : undefined
  );
  const data = $derived(job && job.status === 'done' ? (job.result as unknown as FTData) : null);
  const canUseLog = $derived(logKind === 'dataflash' && logPath !== '');

  const num = (v: string | number): number | null => (v === '' ? null : Number.isFinite(Number(v)) ? Number(v) : null);

  const magSeries = $derived.by(() => {
    const out: { name: string; x?: number[]; y: (number | null)[] }[] = [];
    if (data?.combined?.freq_hz)
      out.push({
        name: t('full.full-analysis-b.filterTool.series.combined'),
        x: data.combined.freq_hz,
        y: data.combined.magnitude_db ?? []
      });
    for (const f of data?.filters ?? []) {
      if (f.enabled !== false && f.freq_hz && f.magnitude_db)
        out.push({ name: f.name ?? 'filter', x: f.freq_hz, y: f.magnitude_db });
    }
    return out;
  });
  const phaseSeries = $derived.by(() => {
    const out: { name: string; x?: number[]; y: (number | null)[] }[] = [];
    if (data?.combined?.freq_hz)
      out.push({
        name: t('full.full-analysis-b.filterTool.series.combined'),
        x: data.combined.freq_hz,
        y: data.combined.phase_deg ?? []
      });
    for (const f of data?.filters ?? []) {
      if (f.enabled !== false && f.freq_hz && f.phase_deg)
        out.push({ name: f.name ?? 'filter', x: f.freq_hz, y: f.phase_deg });
    }
    return out;
  });
  const pidMag = $derived(
    data?.pid_response?.freq_hz && data.pid_response.magnitude_db
      ? [
          {
            name: t('full.full-analysis-b.filterTool.pid.mag', { axis: data.pid_response.axis ?? axis }),
            x: data.pid_response.freq_hz,
            y: data.pid_response.magnitude_db
          }
        ]
      : []
  );
  const pidPhase = $derived(
    data?.pid_response?.freq_hz && data.pid_response.phase_deg
      ? [
          {
            name: t('full.full-analysis-b.filterTool.pid.phase', { axis: data.pid_response.axis ?? axis }),
            x: data.pid_response.freq_hz,
            y: data.pid_response.phase_deg
          }
        ]
      : []
  );

  onDestroy(() => cancelAnalysis('filter_tool'));

  function start(): void {
    note = null;
    if (useLog && !canUseLog) {
      note = { key: 'full.full-analysis-b.filterTool.err.noLogParams' };
      return;
    }
    const p: Record<string, unknown> = { axis, filtering };
    if (useLog) {
      p.use_log_params = true;
    } else {
      const params: Record<string, number> = {};
      const gf = num(gyroFilter);
      if (gf === null) {
        note = { key: 'full.full-analysis-b.filterTool.err.gyroInvalid' };
        return;
      }
      params.INS_GYRO_FILTER = gf;
      const addNotch = (
        prefix: string,
        on: boolean,
        f: string | number,
        bw: string | number,
        att: string | number,
        hm: string | number
      ) => {
        if (!on) return true;
        const a = num(f),
          b = num(bw),
          c = num(att),
          h = num(hm);
        if (a === null || b === null || c === null || h === null) return false;
        Object.assign(params, {
          [`${prefix}_ENABLE`]: 1,
          [`${prefix}_FREQ`]: a,
          [`${prefix}_BW`]: b,
          [`${prefix}_ATT`]: c,
          [`${prefix}_HMNCS`]: h
        });
        return true;
      };
      if (
        !addNotch('INS_HNTCH', n1on, n1freq, n1bw, n1att, n1hm) ||
        !addNotch('INS_HNTC2', n2on, n2freq, n2bw, n2att, n2hm)
      ) {
        note = { key: 'full.full-analysis-b.filterTool.err.notchIncomplete' };
        return;
      }
      p.params = params;
    }
    runAnalysis('filter_tool', p);
  }

  async function copyParam(): Promise<void> {
    const text = data?.export?.param_text;
    if (!text) return;
    note = (await copyText(text))
      ? { key: 'full.full-analysis-b.filterTool.param.copied' }
      : { key: 'full.full-analysis-b.filterTool.param.copyFail' };
  }
  function downloadParam(): void {
    const text = data?.export?.param_text;
    if (text) downloadText('filter.param', text);
  }
</script>

<div class="ftv">
  <div class="bar">
    <label>
      {t('full.full-analysis-b.filterTool.form.axis')}<select bind:value={axis}>
        <option value="roll">Roll</option><option value="pitch">Pitch</option><option value="yaw">Yaw</option>
      </select>
    </label>
    <label>
      {t('full.full-analysis-b.filterTool.form.filtering')}<select bind:value={filtering}>
        <option value="pre">{t('full.full-analysis-b.filterTool.form.pre')}</option><option value="post">
          {t('full.full-analysis-b.filterTool.form.post')}
        </option>
      </select>
    </label>
    <label class="chk">
      <input type="checkbox" bind:checked={useLog} disabled={!canUseLog} />{t(
        'full.full-analysis-b.filterTool.form.useLog'
      )}
    </label>
    {#if !useLog}
      <label>
        {t('full.full-analysis-b.filterTool.form.gyro')}<input type="number" min="1" step="1" bind:value={gyroFilter} />
      </label>
      <label class="chk">
        <input type="checkbox" bind:checked={n1on} />{t('full.full-analysis-b.filterTool.form.notch1')}
      </label>
      {#if n1on}
        <label>FREQ<input type="number" bind:value={n1freq} /></label>
        <label>BW<input type="number" bind:value={n1bw} /></label>
        <label>ATT<input type="number" bind:value={n1att} /></label>
        <label>HMNCS<input type="number" min="1" max="8" bind:value={n1hm} /></label>
      {/if}
      <label class="chk">
        <input type="checkbox" bind:checked={n2on} />{t('full.full-analysis-b.filterTool.form.notch2')}
      </label>
      {#if n2on}
        <label>FREQ<input type="number" bind:value={n2freq} /></label>
        <label>BW<input type="number" bind:value={n2bw} /></label>
        <label>ATT<input type="number" bind:value={n2att} /></label>
        <label>HMNCS<input type="number" min="1" max="8" bind:value={n2hm} /></label>
      {/if}
    {/if}
    <button class="btn primary" onclick={start} disabled={job?.status === 'running'}>
      {job?.status === 'running'
        ? t('full.full-analysis-b.filterTool.run.running')
        : t('full.full-analysis-b.filterTool.run.run')}
    </button>
    {#if job?.status === 'done'}<span class="ok">
        {t('full.full-analysis-b.filterTool.run.done', { ms: job.elapsedMs })}
      </span>{/if}
    {#if note}<span class="note">{t(note.key, note.params)}</span>{/if}
  </div>
  {#if job?.status === 'error'}<div class="errbox">
      {t('full.full-analysis-b.filterTool.failed', { error: job.error })} <span class="dim">({job.code})</span>
    </div>{/if}
  {#if job?.status === 'running'}<div class="hint">
      {t('full.full-analysis-b.filterTool.running', { stage: job.stage, pct: job.pct.toFixed(0) })}
    </div>{/if}
  {#if data}
    {#if data.warnings?.length}<div class="warnbox">
        {#each data.warnings as w, i (i)}<div>· {w}</div>{/each}
      </div>{/if}
    <div class="grid">
      <div class="panel">
        <div class="ph">{t('full.full-analysis-b.filterTool.chart.magTitle')}</div>
        <AnalysisChart
          title=""
          xLabel={t('full.full-analysis-b.filterTool.chart.xFreq')}
          yLabel="dB"
          series={magSeries}
          height={190}
          xLog
        />
      </div>
      <div class="panel">
        <div class="ph">{t('full.full-analysis-b.filterTool.chart.phaseTitle')}</div>
        <AnalysisChart
          title=""
          xLabel={t('full.full-analysis-b.filterTool.chart.xFreq')}
          yLabel="deg"
          series={phaseSeries}
          height={190}
          xLog
        />
      </div>
      <div class="panel">
        <div class="ph">{t('full.full-analysis-b.filterTool.chart.pidMagTitle')}</div>
        <AnalysisChart
          title=""
          xLabel={t('full.full-analysis-b.filterTool.chart.xFreq')}
          yLabel="dB"
          series={pidMag}
          height={170}
          xLog
        />
      </div>
      <div class="panel">
        <div class="ph">{t('full.full-analysis-b.filterTool.chart.pidPhaseTitle')}</div>
        <AnalysisChart
          title=""
          xLabel={t('full.full-analysis-b.filterTool.chart.xFreq')}
          yLabel="deg"
          series={pidPhase}
          height={170}
          xLog
        />
      </div>
    </div>
    <div class="panel">
      <div class="ph">{t('full.full-analysis-b.filterTool.export.title')}</div>
      <pre class="raw">{data.export?.param_text ?? t('full.full-analysis-b.filterTool.export.empty')}</pre>
      <div class="acts">
        <button class="btn" onclick={() => void copyParam()} disabled={!data.export?.param_text}>
          {t('full.full-analysis-b.filterTool.export.copy')}
        </button>
        <button class="btn" onclick={downloadParam} disabled={!data.export?.param_text}>
          {t('full.full-analysis-b.filterTool.export.download')}
        </button>
      </div>
    </div>
  {:else if job?.status !== 'running' && job?.status !== 'error'}
    <div class="hint">
      {t('full.full-analysis-b.filterTool.intro')}
    </div>
  {/if}
</div>

<style>
  .ftv {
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
    color: #b8c7d6;
  }
  .bar input[type='number'] {
    width: 62px;
    font: inherit;
    font-size: 11px;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 4px;
  }
  .bar select {
    font: inherit;
    font-size: 11px;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 3px;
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
  .ok {
    color: #35d07f;
  }
  .note {
    color: #ffb020;
  }
  .dim {
    color: #5d7486;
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
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(300px, 1fr));
    gap: 7px;
  }
  .panel {
    min-width: 0;
    padding: 6px 8px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
  }
  .ph {
    color: #8ea4b5;
    font-size: 10.5px;
    margin-bottom: 3px;
  }
  .raw {
    margin: 0;
    max-height: 160px;
    overflow: auto;
    color: #b8c7d6;
    font-size: 10.5px;
    line-height: 1.55;
    white-space: pre-wrap;
    font-family: ui-monospace, Consolas, monospace;
  }
  .acts {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-top: 5px;
  }
</style>
