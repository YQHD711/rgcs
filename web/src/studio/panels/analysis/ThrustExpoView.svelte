<script lang="ts">
  /**
   * ThrustExpo 原生视图：由台架 pwm–thrust 数据拟合 MOT_THST_EXPO、估计 MOT_THST_HOVER 并导出 .param。
   *
   * 对应后端 `log.analyze {tool:'thrust_expo'}`（schema 见 crates/logtools/src/thrust_expo.rs 头注释）。
   * 本工具是参数/表格型：没有打开 .bin 日志也能直接运行；勾选「用当前日志 MOT_* 参数」时才从当前
   * DataFlash 日志的 log.params 读取 MOT_SPIN_*、MOT_PWM_*、MOT_THST_EXPO、MOTOR_COUNT、COPTER_AUW 作为基础层。
   *
   * 输入：推力表文本（留空 = 内置 Example 76 行；支持 TSV/CSV/空格分隔，pwm/thrust 必需，voltage/current 仅参考）、
   * `.param` 文本（可粘贴或读取文件）、AUW/电机数、自动优化或固定 expo，以及可选的 SPIN/PWM 覆盖。
   * 输出：建议 MOT_THST_EXPO、梯度均值/标准差、悬停估计、建议参数表（当前值→建议值，可送入参数）、
   * 曲线（实测 vs 线性化、梯度、原始 PWM–推力）与可复制/下载的 .param。
   */
  import { onDestroy } from 'svelte';
  import { analysisState, runAnalysis, cancelAnalysis } from '../../analysisFeed.svelte.ts';
  import AnalysisChart from './AnalysisChart.svelte';
  import type { AnalysisChartSeries } from './chartTypes';
  import { buildParamChanges, writeParamChanges, type WriteOutcome } from './analysisParamApply';
  import { copyText, downloadText } from './analysisExport';
  import { t, currentLocale, type MessageKey } from '../../../lib/i18n/lang.svelte';

  let { logPath, logKind }: { logPath: string; logKind: string } = $props();

  /** 内置 Example（同上游 loadExample 的 76 行台架数据；数值未改，单位：pwm µs、thrust 与 AUW 同单位）。 */
  const EXAMPLE_TABLE = `pwm thrust voltage current
1000 0.196 21.72 0.042
1001 0.196 21.72 0.042
1012 0.196 21.72 0.041
1024 0.196 21.72 0.041
1038 0.196 21.72 0.042
1051 0.196 21.72 0.042
1065 0.196 21.72 0.042
1078 0.197 21.72 0.046
1092 0.204 21.71 0.315
1105 0.237 21.72 0.23
1118 0.245 21.72 0.178
1130 0.25 21.72 0.187
1145 0.261 21.72 0.217
1158 0.271 21.72 0.238
1172 0.287 21.72 0.297
1186 0.303 21.72 0.311
1198 0.314 21.71 0.354
1212 0.335 21.71 0.428
1225 0.358 21.71 0.482
1239 0.378 21.71 0.547
1252 0.398 21.71 0.608
1266 0.418 21.71 0.665
1279 0.439 21.71 0.722
1292 0.451 21.71 0.771
1306 0.472 21.71 0.849
1319 0.514 21.7 1.025
1332 0.546 21.7 1.11
1346 0.574 21.7 1.191
1360 0.6 21.7 1.302
1373 0.624 21.7 1.391
1386 0.647 21.7 1.493
1400 0.672 21.7 1.584
1414 0.699 21.69 1.704
1429 0.726 21.69 1.796
1443 0.748 21.69 1.919
1457 0.774 21.69 2.05
1470 0.804 21.69 2.192
1484 0.838 21.69 2.369
1498 0.872 21.69 2.513
1512 0.915 21.68 2.788
1526 0.964 21.67 3.025
1540 1.001 21.67 3.215
1555 1.039 21.68 3.482
1568 1.082 21.67 3.699
1583 1.113 21.67 3.851
1596 1.15 21.66 4.103
1609 1.184 21.66 4.386
1623 1.224 21.65 4.57
1636 1.261 21.65 4.808
1650 1.289 21.65 5
1664 1.321 21.64 5.245
1676 1.352 21.65 5.509
1690 1.388 21.64 5.748
1704 1.428 21.63 6.026
1717 1.463 21.63 6.275
1730 1.493 21.62 6.564
1746 1.519 21.62 6.887
1759 1.554 21.62 7.172
1773 1.596 21.61 7.481
1786 1.637 21.61 7.821
1800 1.674 21.6 8.143
1814 1.711 21.6 8.469
1827 1.742 21.59 8.812
1840 1.774 21.59 9.125
1854 1.809 21.58 9.423
1867 1.846 21.58 9.784
1881 1.882 21.57 10.161
1895 1.936 21.56 10.602
1909 1.987 21.56 10.993
1923 2.028 21.55 11.387
1937 2.07 21.55 11.823
1950 2.107 21.54 12.235
1963 2.152 21.53 12.671
1977 2.195 21.53 13.078
1989 2.233 21.52 13.511
2000 2.254 21.52 13.854`;

  interface ThrustExpoData {
    schema?: number;
    kind?: string;
    inputs?: {
      sources?: string[];
      from_log?: boolean;
      params?: Record<string, number | null>;
      fixed_expo?: number | null;
      optimize?: boolean;
      table?: {
        rows_valid?: number;
        rows_input?: number;
        rows_skipped_empty?: number;
        rows_skipped_zero?: number;
        rows_ignored?: number;
        reordered?: boolean;
        pwm_first?: number;
        pwm_last?: number;
        thrust_min?: number;
        thrust_max?: number;
      };
      options?: {
        max_points?: number;
        grid_points?: number;
        gradient_points?: number;
        use_log_params?: boolean;
      };
    };
    fit?: {
      expo?: number;
      expo_display?: string;
      mot_thst_expo?: number;
      optimized?: boolean;
      mean_gradient?: number;
      std_deviation?: number;
      tested_expos?: number;
      gradient_points?: number;
    };
    suggested?: Record<string, number | null>;
    hover?: {
      auw?: number;
      motor_count?: number;
      required_thrust?: number;
      throttle_pct?: number;
      hover_thrust?: number;
      in_range?: boolean;
      measured_thrust_min?: number;
      measured_thrust_max?: number;
    } | null;
    curves?: {
      throttle_pct?: number[];
      measured_thrust?: (number | null)[];
      linearized_thrust?: (number | null)[];
      gradient_pct?: number[];
      gradient?: (number | null)[];
      hover_point?: { throttle_pct?: number; thrust?: number } | null;
      points?: number;
      gradient_points?: number;
      decimated?: boolean;
    };
    measured?: {
      pwm?: number[];
      thrust?: number[];
      voltage?: (number | null)[];
      current?: (number | null)[];
      actuator?: number[];
      pwm_points?: [number, number][];
    };
    export?: {
      param_file_name?: string;
      param_text?: string;
      params?: { name?: string; value?: number; text?: string }[];
    };
    warnings?: string[];
  }

  // ---- 输入状态（核心：表格文本 / AUW / 电机数 / expo 模式 / .param 文本） ----
  let tableText = $state('');
  let paramText = $state('');
  // 内置 Example 的 AUW 为 2.5（同上游 loadExample）；留空则不做悬停估计。
  let auw = $state<string | number>(2.5);
  let motorCount = $state<string | number>(4);
  let expoMode = $state('optimize');
  let expoFixed = $state<string | number>(0.65);
  let useLog = $state(false);
  let spinArm = $state<string | number>('');
  let spinMin = $state<string | number>('');
  let spinMax = $state<string | number>('');
  let pwmMin = $state<string | number>('');
  let pwmMax = $state<string | number>('');
  type UiNote = { key: MessageKey; params?: Record<string, string | number> };
  let note = $state<UiNote | null>(null);
  let exportNote = $state<UiNote | null>(null);
  function noteText(n: UiNote | null): string {
    return n ? t(n.key, n.params) : '';
  }
  let fileInput: HTMLInputElement | undefined = $state();

  // ---- 送入参数/写入飞控（显式确认 + 串行回执；状态与界面同 MagfitView applybox） ----
  let showApply = $state(false);
  let applying = $state(false);
  let applyDone = $state(0);
  let applyTotal = $state(0);
  let applyError = $state('');
  let applyOk = $state(false);
  let stopRequested = $state(false);
  let applyOutcome = $state<WriteOutcome | null>(null);

  const job = $derived(
    analysisState.current['thrust_expo'] ? analysisState.jobs[analysisState.current['thrust_expo']] : undefined
  );
  const data = $derived(job && job.status === 'done' ? (job.result as unknown as ThrustExpoData) : null);
  const canUseLog = $derived(logKind === 'dataflash' && logPath !== '');
  const fit = $derived(data?.fit ?? {});
  const hover = $derived(data?.hover ?? null);
  const tableInfo = $derived(data?.inputs?.table ?? {});
  const suggested = $derived(data?.suggested ?? {});
  const changes = $derived(buildParamChanges(suggested));
  const changedCount = $derived(changes.filter((c) => c.changed).length);
  function sourceLabel(v: string): string {
    if (v === 'defaults') return t('full.full-analysis-a.thr.source.defaults');
    if (v === 'log_params') return t('full.full-analysis-a.thr.source.logParams');
    if (v === 'param_text') return t('full.full-analysis-a.thr.source.paramText');
    if (v === 'params') return t('full.full-analysis-a.thr.source.params');
    if (v === 'flat_params') return t('full.full-analysis-a.thr.source.flatParams');
    if (v === 'auw') return t('full.full-analysis-a.thr.source.auw');
    if (v === 'motor_count') return t('full.full-analysis-a.thr.source.motorCount');
    return v;
  }
  const sourcesText = $derived(
    (data?.inputs?.sources ?? []).map((s) => sourceLabel(s)).join(' → ') ||
      t('full.full-analysis-a.thr.source.defaults')
  );
  const paramEntries = $derived(Object.entries(data?.inputs?.params ?? {}));

  const thrustSeries = $derived.by(() => {
    const c = data?.curves;
    const out: AnalysisChartSeries[] = [];
    if (c?.throttle_pct && c.measured_thrust)
      out.push({ name: t('full.full-analysis-a.thr.series.measured'), x: c.throttle_pct, y: c.measured_thrust });
    if (c?.throttle_pct && c.linearized_thrust)
      out.push({
        name: t('full.full-analysis-a.thr.series.linearized'),
        x: c.throttle_pct,
        y: c.linearized_thrust,
        color: '#35d07f'
      });
    if (hover && hover.throttle_pct !== undefined && hover.required_thrust !== undefined) {
      out.push({
        name: t('full.full-analysis-a.thr.series.hover'),
        x: [hover.throttle_pct],
        y: [hover.required_thrust],
        color: '#ffb020',
        kind: 'dots'
      });
    }
    return out;
  });
  const gradientSeries = $derived.by(() => {
    const c = data?.curves;
    const out: AnalysisChartSeries[] = [];
    if (c?.gradient_pct && c.gradient)
      out.push({ name: t('full.full-analysis-a.thr.series.gradient'), x: c.gradient_pct, y: c.gradient });
    const mean = fit.mean_gradient;
    if (mean !== undefined && Number.isFinite(mean)) {
      out.push({
        name: t('full.full-analysis-a.thr.series.meanGradient'),
        x: [0, 100],
        y: [mean, mean],
        color: '#ffb020'
      });
    }
    return out;
  });
  const pwmSeries = $derived.by(() => {
    const pts = data?.measured?.pwm_points;
    if (!pts || pts.length === 0) return [];
    return [{ name: t('full.full-analysis-a.thr.series.pwmThrust'), x: pts.map((p) => p[0]), y: pts.map((p) => p[1]) }];
  });

  onDestroy(() => {
    cancelAnalysis('thrust_expo');
  });

  function isBlank(v: string | number | null | undefined): boolean {
    return v === '' || v === null || v === undefined;
  }
  function toNum(v: string | number | null | undefined): number | null {
    if (isBlank(v)) return null;
    const n = Number(v);
    return Number.isFinite(n) ? n : null;
  }
  function fmt(v: number | null | undefined, d = 3): string {
    return v === null || v === undefined || !Number.isFinite(v) ? '—' : v.toFixed(d);
  }

  function start(): void {
    note = null;
    exportNote = null;
    showApply = false;
    applyOk = false;
    applyError = '';
    const p: Record<string, unknown> = {};
    // 表格：留空使用内置 Example（76 行）。
    p.table_text = tableText.trim() === '' ? EXAMPLE_TABLE : tableText;
    // 必须显式发送 use_log_params：后端默认 true，会在传了日志时自动读 log.params；未勾选时不能让它生效。
    if (useLog && !canUseLog) {
      note = { key: 'full.full-analysis-a.thr.err.noLog' };
      return;
    }
    p.use_log_params = useLog;

    if (!isBlank(auw)) {
      const a = toNum(auw);
      if (a === null) {
        note = { key: 'full.full-analysis-a.thr.err.auwNum' };
        return;
      }
      if (a < 0) {
        note = { key: 'full.full-analysis-a.thr.err.auwNeg' };
        return;
      }
      p.auw = a;
    }
    if (!isBlank(motorCount)) {
      const mc = toNum(motorCount);
      if (mc === null) {
        note = { key: 'full.full-analysis-a.thr.err.motorNum' };
        return;
      }
      if (!Number.isInteger(mc) || mc < 1 || mc > 64) {
        note = { key: 'full.full-analysis-a.thr.err.motorRange' };
        return;
      }
      p.motor_count = mc;
    }
    if (expoMode === 'fixed') {
      const e = toNum(expoFixed);
      if (e === null) {
        note = { key: 'full.full-analysis-a.thr.err.expoNum' };
        return;
      }
      if (e < -1 || e > 1) {
        note = { key: 'full.full-analysis-a.thr.err.expoRange' };
        return;
      }
      p.expo = e;
    }
    if (paramText.trim() !== '') p.param_text = paramText;

    // 可选 SPIN/PWM 覆盖（优先于 .param 文本/默认值）。
    const overrides: Record<string, number> = {};
    const optional: [string, string | number, number, number][] = [
      ['MOT_SPIN_ARM', spinArm, 0, 1],
      ['MOT_SPIN_MIN', spinMin, 0, 1],
      ['MOT_SPIN_MAX', spinMax, 0, 1],
      ['MOT_PWM_MIN', pwmMin, 0, 10000],
      ['MOT_PWM_MAX', pwmMax, 0, 10000]
    ];
    for (const [name, raw, lo, hi] of optional) {
      if (isBlank(raw)) continue;
      const x = toNum(raw);
      if (x === null) {
        note = { key: 'full.full-analysis-a.thr.err.overrideNum', params: { name } };
        return;
      }
      if (x < lo || x > hi) {
        note = { key: 'full.full-analysis-a.thr.err.overrideRange', params: { name, lo, hi } };
        return;
      }
      overrides[name] = x;
    }
    if (Object.keys(overrides).length > 0) p.params = overrides;
    runAnalysis('thrust_expo', p);
  }

  async function onPick(ev: Event): Promise<void> {
    const input = ev.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    if (!file) return;
    try {
      paramText = await file.text();
      note = { key: 'full.full-analysis-a.thr.note.fileRead', params: { name: file.name, size: file.size } };
    } catch (e) {
      note = {
        key: 'full.full-analysis-a.thr.note.fileFailed',
        params: { msg: e instanceof Error ? e.message : String(e) }
      };
    } finally {
      if (fileInput) fileInput.value = '';
    }
  }
  function fillExample(): void {
    tableText = EXAMPLE_TABLE;
    note = { key: 'full.full-analysis-a.thr.note.filled' };
  }
  function clearTable(): void {
    tableText = '';
    note = { key: 'full.full-analysis-a.thr.note.cleared' };
  }

  async function copyParam(): Promise<void> {
    const text = data?.export?.param_text;
    if (!text) return;
    exportNote = (await copyText(text))
      ? { key: 'full.full-analysis-a.thr.note.copied' }
      : { key: 'full.full-analysis-a.thr.note.copyFailed' };
  }
  function downloadParam(): void {
    const text = data?.export?.param_text;
    if (!text) return;
    downloadText(data.export?.param_file_name ?? 'ThrustExpo.param', text);
  }
  function toggleApply(): void {
    showApply = !showApply;
    applyOk = false;
    applyError = '';
  }
  async function confirmApply(): Promise<void> {
    if (applying) return;
    applying = true;
    stopRequested = false;
    applyError = '';
    applyOk = false;
    applyDone = 0;
    applyTotal = changedCount;
    const out = await writeParamChanges(
      changes,
      (d, t) => {
        applyDone = d;
        applyTotal = t;
      },
      () => stopRequested,
      currentLocale()
    );
    applyOutcome = out;
    applying = false;
    applyOk = out.ok;
    if (!out.ok) applyError = out.error;
  }
</script>

<div class="xv">
  <div class="controls">
    <div class="crow">
      <label>
        {t('full.full-analysis-a.thr.ctrl.auw')}
        <input
          type="number"
          min="0"
          step="0.1"
          placeholder={t('full.full-analysis-a.thr.ctrl.auwPlaceholder')}
          bind:value={auw}
        />
      </label>
      <label>
        {t('full.full-analysis-a.thr.ctrl.motorCount')}
        <input type="number" min="1" max="64" step="1" bind:value={motorCount} />
      </label>
      <label>
        MOT_THST_EXPO
        <select bind:value={expoMode}>
          <option value="optimize">{t('full.full-analysis-a.thr.ctrl.modeOptimize')}</option>
          <option value="fixed">{t('full.full-analysis-a.thr.ctrl.modeFixed')}</option>
        </select>
      </label>
      {#if expoMode === 'fixed'}
        <label>
          {t('full.full-analysis-a.thr.ctrl.fixedValue')}
          <input type="number" min="-1" max="1" step="0.005" bind:value={expoFixed} />
        </label>
      {/if}
      <label class="chk" title={t('full.full-analysis-a.thr.ctrl.useLogTitle')}>
        <input type="checkbox" bind:checked={useLog} disabled={!canUseLog} />{t(
          'full.full-analysis-a.thr.ctrl.useLogLabel'
        )}
      </label>
    </div>
    <div class="tip">
      {t('full.full-analysis-a.thr.tip.before')}<b>pwm–thrust</b>{t('full.full-analysis-a.thr.tip.afterBold1')}<b>
        MOT_THST_HOVER
      </b>{t('full.full-analysis-a.thr.tip.afterBold2')}
      {#if !canUseLog}
        <span class="dim">
          {t('full.full-analysis-a.thr.tip.noLog')}
        </span>
      {/if}
    </div>
    <div class="two">
      <div class="panel">
        <div class="ph">{t('full.full-analysis-a.thr.table.title')}</div>
        <textarea
          class="ta"
          rows="8"
          spellcheck="false"
          bind:value={tableText}
          placeholder={t('full.full-analysis-a.thr.table.placeholder')}></textarea>
        <div class="acts">
          <button class="btn" onclick={fillExample}>{t('full.full-analysis-a.thr.table.fill')}</button>
          <button class="btn" onclick={clearTable}>{t('full.full-analysis-a.thr.table.clear')}</button>
          <span class="dim small">{t('full.full-analysis-a.thr.table.hint')}</span>
        </div>
      </div>
      <div class="panel">
        <div class="ph">{t('full.full-analysis-a.thr.param.title')}</div>
        <textarea
          class="ta"
          rows="8"
          spellcheck="false"
          bind:value={paramText}
          placeholder={t('full.full-analysis-a.thr.param.placeholder')}></textarea>
        <div class="acts">
          <input
            bind:this={fileInput}
            type="file"
            accept=".param,.parm,.txt"
            style="display:none"
            onchange={(e) => void onPick(e)}
          />
          <button class="btn" onclick={() => fileInput?.click()}>{t('full.full-analysis-a.thr.param.readFile')}</button>
          <button class="btn" onclick={() => (paramText = '')} disabled={paramText === ''}>
            {t('full.full-analysis-a.thr.param.clear')}
          </button>
        </div>
      </div>
    </div>
    <details class="adv">
      <summary>{t('full.full-analysis-a.thr.adv.title')}</summary>
      <div class="crow">
        <label>
          SPIN_ARM<input type="number" min="0" max="1" step="0.01" placeholder="0.1" bind:value={spinArm} />
        </label>
        <label>
          SPIN_MIN<input type="number" min="0" max="1" step="0.01" placeholder="0.15" bind:value={spinMin} />
        </label>
        <label>
          SPIN_MAX<input type="number" min="0" max="1" step="0.01" placeholder="0.95" bind:value={spinMax} />
        </label>
        <label>PWM_MIN µs<input type="number" min="0" step="1" placeholder="1000" bind:value={pwmMin} /></label>
        <label>PWM_MAX µs<input type="number" min="0" step="1" placeholder="2000" bind:value={pwmMax} /></label>
      </div>
      <div class="dim small">
        {t('full.full-analysis-a.thr.adv.note')}
      </div>
    </details>
  </div>

  <div class="runbar">
    <button class="btn primary" onclick={start} disabled={job?.status === 'running'}>
      {job?.status === 'running'
        ? t('full.full-analysis-a.thr.run.running')
        : data
          ? t('full.full-analysis-a.thr.run.refit')
          : t('full.full-analysis-a.thr.run.start')}
    </button>
    {#if job?.status === 'running'}
      <button class="btn" onclick={() => cancelAnalysis('thrust_expo')}>
        {t('full.full-analysis-a.thr.run.cancel')}
      </button>
      <div class="prog"><div class="pfill" style="width:{job.pct}%"></div></div>
      <span class="stage">{job.stage} · {job.pct.toFixed(0)}%</span>
    {:else if job?.status === 'done'}
      <span class="ok">{t('full.full-analysis-a.thr.run.done', { ms: job.elapsedMs })}</span>
    {/if}
    {#if note}<span class="note">{noteText(note)}</span>{/if}
  </div>

  {#if job?.status === 'error'}
    <div class="errbox">{t('full.full-analysis-a.thr.failed')}{job.error} <span class="dim">({job.code})</span></div>
  {/if}

  {#if job?.status === 'running' && !data}
    <div class="hint">{t('full.full-analysis-a.thr.working')}</div>
  {:else if !data}
    <div class="hint">
      {t('full.full-analysis-a.thr.empty.before')}<b>MOT_THST_EXPO</b>{t('full.full-analysis-a.thr.empty.mid')}<b>
        MOT_THST_HOVER
      </b>{t('full.full-analysis-a.thr.empty.after')}
    </div>
  {/if}

  {#if data}
    <div class="results">
      {#if data.warnings?.length}
        <div class="warnbox">
          <b>{t('full.full-analysis-a.thr.warnings')}</b>{#each data.warnings as w, i (i)}<div>· {w}</div>{/each}
        </div>
      {/if}

      <div class="summary">
        <span>
          <b>{t('full.full-analysis-a.thr.summary.fit')}</b>
          {fit.optimized
            ? t('full.full-analysis-a.thr.summary.autoOpt', { n: fit.tested_expos ?? 400 })
            : t('full.full-analysis-a.thr.summary.fixedExpo')}
        </span>
        <span>
          <b>{t('full.full-analysis-a.thr.summary.table')}</b>
          {t('full.full-analysis-a.thr.summary.tableText', {
            rows: tableInfo.rows_valid ?? 0,
            first: fmt(tableInfo.pwm_first, 0),
            last: fmt(tableInfo.pwm_last, 0),
            tmin: fmt(tableInfo.thrust_min, 2),
            tmax: fmt(tableInfo.thrust_max, 2)
          })}
        </span>
        <span><b>{t('full.full-analysis-a.thr.summary.source')}</b> {sourcesText}</span>
        <span>
          <b>{t('full.full-analysis-a.thr.summary.grid')}</b>
          {t('full.full-analysis-a.thr.summary.gridText', {
            n: data.inputs?.options?.grid_points ?? 1001,
            dec: data.curves?.decimated ? t('full.full-analysis-a.thr.summary.decimated') : ''
          })}
        </span>
        {#if (tableInfo.rows_ignored ?? 0) > 0}
          <span class="warn">{t('full.full-analysis-a.thr.summary.ignored', { n: tableInfo.rows_ignored ?? 0 })}</span>
        {/if}
        {#if tableInfo.reordered}<span class="warn">{t('full.full-analysis-a.thr.summary.reordered')}</span>{/if}
      </div>

      <div class="cards">
        <div class="card hl">
          <span class="cl">{t('full.full-analysis-a.thr.card.expo')}</span>
          <span class="cv">{fit.expo_display ?? fmt(fit.expo, 3)}</span>
          <span class="cs">
            {t('full.full-analysis-a.thr.card.expoSub', {
              kind: fit.optimized ? t('full.full-analysis-a.thr.card.best') : t('full.full-analysis-a.thr.card.fixed'),
              v: fmt(fit.mot_thst_expo, 3)
            })}
          </span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-a.thr.card.stdDev')}</span>
          <span class="cv">{fmt(fit.std_deviation, 4)}</span>
          <span class="cs">{t('full.full-analysis-a.thr.card.stdDevSub')}</span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-a.thr.card.meanGrad')}</span>
          <span class="cv">{fmt(fit.mean_gradient, 4)}</span>
          <span class="cs">{t('full.full-analysis-a.thr.card.meanGradSub')}</span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-a.thr.card.hover')}</span>
          {#if hover}
            <span class="cv">{fmt(hover.hover_thrust, 4)}</span>
            <span class="cs">
              {t('full.full-analysis-a.thr.card.hoverSub', {
                throttle: fmt(hover.throttle_pct, 2),
                required: fmt(hover.required_thrust, 4),
                motors: fmt(hover.motor_count, 0)
              })}
            </span>
          {:else}
            <span class="cv">—</span>
            <span class="cs">{t('full.full-analysis-a.thr.card.hoverNoData')}</span>
          {/if}
        </div>
      </div>

      <div class="charts">
        <div class="panel wide">
          <div class="ph">{t('full.full-analysis-a.thr.chart.thrustTitle')}</div>
          <AnalysisChart
            title=""
            xLabel={t('full.full-analysis-a.thr.chart.throttleX')}
            yLabel={t('full.full-analysis-a.thr.chart.thrustY')}
            series={thrustSeries}
            height={215}
          />
        </div>
        <div class="panel">
          <div class="ph">{t('full.full-analysis-a.thr.chart.gradientTitle')}</div>
          <AnalysisChart
            title=""
            xLabel={t('full.full-analysis-a.thr.chart.throttlePctX')}
            yLabel={t('full.full-analysis-a.thr.chart.gradientY')}
            series={gradientSeries}
            height={180}
          />
        </div>
        <div class="panel">
          <div class="ph">{t('full.full-analysis-a.thr.chart.pwmTitle')}</div>
          <AnalysisChart
            title=""
            xLabel="PWM (µs)"
            yLabel={t('full.full-analysis-a.thr.chart.thrustYShort')}
            series={pwmSeries}
            height={180}
          />
        </div>
      </div>

      <div class="two">
        <div class="panel">
          <div class="ph">{t('full.full-analysis-a.thr.params.title')}</div>
          <table class="pt">
            <thead>
              <tr>
                <th>{t('full.full-analysis-a.thr.params.colParam')}</th>
                <th>{t('full.full-analysis-a.thr.params.colCurrent')}</th>
                <th>{t('full.full-analysis-a.thr.params.colSuggested')}</th>
                <th>{t('full.full-analysis-a.thr.params.colStatus')}</th>
              </tr>
            </thead>
            <tbody>
              {#each changes as c (c.name)}
                <tr class:chg={c.changed}>
                  <td class="pn">{c.name}</td>
                  <td>{c.current === null ? '—' : fmt(c.current, 4)}</td>
                  <td class="new">{fmt(c.value, 4)}</td>
                  <td>
                    {c.changed
                      ? c.current === null
                        ? t('full.full-analysis-a.thr.params.unknown')
                        : t('full.full-analysis-a.thr.params.changed')
                      : t('full.full-analysis-a.thr.params.unchanged')}
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
          <div class="dim small">
            {t('full.full-analysis-a.thr.params.note', { total: changes.length, changed: changedCount })}
          </div>
        </div>
        <div class="panel">
          <div class="ph">
            {t('full.full-analysis-a.thr.paramPreview.title', {
              name: data.export?.param_file_name ?? 'ThrustExpo.param'
            })}
          </div>
          <pre class="raw param">{data.export?.param_text || t('full.full-analysis-a.thr.paramPreview.empty')}</pre>
          <div class="acts">
            <button class="btn" onclick={() => void copyParam()} disabled={!data.export?.param_text}>
              {t('full.full-analysis-a.thr.paramPreview.copy')}
            </button>
            <button class="btn" onclick={downloadParam} disabled={!data.export?.param_text}>
              {t('full.full-analysis-a.thr.paramPreview.download', {
                name: data.export?.param_file_name ?? 'ThrustExpo.param'
              })}
            </button>
            <button class="btn" onclick={toggleApply} disabled={changedCount === 0 || applying}>
              {t('full.full-analysis-a.thr.paramPreview.send')}
            </button>
            {#if exportNote}<span class="note">{noteText(exportNote)}</span>{/if}
          </div>
          <div class="dim small">
            {t('full.full-analysis-a.thr.paramPreview.note')}
          </div>
        </div>
      </div>

      {#if showApply}
        <div class="applybox">
          <div class="ph">
            {t('full.full-analysis-a.thr.apply.title', { n: changedCount })}
          </div>
          {#if applying}
            <div class="prog">
              <div class="pfill" style="width:{(applyDone / Math.max(1, applyTotal)) * 100}%"></div>
            </div>
            <div class="dim small">
              {t('full.full-analysis-a.thr.apply.progress', { done: applyDone, total: applyTotal })}
            </div>
            <button class="btn danger" onclick={() => (stopRequested = true)}>
              {t('full.full-analysis-a.thr.apply.stopAfter')}
            </button>
          {:else if applyOk}
            <div class="ok">
              {t('full.full-analysis-a.thr.apply.done', { n: applyOutcome?.written ?? applyDone })}
            </div>
          {:else}
            {#if applyError}<div class="errbox">{applyError}</div>{/if}
            <div class="dim small">
              {t('full.full-analysis-a.thr.apply.note')}
            </div>
            <div class="acts">
              <button class="btn primary" onclick={() => void confirmApply()}>
                {t('full.full-analysis-a.thr.apply.confirm', { n: changedCount })}
              </button>
              <button class="btn" onclick={() => (showApply = false)}>
                {t('full.full-analysis-a.thr.run.cancel')}
              </button>
            </div>
          {/if}
        </div>
      {/if}

      <details class="adv">
        <summary>{t('full.full-analysis-a.thr.effective.title', { n: paramEntries.length })}</summary>
        <div class="paramgrid">
          {#each paramEntries as [name, value] (name)}
            <div class="pitem">
              <span class="pk">{name}</span><span class="pv">{value === null ? '—' : fmt(value, 5)}</span>
            </div>
          {/each}
        </div>
        <div class="dim small">
          {t('full.full-analysis-a.thr.effective.note')}
        </div>
      </details>

      <div class="hint">
        {t('full.full-analysis-a.thr.bottomHint')}
      </div>
    </div>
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
  .controls {
    display: flex;
    flex-direction: column;
    gap: 5px;
    padding: 6px 8px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 5px;
  }
  .crow {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 5px 10px;
  }
  .controls label {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: #8ea4b5;
    white-space: nowrap;
  }
  .controls label.chk {
    gap: 3px;
    color: #b8c7d6;
  }
  .controls input[type='number'] {
    width: 86px;
    font: inherit;
    font-size: 11px;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 4px;
  }
  .controls select {
    font: inherit;
    font-size: 11px;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 3px;
  }
  .tip {
    color: #8ea4b5;
    font-size: 10.5px;
    line-height: 1.65;
  }
  .tip b {
    color: #c9d5e1;
    font-weight: 600;
  }
  .two {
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
    line-height: 1.5;
  }
  .ta {
    width: 100%;
    box-sizing: border-box;
    min-height: 118px;
    resize: vertical;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 5px 6px;
    font:
      10.5px/1.55 ui-monospace,
      Consolas,
      monospace;
    outline: none;
  }
  .ta:focus {
    border-color: #2f6fa8;
  }
  .ta::placeholder {
    color: #5d7486;
  }
  .adv {
    border: 1px solid #14222d;
    border-radius: 4px;
    padding: 4px 7px;
    background: #080f15;
  }
  .adv summary {
    cursor: pointer;
    color: #8ea4b5;
    font-size: 10.5px;
    outline: none;
  }
  .adv summary:hover {
    color: #c9d5e1;
  }
  .adv .crow {
    margin-top: 5px;
  }
  .runbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding: 2px 2px 0;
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
  .btn.primary:hover:not(:disabled) {
    color: #06090d;
    background: #6bb6ff;
  }
  .btn.danger {
    color: #ffb3b3;
    border-color: #4a1212;
    background: #1a0a0a;
  }
  .prog {
    flex: 0 0 120px;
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
  .stage {
    color: #8ea4b5;
  }
  .ok {
    color: #35d07f;
  }
  .note {
    color: #ffb020;
  }
  .warn {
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
  .results {
    display: flex;
    flex-direction: column;
    gap: 6px;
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
    font-weight: 600;
  }
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: 6px;
  }
  .card {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 6px 8px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
    min-width: 0;
  }
  .card.hl {
    border-color: #1e3a52;
    background: #0b1722;
  }
  .cl {
    color: #8ea4b5;
    font-size: 10px;
  }
  .cv {
    color: #e6eef7;
    font-size: 19px;
    font-weight: 600;
    line-height: 1.25;
    font-variant-numeric: tabular-nums;
  }
  .card.hl .cv {
    color: #6bb6ff;
  }
  .cs {
    color: #5d7486;
    font-size: 10px;
    line-height: 1.5;
  }
  .charts {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(300px, 1fr));
    gap: 7px;
  }
  .charts .wide {
    grid-column: 1 / -1;
  }
  .pt {
    width: 100%;
    border-collapse: collapse;
    font-size: 10.5px;
    margin: 2px 0 4px;
  }
  .pt th {
    text-align: left;
    color: #5d7486;
    font-weight: 500;
    padding: 2px 5px;
    border-bottom: 1px solid #14222d;
    white-space: nowrap;
  }
  .pt td {
    padding: 2px 5px;
    border-bottom: 1px solid #0f1b24;
    color: #b8c7d6;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .pt tr.chg td {
    color: #e6eef7;
  }
  .pt td.pn {
    color: #9db1c2;
    font-family: ui-monospace, Consolas, monospace;
  }
  .pt td.new {
    color: #6bb6ff;
  }
  .pt tr.chg td.new {
    font-weight: 600;
  }
  .raw {
    margin: 0;
    max-height: 180px;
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
    align-items: center;
    gap: 4px;
    margin-top: 5px;
  }
  .applybox {
    padding: 6px 8px;
    background: #0b1722;
    border: 1px solid #1e3a52;
    border-radius: 4px;
    display: flex;
    flex-direction: column;
    gap: 5px;
  }
  .paramgrid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
    gap: 0 14px;
    margin: 5px 0;
  }
  .pitem {
    display: flex;
    justify-content: space-between;
    gap: 8px;
    padding: 1px 0;
    border-bottom: 1px solid #0f1b24;
  }
  .pk {
    color: #8ea4b5;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 10px;
  }
  .pv {
    color: #dbe2ee;
    font-variant-numeric: tabular-nums;
    font-size: 10px;
  }
</style>
