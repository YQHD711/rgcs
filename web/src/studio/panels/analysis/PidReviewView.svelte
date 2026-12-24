<script lang="ts">
  /** PIDReview 原生视图：时域 / 频域 / 阶跃响应 / 参数分段。 */
  import { onDestroy } from 'svelte';
  import { analysisState, runAnalysis, cancelAnalysis } from '../../analysisFeed.svelte.ts';
  import AnalysisChart from './AnalysisChart.svelte';
  import { t, type MessageKey, type MessageParams } from '../../../lib/i18n/lang.svelte';

  let { logPath, logKind }: { logPath: string; logKind: string } = $props();
  let axis = $state('roll');
  let source = $state('auto');
  let fftWindow = $state<string | number>(512);
  let timeStart = $state<string | number>('');
  let timeEnd = $state<string | number>('');
  type UiNote = { key: MessageKey; params?: MessageParams };
  let note = $state<UiNote | null>(null);

  interface StepStats {
    final?: number | null;
    unreliable?: boolean;
    rise_time_s?: number | null;
    peak?: number | null;
    peak_time_s?: number | null;
    overshoot_pct?: number | null;
    settling_time_s?: number | null;
    settled?: boolean;
  }
  interface Series {
    time_s?: number[];
    target?: (number | null)[];
    response?: (number | null)[];
    output?: (number | null)[];
    error?: (number | null)[];
  }
  interface PidData {
    axis?: string;
    id?: string;
    source?: string;
    warnings?: string[];
    time_window?: { start_s?: number; end_s?: number; fft_window?: number; sample_count?: number };
    time_domain?: { sample_count?: number; series?: Series };
    frequency?: {
      available?: boolean;
      fft_window?: number;
      average_sample_rate_hz?: number;
      freq_hz?: number[];
      segments?: {
        segment?: number;
        window_count?: number;
        keys?: Record<string, { amplitude_db?: (number | null)[] }>;
      }[];
    };
    step_response?: {
      available?: boolean;
      time_s?: number[];
      response?: (number | null)[];
      stats?: StepStats | null;
      tests?: { segment?: number; estimate_count?: number; stats?: StepStats | null; unreliable?: boolean }[];
    };
    stats?: StepStats | null;
    segments?: {
      index?: number;
      start_s?: number;
      end_s?: number | null;
      params?: Record<string, number | string | null>;
      sample_count?: number;
      batches?: { start_s?: number; end_s?: number; samples?: number; sample_rate_hz?: number }[];
    }[];
  }
  const job = $derived(
    analysisState.current['pid_review'] ? analysisState.jobs[analysisState.current['pid_review']] : undefined
  );
  const data = $derived(job && job.status === 'done' ? (job.result as unknown as PidData) : null);
  const canRun = $derived(logKind === 'dataflash' && logPath !== '');
  const stats = $derived(data?.step_response?.stats ?? data?.stats ?? null);

  const stepSeries = $derived(
    data?.step_response?.available && data.step_response.time_s?.length
      ? [
          {
            name: t('full.full-analysis-b.pid.series.step'),
            x: data.step_response.time_s,
            y: data.step_response.response ?? []
          }
        ]
      : []
  );
  const timeSeries = $derived.by(() => {
    const s = data?.time_domain?.series;
    if (!s?.time_s?.length) return [];
    const out: { name: string; x?: number[]; y: (number | null)[] }[] = [];
    if (s.target) out.push({ name: t('full.full-analysis-b.pid.series.target'), x: s.time_s, y: s.target });
    if (s.response) out.push({ name: t('full.full-analysis-b.pid.series.response'), x: s.time_s, y: s.response });
    if (s.error) out.push({ name: t('full.full-analysis-b.pid.series.error'), x: s.time_s, y: s.error });
    return out;
  });
  const freqSeries = $derived.by(() => {
    const f = data?.frequency;
    const keys = f?.segments?.[0]?.keys;
    if (!f?.freq_hz?.length || !keys) return [];
    const out: { name: string; x?: number[]; y: (number | null)[] }[] = [];
    for (const k of ['target', 'response', 'error', 'output']) {
      const arr = keys[k]?.amplitude_db;
      if (arr?.length) out.push({ name: k, x: f.freq_hz, y: arr });
    }
    return out;
  });

  onDestroy(() => cancelAnalysis('pid_review'));

  function num(v: string | number): number | null {
    if (v === '') return null;
    const n = Number(v);
    return Number.isFinite(n) ? n : null;
  }
  function f(v: number | null | undefined, d = 3): string {
    return v === null || v === undefined || !Number.isFinite(v) ? '—' : v.toFixed(d);
  }
  function start(): void {
    note = null;
    const p: Record<string, unknown> = { axis, source, fft_window: num(fftWindow) ?? 512 };
    const ts = num(timeStart),
      te = num(timeEnd);
    if (ts !== null) p.time_start_s = ts;
    if (te !== null) p.time_end_s = te;
    if (ts !== null && te !== null && te <= ts) {
      note = { key: 'full.full-analysis-b.pid.err.endGt' };
      return;
    }
    runAnalysis('pid_review', p);
  }
</script>

<div class="pv">
  {#if !canRun}
    <div class="hint">
      {logPath === '' ? t('full.full-analysis-b.pid.noLog') : t('full.full-analysis-b.pid.unsupported')}
    </div>
  {:else}
    <div class="bar">
      <label>
        {t('full.full-analysis-b.pid.form.axis')}<select bind:value={axis}>
          <option value="roll">Roll</option><option value="pitch">Pitch</option><option value="yaw">Yaw</option>
        </select>
      </label>
      <label>
        {t('full.full-analysis-b.pid.form.msg')}<select bind:value={source}>
          <option value="auto">{t('full.full-analysis-b.pid.form.msgAuto')}</option><option value="rate">
            RATE
          </option><option value="pid">
            {t('full.full-analysis-b.pid.form.pidMsg')}
          </option>
        </select>
      </label>
      <label>
        {t('full.full-analysis-b.pid.form.fftWindow')}<select bind:value={fftWindow}>
          <option value={256}>256</option><option value={512}>512</option><option value={1024}>1024</option><option
            value={2048}
          >
            2048
          </option><option value={4096}>4096</option>
        </select>
      </label>
      <label>
        {t('full.full-analysis-b.pid.form.timeStart')}<input
          type="number"
          min="0"
          step="1"
          placeholder={t('full.full-analysis-b.pid.form.all')}
          bind:value={timeStart}
        />
      </label>
      <label>
        {t('full.full-analysis-b.pid.form.timeEnd')}<input
          type="number"
          min="0"
          step="1"
          placeholder={t('full.full-analysis-b.pid.form.all')}
          bind:value={timeEnd}
        />
      </label>
      <button class="btn primary" onclick={start} disabled={job?.status === 'running'}>
        {job?.status === 'running' ? t('full.full-analysis-b.pid.run.running') : t('full.full-analysis-b.pid.run.run')}
      </button>
      {#if job?.status === 'done'}<span class="ok">
          {t('full.full-analysis-b.pid.run.done', { ms: job.elapsedMs })}
        </span>{/if}
      {#if note}<span class="note">{t(note.key, note.params)}</span>{/if}
    </div>
    {#if job?.status === 'running'}<div class="hint">
        {t('full.full-analysis-b.pid.running', { stage: job.stage, pct: job.pct.toFixed(0) })}
      </div>{/if}
    {#if job?.status === 'error'}<div class="errbox">
        {t('full.full-analysis-b.pid.failed', { error: job.error })} <span class="dim">({job.code})</span>
      </div>{/if}
    {#if data}
      {#if data.warnings?.length}<div class="warnbox">
          {#each data.warnings as w, i (i)}<div>· {w}</div>{/each}
        </div>{/if}
      <div class="summary">
        <span><b>{t('full.full-analysis-b.pid.summary.axis')}</b> {data.axis ?? axis}</span>
        <span><b>{t('full.full-analysis-b.pid.summary.msg')}</b> {data.id ?? '—'}（{data.source ?? source}）</span>
        <span>
          <b>{t('full.full-analysis-b.pid.summary.window')}</b>
          {f(data.time_window?.start_s, 1)}–{f(data.time_window?.end_s, 1)} s · {t(
            'full.full-analysis-b.pid.summary.samples',
            {
              n: data.time_window?.sample_count ?? 0
            }
          )}
        </span>
        {#if data.frequency?.average_sample_rate_hz}<span>
            <b>{t('full.full-analysis-b.pid.summary.avgRate')}</b>
            {f(data.frequency.average_sample_rate_hz, 2)} Hz
          </span>{/if}
        <span>
          <b>{t('full.full-analysis-b.pid.summary.segments')}</b>
          {t('full.full-analysis-b.pid.summary.segCount', {
            n: data.segments?.length ?? 0
          })}
        </span>
      </div>
      <div class="cards">
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.pid.card.final')}</span><span class="cv">{f(stats?.final, 3)}</span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.pid.card.rise')}</span><span class="cv">
            {f(stats?.rise_time_s, 3)} <i>s</i>
          </span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.pid.card.overshoot')}</span><span class="cv">
            {f(stats?.overshoot_pct, 2)} <i>%</i>
          </span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.pid.card.peak')}</span><span class="cv">
            {f(stats?.peak, 3)} <i>@ {f(stats?.peak_time_s, 3)} s</i>
          </span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.pid.card.settling')}</span><span class="cv">
            {f(stats?.settling_time_s, 3)} <i>s</i>
          </span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.pid.card.reliability')}</span><span
            class="cv"
            class:bad={stats?.unreliable}
          >
            {stats === null || stats === undefined
              ? t('full.full-analysis-b.pid.card.noStats')
              : stats.unreliable
                ? t('full.full-analysis-b.pid.card.unreliable')
                : t('full.full-analysis-b.pid.card.reliable')}
          </span>
        </div>
      </div>
      <div class="grid">
        <div class="panel">
          <div class="ph">{t('full.full-analysis-b.pid.chart.timeTitle')}</div>
          <AnalysisChart
            title=""
            xLabel={t('full.full-analysis-b.pid.chart.xTime')}
            yLabel="rad/s"
            series={timeSeries}
            height={190}
          />
        </div>
        <div class="panel">
          <div class="ph">{t('full.full-analysis-b.pid.chart.freqTitle')}</div>
          {#if freqSeries.length > 0}
            <AnalysisChart
              title=""
              xLabel={t('full.full-analysis-b.pid.chart.xFreq')}
              yLabel="dB"
              series={freqSeries}
              height={190}
              xLog
            />
          {:else}<div class="hint">{t('full.full-analysis-b.pid.chart.freqEmpty')}</div>{/if}
        </div>
        <div class="panel">
          <div class="ph">{t('full.full-analysis-b.pid.chart.stepTitle')}</div>
          {#if stepSeries.length > 0}
            <AnalysisChart
              title=""
              xLabel={t('full.full-analysis-b.pid.chart.xTime')}
              yLabel={t('full.full-analysis-b.pid.chart.yResp')}
              series={stepSeries}
              height={170}
            />
          {:else}<div class="hint">
              {t('full.full-analysis-b.pid.chart.stepEmpty')}
            </div>{/if}
        </div>
      </div>
      {#if data.segments?.length}
        <div class="panel">
          <div class="ph">{t('full.full-analysis-b.pid.segs.title')}</div>
          <table class="tbl">
            <thead>
              <tr>
                <th>#</th><th>{t('full.full-analysis-b.pid.segs.start')}</th><th>
                  {t('full.full-analysis-b.pid.segs.end')}
                </th><th>{t('full.full-analysis-b.pid.segs.samples')}</th><th>KP</th><th>KI</th><th>KD</th><th>
                  FF
                </th><th> D_FF </th><th>I_max</th>
              </tr>
            </thead>
            <tbody>
              {#each data.segments as sg (sg.index ?? 0)}
                <tr>
                  <td>{sg.index ?? '—'}</td><td>{f(sg.start_s, 2)}</td><td>
                    {sg.end_s === null || sg.end_s === undefined ? '—' : f(sg.end_s, 2)}
                  </td><td>{sg.sample_count ?? '—'}</td>
                  <td>{sg.params?.KP ?? '—'}</td><td>{sg.params?.KI ?? '—'}</td><td>{sg.params?.KD ?? '—'}</td><td>
                    {sg.params?.FF ?? '—'}
                  </td><td>{sg.params?.D_FF ?? '—'}</td><td>{sg.params?.I_max ?? '—'}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}
    {:else if job?.status !== 'running' && job?.status !== 'error'}
      <div class="hint">
        {t('full.full-analysis-b.pid.intro')}
      </div>
    {/if}
  {/if}
</div>

<style>
  .pv {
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
  .bar input[type='number'] {
    width: 68px;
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
  .btn.primary {
    color: #06090d;
    background: #4aa3ff;
    border-color: #4aa3ff;
    font-weight: 600;
  }
  .btn:disabled {
    opacity: 0.45;
    cursor: not-allowed;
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
    flex: 1 1 115px;
    min-width: 105px;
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
  .cv.bad {
    color: #ffb020;
  }
  .cv i {
    font-style: normal;
    font-weight: 400;
    font-size: 9px;
    color: #5d7486;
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
  .tbl {
    width: 100%;
    border-collapse: collapse;
    font-size: 10.5px;
  }
  .tbl th {
    text-align: left;
    color: #5d7486;
    font-weight: 400;
    padding: 2px 5px 2px 0;
    border-bottom: 1px solid #14222d;
  }
  .tbl td {
    padding: 2px 5px 2px 0;
    border-bottom: 1px solid #0f1c27;
    color: #9db1c2;
    white-space: nowrap;
  }
</style>
