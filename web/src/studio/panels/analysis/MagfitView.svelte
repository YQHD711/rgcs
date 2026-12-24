<script lang="ts">
  /** MAGFit 原生视图：`log.analyze {tool:'magfit'}` 的结果展示、导出与送入参数。 */
  import { onDestroy } from 'svelte';
  import { analysisState, runAnalysis, cancelAnalysis } from '../../analysisFeed.svelte.ts';
  import AnalysisChart from './AnalysisChart.svelte';
  import { buildParamChanges, writeParamChanges, type WriteOutcome } from './analysisParamApply';
  import { copyText, downloadText } from './analysisExport';
  import { t, currentLocale, type MessageKey, type MessageParams } from '../../../lib/i18n/lang.svelte';
  import type { MagfitData, MagfitFit } from './magfitTypes';

  let { logPath, logKind }: { logPath: string; logKind: string } = $props();

  // ---- 与后端 MAGFit 参数一致的选项（见 crates/logtools/src/magfit/mod.rs 头注释） ----
  let timeStart = $state<string | number>('');
  let timeEnd = $state<string | number>('');
  let lat = $state<string | number>('');
  let lon = $state<string | number>('');
  let withOffsets = $state(true);
  let withScale = $state(true);
  let withIron = $state(true);
  let motor = $state('auto');
  let attitude = $state('auto');
  let orientFix = $state('check');
  type UiNote = { key: MessageKey; params?: MessageParams };
  let note = $state<UiNote | null>(null);
  let selectedCompass = $state(0);
  let selectedFit = $state('');

  // ---- 送入参数/写入飞控（显式确认 + 串行回执） ----
  let showApply = $state(false);
  let applying = $state(false);
  let applyDone = $state(0);
  let applyTotal = $state(0);
  let applyError = $state<UiNote | null>(null);
  let applyOk = $state(false);
  let stopRequested = $state(false);
  let applyOutcome = $state<WriteOutcome | null>(null);

  const job = $derived(
    analysisState.current['magfit'] ? analysisState.jobs[analysisState.current['magfit']] : undefined
  );
  const data = $derived(job && job.status === 'done' ? (job.result as unknown as MagfitData) : null);
  const canRun = $derived(logKind === 'dataflash' && logPath !== '');
  const stale = $derived(!!data && !!data.log && data.log !== logPath);
  const present = $derived((data?.compasses ?? []).filter((c) => c.present !== false));
  const compass = $derived(present.find((c) => c.index === selectedCompass) ?? present[0] ?? null);
  const fits = $derived(compass?.fits ?? []);
  const fitKey = (f: MagfitFit) => `${f.name}|${f.motor ?? ''}`;
  const fit = $derived(fits.find((f) => fitKey(f) === selectedFit) ?? fits.find((f) => f.valid) ?? fits[0] ?? null);
  const changes = $derived(buildParamChanges(fit?.values));
  const changedCount = $derived(changes.filter((c) => c.changed).length);
  const time = $derived(compass?.plot?.time_s ?? []);
  const errorSeries = $derived(
    fit?.plot?.error_mgauss?.length
      ? [{ name: t('full.full-analysis-b.magfit.series.error'), x: time, y: fit.plot.error_mgauss }]
      : []
  );
  const fieldSeries = $derived.by(() => {
    const out: { name: string; x?: number[]; y: (number | null)[] }[] = [];
    const fl = fit?.plot?.field_length_mgauss;
    if (fl?.length) out.push({ name: t('full.full-analysis-b.magfit.series.field'), x: time, y: fl });
    const exp = compass?.plot?.expected_field_length_mgauss;
    if (typeof exp === 'number' && time.length > 0) {
      out.push({ name: t('full.full-analysis-b.magfit.series.wmm'), x: time, y: time.map(() => exp) });
    }
    return out;
  });

  const FIT_LABEL_KEY: Record<string, MessageKey> = {
    offsets: 'full.full-analysis-b.magfit.fit.offsets',
    scale: 'full.full-analysis-b.magfit.fit.scale',
    iron: 'full.full-analysis-b.magfit.fit.iron'
  };
  const MOTOR_LABEL_KEY: Record<string, MessageKey> = {
    current: 'full.full-analysis-b.magfit.motor.current',
    throttle: 'full.full-analysis-b.magfit.motor.throttle'
  };

  onDestroy(() => {
    cancelAnalysis('magfit');
  });

  function fmt(v: number | null | undefined, d = 3): string {
    return v === null || v === undefined || !Number.isFinite(v) ? '—' : v.toFixed(d);
  }

  function toNum(v: string | number): number | null {
    if (v === '' || v === null || v === undefined) return null;
    const n = Number(v);
    return Number.isFinite(n) ? n : null;
  }

  function start(): void {
    note = null;
    showApply = false;
    applyOk = false;
    applyError = null;
    const p: Record<string, unknown> = {};
    const ts = toNum(timeStart);
    const te = toNum(timeEnd);
    if (ts !== null) {
      if (ts < 0) {
        note = { key: 'full.full-analysis-b.magfit.err.startNeg' };
        return;
      }
      p.time_start_s = ts;
    }
    if (te !== null) p.time_end_s = te;
    if (ts !== null && te !== null && te <= ts) {
      note = { key: 'full.full-analysis-b.magfit.err.endGt' };
      return;
    }
    const la = toNum(lat);
    const lo = toNum(lon);
    if ((la === null) !== (lo === null)) {
      note = { key: 'full.full-analysis-b.magfit.err.latLonPair' };
      return;
    }
    if (la !== null && lo !== null) {
      p.lat = la;
      p.lon = lo;
    }
    const fs: string[] = [];
    if (withOffsets) fs.push('offsets');
    if (withScale) fs.push('scale');
    if (withIron) fs.push('iron');
    if (fs.length === 0) {
      note = { key: 'full.full-analysis-b.magfit.err.needFit' };
      return;
    }
    p.fits = fs;
    p.motor = motor;
    p.attitude = attitude;
    p.orientation_fix = orientFix;
    selectedCompass = 0;
    selectedFit = '';
    runAnalysis('magfit', p);
  }

  function fitLabel(f: MagfitFit): string {
    const fk = FIT_LABEL_KEY[f.name];
    const base = fk ? t(fk) : (f.label ?? f.name);
    const mk = f.motor ? MOTOR_LABEL_KEY[f.motor] : undefined;
    const mt = f.motor ? ` · ${mk ? t(mk) : f.motor}` : '';
    return base + mt;
  }

  async function copyFit(): Promise<void> {
    if (!fit?.param_text) return;
    note = (await copyText(fit.param_text))
      ? { key: 'full.full-analysis-b.magfit.copiedParam' }
      : { key: 'full.full-analysis-b.magfit.copyFail' };
  }

  function downloadFit(): void {
    if (!fit?.param_text || !compass) return;
    const suffix = fit.motor ? `_${fit.motor}` : '';
    downloadText(`MAGFit_compass${compass.index + 1}_${fit.name}${suffix}.param`, fit.param_text);
  }

  function downloadDefault(): void {
    if (data?.param_text) downloadText('MAGFit.param', data.param_text);
  }

  async function confirmApply(): Promise<void> {
    if (applying) return;
    applying = true;
    stopRequested = false;
    applyError = null;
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
    if (!out.ok)
      applyError = out.errorKey
        ? { key: out.errorKey, params: out.errorParams }
        : { key: 'full.full-analysis-b.magfit.apply.failed', params: { error: out.error } };
  }
</script>

<div class="mv">
  {#if !canRun}
    <div class="hint">
      {#if logPath === ''}
        {t('full.full-analysis-b.magfit.noLog.a')}<code>.bin</code>{t('full.full-analysis-b.magfit.noLog.b')}
      {:else}
        {t('full.full-analysis-b.magfit.wrongKind.a')}<b>
          {logKind || t('full.full-analysis-b.magfit.unknownFormat')}
        </b>{t('full.full-analysis-b.magfit.wrongKind.b')}<code>.bin</code>{t(
          'full.full-analysis-b.magfit.wrongKind.c'
        )}
      {/if}
    </div>
  {:else}
    <div class="controls">
      <div class="crow">
        <label>
          {t('full.full-analysis-b.magfit.form.timeStart')}<input
            type="number"
            min="0"
            step="1"
            placeholder={t('full.full-analysis-b.magfit.form.all')}
            bind:value={timeStart}
          />
        </label>
        <label>
          {t('full.full-analysis-b.magfit.form.timeEnd')}<input
            type="number"
            min="0"
            step="1"
            placeholder={t('full.full-analysis-b.magfit.form.all')}
            bind:value={timeEnd}
          />
        </label>
        <label>
          {t('full.full-analysis-b.magfit.form.lat')}<input
            type="number"
            step="any"
            placeholder={t('full.full-analysis-b.magfit.form.fromLog')}
            bind:value={lat}
          />
        </label>
        <label>
          {t('full.full-analysis-b.magfit.form.lon')}<input
            type="number"
            step="any"
            placeholder={t('full.full-analysis-b.magfit.form.fromLog')}
            bind:value={lon}
          />
        </label>
      </div>
      <div class="crow">
        <span class="glabel">{t('full.full-analysis-b.magfit.form.fit')}</span>
        <label class="chk">
          <input type="checkbox" bind:checked={withOffsets} />{t('full.full-analysis-b.magfit.form.offset')}
        </label>
        <label class="chk">
          <input type="checkbox" bind:checked={withScale} />{t('full.full-analysis-b.magfit.form.scale')}
        </label>
        <label class="chk">
          <input type="checkbox" bind:checked={withIron} />{t('full.full-analysis-b.magfit.form.iron')}
        </label>
        <label>
          {t('full.full-analysis-b.magfit.form.motor')}
          <select bind:value={motor}>
            <option value="auto">{t('full.full-analysis-b.magfit.motor.auto')}</option>
            <option value="none">{t('full.full-analysis-b.magfit.motor.none')}</option>
            <option value="current">{t('full.full-analysis-b.magfit.motor.optionCurrent')}</option>
            <option value="throttle">{t('full.full-analysis-b.magfit.motor.throttleOption')}</option>
          </select>
        </label>
        <label>
          {t('full.full-analysis-b.magfit.form.attitude')}
          <select bind:value={attitude}>
            <option value="auto">{t('full.full-analysis-b.magfit.form.auto')}</option>
            <option value="dcm">DCM (AHR2)</option>
            <option value="ekf2">EKF2 (NKQ)</option>
            <option value="ekf3">EKF3 (XKQ)</option>
          </select>
        </label>
        <label>
          {t('full.full-analysis-b.magfit.form.orient')}
          <select bind:value={orientFix}>
            <option value="check">{t('full.full-analysis-b.magfit.orient.check')}</option>
            <option value="fix90">{t('full.full-analysis-b.magfit.orient.fix90')}</option>
            <option value="fix45">{t('full.full-analysis-b.magfit.orient.fix45')}</option>
          </select>
        </label>
      </div>
    </div>

    <div class="runbar">
      <button class="btn primary" onclick={start} disabled={job?.status === 'running'}>
        {job?.status === 'running'
          ? t('full.full-analysis-b.magfit.run.running')
          : job
            ? t('full.full-analysis-b.magfit.run.again')
            : t('full.full-analysis-b.magfit.run.start')}
      </button>
      {#if job?.status === 'running'}
        <button class="btn" onclick={() => cancelAnalysis('magfit')}>
          {t('full.full-analysis-b.magfit.run.cancel')}
        </button>
        <div class="prog"><div class="pfill" style="width:{job.pct}%"></div></div>
        <span class="stage">{job.stage} · {job.pct.toFixed(0)}%</span>
      {:else if job?.status === 'done'}
        <span class="ok">{t('full.full-analysis-b.magfit.run.done', { ms: job.elapsedMs })}</span>
      {/if}
      {#if note}<span class="note">{t(note.key, note.params)}</span>{/if}
    </div>

    {#if job?.status === 'error'}
      <div class="errbox">
        {t('full.full-analysis-b.magfit.failed', { error: job.error })} <span class="code">{job.code}</span>
      </div>
    {/if}
    {#if stale}
      <div class="warnbox">
        {t('full.full-analysis-b.magfit.stale.a')}<b>{data?.log}</b>{t('full.full-analysis-b.magfit.stale.b')}<b>
          {logPath}
        </b>{t('full.full-analysis-b.magfit.stale.c')}
      </div>
    {/if}

    {#if job?.status === 'running' && !data}
      <div class="hint">{t('full.full-analysis-b.magfit.fittingHint')}</div>
    {:else if !data}
      <div class="hint">
        {t('full.full-analysis-b.magfit.intro')}
      </div>
    {:else}
      <div class="results">
        {#if data.warnings?.length}
          <div class="warnbox">
            <b>{t('full.full-analysis-b.magfit.warnPrefix')}</b>{#each data.warnings as w, i (i)}<div>· {w}</div>{/each}
          </div>
        {/if}
        {#if present.length === 0}
          <div class="hint">{t('full.full-analysis-b.magfit.noMagSamples')}</div>
        {:else}
          <div class="summary">
            <span>
              <b>{t('full.full-analysis-b.magfit.summary.window')}</b>
              {fmt(data.time?.start_s, 1)}–{fmt(data.time?.end_s, 1)} s
            </span>
            <span>
              <b>{t('full.full-analysis-b.magfit.summary.location')}</b>
              {fmt(data.location?.lat, 5)}, {fmt(data.location?.lon, 5)} <em>{data.location?.source ?? ''}</em>
            </span>
            <span>
              <b>{t('full.full-analysis-b.magfit.summary.earth')}</b>
              {t('full.full-analysis-b.magfit.summary.earthText', {
                decl: fmt(data.earth_field?.declination_deg, 2),
                incl: fmt(data.earth_field?.inclination_deg, 2),
                intensity: fmt(data.earth_field?.intensity_gauss, 4)
              })}
            </span>
            <span>
              <b>{t('full.full-analysis-b.magfit.summary.attitude')}</b>
              {data.attitude?.label ?? data.attitude?.source ?? '—'}{t('full.full-analysis-b.magfit.summary.samples', {
                n: data.attitude?.sample_count ?? 0
              })}
            </span>
          </div>

          <div class="ctabs" role="tablist" aria-label={t('full.full-analysis-b.magfit.compasses')}>
            {#each present as c (c.index)}
              <button
                type="button"
                class="ctab"
                class:on={(compass?.index ?? -1) === c.index}
                onclick={() => {
                  selectedCompass = c.index;
                  selectedFit = '';
                }}
              >
                {t('full.full-analysis-b.magfit.compassTab', { n: c.index + 1 })}
              </button>
            {/each}
          </div>

          {#if compass}
            <div class="cmeta">
              <span>
                {t('full.full-analysis-b.magfit.cmeta.text', {
                  label: compass.label ?? `Compass ${compass.index + 1}`,
                  n: compass.sample_count ?? 0,
                  pct: fmt((compass.coverage ?? 0) * 100, 1)
                })}
              </span>
              <span>
                {t('full.full-analysis-b.magfit.cmeta.original')} <b>{fmt(compass.original?.mean_error, 2)}</b> mGauss
              </span>
            </div>

            {#if compass.orientation}
              {@const o = compass.orientation}
              <div
                class="orient"
                class:bad={o.checked && o.correct === false}
                class:good={o.checked && o.correct === true}
              >
                {#if o.checked}
                  <div class="oh">
                    <b>
                      {t('full.full-analysis-b.magfit.orient.title', {
                        state: o.correct
                          ? t('full.full-analysis-b.magfit.orient.correct')
                          : t('full.full-analysis-b.magfit.orient.incorrect')
                      })}
                    </b>
                    <span class="dim">
                      {t('full.full-analysis-b.magfit.orient.current', {
                        cur: o.current ?? '—',
                        label: o.current_label ?? o.current_name ?? ''
                      })}
                    </span>
                  </div>
                  <div class="od">
                    {t('full.full-analysis-b.magfit.orient.bestA')}<b>{o.best ?? '—'}</b>{t(
                      'full.full-analysis-b.magfit.orient.bestB',
                      {
                        label: o.best_label ?? o.best_name ?? '',
                        err: fmt(o.best_error, 2)
                      }
                    )}{t('full.full-analysis-b.magfit.orient.second', {
                      second: o.second_best ?? '—',
                      ratio: fmt(o.cost_ratio, 2)
                    })}
                    · {o.confident
                      ? t('full.full-analysis-b.magfit.orient.confident')
                      : t('full.full-analysis-b.magfit.orient.uncertain')}
                    {#if o.fix_applied}
                      · <b>{t('full.full-analysis-b.magfit.orient.fixApplied')}</b>{/if}
                    {#if o.suggested !== null && o.suggested !== undefined}
                      · {t('full.full-analysis-b.magfit.orient.suggestedA')}<b>
                        {o.suggested}{t('full.full-analysis-b.magfit.orient.suggestedB', {
                          label: o.suggested_label ?? ''
                        })}
                      </b>{/if}
                  </div>
                {:else}
                  <div class="od">
                    {t('full.full-analysis-b.magfit.orient.notRun', {
                      reason: o.reason ?? t('full.full-analysis-b.magfit.orient.reasonFallback')
                    })}
                  </div>
                {/if}
              </div>
            {/if}

            <div class="fit-tabs">
              {#each fits as f (fitKey(f))}
                <button
                  type="button"
                  class="ftab"
                  class:on={fit !== null && fitKey(fit) === fitKey(f)}
                  class:invalid={f.valid === false}
                  title={f.reason ?? f.motor_source ?? ''}
                  onclick={() => {
                    selectedFit = fitKey(f);
                    showApply = false;
                    applyOk = false;
                  }}
                >
                  {fitLabel(f)}{#if f.valid === false}
                    {t('full.full-analysis-b.magfit.fit.invalidSuffix')}{/if}
                </button>
              {/each}
            </div>

            {#if fit}
              {#if fit.valid === false}
                <div class="errbox">
                  {t('full.full-analysis-b.magfit.fit.invalidBox', {
                    reason: fit.reason ?? t('full.full-analysis-b.magfit.fit.invalidReason')
                  })}
                </div>
              {:else}
                <div class="cards">
                  <div class="card">
                    <span class="cl">{t('full.full-analysis-b.magfit.card.meanError')}</span><span class="cv">
                      {fmt(fit.mean_error, 2)} <i>mGauss</i>
                    </span>
                  </div>
                  <div class="card">
                    <span class="cl">{t('full.full-analysis-b.magfit.card.maxError')}</span><span class="cv">
                      {fmt(fit.max_error, 2)} <i>mGauss</i>
                    </span>
                  </div>
                  <div class="card">
                    <span class="cl">{t('full.full-analysis-b.magfit.card.residualRms')}</span><span class="cv">
                      {fmt(fit.residual_rms, 2)} <i>mGauss</i>
                    </span>
                  </div>
                  <div class="card">
                    <span class="cl">{t('full.full-analysis-b.magfit.card.points')}</span><span class="cv">
                      {fit.points ?? '—'}
                    </span>
                  </div>
                </div>
                {#if fit.motor_source}<div class="dim small">
                    {t('full.full-analysis-b.magfit.motorSource', { source: fit.motor_source })}
                  </div>{/if}
                <div class="two">
                  <div class="panel">
                    <div class="ph">
                      {t('full.full-analysis-b.magfit.diff.title', { n: Object.keys(fit.values ?? {}).length })}
                    </div>
                    {#if Object.keys(fit.values ?? {}).length === 0}
                      <div class="dim small">{t('full.full-analysis-b.magfit.diff.none')}</div>
                    {:else}
                      <table class="pt">
                        <thead>
                          <tr>
                            <th>{t('full.full-analysis-b.magfit.diff.param')}</th><th>
                              {t('full.full-analysis-b.magfit.diff.current')}
                            </th><th>{t('full.full-analysis-b.magfit.diff.fitted')}</th>
                          </tr>
                        </thead>
                        <tbody>
                          {#each Object.entries(fit.values ?? {}) as [name, value] (name)}
                            {@const cur = compass.current_params?.[name] ?? null}
                            <tr>
                              <td class="pn">{name}</td><td>{fmt(cur, 4)}</td><td class="new">{fmt(value, 4)}</td>
                            </tr>
                          {/each}
                        </tbody>
                      </table>
                    {/if}
                  </div>
                  <div class="panel">
                    <div class="ph">{t('full.full-analysis-b.magfit.paramPreview.title')}</div>
                    <pre class="raw param">{fit.param_text || t('full.full-analysis-b.magfit.paramPreview.empty')}</pre>
                    <div class="acts">
                      <button class="btn" onclick={() => void copyFit()} disabled={!fit.param_text}>
                        {t('full.full-analysis-b.magfit.paramPreview.copy')}
                      </button>
                      <button class="btn" onclick={downloadFit} disabled={!fit.param_text}>
                        {t('full.full-analysis-b.magfit.paramPreview.download')}
                      </button>
                      <button
                        class="btn"
                        onclick={() => {
                          showApply = !showApply;
                          applyOk = false;
                          applyError = null;
                        }}
                        disabled={changedCount === 0 || stale}
                      >
                        {t('full.full-analysis-b.magfit.apply.open')}
                      </button>
                    </div>
                  </div>
                </div>

                {#if showApply}
                  <div class="applybox">
                    <div class="ph">
                      {t('full.full-analysis-b.magfit.apply.confirmTitle', { n: changedCount })}
                    </div>
                    {#if applying}
                      <div class="prog">
                        <div class="pfill" style="width:{(applyDone / Math.max(1, applyTotal)) * 100}%"></div>
                      </div>
                      <div class="dim small">
                        {t('full.full-analysis-b.magfit.apply.writing', { done: applyDone, total: applyTotal })}
                      </div>
                      <button class="btn danger" onclick={() => (stopRequested = true)}>
                        {t('full.full-analysis-b.magfit.apply.stopAfterCurrent')}
                      </button>
                    {:else if applyOk}
                      <div class="ok">
                        {t('full.full-analysis-b.magfit.apply.done', { n: applyOutcome?.written ?? applyDone })}
                      </div>
                    {:else}
                      {#if applyError}<div class="errbox">{t(applyError.key, applyError.params)}</div>{/if}
                      <div class="dim small">
                        {t('full.full-analysis-b.magfit.apply.note')}
                      </div>
                      <div class="acts">
                        <button class="btn primary" onclick={() => void confirmApply()}>
                          {t('full.full-analysis-b.magfit.apply.confirm', { n: changedCount })}
                        </button>
                        <button class="btn" onclick={() => (showApply = false)}>
                          {t('full.full-analysis-b.magfit.apply.cancel')}
                        </button>
                      </div>
                    {/if}
                  </div>
                {/if}
              {/if}

              {#if errorSeries.length > 0 || fieldSeries.length > 0}
                <div class="charts">
                  {#if errorSeries.length > 0}
                    <AnalysisChart
                      title={t('full.full-analysis-b.magfit.charts.errorTitle')}
                      xLabel={t('full.full-analysis-b.magfit.charts.xTime')}
                      yLabel="mGauss"
                      series={errorSeries}
                      height={170}
                    />
                  {/if}
                  {#if fieldSeries.length > 0}
                    <AnalysisChart
                      title={t('full.full-analysis-b.magfit.charts.fieldTitle')}
                      xLabel={t('full.full-analysis-b.magfit.charts.xTime')}
                      yLabel="mGauss"
                      series={fieldSeries}
                      height={170}
                    />
                  {/if}
                </div>
              {/if}
            {/if}
          {/if}

          {#if data.param_text}
            <div class="defaults">
              <span>{t('full.full-analysis-b.magfit.defaults.note')}</span>
              <button class="btn" onclick={downloadDefault}>
                {t('full.full-analysis-b.magfit.defaults.download')}
              </button>
            </div>
          {/if}
        {/if}
      </div>
    {/if}
  {/if}
</div>

<style>
  .mv {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    padding: 8px 10px 16px;
    color: #c9d5e1;
    font-size: 11px;
  }
  .hint {
    padding: 12px 4px;
    color: #8ea4b5;
    line-height: 1.7;
  }
  code {
    color: #9fd0ff;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 0 4px;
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
    width: 76px;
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
    max-width: 160px;
  }
  .glabel {
    color: #5d7486;
    font-size: 10px;
  }
  .runbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding: 7px 2px 3px;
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
  .dim {
    color: #5d7486;
  }
  .small {
    font-size: 10px;
    line-height: 1.6;
  }
  .errbox {
    margin: 5px 0;
    padding: 5px 7px;
    color: #ffb3b3;
    background: #1a0a0a;
    border: 1px solid #4a1212;
    border-radius: 4px;
    line-height: 1.6;
  }
  .errbox .code {
    color: #8ea4b5;
    font-size: 10px;
    margin-left: 4px;
  }
  .warnbox {
    margin: 4px 0;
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
  .summary em {
    color: #5d7486;
    font-style: normal;
    font-size: 10px;
  }
  .ctabs,
  .fit-tabs {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .ctab,
  .ftab {
    font: inherit;
    font-size: 11px;
    color: #9db1c2;
    background: #071018;
    border: 1px solid #1b2a36;
    border-radius: 4px;
    padding: 3px 8px;
    cursor: pointer;
  }
  .ctab:hover,
  .ftab:hover {
    color: #e6eef7;
    border-color: #2f6fa8;
  }
  .ctab.on,
  .ftab.on {
    color: #06090d;
    background: #4aa3ff;
    border-color: #4aa3ff;
  }
  .ftab.invalid {
    color: #a68c66;
  }
  .ftab.invalid.on {
    color: #1a1307;
    background: #d6a04a;
    border-color: #d6a04a;
  }
  .cmeta {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 14px;
    color: #8ea4b5;
  }
  .orient {
    padding: 5px 7px;
    border-radius: 4px;
    background: #0a1219;
    border: 1px solid #1b2a36;
    line-height: 1.65;
  }
  .orient.good {
    border-color: #12512f;
    background: #06180f;
  }
  .orient.bad {
    border-color: #4a1212;
    background: #1a0a0a;
  }
  .orient .oh {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 10px;
  }
  .orient .od {
    color: #9db1c2;
    font-size: 11px;
  }
  .cards {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
  }
  .card {
    flex: 1 1 120px;
    min-width: 110px;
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
  .two {
    display: grid;
    grid-template-columns: minmax(0, 1.05fr) minmax(0, 1fr);
    gap: 6px;
  }
  @media (max-width: 560px) {
    .two {
      grid-template-columns: 1fr;
    }
  }
  .panel {
    min-width: 0;
    padding: 5px 7px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
  }
  .ph {
    color: #8ea4b5;
    font-size: 10px;
    margin-bottom: 3px;
  }
  .pt {
    width: 100%;
    border-collapse: collapse;
    font-size: 10.5px;
  }
  .pt th {
    text-align: left;
    color: #5d7486;
    font-weight: 400;
    padding: 1px 4px 2px 0;
    border-bottom: 1px solid #14222d;
  }
  .pt td {
    padding: 1.5px 4px 1.5px 0;
    border-bottom: 1px solid #0f1c27;
    color: #9db1c2;
  }
  .pt .pn {
    color: #b8c7d6;
    font-family: ui-monospace, Consolas, monospace;
  }
  .pt .new {
    color: #35d07f;
    font-weight: 600;
  }
  .raw {
    margin: 0;
    color: #b8c7d6;
    font-size: 10.5px;
    line-height: 1.55;
    white-space: pre-wrap;
    word-break: break-word;
    font-family: ui-monospace, Consolas, monospace;
  }
  .raw.param {
    max-height: 110px;
    overflow: auto;
  }
  .acts {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-top: 5px;
  }
  .applybox {
    padding: 6px 8px;
    border: 1px solid #5c451b;
    background: #12100a;
    border-radius: 4px;
    line-height: 1.65;
  }
  .charts {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(280px, 1fr));
    gap: 8px;
  }
  .defaults {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    padding-top: 4px;
    border-top: 1px solid #14222d;
    color: #8ea4b5;
    font-size: 10.5px;
  }
</style>
