<script module lang="ts">
  type Reference = { prefix: string; hz: number; coeff: number[] };
  const pinned = $state<{ file: string; model?: Reference }>({ file: '' });
</script>

<script lang="ts">
  import { logState } from '../logFeed';
  import { pidReview } from '../pidReview.svelte';
  import { outerParams } from '../pid';
  import AnalysisChart from './analysis/AnalysisChart.svelte';
  import { onDestroy } from 'svelte';
  import { runAuxAnalysis, cancelAuxAnalysis } from '../analysisFeed.svelte.ts';
  import {
    analysisWindowState,
    setAnalysisWindow,
    setAnalysisWindowEnabled,
    clearAnalysisWindow
  } from '../analysisWindow.svelte.ts';
  import { t, currentLocale } from '../../lib/i18n/lang.svelte';
  import { translate, type MessageKey, type MessageParams, type UiLocale } from '../../lib/i18n/translate';

  type UiNote = { key: MessageKey; params?: MessageParams };
  type Note = string | UiNote;
  function noteText(n: Note | null | undefined): string {
    if (n == null || n === '') return '';
    return typeof n === 'string' ? n : translate(currentLocale(), n.key, n.params);
  }

  type TrialDetail = {
    start: number;
    count: number;
    duration: number;
    ratePeak: number;
    peakMs: number;
    anglePeak: number;
    trace: [number, number, number][];
    responsePeak?: number;
    targetPct?: number;
  };
  type Row = {
    axis: 'roll' | 'pitch' | 'yaw' | 'north' | 'east' | 'down';
    scan?: {
      count: number;
      eligible?: number;
      excluded?: boolean;
      limited: boolean;
      windows: { start: number; end: number; r2: number; candidate: number[] }[];
    };
    sampling?: (number | null)[];
    original?: { name: string; value: number | null }[];
    gain?: {
      window?: number[];
      items: { name: string; before: number | null; value: number | null }[];
      step?: number;
      reason?: string;
      improvement?: number;
      r2?: number;
      method?: 'empirical' | 'model';
      search?: { min_pct: number; max_pct: number; step_pct: number; resolved_step_pct?: number };
    };
    peak?: number;
    source?: string;
    trace?: [number, number | null, number | null][];
    samples: number;
    paired: number;
    targets: number;
    bias?: number;
    rmse?: number;
    slope?: number;
    r2?: number;
    note: string;
    sigma?: number;
    floor?: number;
    native?: {
      complete?: number;
      stopped?: number;
      P?: number;
      I?: number;
      D?: number;
      angle?: number;
      angleName?: string;
      angleOriginal?: number;
    };
    atun?: {
      time: number;
      values: (number | null)[];
      detail?: TrialDetail | null;
      stage?: string | null;
      kind?: string | null;
    }[];
    atde?: { total: number; unmatched: number; samples: number } | null;
    dynamics?: {
      bursts?: number;
      active_s?: number;
      jump?: number;
      trace?: number[][];
      model?: {
        reference?: Reference;
        cross_r2?: number;
        cross_reason?: string;
        filter?: string;
        training?: number;
        validation?: number;
        reason?: string;
        prefix?: string;
        gain?: number;
        tau_ms?: number;
        delay_ms?: number;
        r2?: number;
        t?: number[];
        actual?: number[];
        predicted?: number[];
        arx?: {
          baseline?: { na: number; nb: number; delay: number; delay_ms: number; r2: number };
          selected?: {
            na: number;
            nb: number;
            delay: number;
            delay_ms: number;
            bic: number;
            train_r2?: number | null;
            r2?: number | null;
            coeff?: number[];
          };
          models?: {
            na: number;
            nb: number;
            delay: number;
            delay_ms: number;
            bic: number;
            train_r2?: number | null;
            r2?: number | null;
            coeff?: number[];
          }[];
          note?: string;
          folds?: {
            k: number;
            valid: number;
            baseline_median?: number | null;
            arx_median?: number | null;
            improved: number;
            fold_passed: boolean;
            cross_log_required?: boolean;
            folds: {
              fold: number;
              start_s: number;
              end_s: number;
              baseline_r2?: number | null;
              arx_r2?: number | null;
              na?: number | null;
              nb?: number | null;
              error?: string;
            }[];
          };
          optimization?: {
            reason?: string;
            na?: number;
            nb?: number;
            delay?: number;
            pid?: number[];
            ff?: number;
            k?: number;
            step?: number;
            candidate?: number[];
            base?: number;
            score?: number;
            t?: number[];
            current?: number[];
            response?: number[];
          };
        };
        simulation?: {
          reason?: string;
          pid?: number[];
          ff?: number;
          k?: number;
          step?: number;
          candidate?: number[];
          base?: number;
          score?: number;
          t?: number[];
          current?: number[];
          response?: number[];
        };
      };
      start?: number;
      end?: number;
      hz?: number;
      reason?: string;
      lag_ms?: number;
      correlation?: number;
      step?: { time: number; rise_ms: number; overshoot: number };
      bins?: [number, number | null, number, number][];
      segments?: number;
      phase_margin?: number;
      gain_margin?: number;
      cross?: number;
    };
  };
  const AXIS_KEYS: Record<Row['axis'], MessageKey> = {
    roll: 'full.full-big-a.rate.axis.roll',
    pitch: 'full.full-big-a.rate.axis.pitch',
    yaw: 'full.full-big-a.rate.axis.yaw',
    north: 'full.full-big-a.rate.axis.north',
    east: 'full.full-big-a.rate.axis.east',
    down: 'full.full-big-a.rate.axis.down'
  };
  const axisName = (a: Row['axis']): string => t(AXIS_KEYS[a]);
  const fmt = (n?: number) => (n != null && Number.isFinite(n) ? n.toFixed(3) : '—');
  const STAGE_KEYS: Record<string, MessageKey> = {
    RATE_D_UP: 'full.full-big-a.rate.stage.rateDUp',
    RATE_D_DOWN: 'full.full-big-a.rate.stage.rateDDown',
    RATE_P_UP: 'full.full-big-a.rate.stage.ratePUp',
    RATE_FF_UP: 'full.full-big-a.rate.stage.rateFFUp',
    ANGLE_P_DOWN: 'full.full-big-a.rate.stage.anglePDown',
    ANGLE_P_UP: 'full.full-big-a.rate.stage.anglePUp',
    MAX_GAINS: 'full.full-big-a.rate.stage.maxGains',
    TUNE_CHECK: 'full.full-big-a.rate.stage.tuneCheck',
    TUNE_COMPLETE: 'full.full-big-a.rate.stage.tuneComplete'
  };
  const stageText = (s?: string | null, locale: UiLocale = 'zh-CN'): string => {
    if (!s) return '—';
    const key = STAGE_KEYS[s];
    return key ? translate(locale, key) : s;
  };
  type StageSummary = {
    step: number;
    label: string;
    count: number;
    matched: number;
    pct?: string;
    pctRange?: string;
    peakMs?: string;
    rp: string;
    rd: string;
    sp: string;
  };
  function summarizeStages(list: NonNullable<Row['atun']>): StageSummary[] {
    type Acc = {
      step: number;
      label: string;
      count: number;
      matched: number;
      pctSum: number;
      pctN: number;
      pctMin: number;
      pctMax: number;
      peakSum: number;
      peakN: number;
      first: (number | null)[];
      last: (number | null)[];
    };
    const acc: Acc[] = [];
    for (const record of list) {
      const step = record.values[0];
      if (step == null) continue;
      let s = acc.find((x) => x.step === step);
      if (!s) {
        s = {
          step,
          label: stageText(record.stage, currentLocale()),
          count: 0,
          matched: 0,
          pctSum: 0,
          pctN: 0,
          pctMin: Infinity,
          pctMax: -Infinity,
          peakSum: 0,
          peakN: 0,
          first: [null, null, null],
          last: [null, null, null]
        };
        acc.push(s);
      }
      s.count += 1;
      s.last = record.values.slice(4, 7);
      if (s.count === 1) s.first = record.values.slice(4, 7);
      if (!record.detail) continue;
      s.matched += 1;
      if (record.detail.targetPct != null) {
        s.pctSum += record.detail.targetPct;
        s.pctN += 1;
        s.pctMin = Math.min(s.pctMin, record.detail.targetPct);
        s.pctMax = Math.max(s.pctMax, record.detail.targetPct);
      }
      if (record.detail.peakMs != null) {
        s.peakSum += record.detail.peakMs;
        s.peakN += 1;
      }
    }
    const num = (v: number | null) => (v == null ? '—' : Number(v.toPrecision(4)).toString());
    return acc.map((s) => ({
      step: s.step,
      label: s.label,
      count: s.count,
      matched: s.matched,
      pct: s.pctN ? (s.pctSum / s.pctN).toFixed(1) + '%' : undefined,
      pctRange: s.pctN ? s.pctMin.toFixed(1) + '–' + s.pctMax.toFixed(1) + '%' : undefined,
      peakMs: s.peakN ? (s.peakSum / s.peakN).toFixed(0) : undefined,
      rp: num(s.first[0]) + ' → ' + num(s.last[0]),
      rd: num(s.first[1]) + ' → ' + num(s.last[1]),
      sp: num(s.first[2]) + ' → ' + num(s.last[2])
    }));
  }
  let rows = $state.raw<Row[]>([]);
  let selected = $state(0);
  const LAYER_KEYS = {
    rate: 'full.full-big-a.rate.layer.rate',
    angle: 'full.full-big-a.rate.layer.angle',
    velocity: 'full.full-big-a.rate.layer.velocity',
    position: 'full.full-big-a.rate.layer.position'
  } as const;
  type Layer = keyof typeof LAYER_KEYS;
  const layerLabel = (layer: Layer): string => t(LAYER_KEYS[layer]);
  let active = $state<Layer>('rate');
  let px = $state(false);
  let notice = $state<Note>('');
  const unit = $derived({ rate: '°/s', angle: '°', velocity: 'm/s', position: 'm' }[active]);
  const rowNow = $derived(rows[selected]);
  const outerTrace = $derived(rowNow?.trace ?? []);
  const gain = $derived(rowNow?.gain);
  const keys = $derived(
    gain?.items.map((v) => v.name) ?? (rowNow && active !== 'rate' ? outerParams(active, rowNow.axis, px) : [])
  );
  const gainText = (v: number | null) => (v == null ? t('full.full-big-a.rate.notRecorded') : Number(v.toPrecision(6)));
  let revision = -1;
  let file = '';
  function currentLog() {
    if (
      logState.loading ||
      file !== logState.path ||
      file !== analysisWindowState.logKey ||
      revision !== logState.openedRevision ||
      measured !== windowKey
    ) {
      error = { key: 'full.full-big-a.rate.err.logChanged' };
      rows = [];
      return false;
    }
    return true;
  }
  function sendOuter() {
    if (!currentLog()) return;
    if (!gain?.step) return;
    if (pidReview.pending) {
      notice = { key: 'full.full-big-a.rate.notice.pidPending' };
      return;
    }
    const items = gain.items.flatMap(({ name, before, value }) =>
      before == null || value == null ? [] : [{ name, before, value }]
    );
    if (!items.length || items.length !== gain.items.length) return;
    const axis = active !== 'angle' && selected !== 2 ? t('full.full-big-a.rate.axis.neShared') : axisName(rowNow.axis);
    pidReview.pending = {
      source: [analysisWindowState.logKey, scope, layerLabel(active), axis].join(' · '),
      layer: active === 'angle' ? 'angle' : 'pos',
      items
    };
    notice = { key: 'full.full-big-a.rate.notice.sentCheckOriginal' };
  }
  const d = $derived(rows[selected]?.dynamics);
  const model = $derived(d?.model);
  const sim = $derived(model?.simulation);
  const bins = $derived(d?.bins ?? []);
  const frequency = $derived(bins.map((b) => b[0]));
  const plots = $derived([
    { label: t('full.full-big-a.rate.plot.closedLoopMag'), unit: 'dB', color: '#62dbb6' },
    { label: t('full.full-big-a.rate.plot.closedLoopPhase'), unit: '°', color: '#78baff' },
    { label: t('full.full-big-a.rate.plot.coherence'), unit: '0–1', color: '#ffbf65' }
  ]);
  let req = $state('');
  let error = $state<Note>('');
  const range = $derived(analysisWindowState.enabled ? analysisWindowState.range : null);
  const scope = $derived(
    range ? range.startS.toFixed(2) + '–' + range.endS.toFixed(2) + ' s' : t('full.full-big-a.rate.scope.whole')
  );
  const windowKey = $derived(JSON.stringify(range));
  const trace = $derived(d?.trace ?? []);
  const native = $derived(rowNow?.native);
  const atun = $derived(rows[selected]?.atun ?? []);
  const stages = $derived(summarizeStages(atun));
  let trial = $state<number | null>(null);
  const picked = $derived(trial != null ? (atun[trial]?.detail ?? null) : null);
  const atde = $derived(rowNow?.atde);
  let checkedFile = $state('');
  let measured = $state('');

  function sendCandidate() {
    if (!currentLog()) return;
    if (!sim?.candidate || !sim.pid || !model?.prefix || sim.ff == null || sim.k == null) return;
    if (pidReview.pending) {
      notice = { key: 'full.full-big-a.rate.notice.pidPending' };
      return;
    }
    const prefix = model.prefix;
    const items = sim.pid.map((before, i) => ({ name: prefix + '_' + 'PID'[i], before, value: sim!.candidate![i] }));
    items.push({ name: prefix + '_FF', before: sim.ff, value: sim.ff });
    if (prefix.startsWith('MC_')) items.push({ name: prefix + '_K', before: sim.k, value: sim.k });
    pidReview.pending = {
      source: analysisWindowState.logKey + ' · ' + scope + ' · ' + axisName(rowNow.axis),
      items
    };
    notice = { key: 'full.full-big-a.rate.notice.sentOpenPanel' };
  }

  function sendArxCandidate() {
    const o = model?.arx?.optimization;
    if (!currentLog()) return;
    if (!o?.candidate || !o.pid || !model?.prefix || o.ff == null || o.k == null) return;
    if (pidReview.pending) {
      notice = { key: 'full.full-big-a.rate.notice.pidPending' };
      return;
    }
    const prefix = model.prefix;
    const items = o.pid.map((before, i) => ({ name: prefix + '_' + 'PID'[i], before, value: o.candidate![i] }));
    items.push({ name: prefix + '_FF', before: o.ff, value: o.ff });
    if (prefix.startsWith('MC_')) items.push({ name: prefix + '_K', before: o.k, value: o.k });
    pidReview.pending = {
      source:
        analysisWindowState.logKey +
        ' · ' +
        scope +
        ' · ' +
        axisName(rowNow.axis) +
        t('full.full-big-a.rate.source.arxSuffix'),
      items
    };
    notice = { key: 'full.full-big-a.rate.notice.sentOpenPanel' };
  }

  async function run(layer: Layer) {
    active = layer;
    notice = '';
    selected = 0;
    rows = [];
    trial = null;
    error = '';
    measured = windowKey;
    revision = logState.openedRevision;
    file = logState.path;
    if (!currentLog()) return;
    const useRef = pinned.model && pinned.file !== analysisWindowState.logKey;
    checkedFile = useRef ? pinned.file : '';
    const job = runAuxAnalysis('rate_tracking', {
      layer,
      scan: layer === 'rate' && !range,
      ...(range ? { time_start_s: range.startS, time_end_s: range.endS } : {}),
      ...(useRef ? { reference: pinned.model } : {})
    });
    req = job.reqId;
    try {
      const result = (await job.promise) as unknown as { rows: Row[]; layer?: string; px4?: boolean };
      if (layer !== 'rate' && result.layer !== layer) {
        error = { key: 'full.full-big-a.rate.err.outerUnsupported' };
        return;
      }
      if (!currentLog()) return;
      if (layer !== 'rate' && result.px4 !== (logState.kind === 'ulog')) {
        error = { key: 'full.full-big-a.rate.err.firmwareMismatch' };
        return;
      }
      px = !!result.px4;
      rows = result.rows;
      const hit = rows.findIndex((r) => r.scan?.windows.length);
      selected =
        hit >= 0
          ? hit
          : rows.reduce((best, row, i) => ((row.atun?.length ?? 0) > (rows[best].atun?.length ?? 0) ? i : best), 0);
    } catch (e) {
      error = e instanceof Error ? e.message : { key: 'full.full-big-a.rate.err.analysisFailed' };
    } finally {
      req = '';
    }
  }
  onDestroy(() => {
    if (req) cancelAuxAnalysis(req);
  });
</script>

<div class="rate">
  <div class="axes">
    {#each Object.keys(LAYER_KEYS) as key (key)}
      <button onclick={() => run(key as Layer)} disabled={!!req} aria-pressed={active === key}>
        {req && active === key ? t('full.full-big-a.rate.analyzing') : layerLabel(key as Layer)}
      </button>
    {/each}
    {#if notice}<span role="status">{noteText(notice)}</span>{/if}
  </div>
  <span>{scope}</span>
  {#if active === 'rate' && range}<button
      disabled={!!req}
      onclick={() => {
        clearAnalysisWindow();
        void run('rate');
      }}
    >
      {t('full.full-big-a.rate.backWholeLog')}
    </button>{/if}
  {#if pinned.model && active === 'rate'}
    <div>
      {t('full.full-big-a.rate.referenceModel')} · {pinned.model.prefix} · {pinned.file}
      <button
        onclick={() => {
          pinned.model = undefined;
          pinned.file = '';
        }}
      >
        {t('full.full-big-a.rate.clearReference')}
      </button>
      {pinned.file === analysisWindowState.logKey
        ? t('full.full-big-a.rate.referenceSameLog')
        : t('full.full-big-a.rate.referenceCheck')}
    </div>
  {/if}
  {#if error}<span role="alert">{noteText(error)}</span>{/if}
  {#if rows.length}
    {#if measured !== windowKey}
      <span>{t('full.full-big-a.rate.rangeChanged')}</span>
    {:else}
      <div class="scroll">
        <table>
          <thead>
            <tr>
              <th>{t('full.full-big-a.rate.th.axis')}</th><th>{t('full.full-big-a.rate.th.targets')}</th><th>
                {t('full.full-big-a.rate.th.pairedFeedback')}
              </th>
              <th>{t('full.full-big-a.rate.th.rmse', { unit })}</th><th>
                {t('full.full-big-a.rate.th.meanBias', { unit })}
              </th><th>
                {t('full.full-big-a.rate.th.slope')}
              </th><th> R² </th><th>{t('full.full-big-a.rate.th.dataQuality')}</th>
            </tr>
          </thead>
          <tbody>
            {#each rows as row (row.axis)}
              <tr>
                <th>{axisName(row.axis)}</th><td>{row.targets}</td><td>{row.paired} / {row.samples}</td><td>
                  {fmt(row.rmse)}
                </td><td>{fmt(row.bias)}</td><td>{fmt(row.slope)}</td><td>{fmt(row.r2)}</td><td>{row.note}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      <div class="axes">
        {#each rows as row, i (row.axis)}
          <button
            aria-pressed={selected === i}
            onclick={() => {
              selected = i;
              trial = null;
            }}
          >
            {axisName(row.axis)}{row.atun?.length ? ' · ' + row.atun.length : ''}
          </button>
        {/each}
        {#if active === 'rate'}<span>
            {d?.bursts ? t('full.full-big-a.rate.dyn.bursts') : t('full.full-big-a.rate.dyn.auto')}
          </span>{/if}
      </div>
      {#if native?.complete != null || atun.length}
        <div class="native">
          <strong>
            {t('full.full-big-a.rate.native.titlePrefix')} · {axisName(rowNow.axis)} · {native?.complete != null
              ? t('full.full-big-a.rate.native.completeAt', { s: fmt(native.complete) })
              : t('full.full-big-a.rate.native.noComplete')}
          </strong>
          {#if native?.stopped != null}
            · {t('full.full-big-a.rate.native.stoppedAt', { s: fmt(native.stopped) })}{/if}
          {#if native?.complete != null}
            <div class="scroll">
              <table class="gain">
                <thead>
                  <tr>
                    <th>{t('full.full-big-a.rate.th.rawParam')}</th><th>{t('full.full-big-a.rate.th.logValue')}</th><th>
                      {t('full.full-big-a.rate.th.fcFinal')}
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {#if active === 'rate'}
                    {#each rowNow.original ?? [] as item, i (item.name)}
                      <tr>
                        <th>{item.name}</th><td>{gainText(item.value)}</td><td>
                          {[native.P, native.I, native.D][i] ?? t('full.full-big-a.rate.notReported')}
                        </td>
                      </tr>
                    {/each}
                  {/if}
                  <tr>
                    <th>{native.angleName ?? gain?.items[0]?.name}</th><td>
                      {gainText((active === 'rate' ? native.angleOriginal : gain?.items[0]?.before) ?? null)}
                    </td><td>{native.angle ?? t('full.full-big-a.rate.notReported')}</td>
                  </tr>
                </tbody>
              </table>
            </div>
            <div>{t('full.full-big-a.rate.native.note')}</div>
          {/if}
          {#if atun.length}<div>
              {t('full.full-big-a.rate.tune.records', {
                count: atun.length,
                from: fmt(atun[0].time),
                to: fmt(atun[atun.length - 1].time)
              })}
            </div>{/if}
        </div>
      {/if}
      {#if rowNow.sigma != null}
        <div>
          {t('full.full-big-a.rate.sigma.summary', {
            sigma: fmt(rowNow.sigma),
            unit,
            floor: rowNow.floor ?? '—',
            pct: ((100 * rowNow.paired) / rowNow.samples).toFixed(1)
          })}
        </div>
      {/if}
      {#if active === 'rate' && rowNow.sampling}
        <div>
          {t('full.full-big-a.rate.sampling.title')} · {#each rowNow.sampling as hz, i (i)}{[
              t('full.full-big-a.rate.sampling.target'),
              t('full.full-big-a.rate.sampling.feedback'),
              t('full.full-big-a.rate.sampling.control')
            ][i]}
            {hz == null ? t('full.full-big-a.rate.missing') : hz.toFixed(1) + ' Hz'}{i < 2 ? ' / ' : ''}{/each}
        </div>
        {#if rowNow.scan}
          <div>
            {t('full.full-big-a.rate.scan.summary', {
              checked: rowNow.scan.count,
              eligible: rowNow.scan.eligible ?? 0,
              candidates: rowNow.scan.windows.length
            })}{rowNow.scan.limited ? t('full.full-big-a.rate.scan.limitedSuffix') : ''}
          </div>
          {#if rowNow.scan.excluded}
            <div>
              {t('full.full-big-a.rate.scan.excluded')}
            </div>
            {#if (rowNow.scan.eligible ?? 0) === 0}
              <div>{t('full.full-big-a.rate.scan.noEligible')}</div>
            {/if}
          {/if}
          {#if rowNow.scan.windows.length}
            <div>{t('full.full-big-a.rate.scan.localHint')}</div>
            {#each rowNow.scan.windows as w (w.start)}
              <button
                onclick={async () => {
                  const index = selected;
                  setAnalysisWindowEnabled(true);
                  setAnalysisWindow(w.start, w.end);
                  await run('rate');
                  if (rows[index]) selected = index;
                }}
              >
                {fmt(w.start)}–{fmt(w.end)} s · R² {fmt(w.r2)} · P/I/D {w.candidate.map(gainText).join(' / ')}
              </button>
            {/each}
          {/if}
        {/if}
        {#if !sim?.pid && rowNow.original}
          {#if native?.complete == null}
            <div class="scroll">
              <table class="gain">
                <thead>
                  <tr>
                    <th>{t('full.full-big-a.rate.th.rawParam')}</th><th>{t('full.full-big-a.rate.th.logValue')}</th><th>
                      {t('full.full-big-a.rate.th.recommended')}
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {#each rowNow.original as item (item.name)}
                    <tr><th>{item.name}</th><td>{gainText(item.value)}</td><td>—</td></tr>
                  {/each}
                </tbody>
              </table>
            </div>
          {/if}
          <div>
            {t('full.full-big-a.rate.noModelRecommendation')} · {sim?.reason ??
              model?.reason ??
              d?.reason ??
              rowNow.note}
          </div>
        {/if}
      {/if}
      {#if active !== 'rate'}
        <div>
          {t('full.full-big-a.rate.outer.maxAbsError', { source: rowNow.source ?? '—', value: fmt(rowNow.peak), unit })}
        </div>
        <div>
          {active === 'angle'
            ? selected === 2
              ? t('full.full-big-a.rate.outer.yawHint')
              : t('full.full-big-a.rate.outer.angleHint')
            : selected === 2
              ? t('full.full-big-a.rate.outer.downHint')
              : t('full.full-big-a.rate.outer.neHint')}{#if !gain}
            · {keys.join(' / ')}{/if}
        </div>
        {#if gain}
          {#if native?.complete == null}
            <div class="scroll">
              <table class="gain">
                <thead>
                  <tr>
                    <th>{t('full.full-big-a.rate.th.rawParam')}</th><th>{t('full.full-big-a.rate.th.logValue')}</th><th>
                      {t('full.full-big-a.rate.th.recommended')}
                    </th><th>{t('full.full-big-a.rate.th.change')}</th>
                  </tr>
                </thead>
                <tbody>
                  {#each gain.items as item, i (item.name)}
                    <tr>
                      <th>{item.name}</th><td>{gainText(item.before)}</td>
                      <td>
                        {#if i === 0 && gain.step}<strong>
                            {gainText(item.value)}
                          </strong>{:else if i > 0 && item.before != null}{t(
                            'full.full-big-a.rate.keepOriginal'
                          )}{:else}—{/if}
                      </td>
                      <td>
                        {i === 0 && gain.step
                          ? (gain.step > 0 ? '+' : '') + Number(gain.step.toPrecision(6)) + '%'
                          : '—'}
                      </td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
          {/if}
          {#if gain.window}<div>
              {t('full.full-big-a.rate.gain.window', { from: fmt(gain.window[0]), to: fmt(gain.window[1]) })}
            </div>{/if}
          {#if gain.reason}<div>{t('full.full-big-a.rate.noModelRecommendation')} · {gain.reason}</div>{/if}
          {#if gain.r2 != null}<div>
              {t('full.full-big-a.rate.gain.holdoutR2', { r2: fmt(gain.r2) })}{#if gain.improvement != null}
                · {t('full.full-big-a.rate.gain.rmseReduce', { pct: (100 * gain.improvement).toFixed(1) })}{/if}
            </div>{/if}
          {#if gain.step}
            {#if gain.method === 'model'}
              <div>
                {t('full.full-big-a.rate.gain.modelSearch', {
                  step:
                    gain.search?.resolved_step_pct != null
                      ? Number(gain.search.resolved_step_pct.toPrecision(2)) + '%'
                      : '—'
                })}
              </div>
            {:else}
              <div>{t('full.full-big-a.rate.gain.empirical')}</div>
            {/if}
            <button onclick={sendOuter}>{t('full.full-big-a.rate.sendToPid')}</button>
          {/if}
        {/if}
        <button
          onclick={() => {
            pidReview.focus = { layer: active === 'angle' ? 'angle' : 'pos', names: keys, px4: px };
            notice = { key: 'full.full-big-a.rate.notice.marked' };
          }}
        >
          {t('full.full-big-a.rate.markInPid')}
        </button>
        {#if outerTrace.length}
          <AnalysisChart
            title={axisName(rowNow.axis) + ' · ' + layerLabel(active)}
            xLabel="s"
            yLabel={unit}
            height={190}
            series={[
              {
                name: t('full.full-big-a.rate.chart.target'),
                color: '#ffc354',
                x: outerTrace.map((v) => v[0]),
                y: outerTrace.map((v) => v[1])
              },
              {
                name: t('full.full-big-a.rate.chart.measured'),
                color: '#58baff',
                x: outerTrace.map((v) => v[0]),
                y: outerTrace.map((v) => v[2])
              }
            ]}
          />
          <AnalysisChart
            title={t('full.full-big-a.rate.chart.trackingErrorTitle')}
            xLabel="s"
            yLabel={unit}
            height={145}
            series={[
              {
                name: t('full.full-big-a.rate.chart.error'),
                color: '#ed8880',
                x: outerTrace.map((v) => v[0]),
                y: outerTrace.map((v) => (v[1] == null || v[2] == null ? null : v[2] - v[1]))
              }
            ]}
          />
        {/if}
      {/if}
      {#if atun.length || (atde?.total ?? 0) > 0}
        <details>
          <summary>
            {t('full.full-big-a.rate.atun.summary', {
              axis: axisName(rows[selected].axis),
              count: atun.length
            })}{#if atde && atde.total > 0}
              · {t('full.full-big-a.rate.atun.summaryUnmatched', { n: atde.unmatched })}{/if}
          </summary>
          {t('full.full-big-a.rate.atun.rawHint')}
          {#if atde && atde.total > 0}
            <div>
              {t('full.full-big-a.rate.atde.before', {
                total: atde.total,
                matched: atde.total - atde.unmatched
              })}
              <strong>{atde.unmatched}</strong>{t('full.full-big-a.rate.atde.after', { samples: atde.samples })}
            </div>
          {/if}
          {#if stages.length}
            <div>
              {t('full.full-big-a.rate.stages.hint')}
            </div>
            <div class="scroll">
              <table class="gain">
                <thead>
                  <tr>
                    <th>{t('full.full-big-a.rate.th.stage')}</th><th>{t('full.full-big-a.rate.th.count')}</th><th>
                      {t('full.full-big-a.rate.th.matchedWaveforms')}
                    </th><th>{t('full.full-big-a.rate.th.peakTargetMean')}</th><th>
                      {t('full.full-big-a.rate.th.range')}
                    </th><th>{t('full.full-big-a.rate.th.meanPeakMs')}</th>
                    <th>{t('full.full-big-a.rate.th.rpFirstLast')}</th><th>
                      {t('full.full-big-a.rate.th.rdFirstLast')}
                    </th><th>{t('full.full-big-a.rate.th.spFirstLast')}</th>
                  </tr>
                </thead>
                <tbody>
                  {#each stages as s (s.step)}
                    <tr>
                      <th title={s.label}>{s.label}</th>
                      <td>{s.count}</td><td>{s.matched}</td>
                      <td>{s.pct ?? '—'}</td><td>{s.pctRange ?? '—'}</td><td>{s.peakMs ?? '—'}</td>
                      <td>{s.rp}</td><td>{s.rd}</td><td>{s.sp}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
          {/if}
          {#if atun.length}
            <div class="scroll trials">
              <table>
                <thead>
                  <tr>
                    <th>{t('full.full-big-a.rate.th.timeS')}</th><th>{t('full.full-big-a.rate.th.stage')}</th><th>
                      {t('full.full-big-a.rate.th.ratePeak')}
                    </th><th>{t('full.full-big-a.rate.th.peakMs')}</th><th>
                      {t('full.full-big-a.rate.th.anglePeak')}
                    </th><th>
                      {t('full.full-big-a.rate.th.peakTarget')}
                    </th><th>{t('full.full-big-a.rate.th.points')}</th><th>{t('full.full-big-a.rate.th.waveform')}</th>
                    {#each ['TuneStep', 'Targ', 'Min', 'Max', 'RP', 'RD', 'SP'] as label (label)}<th>
                        {label}
                      </th>{/each}
                  </tr>
                </thead>
                <tbody>
                  {#each atun as record, i (i)}
                    <tr>
                      <td>{fmt(record.time)}</td>
                      <td title={record.stage ?? ''}>{stageText(record.stage, currentLocale())}</td>
                      <td>{record.detail ? fmt(record.detail.ratePeak) : '—'}</td>
                      <td>{record.detail ? record.detail.peakMs.toFixed(1) : '—'}</td>
                      <td>{record.detail ? fmt(record.detail.anglePeak) : '—'}</td>
                      <td>{record.detail?.targetPct != null ? record.detail.targetPct.toFixed(1) + '%' : '—'}</td>
                      <td>{record.detail ? record.detail.count : '—'}</td>
                      <td>
                        {#if record.detail}
                          <button aria-pressed={trial === i} onclick={() => (trial = trial === i ? null : i)}>
                            {trial === i ? t('full.full-big-a.rate.collapse') : t('full.full-big-a.rate.view')}
                          </button>
                        {:else}
                          {t('full.full-big-a.rate.unmatched')}
                        {/if}
                      </td>
                      {#each record.values as value, j (j)}<td>
                          {value == null ? '—' : Number(value.toPrecision(5))}
                        </td>{/each}
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
            {#if picked}
              <div>
                {t('full.full-big-a.rate.trial.detail', {
                  index: (trial ?? 0) + 1,
                  start: fmt(picked.start),
                  duration: picked.duration.toFixed(1),
                  count: picked.count,
                  ratePeak: fmt(picked.ratePeak),
                  peakMs: picked.peakMs.toFixed(1),
                  anglePeak: fmt(picked.anglePeak)
                })}
              </div>
              <AnalysisChart
                title={t('full.full-big-a.rate.chart.trialRateTitle')}
                xLabel="ms"
                yLabel="°/s"
                height={170}
                series={[
                  {
                    name: 'Rate',
                    color: '#58baff',
                    x: picked.trace.map((v) => v[0]),
                    y: picked.trace.map((v) => v[2])
                  }
                ]}
              />
              <AnalysisChart
                title={t('full.full-big-a.rate.chart.trialAngleTitle')}
                xLabel="ms"
                yLabel="°"
                height={130}
                series={[
                  {
                    name: 'Angle',
                    color: '#ffc354',
                    x: picked.trace.map((v) => v[0]),
                    y: picked.trace.map((v) => v[1])
                  }
                ]}
              />
            {/if}
          {/if}
        </details>
      {/if}
      {#if d?.bursts}
        <div>
          {t('full.full-big-a.rate.bursts.summary', {
            bursts: d.bursts,
            active: fmt(d.active_s),
            hz: fmt(d.hz),
            jump: fmt(d.jump)
          })}
        </div>
        <AnalysisChart
          title={t('full.full-big-a.rate.chart.firstPulseTitle')}
          xLabel="s"
          yLabel="°/s"
          height={175}
          series={[
            {
              name: t('full.full-big-a.rate.chart.target'),
              color: '#ffc354',
              x: trace.map((v) => v[0]),
              y: trace.map((v) => v[1])
            },
            {
              name: t('full.full-big-a.rate.chart.measured'),
              color: '#58baff',
              x: trace.map((v) => v[0]),
              y: trace.map((v) => v[2])
            }
          ]}
        />
      {/if}
      {#if d?.start != null}
        <div>
          {t('full.full-big-a.rate.d.interval', {
            start: fmt(d.start),
            end: fmt(d.end),
            hz: fmt(d.hz),
            interval: fmt(1000 / (d.hz ?? 1))
          })}
          {#if d.lag_ms != null}
            · {t('full.full-big-a.rate.d.lag', { lag: Number(d.lag_ms.toFixed(2)), corr: fmt(d.correlation) })}
          {:else}
            · {t('full.full-big-a.rate.d.noLag')}
          {/if}
          <div>{t('full.full-big-a.rate.d.lagNote')}</div>
        </div>
        {#if d.step}
          <div>
            {t('full.full-big-a.rate.d.step', {
              time: fmt(d.step.time),
              rise: fmt(d.step.rise_ms),
              overshoot: fmt(d.step.overshoot)
            })}
          </div>
        {:else}
          <div>{t('full.full-big-a.rate.d.noStep')}</div>
        {/if}
      {/if}
      {#if d?.reason && (model || !rowNow.original)}<div>{d.reason}</div>{/if}
      {#if model}
        <details open>
          <summary>
            {t('full.full-big-a.rate.model.summary', {
              prefix: model.prefix ?? t('full.full-big-a.rate.model.insufficient'),
              r2: fmt(model.r2)
            })}
          </summary>
          {#if model.filter}<div>{model.filter}</div>{/if}
          {#if model.training}
            <div>
              {t('full.full-big-a.rate.model.training', {
                training: model.training,
                validation: model.validation ?? 0,
                filtered: Number(d?.bursts) - model.training - (model.validation ?? 0)
              })}
            </div>
          {/if}
          {#if model.arx}
            <details>
              <summary>
                {t('full.full-big-a.rate.arx.summary', {
                  na: model.arx.selected?.na ?? '—',
                  nb: model.arx.selected?.nb ?? '—',
                  r2: fmt(model.arx.selected?.r2 ?? undefined)
                })}
              </summary>
              <div>
                {t('full.full-big-a.rate.arx.baseline', {
                  delay: fmt(model.arx.baseline?.delay_ms),
                  r2: fmt(model.arx.baseline?.r2)
                })}
              </div>
              <div class="scroll">
                <table>
                  <thead>
                    <tr>
                      <th>{t('full.full-big-a.rate.th.na')}</th><th>{t('full.full-big-a.rate.th.nb')}</th><th>
                        {t('full.full-big-a.rate.th.delayMs')}
                      </th><th>{t('full.full-big-a.rate.th.trainBic')}</th><th>
                        {t('full.full-big-a.rate.th.trainR2')}
                      </th><th>{t('full.full-big-a.rate.th.holdoutR2')}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {#each model.arx.models ?? [] as m (m.na * 10 + m.nb)}
                      <tr>
                        <td>{m.na}</td><td>{m.nb}</td><td>{fmt(m.delay_ms)}</td><td>{fmt(m.bic)}</td>
                        <td>{fmt(m.train_r2 ?? undefined)}</td>
                        <td>{fmt(m.r2 ?? undefined)}</td>
                      </tr>
                    {/each}
                  </tbody>
                </table>
              </div>
              <div>{model.arx.note}</div>
              {#if model.arx.folds}
                <div>
                  <strong>{t('full.full-big-a.rate.arx.foldsHead', { k: model.arx.folds.k })}</strong>{t(
                    'full.full-big-a.rate.arx.foldsTail',
                    {
                      valid: model.arx.folds.valid,
                      baseline: fmt(model.arx.folds.baseline_median ?? undefined),
                      h1: fmt(model.arx.folds.arx_median ?? undefined),
                      improved: model.arx.folds.improved,
                      passed: model.arx.folds.fold_passed
                        ? t('full.full-big-a.rate.arx.foldPassed')
                        : t('full.full-big-a.rate.arx.foldFailed')
                    }
                  )}
                </div>
                <div class="scroll">
                  <table>
                    <thead>
                      <tr>
                        <th>{t('full.full-big-a.rate.th.fold')}</th><th>{t('full.full-big-a.rate.th.timeS')}</th><th>
                          {t('full.full-big-a.rate.th.baselineR2')}
                        </th><th>{t('full.full-big-a.rate.th.h1R2')}</th><th>{t('full.full-big-a.rate.th.na')}</th><th>
                          {t('full.full-big-a.rate.th.nb')}
                        </th>
                      </tr>
                    </thead>
                    <tbody>
                      {#each model.arx.folds.folds as f (f.fold)}
                        <tr title={f.error ?? ''}>
                          <td>{f.fold + 1}</td><td>{fmt(f.start_s)}–{fmt(f.end_s)}</td>
                          <td>{fmt(f.baseline_r2 ?? undefined)}</td><td>{fmt(f.arx_r2 ?? undefined)}</td>
                          <td>{f.na ?? '—'}</td><td>{f.nb ?? '—'}</td>
                        </tr>
                      {/each}
                    </tbody>
                  </table>
                </div>
                <div>{t('full.full-big-a.rate.arx.foldNote')}</div>
              {:else}
                <div>{t('full.full-big-a.rate.arx.foldsOnlyContinuous')}</div>
              {/if}
              {#if model.arx.optimization}
                <div>
                  <strong>{t('full.full-big-a.rate.arx.optTitle')}</strong> ·
                  {t('full.full-big-a.rate.arx.optMeta', {
                    na: model.arx.optimization.na ?? model.arx.selected?.na ?? '—',
                    nb: model.arx.optimization.nb ?? model.arx.selected?.nb ?? '—',
                    delay: model.arx.optimization.delay ?? model.arx.selected?.delay ?? '—'
                  })}
                </div>
                {#if model.arx.optimization.candidate && model.arx.optimization.pid}
                  <div>
                    {t('full.full-big-a.rate.arx.optSingleChange', {
                      step: model.arx.optimization.step ?? '—',
                      base: fmt(model.arx.optimization.base),
                      score: fmt(model.arx.optimization.score)
                    })}
                  </div>
                  <table>
                    <thead>
                      <tr>
                        <th>{t('full.full-big-a.rate.th.param')}</th><th>
                          {t('full.full-big-a.rate.th.logValue')}
                        </th><th>{t('full.full-big-a.rate.th.arxCandidate')}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {#each model.arx.optimization.pid as value, i (i)}
                        <tr>
                          <td>{model.prefix}_{'PID'[i]}</td><td>{Number(value.toPrecision(6))}</td>
                          <td>{Number(model.arx.optimization.candidate[i].toPrecision(6))}</td>
                        </tr>
                      {/each}
                    </tbody>
                  </table>
                  <button onclick={sendArxCandidate}>{t('full.full-big-a.rate.sendToPid')}</button>
                  <div>{t('full.full-big-a.rate.arx.optCandidateNote')}</div>
                {:else}
                  <div>
                    {t('full.full-big-a.rate.arx.optNoCandidate', {
                      reason: model.arx.optimization.reason ?? t('full.full-big-a.rate.arx.modelInsufficient')
                    })}
                  </div>
                {/if}
              {:else if model.arx.folds?.fold_passed}
                <div>{t('full.full-big-a.rate.arx.foldPassedNoGain')}</div>
              {/if}
              <div>{t('full.full-big-a.rate.arx.optRuleNote')}</div>
            </details>
          {/if}
          {#if model.reference}
            <button
              onclick={() => {
                pinned.model = model?.reference;
                pinned.file = analysisWindowState.logKey;
              }}
            >
              {t('full.full-big-a.rate.pinModel')}
            </button>
          {/if}
          {#if model.cross_r2 != null || model.cross_reason}
            <div>
              {t('full.full-big-a.rate.model.referenceLog', {
                file: checkedFile,
                reason: model.cross_reason ?? t('full.full-big-a.rate.model.fixedR2', { r2: fmt(model.cross_r2) })
              })}
            </div>
          {/if}
          {#if model.t && model.actual && model.predicted}
            <div>
              {t('full.full-big-a.rate.model.firstOrder', {
                gain: fmt(model.gain),
                tau: fmt(model.tau_ms),
                delay: fmt(model.delay_ms)
              })}
            </div>
            <AnalysisChart
              title={model.training
                ? t('full.full-big-a.rate.model.pulseTitle')
                : t('full.full-big-a.rate.model.tailTitle')}
              xLabel="s"
              yLabel="°/s"
              height={185}
              series={[
                { name: t('full.full-big-a.rate.chart.measured'), color: '#58baff', x: model.t, y: model.actual },
                { name: t('full.full-big-a.rate.model.predicted'), color: '#ffc354', x: model.t, y: model.predicted }
              ]}
            />
          {/if}
          {#if model.reason && !rowNow.original}<div>{model.reason}</div>{/if}
          {#if sim}
            <strong>{t('full.full-big-a.rate.sim.title')}</strong>
            <div>
              {model.prefix?.startsWith('MC_')
                ? t('full.full-big-a.rate.sim.px4Steps')
                : model.prefix === 'ATC_RAT_YAW'
                  ? t('full.full-big-a.rate.sim.yawSteps')
                  : t('full.full-big-a.rate.sim.rollPitchSteps')}
            </div>
            {#if sim.candidate}
              <button onclick={sendCandidate}>
                {t('full.full-big-a.rate.sendToPidWithStep', { step: sim.step ?? '—' })}
              </button>
            {/if}
            {#if sim.reason && (sim.pid || !rowNow.original)}<div>{sim.reason}</div>{/if}
            {#if sim.pid && sim.t && sim.current}
              <table>
                <thead>
                  <tr>
                    <th>{t('full.full-big-a.rate.th.param')}</th><th>{t('full.full-big-a.rate.th.logValue')}</th><th>
                      {t('full.full-big-a.rate.th.simCandidate')}
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {#each sim.pid as value, i (i)}
                    <tr>
                      <td>{model.prefix}_{'PID'[i]}</td><td>{Number(value.toPrecision(6))}</td>
                      <td>{sim.candidate ? Number(sim.candidate[i].toPrecision(6)) : '—'}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
              {#if sim.score != null && sim.base}
                <div>
                  {t('full.full-big-a.rate.sim.cost', {
                    base: fmt(sim.base),
                    score: fmt(sim.score),
                    pct: ((1 - sim.score / sim.base) * 100).toFixed(1)
                  })}
                </div>
              {/if}
              <AnalysisChart
                title={t('full.full-big-a.rate.chart.stepPredictionTitle')}
                xLabel="s"
                yLabel="°/s"
                height={185}
                series={[
                  { name: t('full.full-big-a.rate.chart.logParams'), color: '#58baff', x: sim.t, y: sim.current },
                  ...(sim.response
                    ? [{ name: t('full.full-big-a.rate.th.simCandidate'), color: '#41e19d', x: sim.t, y: sim.response }]
                    : [])
                ]}
              />
            {/if}
            <div>{t('full.full-big-a.rate.sim.note')}</div>
          {/if}
        </details>
      {/if}
      {#if bins.length}
        <div>{t('full.full-big-a.rate.welch.summary', { segments: d?.segments ?? 0 })}</div>
        <div class="plots">
          {#each plots as plot, i (plot.label)}
            <AnalysisChart
              title={plot.label}
              xLabel="Hz"
              yLabel={plot.unit}
              height={175}
              xLog
              series={[
                {
                  name: plot.label,
                  color: plot.color,
                  x: frequency,
                  y: bins.map((b) => (i < 2 && b[3] < 0.6 ? null : b[i + 1]))
                }
              ]}
            />
          {/each}
        </div>
        <details>
          <summary>
            {t('full.full-big-a.rate.margins.summary', {
              status:
                d?.phase_margin == null
                  ? t('full.full-big-a.rate.margins.noCross')
                  : t('full.full-big-a.rate.margins.needFeedback')
            })}
          </summary>
          {t('full.full-big-a.rate.margins.note')}
          <div>
            {t('full.full-big-a.rate.margins.values', {
              cross: fmt(d?.cross),
              phase: fmt(d?.phase_margin),
              gain: fmt(d?.gain_margin)
            })}
          </div>
        </details>
      {/if}
      <div>{t('full.full-big-a.rate.footer.note')}</div>
    {/if}
  {/if}
</div>

<style>
  .native {
    margin: 6px 0;
    padding: 8px 10px;
    background: #10292c;
    border-left: 3px solid #39cea0;
    color: #c3d9e3;
  }
  .native strong {
    color: #59e0b4;
  }
  .gain {
    max-width: 640px;
    background: #101f2a;
  }
  .gain th:first-child {
    text-align: left;
  }
  .gain strong {
    color: #55e6af;
  }
  .axes {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 5px;
    margin: 8px 0;
  }
  button[aria-pressed='true'] {
    background: #52dcb1;
    color: #06231e;
  }
  .plots {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 260px), 1fr));
    gap: 6px;
    min-width: 0;
  }
  details {
    color: #ebc282;
    margin: 6px 0;
  }
  summary {
    cursor: pointer;
  }
  .rate {
    min-width: 0;
    color: #a6c1d4;
    line-height: 1.6;
  }
  button {
    color: #64dcbb;
    border: 1px solid #296355;
    background: #102e2d;
    border-radius: 4px;
    padding: 5px 9px;
    margin-right: 8px;
    cursor: pointer;
  }
  .trials {
    max-height: 200px;
  }
  .scroll {
    overflow-x: auto;
    margin: 5px 0;
  }
  table {
    width: 100%;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
    border-collapse: collapse;
  }
  th,
  td {
    padding: 4px 8px;
    text-align: right;
    border-bottom: 1px solid #233d50;
  }
  th {
    color: #82d8fc;
  }
  [role='alert'] {
    color: #ffb579;
  }
</style>
