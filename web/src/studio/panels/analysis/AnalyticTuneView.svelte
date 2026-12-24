<script lang="ts">
  /**
   * AnalyticTune（解析调参）原生视图：SysID 频响 → 闭环预测 → 增益/滤波候选与启发式建议。
   *
   * 数据来自 log.analyze {tool:'analytic_tune'}；参数/结果字段见 crates/logtools/src/analytic_tune.rs 头注释。
   * 仅支持 ArduPilot DataFlash .bin 且日志需含 SIDD/SIDP 的 SysID 激励记录（Copter/VTOL: SIDD+RATE+ANG/ATT；
   * 固定翼: SIDP+SIDD）。指标/候选/建议是 RGCS 扩展；黄金参考来自合成 SysID 日志在真实参考页面上的输出，
   * 尚无真实 SysID 飞行日志验证——界面中明确提示。
   */
  import { onDestroy } from 'svelte';
  import { analysisState, runAnalysis, cancelAnalysis } from '../../analysisFeed.svelte.ts';
  import AnalysisChart from './AnalysisChart.svelte';
  import type { AnalysisChartSeries } from './chartTypes';
  import { copyText, downloadText, paramTextFromEntries } from './analysisExport';
  import { buildParamChanges, writeParamChanges, type WriteOutcome } from './analysisParamApply';
  import { t, currentLocale, type MessageKey } from '../../../lib/i18n/lang.svelte';

  let { logPath, logKind }: { logPath: string; logKind: string } = $props();

  // ---------------- 响应类型（与 crates/logtools/src/analytic_tune.rs schema=1 对齐） ----------------
  interface Curve {
    mag_db: (number | null)[];
    phase_deg: (number | null)[];
  }
  interface OpenLoopMetrics {
    crossover_hz: number | null;
    phase_margin_deg: number | null;
    phase_crossover_hz: number | null;
    gain_margin_db: number | null;
    low_freq_gain_db: number | null;
  }
  interface ClosedLoopMetrics {
    low_freq_gain_db: number | null;
    bandwidth_hz: number | null;
    peak_gain_db: number | null;
    peak_freq_hz: number | null;
  }
  interface LoopMetrics {
    open_loop: OpenLoopMetrics;
    closed_loop: ClosedLoopMetrics;
  }
  interface DrbMetrics {
    low_freq_gain_db: number | null;
    peak_gain_db: number | null;
    peak_freq_hz: number | null;
  }
  interface CoherenceStat {
    mean: number | null;
    low_bins: number;
    bins: number;
  }
  interface TuneMetrics {
    metric_band_hz: number[];
    rate_loop: LoopMetrics;
    att_loop: LoopMetrics;
    disturbance_rejection: DrbMetrics;
    coherence: {
      band_hz: number[];
      threshold: number;
      bare_ac: CoherenceStat;
      rate_ctrl: CoherenceStat;
      att_ctrl: CoherenceStat;
    };
    fit: {
      band_hz: number[];
      min_coherence: number;
      rate_ctrl: { rms_error_db: number | null; bins: number };
      att_ctrl: { rms_error_db: number | null; bins: number };
    };
  }
  interface ParamChange {
    name: string;
    from: number | null;
    to: number;
  }
  interface TuneCandidate {
    name: string;
    overrides: Record<string, number>;
    changed: ParamChange[];
    metrics: { rate_loop: LoopMetrics; att_loop: LoopMetrics; disturbance_rejection: DrbMetrics };
    predicted: { rate_ctrl: Curve; att_ctrl_ff: Curve; drb: Curve };
  }
  interface TuneRun {
    run: number;
    axis: number | null;
    axis_name: string | null;
    start_s: number;
    end_s: number;
  }
  type MeasKey = 'bare_ac' | 'rate_ctrl' | 'att_ctrl' | 'pilot_ctrl' | 'drb' | 'sys_bl';
  type PredKey =
    'rate_ctrl' | 'att_ctrl_ff' | 'att_ctrl_nff' | 'pilot_ctrl' | 'drb' | 'att_stab' | 'rate_stab' | 'sys_stab';
  interface TuneData {
    schema: number;
    kind: string;
    vehicle: string;
    axis: string;
    sid_axis: number | null;
    sid_run: number;
    use_attitude: boolean;
    attitude_message: string;
    time_window: { start_s: number; end_s: number; samples: number; rate_samples: number; duration_s: number };
    fft: {
      window_size: number;
      overlap: number;
      window_spacing: number;
      num_windows: number;
      sample_rate_hz: number;
      freq_step_hz: number;
      num_bins: number;
      max_points: number;
      thinned: boolean;
    };
    sids: { run: number; runs: TuneRun[] };
    freq_hz: number[];
    measured: Record<MeasKey, Curve>;
    coherence: Record<MeasKey, (number | null)[]>;
    predicted: Record<PredKey, Curve>;
    open_loop: { rate_ctrl: Curve; att_ctrl: Curve };
    metrics: TuneMetrics;
    params: {
      overrides: Record<string, number>;
      effective: Record<string, number>;
      changed: ParamChange[];
      resolved: { pid_rate_hz: number; gyro_sample_rate_hz: number; aspeed: number; eas2tas: number };
    };
    candidates: TuneCandidate[];
    recommendation: { candidate: string; reason: string; advisory: boolean };
    warnings: string[];
  }

  interface ModeDef {
    id: string;
    label: MessageKey;
    measured?: MeasKey;
    predicted?: PredKey;
    coh?: MeasKey;
    overlay?: 'rate_ctrl' | 'att_ctrl_ff' | 'drb';
    open?: 'rate_ctrl' | 'att_ctrl';
  }
  const MODES: ModeDef[] = [
    {
      id: 'rate',
      label: 'full.full-analysis-a.tune.mode.rate',
      measured: 'rate_ctrl',
      predicted: 'rate_ctrl',
      coh: 'rate_ctrl',
      overlay: 'rate_ctrl'
    },
    {
      id: 'att',
      label: 'full.full-analysis-a.tune.mode.att',
      measured: 'att_ctrl',
      predicted: 'att_ctrl_ff',
      coh: 'att_ctrl',
      overlay: 'att_ctrl_ff'
    },
    {
      id: 'nff',
      label: 'full.full-analysis-a.tune.mode.nff',
      measured: 'att_ctrl',
      predicted: 'att_ctrl_nff',
      coh: 'att_ctrl'
    },
    {
      id: 'pilot',
      label: 'full.full-analysis-a.tune.mode.pilot',
      measured: 'pilot_ctrl',
      predicted: 'pilot_ctrl',
      coh: 'pilot_ctrl'
    },
    {
      id: 'drb',
      label: 'full.full-analysis-a.tune.mode.drb',
      measured: 'drb',
      predicted: 'drb',
      coh: 'drb',
      overlay: 'drb'
    },
    {
      id: 'stab',
      label: 'full.full-analysis-a.tune.mode.stab',
      measured: 'sys_bl',
      predicted: 'sys_stab',
      coh: 'sys_bl'
    },
    { id: 'open_rate', label: 'full.full-analysis-a.tune.mode.openRate', open: 'rate_ctrl' },
    { id: 'open_att', label: 'full.full-analysis-a.tune.mode.openAtt', open: 'att_ctrl' }
  ];

  // ---------------- 输入状态 ----------------
  let axis = $state('auto');
  let sidRun = $state<string | number>('');
  let timeStart = $state<string | number>('');
  let timeEnd = $state<string | number>('');
  let windowSize = $state<string | number>(1024);
  let useAttitude = $state(false);
  let overrideText = $state('');
  type UiNote = { key: MessageKey; params?: Record<string, string | number> };
  let note = $state<UiNote | null>(null);
  let copyNote = $state<UiNote | null>(null);
  function noteText(n: UiNote | null): string {
    return n ? t(n.key, n.params) : '';
  }

  // ---------------- 结果交互状态 ----------------
  let curveMode = $state('rate');
  let unwrap = $state(false);
  let candIdx = $state(0);
  let lastRunLog = $state('');

  // ---------------- 送入参数（显式确认 + 串行回执） ----------------
  let showApply = $state(false);
  let applying = $state(false);
  let applyDone = $state(0);
  let applyTotal = $state(0);
  let applyError = $state('');
  let applyOk = $state(false);
  let stopRequested = $state(false);
  let applyOutcome = $state<WriteOutcome | null>(null);

  const job = $derived(
    analysisState.current['analytic_tune'] ? analysisState.jobs[analysisState.current['analytic_tune']] : undefined
  );
  const data = $derived(job && job.status === 'done' ? (job.result as unknown as TuneData) : null);
  const canRun = $derived(logKind === 'dataflash' && logPath !== '');
  const stale = $derived(!!data && lastRunLog !== '' && lastRunLog !== logPath);

  const candidates = $derived(data?.candidates ?? []);
  const selectedCand = $derived(candidates[Math.min(Math.max(candIdx, 0), Math.max(0, candidates.length - 1))] ?? null);
  const overlayCand = $derived(candIdx > 0 ? selectedCand : null);
  const mode = $derived(MODES.find((m) => m.id === curveMode) ?? MODES[0]);
  const runs = $derived(data?.sids?.runs ?? []);
  const freq = $derived(data?.freq_hz ?? []);

  // 表单量不是飞控参数：导出/写入时排除（后端 params.changed 会包含它们）。
  const FORM_ONLY = new Set(['GyroSampleRate', 'Throttle', 'RPM1', 'RPM2', 'ESC_RPM', 'NUM_MOTORS']);
  function fcOnly(values: Record<string, number> | undefined): Record<string, number> {
    const out: Record<string, number> = {};
    if (!values) return out;
    for (const [k, v] of Object.entries(values)) {
      if (!FORM_ONLY.has(k) && typeof v === 'number' && Number.isFinite(v)) out[k] = v;
    }
    return out;
  }
  /** 本次选中候选实际要覆盖的飞控参数：top-level overrides + 候选自身 overrides。 */
  const candValues = $derived.by(() => {
    if (!data) return {} as Record<string, number>;
    const base = fcOnly(data.params?.overrides);
    const extra = selectedCand && selectedCand.name !== 'baseline' ? fcOnly(selectedCand.overrides) : {};
    return { ...base, ...extra };
  });
  const hasExport = $derived(Object.keys(candValues).length > 0);
  const exportText = $derived(
    paramTextFromEntries(
      Object.entries(candValues).map(([name, value]) => ({ name, value: Number(paramF32Str(value)) }))
    )
  );
  const paramChanges = $derived(buildParamChanges(candValues));
  const changedCount = $derived(paramChanges.filter((c) => c.changed).length);

  // ---------------- 通用小工具 ----------------
  function isNum(v: unknown): v is number {
    return typeof v === 'number' && Number.isFinite(v);
  }
  function fmt(v: number | null | undefined, d = 2): string {
    return isNum(v) ? v.toFixed(d) : '—';
  }
  function toNum(v: string | number): number | null {
    if (v === '' || v === null || v === undefined) return null;
    const n = Number(v);
    return Number.isFinite(n) ? n : null;
  }
  /** 把数值转成 float32 可回读的 7–9 位有效数字字符串（与参考 Save Parameters 的格式化同思路）。 */
  function paramF32Str(v: number): string {
    const f = Math.fround(v);
    if (!Number.isFinite(f)) return String(v);
    for (const figures of [7, 8, 9]) {
      const n = Number(f.toPrecision(figures));
      if (f === Math.fround(n)) return String(n);
    }
    return String(f);
  }
  function axisCode(vehicle: string, a: string): string {
    if (a === 'Roll') return 'RLL';
    if (a === 'Yaw') return 'YAW';
    return vehicle === 'ArduPlane_FW' ? 'PTCH' : 'PIT';
  }
  function ratePrefixOf(vehicle: string, a: string): string {
    const ax = axisCode(vehicle, a);
    if (vehicle === 'ArduPlane_FW') return ax + '_RATE_';
    if (vehicle === 'ArduPlane_VTOL') return 'Q_A_RAT_' + ax + '_';
    return 'ATC_RAT_' + ax + '_';
  }
  function anglePrefixOf(vehicle: string, a: string): string {
    const ax = axisCode(vehicle, a);
    if (vehicle === 'ArduPlane_FW') return ax + '2SRV_';
    if (vehicle === 'ArduPlane_VTOL') return 'Q_A_ANG_' + ax + '_';
    return 'ATC_ANG_' + ax + '_';
  }
  function atcPrefixOf(vehicle: string): string {
    if (vehicle === 'ArduPlane_FW') return '';
    if (vehicle === 'ArduPlane_VTOL') return 'Q_A_';
    return 'ATC_';
  }
  function pltPrefixOf(vehicle: string): string {
    if (vehicle === 'ArduPlane_FW') return '';
    if (vehicle === 'ArduPlane_VTOL') return 'Q_PLT_';
    return 'PILOT_';
  }
  function gmClass(v: number | null | undefined): string {
    if (!isNum(v)) return '';
    if (v < 0) return 'bad';
    if (v < 6) return 'warn';
    return 'good';
  }
  function pmClass(v: number | null | undefined): string {
    if (!isNum(v)) return '';
    if (v < 0) return 'bad';
    if (v < 35) return 'warn';
    return 'good';
  }
  function cohClass(v: number | null | undefined): string {
    if (!isNum(v)) return '';
    if (v < 0.5) return 'bad';
    if (v < 0.6) return 'warn';
    return 'good';
  }
  function fitClass(v: number | null | undefined): string {
    if (!isNum(v)) return '';
    if (v > 6) return 'bad';
    if (v > 3) return 'warn';
    return 'good';
  }
  function vehicleLabel(v: string): string {
    if (v === 'ArduCopter') return t('full.full-analysis-a.tune.vehicle.copter');
    if (v === 'ArduPlane_VTOL') return 'ArduPlane VTOL';
    if (v === 'ArduPlane_FW') return t('full.full-analysis-a.tune.vehicle.plane');
    return v;
  }

  // ---------------- 当前生效关键参数（随载具/轴） ----------------
  const keyParams = $derived.by(() => {
    const out: { name: string; value: string; changed: boolean }[] = [];
    if (!data) return out;
    const v = data.vehicle;
    const a = data.axis;
    const eff = data.params?.effective ?? {};
    const changed = new Set((data.params?.changed ?? []).map((c) => c.name));
    const rp = ratePrefixOf(v, a);
    const ap = anglePrefixOf(v, a);
    const atc = atcPrefixOf(v);
    const plt = pltPrefixOf(v);
    const add = (name: string): void => {
      const val = eff[name];
      if (typeof val === 'number' && Number.isFinite(val)) {
        out.push({ name, value: paramF32Str(val), changed: changed.has(name) });
      }
    };
    for (const s of ['P', 'I', 'D', 'FF', 'D_FF', 'FLTT', 'FLTE', 'FLTD', 'NTF', 'NEF']) add(rp + s);
    if (v === 'ArduPlane_FW') add(ap + 'TCONST');
    else add(ap + 'P');
    if (v !== 'ArduPlane_FW') {
      if (a === 'Yaw') add(plt + 'Y_RATE_TC');
      else add(atc + 'INPUT_TC');
    }
    for (const n of [
      'INS_GYRO_FILTER',
      'INS_HNTCH_ENABLE',
      'INS_HNTCH_MODE',
      'INS_HNTCH_FREQ',
      'INS_HNTCH_BW',
      'INS_HNTCH_ATT',
      'INS_HNTCH_HMNCS',
      'INS_HNTCH_OPTS',
      'INS_HNTC2_ENABLE',
      'SCHED_LOOP_RATE',
      'INS_GYRO_RATE',
      'GyroSampleRate'
    ]) {
      add(n);
    }
    return out;
  });

  // ---------------- 曲线 series ----------------
  function unwrapPhase(arr: (number | null)[]): (number | null)[] {
    const out: (number | null)[] = [];
    let prev: number | null = null;
    let acc = 0;
    for (const v of arr) {
      if (!isNum(v)) {
        out.push(null);
        prev = null;
        continue;
      }
      if (prev === null) acc = v;
      else {
        let d = v - prev;
        while (d > 180) d -= 360;
        while (d < -180) d += 360;
        acc += d;
      }
      prev = v;
      out.push(acc);
    }
    return out;
  }
  const phaseOf = (arr: (number | null)[]): (number | null)[] => (unwrap ? unwrapPhase(arr) : arr);

  const magSeries = $derived.by(() => {
    const out: AnalysisChartSeries[] = [];
    if (!data || freq.length === 0) return out;
    const m = mode;
    if (m.measured && m.predicted) {
      out.push({
        name: t('full.full-analysis-a.tune.series.measured'),
        x: freq,
        y: data.measured[m.measured].mag_db,
        color: '#4aa3ff'
      });
      out.push({
        name: t('full.full-analysis-a.tune.series.predicted'),
        x: freq,
        y: data.predicted[m.predicted].mag_db,
        color: '#35d07f'
      });
      if (overlayCand && m.overlay) {
        out.push({
          name: t('full.full-analysis-a.tune.series.candidate', { name: overlayCand.name }),
          x: freq,
          y: overlayCand.predicted[m.overlay].mag_db,
          color: '#ffb020'
        });
      }
    } else if (m.open) {
      out.push({
        name:
          m.open === 'rate_ctrl'
            ? t('full.full-analysis-a.tune.series.openRate')
            : t('full.full-analysis-a.tune.series.openAtt'),
        x: freq,
        y: data.open_loop[m.open].mag_db,
        color: '#4aa3ff'
      });
      out.push({ name: '0 dB', x: freq, y: freq.map(() => 0), color: '#5d7486' });
    }
    return out;
  });

  const phaseSeries = $derived.by(() => {
    const out: AnalysisChartSeries[] = [];
    if (!data || freq.length === 0) return out;
    const m = mode;
    if (m.measured && m.predicted) {
      out.push({
        name: t('full.full-analysis-a.tune.series.measured'),
        x: freq,
        y: phaseOf(data.measured[m.measured].phase_deg),
        color: '#4aa3ff'
      });
      out.push({
        name: t('full.full-analysis-a.tune.series.predicted'),
        x: freq,
        y: phaseOf(data.predicted[m.predicted].phase_deg),
        color: '#35d07f'
      });
      if (overlayCand && m.overlay) {
        out.push({
          name: t('full.full-analysis-a.tune.series.candidate', { name: overlayCand.name }),
          x: freq,
          y: phaseOf(overlayCand.predicted[m.overlay].phase_deg),
          color: '#ffb020'
        });
      }
    } else if (m.open) {
      out.push({
        name:
          m.open === 'rate_ctrl'
            ? t('full.full-analysis-a.tune.series.openRate')
            : t('full.full-analysis-a.tune.series.openAtt'),
        x: freq,
        y: phaseOf(data.open_loop[m.open].phase_deg),
        color: '#4aa3ff'
      });
      out.push({ name: '-180°', x: freq, y: freq.map(() => -180), color: '#5d7486' });
    }
    return out;
  });

  const cohSeries = $derived.by(() => {
    const out: AnalysisChartSeries[] = [];
    if (!data || !mode.coh || freq.length === 0) return out;
    out.push({
      name: t('full.full-analysis-a.tune.series.coherence'),
      x: freq,
      y: data.coherence[mode.coh],
      color: '#c77dff'
    });
    return out;
  });

  const marginNote = $derived.by(() => {
    if (!data || !mode.open) return '';
    const mm = mode.open === 'rate_ctrl' ? data.metrics.rate_loop.open_loop : data.metrics.att_loop.open_loop;
    const which =
      mode.open === 'rate_ctrl' ? t('full.full-analysis-a.tune.loop.rate') : t('full.full-analysis-a.tune.loop.att');
    return t('full.full-analysis-a.tune.marginNote', {
      which,
      cross: isNum(mm.crossover_hz) ? mm.crossover_hz.toFixed(2) + ' Hz' : t('full.full-analysis-a.tune.margin.noZero'),
      pm: isNum(mm.phase_margin_deg) ? mm.phase_margin_deg.toFixed(1) + '°' : '—',
      pc: isNum(mm.phase_crossover_hz)
        ? mm.phase_crossover_hz.toFixed(2) + ' Hz'
        : t('full.full-analysis-a.tune.margin.no180'),
      gm: isNum(mm.gain_margin_db) ? mm.gain_margin_db.toFixed(1) + ' dB' : '—'
    });
  });

  // ---------------- 运行 / 取消 ----------------
  onDestroy(() => cancelAnalysis('analytic_tune'));

  function parseOverrides(text: string): { values: Record<string, number>; error: UiNote | null } {
    const values: Record<string, number> = {};
    const lines = text.split(/\r?\n/);
    for (let i = 0; i < lines.length; i++) {
      const raw = lines[i].trim();
      if (raw === '' || raw.startsWith('#') || raw.startsWith('//')) continue;
      const eq = raw.indexOf('=');
      const comma = raw.indexOf(',');
      let sep = -1;
      if (eq >= 0 && (comma < 0 || eq < comma)) sep = eq;
      else if (comma >= 0) sep = comma;
      const name = sep >= 0 ? raw.slice(0, sep).trim() : '';
      const valStr = sep >= 0 ? raw.slice(sep + 1).trim() : '';
      if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) {
        return {
          values: {},
          error: { key: 'full.full-analysis-a.tune.err.overrideLine', params: { line: i + 1, raw } }
        };
      }
      const val = Number(valStr);
      if (valStr === '' || !Number.isFinite(val)) {
        return {
          values: {},
          error: { key: 'full.full-analysis-a.tune.err.overrideNum', params: { name, val: valStr } }
        };
      }
      values[name] = val;
    }
    return { values, error: null };
  }

  function start(): void {
    note = null;
    copyNote = null;
    showApply = false;
    applyOk = false;
    applyError = '';
    candIdx = 0;
    const p: Record<string, unknown> = {};
    if (axis !== 'auto') p.axis = axis;
    const sr = toNum(sidRun);
    if (sr !== null) {
      if (!Number.isInteger(sr) || sr < 0) {
        note = { key: 'full.full-analysis-a.tune.err.sidRun' };
        return;
      }
      p.sid_run = sr;
    }
    const ts = toNum(timeStart);
    const te = toNum(timeEnd);
    if (ts !== null) {
      if (ts < 0) {
        note = { key: 'full.full-analysis-a.tune.err.timeStartNeg' };
        return;
      }
      p.time_start_s = ts;
    }
    if (te !== null) p.time_end_s = te;
    if (ts !== null && te !== null && te <= ts) {
      note = { key: 'full.full-analysis-a.tune.err.timeOrder' };
      return;
    }
    const ws = toNum(windowSize);
    if (ws !== null) p.window_size = ws;
    p.use_attitude = useAttitude;
    const parsed = parseOverrides(overrideText);
    if (parsed.error !== null) {
      note = parsed.error;
      return;
    }
    if (Object.keys(parsed.values).length > 0) p.params = parsed.values;
    lastRunLog = logPath;
    runAnalysis('analytic_tune', p);
  }

  function fillExample(): void {
    if (!data) return;
    const v = data.vehicle;
    const a = data.axis;
    const eff = data.params?.effective ?? {};
    const rp = ratePrefixOf(v, a);
    const names = [
      rp + 'P',
      rp + 'I',
      rp + 'D',
      rp + 'FF',
      rp + 'FLTT',
      rp + 'FLTE',
      rp + 'FLTD',
      'INS_GYRO_FILTER',
      'INS_HNTCH_ENABLE',
      'INS_HNTCH_FREQ',
      'INS_HNTCH_BW'
    ];
    const lines: string[] = [];
    for (const n of names) {
      const val = eff[n];
      if (typeof val === 'number' && Number.isFinite(val)) lines.push(n + '=' + paramF32Str(val));
    }
    overrideText = lines.join('\n');
    note = { key: 'full.full-analysis-a.tune.note.filled' };
  }

  function applyRun(r: TuneRun): void {
    if (!r.axis_name) return;
    axis = r.axis_name;
    sidRun = r.run;
    timeStart = r.start_s;
    timeEnd = r.end_s;
    start();
  }

  function selectCand(i: number): void {
    candIdx = i;
    copyNote = null;
    showApply = false;
    applyOk = false;
    applyError = '';
  }
  function changeText(c: TuneCandidate): string {
    const list = c.name === 'baseline' ? (data?.params?.changed ?? []) : (c.changed ?? []);
    if (list.length === 0) return '—';
    return list
      .map((x) => x.name + ': ' + (isNum(x.from) ? paramF32Str(x.from) : '—') + ' → ' + paramF32Str(x.to))
      .join(t('full.full-analysis-a.tune.changeSep'));
  }
  function overlayRecommended(): void {
    const idx = candidates.findIndex((c) => c.name === data?.recommendation?.candidate);
    if (idx >= 0) selectCand(idx);
    if (!['rate', 'att', 'nff', 'pilot', 'drb', 'stab'].includes(curveMode)) curveMode = 'rate';
  }

  async function copyParams(): Promise<void> {
    if (!hasExport) return;
    const ok = await copyText(exportText);
    copyNote = ok
      ? { key: 'full.full-analysis-a.tune.note.copied', params: { name: selectedCand?.name ?? 'baseline' } }
      : { key: 'full.full-analysis-a.tune.note.copyFailed' };
  }
  function downloadParams(): void {
    if (!hasExport) return;
    const suffix = (selectedCand?.name ?? 'baseline').replace(/[^A-Za-z0-9_-]+/g, '_');
    downloadText('analytic_tune_' + suffix + '.param', exportText);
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
      paramChanges,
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
  {#if !canRun}
    <div class="hint">
      {#if logPath === ''}
        {t('full.full-analysis-a.tune.needLog.before')}<code>.bin</code>{t('full.full-analysis-a.tune.needLog.after')}
      {:else}
        {t('full.full-analysis-a.tune.wrongLog.before')}<b>
          {logKind || t('full.full-analysis-a.tune.unknownFormat')}
        </b>{t('full.full-analysis-a.tune.wrongLog.mid')}<code>.bin</code>{t(
          'full.full-analysis-a.tune.wrongLog.after'
        )}
      {/if}
      <div class="req">
        <b>{t('full.full-analysis-a.tune.req.title')}</b>{t('full.full-analysis-a.tune.req.copterNeeds')}<code>
          SIDD
        </code>{t('full.full-analysis-a.tune.req.siddTail')}<code>RATE</code> + <code>ANG</code>/<code>ATT</code>{t(
          'full.full-analysis-a.tune.req.planeNeeds'
        )}
        <code>SIDP</code>{t('full.full-analysis-a.tune.req.sidpTail')}<code>SIDD</code>{t(
          'full.full-analysis-a.tune.req.normalTail'
        )}
      </div>
    </div>
  {:else}
    <div class="controls">
      <div class="crow">
        <label>
          {t('full.full-analysis-a.tune.ctrl.axis')}
          <select bind:value={axis}>
            <option value="auto">{t('full.full-analysis-a.tune.ctrl.axisAuto')}</option>
            <option value="Roll">Roll</option>
            <option value="Pitch">Pitch</option>
            <option value="Yaw">Yaw</option>
          </select>
        </label>
        <label>
          {t('full.full-analysis-a.tune.ctrl.sidRun')}<input
            type="number"
            min="0"
            step="1"
            placeholder="0"
            bind:value={sidRun}
          />
        </label>
        <label>
          {t('full.full-analysis-a.tune.ctrl.timeStart')}<input
            type="number"
            min="0"
            step="any"
            placeholder={t('full.full-analysis-a.tune.ctrl.segStart')}
            bind:value={timeStart}
          />
        </label>
        <label>
          {t('full.full-analysis-a.tune.ctrl.timeEnd')}<input
            type="number"
            min="0"
            step="any"
            placeholder={t('full.full-analysis-a.tune.ctrl.segEnd')}
            bind:value={timeEnd}
          />
        </label>
        <label>
          {t('full.full-analysis-a.tune.ctrl.fftWindow')}
          <select bind:value={windowSize}>
            <option value={256}>256</option>
            <option value={512}>512</option>
            <option value={1024}>1024</option>
            <option value={2048}>2048</option>
            <option value={4096}>4096</option>
          </select>
        </label>
        <label class="chk">
          <input type="checkbox" bind:checked={useAttitude} />{t('full.full-analysis-a.tune.ctrl.useAttitude')}
        </label>
      </div>
      <div class="crow over">
        <span class="glabel">{t('full.full-analysis-a.tune.ctrl.overridesTitle')}</span>
        <textarea
          rows="2"
          spellcheck="false"
          placeholder={t('full.full-analysis-a.tune.ctrl.overridesPlaceholder')}
          bind:value={overrideText}></textarea>
        <div class="overacts">
          <button class="btn" onclick={fillExample} disabled={!data}>
            {t('full.full-analysis-a.tune.ctrl.fillExample')}
          </button>
          <button class="btn" onclick={() => (overrideText = '')} disabled={overrideText === ''}>
            {t('full.full-analysis-a.tune.ctrl.clear')}
          </button>
        </div>
      </div>
    </div>

    <div class="runbar">
      <button class="btn primary" onclick={start} disabled={job?.status === 'running'}>
        {job?.status === 'running'
          ? t('full.full-analysis-a.tune.run.running')
          : data
            ? t('full.full-analysis-a.tune.run.repredict')
            : t('full.full-analysis-a.tune.run.start')}
      </button>
      {#if job?.status === 'running'}
        <button class="btn" onclick={() => cancelAnalysis('analytic_tune')}>
          {t('full.full-analysis-a.tune.run.cancel')}
        </button>
        <div class="prog"><div class="pfill" style="width:{job.pct}%"></div></div>
        <span class="stage">{job.stage} · {job.pct.toFixed(0)}%</span>
      {:else if job?.status === 'done'}
        <span class="ok">{t('full.full-analysis-a.tune.run.done', { ms: job.elapsedMs })}</span>
      {/if}
      {#if note}<span class="note">{noteText(note)}</span>{/if}
    </div>

    <div class="reqbox">
      <b>{t('full.full-analysis-a.tune.reqbox.title')}</b>{t('full.full-analysis-a.tune.reqbox.body1')}<b>
        {t('full.full-analysis-a.tune.reqbox.bold')}
      </b>{t('full.full-analysis-a.tune.reqbox.body2')}
    </div>

    {#if job?.status === 'error'}
      <div class="errbox">{t('full.full-analysis-a.tune.failed')}{job.error} <span class="code">{job.code}</span></div>
    {/if}
    {#if stale}
      <div class="warnbox">
        {t('full.full-analysis-a.tune.stale.before')}<b>{logPath}</b>{t('full.full-analysis-a.tune.stale.after')}
      </div>
    {/if}

    {#if job?.status === 'running' && !data}
      <div class="hint">{t('full.full-analysis-a.tune.working')}</div>
    {:else if !data}
      <div class="hint">
        {t('full.full-analysis-a.tune.empty.body')}
        <div class="dim small">{t('full.full-analysis-a.tune.empty.sub')}</div>
      </div>
    {:else}
      <div class="results">
        {#if data.warnings?.length}
          <div class="warnbox">
            <b>{t('full.full-analysis-a.tune.warnings')}</b>
            {#each data.warnings as w, i (i)}<div>· {w}</div>{/each}
          </div>
        {/if}

        <div class="summary">
          <span><b>{t('full.full-analysis-a.tune.meta.vehicle')}</b> {vehicleLabel(data.vehicle)}</span>
          <span>
            <b>{t('full.full-analysis-a.tune.meta.axis')}</b>
            {t('full.full-analysis-a.tune.meta.axisText', {
              axis: data.axis,
              sidAxis: data.sid_axis ?? '—',
              run: data.sid_run
            })}
          </span>
          <span>
            <b>{t('full.full-analysis-a.tune.meta.timeWindow')}</b>
            {t('full.full-analysis-a.tune.meta.timeText', {
              start: fmt(data.time_window.start_s, 3),
              end: fmt(data.time_window.end_s, 3),
              n: data.time_window.samples
            })}
          </span>
          <span>
            <b>FFT</b>
            {t('full.full-analysis-a.tune.meta.fftText', {
              points: data.fft.window_size,
              windows: data.fft.num_windows,
              fs: fmt(data.fft.sample_rate_hz, 3),
              step: fmt(data.fft.freq_step_hz, 4)
            })}
          </span>
          <span><b>{t('full.full-analysis-a.tune.meta.attitudeSource')}</b> {data.attitude_message}</span>
          <span>
            <b>{t('full.full-analysis-a.tune.meta.loopRate')}</b>
            {t('full.full-analysis-a.tune.meta.loopRateText', {
              pid: fmt(data.params.resolved.pid_rate_hz, 0),
              gyro: fmt(data.params.resolved.gyro_sample_rate_hz, 0)
            })}
          </span>
          {#if data.vehicle === 'ArduPlane_FW'}
            <span>
              <b>{t('full.full-analysis-a.tune.meta.airspeed')}</b>
              {t('full.full-analysis-a.tune.meta.airspeedText', {
                aspeed: fmt(data.params.resolved.aspeed, 2),
                eas2tas: fmt(data.params.resolved.eas2tas, 3)
              })}
            </span>
          {/if}
          {#if data.fft.thinned}<span class="warnl">
              {t('full.full-analysis-a.tune.meta.thinned', { n: data.fft.max_points })}
            </span>{/if}
        </div>

        {#if runs.length > 0}
          <div class="runs">
            <span class="glabel">{t('full.full-analysis-a.tune.runs.title')}</span>
            {#each runs as r (r.run)}
              {#if r.axis_name}
                <button class="chip" class:on={data.sid_run === r.run} onclick={() => applyRun(r)}>
                  {r.axis_name} · {fmt(r.start_s, 1)}–{fmt(r.end_s, 1)} s
                </button>
              {:else}
                <span class="chip static">
                  {t('full.full-analysis-a.tune.runs.axisChip', {
                    axis: r.axis ?? '?',
                    start: fmt(r.start_s, 1),
                    end: fmt(r.end_s, 1)
                  })}
                </span>
              {/if}
            {/each}
            <span class="dim small">{t('full.full-analysis-a.tune.runs.hint')}</span>
          </div>
        {/if}

        <div class="cards">
          <div class="card">
            <span class="cl">{t('full.full-analysis-a.tune.card.rateBandwidth')}</span>
            <span class="cv">{fmt(data.metrics.rate_loop.closed_loop.bandwidth_hz, 2)} <i>Hz</i></span>
            <span class="cs">
              {t('full.full-analysis-a.tune.card.peak', {
                db: fmt(data.metrics.rate_loop.closed_loop.peak_gain_db, 1),
                hz: fmt(data.metrics.rate_loop.closed_loop.peak_freq_hz, 1)
              })}
            </span>
          </div>
          <div class="card {pmClass(data.metrics.rate_loop.open_loop.phase_margin_deg)}">
            <span class="cl">{t('full.full-analysis-a.tune.card.ratePhaseMargin')}</span>
            <span class="cv">{fmt(data.metrics.rate_loop.open_loop.phase_margin_deg, 1)} <i>°</i></span>
            <span class="cs">
              {#if isNum(data.metrics.rate_loop.open_loop.crossover_hz)}
                {t('full.full-analysis-a.tune.card.crossover', {
                  hz: fmt(data.metrics.rate_loop.open_loop.crossover_hz, 2)
                })}
              {:else}
                {t('full.full-analysis-a.tune.card.noCrossover')}
              {/if}
            </span>
          </div>
          <div class="card {gmClass(data.metrics.rate_loop.open_loop.gain_margin_db)}">
            <span class="cl">{t('full.full-analysis-a.tune.card.rateGainMargin')}</span>
            <span class="cv">{fmt(data.metrics.rate_loop.open_loop.gain_margin_db, 1)} <i>dB</i></span>
            <span class="cs">
              {#if isNum(data.metrics.rate_loop.open_loop.phase_crossover_hz)}
                {t('full.full-analysis-a.tune.card.phaseCross', {
                  hz: fmt(data.metrics.rate_loop.open_loop.phase_crossover_hz, 2)
                })}
              {:else}
                {t('full.full-analysis-a.tune.card.noPhaseCross')}
              {/if}
            </span>
          </div>
          <div class="card {cohClass(data.metrics.coherence.rate_ctrl.mean)}">
            <span class="cl">{t('full.full-analysis-a.tune.card.rateCoherence')}</span>
            <span class="cv">{fmt(data.metrics.coherence.rate_ctrl.mean, 2)}</span>
            <span class="cs">
              {t('full.full-analysis-a.tune.card.lowBins', {
                bare: fmt(data.metrics.coherence.bare_ac.mean, 2),
                low: data.metrics.coherence.rate_ctrl.low_bins,
                total: data.metrics.coherence.rate_ctrl.bins
              })}
            </span>
          </div>
          <div class="card {fitClass(data.metrics.fit.rate_ctrl.rms_error_db)}">
            <span class="cl">{t('full.full-analysis-a.tune.card.rmsError')}</span>
            <span class="cv">{fmt(data.metrics.fit.rate_ctrl.rms_error_db, 2)} <i>dB</i></span>
            <span class="cs">{t('full.full-analysis-a.tune.card.fitSub', { n: data.metrics.fit.rate_ctrl.bins })}</span>
          </div>
          <div class="card">
            <span class="cl">{t('full.full-analysis-a.tune.card.drbPeak')}</span>
            <span class="cv">{fmt(data.metrics.disturbance_rejection.peak_gain_db, 1)} <i>dB</i></span>
            <span class="cs">
              {t('full.full-analysis-a.tune.card.drbSub', {
                hz: fmt(data.metrics.disturbance_rejection.peak_freq_hz, 1),
                low: fmt(data.metrics.disturbance_rejection.low_freq_gain_db, 2)
              })}
            </span>
          </div>
          <div class="card">
            <span class="cl">{t('full.full-analysis-a.tune.card.attBandwidth')}</span>
            <span class="cv">{fmt(data.metrics.att_loop.closed_loop.bandwidth_hz, 2)} <i>Hz</i></span>
            <span class="cs">
              {t('full.full-analysis-a.tune.card.peak', {
                db: fmt(data.metrics.att_loop.closed_loop.peak_gain_db, 1),
                hz: fmt(data.metrics.att_loop.closed_loop.peak_freq_hz, 1)
              })}
            </span>
          </div>
          <div class="card {gmClass(data.metrics.att_loop.open_loop.gain_margin_db)}">
            <span class="cl">{t('full.full-analysis-a.tune.card.attGainMargin')}</span>
            <span class="cv">{fmt(data.metrics.att_loop.open_loop.gain_margin_db, 1)} <i>dB</i></span>
            <span class="cs">
              {t('full.full-analysis-a.tune.card.phaseCross', {
                hz: fmt(data.metrics.att_loop.open_loop.phase_crossover_hz, 2)
              })}
            </span>
          </div>
        </div>

        <div class="recbox" class:recbase={data.recommendation?.candidate === 'baseline'}>
          <div class="rechead">
            <span class="rectag">{t('full.full-analysis-a.tune.rec.tag')}</span>
            <span class="recpick">
              {t('full.full-analysis-a.tune.rec.candidate')} <b>{data.recommendation?.candidate ?? '—'}</b>
            </span>
            {#if data.recommendation?.candidate && data.recommendation.candidate !== 'baseline'}
              <button class="btn" onclick={overlayRecommended}>{t('full.full-analysis-a.tune.rec.overlay')}</button>
            {/if}
          </div>
          <div class="recreason">{data.recommendation?.reason ?? '—'}</div>
        </div>

        <div class="panel">
          <div class="ph">{t('full.full-analysis-a.tune.bode.title')}</div>
          <div class="modes">
            {#each MODES as m (m.id)}
              <button class="tab" class:on={m.id === curveMode} onclick={() => (curveMode = m.id)}>{t(m.label)}</button>
            {/each}
            <label class="chk unwrap">
              <input type="checkbox" bind:checked={unwrap} />{t('full.full-analysis-a.tune.bode.unwrap')}
            </label>
          </div>
          {#if overlayCand && !mode.overlay}
            <div class="dim small">
              {t('full.full-analysis-a.tune.bode.noOverlay')}
            </div>
          {/if}
          <div class="bode">
            <div class="chartbox">
              <AnalysisChart
                title={t('full.full-analysis-a.tune.bode.magTitle')}
                xLabel={t('full.full-analysis-a.tune.bode.freqX')}
                yLabel={t('full.full-analysis-a.tune.bode.magY')}
                series={magSeries}
                height={230}
                xLog
              />
            </div>
            <div class="chartbox">
              <AnalysisChart
                title={t('full.full-analysis-a.tune.bode.phaseTitle')}
                xLabel={t('full.full-analysis-a.tune.bode.freqX')}
                yLabel={t('full.full-analysis-a.tune.bode.phaseY')}
                series={phaseSeries}
                height={230}
                xLog
              />
            </div>
          </div>
          {#if mode.coh}
            <div class="chartbox cohchart">
              <AnalysisChart
                title={t('full.full-analysis-a.tune.bode.cohTitle')}
                xLabel={t('full.full-analysis-a.tune.bode.freqX')}
                yLabel={t('full.full-analysis-a.tune.bode.cohY')}
                series={cohSeries}
                height={140}
                yMin={0}
                yMax={1}
                xLog
              />
            </div>
          {:else}
            <div class="margintext">{marginNote}</div>
          {/if}
          <div class="dim small">
            {t('full.full-analysis-a.tune.bode.note')}
          </div>
        </div>

        <div class="panel">
          <div class="ph">{t('full.full-analysis-a.tune.cand.title')}</div>
          <div class="tblwrap">
            <table class="tbl">
              <thead>
                <tr>
                  <th>{t('full.full-analysis-a.tune.cand.name')}</th>
                  <th>{t('full.full-analysis-a.tune.cand.change')}</th>
                  <th>{t('full.full-analysis-a.tune.cand.gm')}</th>
                  <th>{t('full.full-analysis-a.tune.cand.pm')}</th>
                  <th>{t('full.full-analysis-a.tune.cand.bw')}</th>
                  <th>{t('full.full-analysis-a.tune.cand.peak')}</th>
                  <th></th>
                </tr>
              </thead>
              <tbody>
                {#each candidates as c, i (c.name)}
                  {@const rl = c.metrics.rate_loop}
                  <tr class:sel={i === candIdx} class:rec={c.name === data.recommendation?.candidate}>
                    <td class="mono">
                      {c.name}
                      {#if c.name === data.recommendation?.candidate}<span class="tagrec">
                          {t('full.full-analysis-a.tune.cand.recommended')}
                        </span>{/if}
                    </td>
                    <td class="chg">{changeText(c)}</td>
                    <td class={gmClass(rl.open_loop.gain_margin_db)}>{fmt(rl.open_loop.gain_margin_db, 1)}</td>
                    <td class={pmClass(rl.open_loop.phase_margin_deg)}>{fmt(rl.open_loop.phase_margin_deg, 1)}</td>
                    <td>{fmt(rl.closed_loop.bandwidth_hz, 2)}</td>
                    <td>{fmt(rl.closed_loop.peak_gain_db, 1)} @ {fmt(rl.closed_loop.peak_freq_hz, 1)}</td>
                    <td>
                      <button
                        class="btn"
                        disabled={c.name === 'baseline'}
                        class:on={i === candIdx}
                        onclick={() => selectCand(i)}
                      >
                        {c.name === 'baseline'
                          ? t('full.full-analysis-a.tune.cand.baseline')
                          : i === candIdx
                            ? t('full.full-analysis-a.tune.cand.overlaid')
                            : t('full.full-analysis-a.tune.cand.overlay')}
                      </button>
                    </td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
          <div class="dim small">
            {t('full.full-analysis-a.tune.cand.note')}
          </div>

          <div class="expbar">
            <span class="glabel">
              {t('full.full-analysis-a.tune.export.title', { name: selectedCand?.name ?? 'baseline' })}
            </span>
            <button class="btn" onclick={() => void copyParams()} disabled={!hasExport}>
              {t('full.full-analysis-a.tune.export.copy')}
            </button>
            <button class="btn" onclick={downloadParams} disabled={!hasExport}>
              {t('full.full-analysis-a.tune.export.download')}
            </button>
            <button
              class="btn"
              onclick={() => {
                showApply = !showApply;
                applyOk = false;
                applyError = '';
              }}
              disabled={changedCount === 0 || stale}
            >
              {t('full.full-analysis-a.tune.apply.open')}
            </button>
            {#if copyNote}<span class="note">{noteText(copyNote)}</span>{/if}
            {#if !hasExport}
              <span class="dim small">
                {t('full.full-analysis-a.tune.export.none')}
              </span>
            {:else}
              <span class="dim small">
                {t('full.full-analysis-a.tune.export.note')}
              </span>
            {/if}
          </div>
          {#if hasExport}
            <pre class="raw">{exportText}</pre>
          {/if}
          {#if showApply}
            <div class="applybox">
              <div class="ph">
                {t('full.full-analysis-a.tune.apply.title', { n: changedCount })}
              </div>
              {#if applying}
                <div class="prog">
                  <div class="pfill" style="width:{(applyDone / Math.max(1, applyTotal)) * 100}%"></div>
                </div>
                <div class="dim small">
                  {t('full.full-analysis-a.tune.apply.progress', { done: applyDone, total: applyTotal })}
                </div>
                <button class="btn danger" onclick={() => (stopRequested = true)}>
                  {t('full.full-analysis-a.tune.apply.stopAfter')}
                </button>
              {:else if applyOk}
                <div class="ok">
                  {t('full.full-analysis-a.tune.apply.done', { n: applyOutcome?.written ?? applyDone })}
                </div>
              {:else}
                {#if applyError}<div class="errbox">{applyError}</div>{/if}
                <div class="dim small">
                  {t('full.full-analysis-a.tune.apply.confirmNote')}
                </div>
                <div class="acts">
                  <button class="btn primary" onclick={() => void confirmApply()}>
                    {t('full.full-analysis-a.tune.apply.confirm', { n: changedCount })}
                  </button>
                  <button class="btn" onclick={() => (showApply = false)}>
                    {t('full.full-analysis-a.tune.run.cancel')}
                  </button>
                </div>
              {/if}
            </div>
          {/if}
        </div>

        <div class="panel">
          <div class="ph">{t('full.full-analysis-a.tune.params.title', { axis: data.axis })}</div>
          <div class="paramgrid">
            {#each keyParams as p (p.name)}
              <div class="pv" class:chgv={p.changed}>
                <span class="pn">{p.name}</span><span class="pval">{p.value}</span>
              </div>
            {/each}
          </div>
          {#if data.params.changed?.length}
            <div class="dim small changedlist">
              {t('full.full-analysis-a.tune.params.changedPrefix')}{data.params.changed
                .map((c) => c.name + ' ' + (isNum(c.from) ? paramF32Str(c.from) : '—') + '→' + paramF32Str(c.to))
                .join(t('full.full-analysis-a.tune.changeSep'))}
            </div>
          {/if}
          <div class="dim small">
            {t('full.full-analysis-a.tune.params.parseBefore')}<code>GyroSampleRate</code>{t(
              'full.full-analysis-a.tune.params.parseFrom'
            )}<code>INS_GYRO_RATE</code>{t('full.full-analysis-a.tune.params.parseMid')}<code>SCHED_LOOP_RATE</code>{t(
              'full.full-analysis-a.tune.params.parseSched'
            )}<code>FSTRATE_ENABLE&gt;0</code>{t('full.full-analysis-a.tune.params.parseAfter')}
          </div>
        </div>

        <details class="notes">
          <summary>{t('full.full-analysis-a.tune.notes.title')}</summary>
          <div class="notesbody">
            <p>
              {t('full.full-analysis-a.tune.notes.p1before')}<b>0.5–30 Hz</b>{t(
                'full.full-analysis-a.tune.notes.p1mid'
              )}<b>0.5–20 Hz</b>{t('full.full-analysis-a.tune.notes.p1after')}
            </p>
            <p>
              {t('full.full-analysis-a.tune.notes.p2a')}<sub>rate</sub>{t('full.full-analysis-a.tune.notes.p2b')}<sub>
                att
              </sub>{t('full.full-analysis-a.tune.notes.p2c')}
            </p>
            <p>
              {t('full.full-analysis-a.tune.notes.p3before')}<b>{t('full.full-analysis-a.tune.notes.p3bold')}</b>{t(
                'full.full-analysis-a.tune.notes.p3after'
              )}
            </p>
            <p>
              {t('full.full-analysis-a.tune.notes.p4')}
            </p>
            <p>
              {t('full.full-analysis-a.tune.notes.p5')}
            </p>
            <p>
              {t('full.full-analysis-a.tune.notes.p6before')}<code>crates/logtools/src/analytic_tune.rs</code>{t(
                'full.full-analysis-a.tune.notes.p6mid'
              )}<code>crates/logtools/tests/fixtures/analytic_tune/README.md</code>{t(
                'full.full-analysis-a.tune.notes.p6after'
              )}
            </p>
          </div>
        </details>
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
  .hint {
    padding: 12px 4px;
    color: #8ea4b5;
    line-height: 1.7;
  }
  .req {
    margin-top: 6px;
    padding: 5px 7px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
    line-height: 1.65;
  }
  .reqbox {
    padding: 5px 7px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
    color: #8ea4b5;
    line-height: 1.65;
  }
  .reqbox b {
    color: #c9d5e1;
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
  .crow.over {
    align-items: flex-start;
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
    white-space: normal;
  }
  .controls input[type='number'] {
    width: 78px;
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
    max-width: 170px;
  }
  .controls textarea {
    flex: 1 1 320px;
    min-width: 220px;
    font: inherit;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 10.5px;
    line-height: 1.5;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 3px 5px;
    resize: vertical;
  }
  .overacts {
    display: flex;
    flex-direction: column;
    gap: 3px;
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
    padding: 2px 2px;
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
  .btn.on {
    color: #06090d;
    background: #ffb020;
    border-color: #ffb020;
    font-weight: 600;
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
  .warnl {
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
    margin: 3px 0;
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
    margin: 2px 0;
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
  .runs {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 6px;
  }
  .chip {
    font: inherit;
    font-size: 10.5px;
    color: #b8c7d6;
    background: #071018;
    border: 1px solid #1b2a36;
    border-radius: 10px;
    padding: 1px 8px;
    cursor: pointer;
    white-space: nowrap;
  }
  .chip:hover {
    color: #e6eef7;
    border-color: #2f6fa8;
  }
  .chip.on {
    color: #06090d;
    background: #4aa3ff;
    border-color: #4aa3ff;
  }
  .chip.static {
    cursor: default;
    color: #8ea4b5;
  }
  .cards {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
  }
  .card {
    flex: 1 1 150px;
    min-width: 140px;
    padding: 4px 7px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    border-left: 2px solid #1b2a36;
  }
  .card.good {
    border-left-color: #35d07f;
  }
  .card.warn {
    border-left-color: #ffb020;
  }
  .card.bad {
    border-left-color: #ff6b6b;
  }
  .cl {
    color: #5d7486;
    font-size: 10px;
  }
  .cv {
    color: #e6eef7;
    font-size: 14px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .cv i {
    font-style: normal;
    font-weight: 400;
    font-size: 9px;
    color: #5d7486;
  }
  .cs {
    color: #8ea4b5;
    font-size: 9.5px;
    line-height: 1.45;
  }
  .recbox {
    padding: 5px 8px;
    background: #0c1722;
    border: 1px solid #1e3a52;
    border-left: 3px solid #4aa3ff;
    border-radius: 4px;
    line-height: 1.65;
  }
  .recbox.recbase {
    border-left-color: #5d7486;
  }
  .rechead {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 8px;
    margin-bottom: 2px;
  }
  .rectag {
    color: #6fa8d8;
    font-size: 10px;
  }
  .recpick {
    color: #c9d5e1;
  }
  .recpick b {
    color: #4aa3ff;
    font-size: 12px;
  }
  .recreason {
    color: #b8c7d6;
    font-size: 10.5px;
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
    margin-bottom: 2px;
  }
  .modes {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 3px;
    margin: 3px 0 5px;
  }
  .tab {
    font: inherit;
    font-size: 10.5px;
    color: #9db1c2;
    background: #071018;
    border: 1px solid #1b2a36;
    border-radius: 4px;
    padding: 2px 7px;
    cursor: pointer;
    white-space: nowrap;
  }
  .tab:hover {
    color: #e6eef7;
    border-color: #2f6fa8;
  }
  .tab.on {
    color: #06090d;
    background: #4aa3ff;
    border-color: #4aa3ff;
    font-weight: 600;
  }
  .chk {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    color: #b8c7d6;
    white-space: nowrap;
  }
  .unwrap {
    margin-left: 6px;
    font-size: 10.5px;
  }
  .bode {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(300px, 1fr));
    gap: 6px;
  }
  .chartbox {
    min-width: 0;
  }
  .cohchart {
    margin-top: 5px;
  }
  .margintext {
    margin-top: 5px;
    padding: 5px 7px;
    color: #b8c7d6;
    background: #080d13;
    border: 1px solid #14222d;
    border-radius: 4px;
    line-height: 1.65;
  }
  .tblwrap {
    overflow-x: auto;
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
    padding: 2px 6px 2px 0;
    border-bottom: 1px solid #14222d;
    white-space: nowrap;
  }
  .tbl td {
    padding: 2.5px 6px 2.5px 0;
    border-bottom: 1px solid #101a24;
    vertical-align: top;
    white-space: nowrap;
  }
  .tbl tr.sel td {
    background: #0c1722;
  }
  .tbl tr.rec td:first-child {
    border-left: 2px solid #35d07f;
    padding-left: 5px;
  }
  .mono {
    font-family: ui-monospace, Consolas, monospace;
    color: #dbe2ee;
  }
  .chg {
    white-space: normal !important;
    max-width: 360px;
    min-width: 180px;
    color: #9db1c2;
    line-height: 1.5;
    word-break: break-word;
  }
  .tagrec {
    display: inline-block;
    margin-left: 4px;
    font-size: 9px;
    color: #35d07f;
    border: 1px solid #12512f;
    border-radius: 3px;
    padding: 0 3px;
  }
  td.good {
    color: #35d07f;
  }
  td.warn {
    color: #ffb020;
  }
  td.bad {
    color: #ff6b6b;
  }
  .expbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 6px;
    margin-top: 6px;
    padding-top: 5px;
    border-top: 1px solid #14222d;
  }
  .raw {
    margin: 4px 0 0;
    padding: 5px 7px;
    max-height: 130px;
    overflow: auto;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 10px;
    line-height: 1.55;
    color: #c9d5e1;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 4px;
    white-space: pre;
  }
  .acts {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-top: 5px;
  }
  .applybox {
    margin-top: 5px;
    padding: 6px 8px;
    border: 1px solid #5c451b;
    background: #12100a;
    border-radius: 4px;
    line-height: 1.65;
  }
  .paramgrid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(215px, 1fr));
    gap: 1px 10px;
    margin: 2px 0 4px;
  }
  .pv {
    display: flex;
    justify-content: space-between;
    gap: 8px;
    padding: 1.5px 4px;
    border-bottom: 1px solid #101a24;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 10px;
    line-height: 1.55;
  }
  .pn {
    color: #8ea4b5;
  }
  .pval {
    color: #dbe2ee;
    font-variant-numeric: tabular-nums;
  }
  .pv.chgv .pn {
    color: #ffb020;
  }
  .pv.chgv .pval {
    color: #ffb020;
    font-weight: 600;
  }
  .changedlist {
    margin-top: 2px;
    line-height: 1.6;
    word-break: break-word;
  }
  .notes {
    margin-top: 2px;
    padding: 4px 7px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
    color: #8ea4b5;
  }
  .notes summary {
    cursor: pointer;
    color: #9db1c2;
    font-size: 10.5px;
    line-height: 1.6;
  }
  .notesbody {
    padding-top: 3px;
    line-height: 1.7;
    font-size: 10.5px;
  }
  .notesbody p {
    margin: 0 0 3px;
  }
  .notesbody b {
    color: #c9d5e1;
  }
</style>
