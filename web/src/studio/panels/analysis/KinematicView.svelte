<script lang="ts">
  /** KinematicTool 原生视图：单轴姿态控制输入整形（Sqrt / SCurve / Ruckig 最小时间）运动学仿真对比。 */
  import { onDestroy } from 'svelte';
  import { analysisState, runAnalysis, cancelAnalysis } from '../../analysisFeed.svelte.ts';
  import AnalysisChart from './AnalysisChart.svelte';
  import type { AnalysisChartSeries } from './chartTypes';
  import { copyText, downloadText } from './analysisExport';
  import { t, type MessageKey, type MessageParams } from '../../../lib/i18n/lang.svelte';

  let { logPath, logKind }: { logPath: string; logKind: string } = $props();

  type Method = 'sqrt' | 'scurve' | 'ruckig';
  const METHODS: Method[] = ['sqrt', 'scurve', 'ruckig'];
  const METHOD_LABEL_KEY: Record<Method, MessageKey> = {
    sqrt: 'full.full-analysis-b.kinematic.method.sqrt',
    scurve: 'full.full-analysis-b.kinematic.method.scurve',
    ruckig: 'full.full-analysis-b.kinematic.method.ruckig'
  };
  const METHOD_COLOR: Record<Method, string> = { sqrt: '#4aa3ff', scurve: '#35d07f', ruckig: '#ffb020' };
  const MODE_LABEL_KEY: Record<string, MessageKey> = {
    angle: 'full.full-analysis-b.kinematic.mode.angle',
    rate: 'full.full-analysis-b.kinematic.mode.rate',
    'angle+rate': 'full.full-analysis-b.kinematic.mode.angleRate'
  };
  function methodLabel(m: Method): string {
    return t(METHOD_LABEL_KEY[m]);
  }
  function modeLabel(m: string): string {
    const k = MODE_LABEL_KEY[m];
    return k ? t(k) : m;
  }
  const AXIS_LABEL: Record<string, string> = { R: 'Roll', P: 'Pitch', Y: 'Yaw' };

  interface SeriesData {
    label?: string;
    time_s?: number[];
    pos_deg?: number[];
    vel_dps?: number[];
    accel_dps2?: number[];
    jerk_dps3?: number[];
    jerk_time_s?: number[];
    valid?: boolean;
    trajectory_duration_s?: number;
  }
  type Metric = Record<string, number | null | undefined>;
  interface KinData {
    schema?: number;
    axis?: string;
    axis_label?: string;
    mode?: string;
    inputs?: Record<string, unknown>;
    params?: Record<string, number>;
    target?: { pos_deg?: number; vel_dps?: number; use_pos?: boolean; use_vel?: boolean };
    series?: Partial<Record<Method, SeriesData>>;
    metrics?: Partial<Record<Method, Metric>>;
    warnings?: string[];
  }

  // ---- 表单输入（默认值与页面/后端默认一致；无日志也能用）----
  let axis = $state('R'); // R / P / Y
  let mode = $state('angle'); // angle / rate / angle+rate
  let desiredPos = $state<string | number>(30);
  let desiredVel = $state<string | number>(0);
  let initialPos = $state<string | number>(0);
  let initialVel = $state<string | number>(0);
  let endTime = $state<string | number>(1);
  let rateMax = $state<string | number>(0);
  let accelMax = $state<string | number>(1100);
  let inputTc = $state<string | number>(0.15);
  let rateTc = $state<string | number>(0);
  let useLog = $state(false);
  type UiNote = { key: MessageKey; params?: MessageParams };
  let note = $state<UiNote | null>(null);
  let exportNote = $state<UiNote | null>(null);

  const canUseLog = $derived(logKind === 'dataflash' && logPath !== '');
  const useLogParams = $derived(useLog && canUseLog);
  const job = $derived(
    analysisState.current['kinematic_tool'] ? analysisState.jobs[analysisState.current['kinematic_tool']] : undefined
  );
  const data = $derived(job && job.status === 'done' ? (job.result as unknown as KinData) : null);

  onDestroy(() => cancelAnalysis('kinematic_tool'));

  function num(v: unknown): number | null {
    if (v === '' || v === null || v === undefined || typeof v === 'boolean' || typeof v === 'object') return null;
    const n = Number(v);
    return Number.isFinite(n) ? n : null;
  }
  function fmt(v: number | null | undefined, digits: number): string {
    return typeof v === 'number' && Number.isFinite(v) ? v.toFixed(digits) : '—';
  }

  function setAxis(next: string): void {
    // 切轴时，若加速度上限仍是上一轴的页面默认值，则跟随切到新轴默认（Yaw 270，R/P 1100）；自定义值保留。
    if (!useLogParams) {
      const prevDefault = axis === 'Y' ? 270 : 1100;
      if (num(accelMax) === prevDefault) accelMax = next === 'Y' ? 270 : 1100;
    }
    axis = next;
  }
  function setMode(next: string): void {
    // 进入 rate 模式时若目标角速率仍为 0（默认无指令），给一个典型值 90 deg/s，避免得到零响应而误以为失败。
    if (next === 'rate' && mode !== 'rate' && (num(desiredVel) ?? 0) === 0) desiredVel = 90;
    mode = next;
  }

  function start(): void {
    note = null;
    exportNote = null;
    const needPos = mode !== 'rate';
    const needVel = mode !== 'angle';
    const dpRaw = num(desiredPos);
    const dvRaw = num(desiredVel);
    const ip = num(initialPos);
    const iv = num(initialVel);
    const et = num(endTime);
    let dpos = 30;
    if (needPos) {
      if (dpRaw === null) {
        note = { key: 'full.full-analysis-b.kinematic.err.targetPos' };
        return;
      }
      dpos = dpRaw;
    }
    let dvel = 0;
    if (needVel) {
      if (dvRaw === null) {
        note = { key: 'full.full-analysis-b.kinematic.err.targetVel' };
        return;
      }
      dvel = dvRaw;
    }
    if (ip === null || iv === null || et === null) {
      note = { key: 'full.full-analysis-b.kinematic.err.init' };
      return;
    }
    if (et < 0.1 || et > 10) {
      note = { key: 'full.full-analysis-b.kinematic.err.endTimeRange' };
      return;
    }
    const p: Record<string, unknown> = {
      axis,
      mode,
      desired_pos_deg: dpos,
      desired_vel_dps: dvel,
      initial_pos_deg: ip,
      initial_vel_dps: iv,
      end_time_s: et
    };
    if (!useLogParams) {
      const rm = num(rateMax);
      const am = num(accelMax);
      const itc = num(inputTc);
      const rtc = num(rateTc);
      if (rm === null || am === null || itc === null || rtc === null) {
        note = { key: 'full.full-analysis-b.kinematic.err.limits' };
        return;
      }
      if (am <= 0) {
        note = { key: 'full.full-analysis-b.kinematic.err.accelPositive' };
        return;
      }
      if (rm < 0) {
        note = { key: 'full.full-analysis-b.kinematic.err.rateNonNegative' };
        return;
      }
      if (itc < 0 || rtc < 0) {
        note = { key: 'full.full-analysis-b.kinematic.err.tcNonNegative' };
        return;
      }
      if (rm > 0) {
        if (Math.abs(iv) > rm + 1e-9) {
          note = { key: 'full.full-analysis-b.kinematic.err.initRateExceeds' };
          return;
        }
        if (needVel && Math.abs(dvel) > rm + 1e-9) {
          note = { key: 'full.full-analysis-b.kinematic.err.targetRateExceeds' };
          return;
        }
      }
      p.rate_max_dps = rm;
      p.accel_max_dps2 = am;
      p.input_tc_s = itc;
      p.rate_tc_s = rtc;
    }
    runAnalysis('kinematic_tool', p);
  }

  // ---- 结果派生 ----
  const usePos = $derived(data?.target?.use_pos ?? data?.mode !== 'rate');
  const axisLabel = $derived(data?.axis_label ?? AXIS_LABEL[data?.axis ?? axis] ?? axis);

  function chartSeries(field: 'pos_deg' | 'vel_dps' | 'accel_dps2' | 'jerk_dps3'): AnalysisChartSeries[] {
    const out: AnalysisChartSeries[] = [];
    for (const m of METHODS) {
      const s = data?.series?.[m];
      if (!s) continue;
      const y = s[field];
      if (!y || y.length === 0) continue;
      // SCurve 的 jerk 是 accel 差分（x=time+dt/2，长度 n-1）；Ruckig 的 jerk 与 time_s 等长。
      const x = field === 'jerk_dps3' && s.jerk_time_s && s.jerk_time_s.length === y.length ? s.jerk_time_s : s.time_s;
      out.push({ name: methodLabel(m), x: x ?? undefined, y: y as (number | null)[], color: METHOD_COLOR[m] });
    }
    return out;
  }
  const posSeries = $derived.by(() => chartSeries('pos_deg'));
  const velSeries = $derived.by(() => chartSeries('vel_dps'));
  const accelSeries = $derived.by(() => chartSeries('accel_dps2'));
  const jerkSeries = $derived.by(() => chartSeries('jerk_dps3'));

  const metricRows = $derived.by(() => {
    const mets = data?.metrics;
    if (!mets) return [] as { label: string; unit: string; cells: string[] }[];
    const u = usePos ? 'deg' : 'deg/s';
    const val = (m: Method, key: string): number | null | undefined => mets[m]?.[key];
    const cell = (key: string, digits: number): string[] => METHODS.map((m) => fmt(val(m, key), digits));
    const rows: { label: string; unit: string; cells: string[] }[] = [
      {
        label: t('full.full-analysis-b.kinematic.metric.samples'),
        unit: t('full.full-analysis-b.kinematic.metric.unitPoints'),
        cells: cell('n_samples', 0)
      },
      {
        label: t('full.full-analysis-b.kinematic.metric.duration'),
        unit: 's',
        cells: cell('trajectory_duration_s', 3)
      },
      {
        label: usePos
          ? t('full.full-analysis-b.kinematic.metric.finalAngle')
          : t('full.full-analysis-b.kinematic.metric.finalRate'),
        unit: u,
        cells: cell(usePos ? 'end_pos_deg' : 'end_vel_dps', 3)
      },
      { label: t('full.full-analysis-b.kinematic.metric.peakRate'), unit: 'deg/s', cells: cell('peak_abs_vel_dps', 2) },
      {
        label: t('full.full-analysis-b.kinematic.metric.peakAccel'),
        unit: 'deg/s²',
        cells: cell('peak_abs_accel_dps2', 2)
      },
      {
        label: t('full.full-analysis-b.kinematic.metric.peakJerk'),
        unit: 'deg/s³',
        cells: cell('peak_abs_jerk_dps3', 1)
      },
      {
        label: t('full.full-analysis-b.kinematic.metric.overshoot'),
        unit: u,
        cells: cell(usePos ? 'overshoot_deg' : 'overshoot_dps', 3)
      },
      { label: t('full.full-analysis-b.kinematic.metric.overshootPct'), unit: '%', cells: cell('overshoot_pct', 1) },
      {
        label: t('full.full-analysis-b.kinematic.metric.steady'),
        unit: u,
        cells: cell(usePos ? 'steady_state_error_deg' : 'steady_state_error_dps', 3)
      },
      { label: t('full.full-analysis-b.kinematic.metric.delay'), unit: 's', cells: cell('delay_10pct_s', 3) },
      { label: t('full.full-analysis-b.kinematic.metric.rise'), unit: 's', cells: cell('rise_time_s', 3) },
      { label: t('full.full-analysis-b.kinematic.metric.settling'), unit: 's', cells: cell('settling_time_s', 3) },
      {
        label: t('full.full-analysis-b.kinematic.metric.rmse'),
        unit: u,
        cells: cell(usePos ? 'tracking_rmse_deg' : 'tracking_rmse_dps', 3)
      }
    ];
    return rows;
  });

  const targetText = $derived.by(() => {
    const tgt = data?.target;
    if (!tgt) return '—';
    const parts: string[] = [];
    if (tgt.use_pos) parts.push(t('full.full-analysis-b.kinematic.target.angle', { v: fmt(tgt.pos_deg, 2) }));
    if (tgt.use_vel) parts.push(t('full.full-analysis-b.kinematic.target.rate', { v: fmt(tgt.vel_dps, 2) }));
    return parts.length > 0 ? parts.join(' · ') : '—';
  });
  const limitsText = $derived.by(() => {
    const inp = data?.inputs;
    if (!inp) return '—';
    const rm = num(inp.rate_max_dps);
    const am = num(inp.accel_max_dps2);
    const rate =
      rm !== null && rm > 0
        ? t('full.full-analysis-b.kinematic.limitValue', { v: fmt(rm, 0) })
        : t('full.full-analysis-b.kinematic.limitUnlimited');
    return t('full.full-analysis-b.kinematic.limits', { rate, accel: fmt(am, 0) });
  });
  const tcText = $derived.by(() => {
    const inp = data?.inputs;
    if (!inp) return '—';
    if (data?.mode === 'rate') return t('full.full-analysis-b.kinematic.tc.rate', { v: fmt(num(inp.rate_tc_s), 3) });
    return t('full.full-analysis-b.kinematic.tc.input', { v: fmt(num(inp.input_tc_s), 3) });
  });
  const ruckigDur = $derived(data?.metrics?.ruckig?.trajectory_duration_s ?? null);

  const paramText = $derived.by(() => {
    const p = data?.params;
    if (!p) return '';
    const lines = Object.entries(p)
      .filter(([, v]) => typeof v === 'number' && Number.isFinite(v))
      .map(([k, v]) => `${k},${v}`);
    return lines.length > 0 ? lines.join('\n') + '\n' : '';
  });
  const exportJson = $derived.by(() => {
    if (!data) return '';
    return (
      JSON.stringify(
        {
          tool: 'kinematic_tool',
          schema: data.schema ?? 1,
          axis: data.axis,
          mode: data.mode,
          inputs: data.inputs,
          target: data.target,
          params: data.params,
          metrics: data.metrics,
          warnings: data.warnings ?? []
        },
        null,
        2
      ) + '\n'
    );
  });

  async function copyExport(text: string, okKey: MessageKey): Promise<void> {
    if (!text) return;
    exportNote = (await copyText(text)) ? { key: okKey } : { key: 'full.full-analysis-b.kinematic.copyFail' };
  }
  function downloadJson(): void {
    if (exportJson) downloadText('kinematic_tool_result.json', exportJson, 'application/json;charset=utf-8');
  }
  function downloadParam(): void {
    if (paramText) downloadText('kinematic_params.param', paramText);
  }
</script>

<div class="kv">
  <div class="bar">
    <label>
      {t('full.full-analysis-b.kinematic.form.axis')}<select
        value={axis}
        onchange={(e) => setAxis(e.currentTarget.value)}
      >
        <option value="R">{t('full.full-analysis-b.kinematic.axisOption.roll')}</option>
        <option value="P">{t('full.full-analysis-b.kinematic.axisOption.pitch')}</option>
        <option value="Y">{t('full.full-analysis-b.kinematic.axisOption.yaw')}</option>
      </select>
    </label>
    <label>
      {t('full.full-analysis-b.kinematic.form.mode')}<select
        value={mode}
        onchange={(e) => setMode(e.currentTarget.value)}
      >
        <option value="angle">{t('full.full-analysis-b.kinematic.modeOption.angle')}</option>
        <option value="rate">{t('full.full-analysis-b.kinematic.modeOption.rate')}</option>
        <option value="angle+rate">{t('full.full-analysis-b.kinematic.modeOption.angleRate')}</option>
      </select>
    </label>
    {#if mode !== 'rate'}
      <label>
        {t('full.full-analysis-b.kinematic.form.targetPos')}<input type="number" step="1" bind:value={desiredPos} />
      </label>
    {/if}
    {#if mode !== 'angle'}
      <label>
        {t('full.full-analysis-b.kinematic.form.targetVel')}<input type="number" step="1" bind:value={desiredVel} />
      </label>
    {/if}
    <label>
      {t('full.full-analysis-b.kinematic.form.initialPos')}<input type="number" step="1" bind:value={initialPos} />
    </label>
    <label>
      {t('full.full-analysis-b.kinematic.form.initialVel')}<input type="number" step="1" bind:value={initialVel} />
    </label>
    <label title={t('full.full-analysis-b.kinematic.form.endTimeTitle')}>
      {t('full.full-analysis-b.kinematic.form.endTime')}<input
        type="number"
        min="0.1"
        max="10"
        step="0.1"
        bind:value={endTime}
      />
    </label>
    <label class="chk" title={t('full.full-analysis-b.kinematic.form.useLogTitle')}>
      <input type="checkbox" bind:checked={useLog} disabled={!canUseLog} />{t(
        'full.full-analysis-b.kinematic.form.useLog'
      )}
    </label>
    {#if !useLogParams}
      <label title={t('full.full-analysis-b.kinematic.form.rateMaxTitle')}>
        {t('full.full-analysis-b.kinematic.form.rateMax')}<input type="number" min="0" step="10" bind:value={rateMax} />
      </label>
      <label title={t('full.full-analysis-b.kinematic.form.accelMaxTitle')}>
        {t('full.full-analysis-b.kinematic.form.accelMax')}<input
          type="number"
          min="1"
          step="10"
          bind:value={accelMax}
        />
      </label>
      {#if mode !== 'rate'}
        <label title={t('full.full-analysis-b.kinematic.form.inputTcTitle')}>
          {t('full.full-analysis-b.kinematic.form.inputTc')}<input
            type="number"
            min="0"
            step="0.05"
            bind:value={inputTc}
          />
        </label>
      {:else}
        <label title={t('full.full-analysis-b.kinematic.form.rateTcTitle')}>
          {t('full.full-analysis-b.kinematic.form.rateTc')}<input
            type="number"
            min="0"
            step="0.05"
            bind:value={rateTc}
          />
        </label>
      {/if}
    {:else}
      <span class="dim">{t('full.full-analysis-b.kinematic.form.logParamsNote')}</span>
    {/if}
    <button class="btn primary" onclick={start} disabled={job?.status === 'running'}>
      {job?.status === 'running'
        ? t('full.full-analysis-b.kinematic.running')
        : t('full.full-analysis-b.kinematic.run')}
    </button>
    {#if job?.status === 'running'}<button class="btn" onclick={() => cancelAnalysis('kinematic_tool')}>
        {t('full.full-analysis-b.kinematic.cancel')}
      </button>{/if}
    {#if job?.status === 'done'}<span class="ok">
        {t('full.full-analysis-b.kinematic.done', { ms: job.elapsedMs })}
      </span>{/if}
    {#if note}<span class="note">{t(note.key, note.params)}</span>{/if}
  </div>

  {#if !canUseLog}
    <div class="hint small">
      {t('full.full-analysis-b.kinematic.noLogHint')}
      {#if logPath !== ''}{t('full.full-analysis-b.kinematic.logFormat', {
          kind: logKind || t('full.full-analysis-b.kinematic.unknown')
        })}{/if}
    </div>
  {/if}
  {#if mode === 'angle+rate' && (num(desiredVel) ?? 0) !== 0}
    <div class="warnbox">
      {t('full.full-analysis-b.kinematic.warnAngleRate')}
    </div>
  {/if}
  {#if job?.status === 'running'}
    <div class="hint">
      <div class="prog"><div class="pfill" style="width:{Math.max(0, Math.min(100, job.pct))}%"></div></div>
      {t('full.full-analysis-b.kinematic.progress', { stage: job.stage, pct: job.pct.toFixed(0) })}
    </div>
  {/if}
  {#if job?.status === 'error'}
    <div class="errbox">
      {t('full.full-analysis-b.kinematic.failed', { error: job.error })} <span class="dim">({job.code})</span>
    </div>
  {/if}

  {#if data}
    {#if data.warnings?.length}
      <div class="warnbox">
        {#each data.warnings as w, i (i)}<div>· {w}</div>{/each}
      </div>
    {/if}
    <div class="cards">
      <div class="card">
        <span class="cl">{t('full.full-analysis-b.kinematic.card.axisMode')}</span>
        <span class="cv">{axisLabel} · {modeLabel(data.mode ?? mode)}</span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-b.kinematic.card.target')}</span><span class="cv">{targetText}</span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-b.kinematic.card.limits')}</span><span class="cv smallv">
          {limitsText}
        </span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-b.kinematic.card.tc')}</span><span class="cv smallv">{tcText}</span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-b.kinematic.card.ruckig')}</span><span class="cv">
          {fmt(ruckigDur, 3)} <i>s</i>
        </span>
      </div>
    </div>

    <div class="charts">
      <div class="panel">
        <div class="ph">
          {t('full.full-analysis-b.kinematic.chart.angle')}
          <span class="dim">
            {t('full.full-analysis-b.kinematic.chart.angleSub', {
              note:
                (data.mode ?? mode) === 'rate'
                  ? t('full.full-analysis-b.kinematic.chart.angleNoteRate')
                  : t('full.full-analysis-b.kinematic.chart.angleNoteAngle')
            })}
          </span>
        </div>
        <AnalysisChart
          title=""
          xLabel={t('full.full-analysis-b.kinematic.chart.xTime')}
          yLabel={t('full.full-analysis-b.kinematic.chart.yPos')}
          series={posSeries}
          height={190}
          xLog={false}
        />
      </div>
      <div class="panel">
        <div class="ph">
          {t('full.full-analysis-b.kinematic.chart.rate')}
          <span class="dim">{t('full.full-analysis-b.kinematic.chart.unitRate')}</span>
        </div>
        <AnalysisChart
          title=""
          xLabel={t('full.full-analysis-b.kinematic.chart.xTime')}
          yLabel={t('full.full-analysis-b.kinematic.chart.yRate')}
          series={velSeries}
          height={190}
          xLog={false}
        />
      </div>
      <div class="panel">
        <div class="ph">
          {t('full.full-analysis-b.kinematic.chart.accel')}
          <span class="dim">{t('full.full-analysis-b.kinematic.chart.unitAccel')}</span>
        </div>
        <AnalysisChart
          title=""
          xLabel={t('full.full-analysis-b.kinematic.chart.xTime')}
          yLabel={t('full.full-analysis-b.kinematic.chart.yAccel')}
          series={accelSeries}
          height={175}
          xLog={false}
        />
      </div>
      <div class="panel">
        <div class="ph">
          {t('full.full-analysis-b.kinematic.chart.jerk')}
          <span class="dim">{t('full.full-analysis-b.kinematic.chart.unitJerk')}</span>
        </div>
        <AnalysisChart
          title=""
          xLabel={t('full.full-analysis-b.kinematic.chart.xTime')}
          yLabel={t('full.full-analysis-b.kinematic.chart.yJerk')}
          series={jerkSeries}
          height={175}
          xLog={false}
        />
      </div>
    </div>

    <div class="panel">
      <div class="ph">
        {t('full.full-analysis-b.kinematic.metrics.title')}
        <span class="dim">
          {t('full.full-analysis-b.kinematic.metrics.sub')}
        </span>
      </div>
      <div class="tablewrap">
        <table class="tbl">
          <thead>
            <tr>
              <th>{t('full.full-analysis-b.kinematic.table.metric')}</th>
              <th>{t('full.full-analysis-b.kinematic.table.unit')}</th>
              {#each METHODS as m (m)}<th>
                  <i class="dot" style="background:{METHOD_COLOR[m]}"></i>{methodLabel(m)}
                </th>{/each}
            </tr>
          </thead>
          <tbody>
            {#each metricRows as row (row.label)}
              <tr>
                <td>{row.label}</td>
                <td class="dim">{row.unit}</td>
                {#each row.cells as c, i (i)}<td class="mono num">{c}</td>{/each}
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      <div class="dim small">
        {t('full.full-analysis-b.kinematic.metrics.note')}
      </div>
    </div>

    <div class="panel">
      <div class="ph">
        {t('full.full-analysis-b.kinematic.export.title')}
        <span class="dim">{t('full.full-analysis-b.kinematic.export.sub')}</span>
      </div>
      <div class="acts">
        <button
          class="btn"
          onclick={() => void copyExport(exportJson, 'full.full-analysis-b.kinematic.export.copiedResult')}
        >
          {t('full.full-analysis-b.kinematic.export.copyResult')}
        </button>
        <button class="btn" onclick={downloadJson} disabled={!exportJson}>
          {t('full.full-analysis-b.kinematic.export.downloadResult')}
        </button>
        <button
          class="btn"
          onclick={() => void copyExport(paramText, 'full.full-analysis-b.kinematic.export.copiedParam')}
          disabled={!paramText}
        >
          {t('full.full-analysis-b.kinematic.export.copyParam')}
        </button>
        <button class="btn" onclick={downloadParam} disabled={!paramText}>
          {t('full.full-analysis-b.kinematic.export.downloadParam')}
        </button>
        {#if exportNote}<span class="note">{t(exportNote.key, exportNote.params)}</span>{/if}
      </div>
      <pre class="raw">{paramText || t('full.full-analysis-b.kinematic.export.noParams')}</pre>
    </div>
  {:else if job?.status !== 'running' && job?.status !== 'error'}
    <div class="hint">
      {t('full.full-analysis-b.kinematic.intro.a')}
      <b>Sqrt</b>{t('full.full-analysis-b.kinematic.intro.sqrtB')}<b>SCurve</b>{t(
        'full.full-analysis-b.kinematic.intro.scurveB'
      )}<b>{t('full.full-analysis-b.kinematic.method.ruckig')}</b>{t('full.full-analysis-b.kinematic.intro.ruckigB')}
    </div>
  {/if}

  <div class="panel notes">
    <div class="ph">{t('full.full-analysis-b.kinematic.notes.title')}</div>
    <ul>
      <li>{t('full.full-analysis-b.kinematic.notes.item1')}</li>
      <li>{t('full.full-analysis-b.kinematic.notes.item2')}</li>
      <li>{t('full.full-analysis-b.kinematic.notes.item3')}</li>
      <li>{t('full.full-analysis-b.kinematic.notes.item4')}</li>
      <li>{t('full.full-analysis-b.kinematic.notes.item5')}</li>
    </ul>
  </div>
</div>

<style>
  .kv {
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
  .small {
    font-size: 10px;
    line-height: 1.6;
  }
  .hint {
    color: #8ea4b5;
    line-height: 1.7;
    padding: 6px 2px;
  }
  .hint b {
    color: #c9d5e1;
    font-weight: 600;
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
  .prog {
    height: 4px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 3px;
    overflow: hidden;
    margin-bottom: 4px;
  }
  .pfill {
    height: 100%;
    background: #4aa3ff;
    transition: width 0.15s linear;
  }
  .cards {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
  }
  .card {
    flex: 1 1 140px;
    min-width: 130px;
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
  .cv.smallv {
    font-size: 11.5px;
    line-height: 1.5;
  }
  .cv i {
    font-style: normal;
    font-weight: 400;
    font-size: 9px;
    color: #5d7486;
  }
  .charts {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(310px, 1fr));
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
    line-height: 1.55;
  }
  .tablewrap {
    overflow-x: auto;
  }
  .tbl {
    width: 100%;
    border-collapse: collapse;
    font-size: 10.5px;
  }
  .tbl th {
    text-align: left;
    color: #8ea4b5;
    font-weight: 400;
    padding: 3px 8px 3px 0;
    border-bottom: 1px solid #14222d;
    white-space: nowrap;
  }
  .tbl td {
    padding: 2.5px 8px 2.5px 0;
    border-bottom: 1px solid #0f1c27;
    color: #9db1c2;
    white-space: nowrap;
  }
  .tbl td.mono {
    font-family: ui-monospace, Consolas, monospace;
    color: #dbe2ee;
  }
  .tbl td.num {
    text-align: right;
    padding-right: 12px;
  }
  .tbl th:last-child,
  .tbl td:last-child {
    padding-right: 0;
  }
  .dot {
    display: inline-block;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    margin-right: 4px;
    vertical-align: middle;
  }
  .acts {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
    margin-bottom: 5px;
  }
  .raw {
    margin: 0;
    max-height: 150px;
    overflow: auto;
    color: #b8c7d6;
    font-size: 10.5px;
    line-height: 1.55;
    white-space: pre-wrap;
    font-family: ui-monospace, Consolas, monospace;
  }
  .notes ul {
    margin: 0;
    padding-left: 16px;
    color: #8ea4b5;
    line-height: 1.7;
    font-size: 10.5px;
  }
  .notes li {
    margin-bottom: 2px;
  }
</style>
