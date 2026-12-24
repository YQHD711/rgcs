<script lang="ts">
  /**
   * SCurveTool 原生视图：ArduPilot 航点 S 曲线速度规划（AC_WPNav / SCurve 的 Rust 原生移植）。
   *
   * 纯参数型（无需日志）：编辑 4 个航点与运动学限幅 → 运行 → 3D 目标轨迹、每段 1D S 曲线
   * （位移/速度/加速度/jerk/snap）、指标卡片与航段表 → 导出 JSON / CSV / 摘要。
   * 400 Hz 仿真（默认约 7 万步）通常需要几百毫秒；上限 1000 s。
   */
  import { onDestroy } from 'svelte';
  import { analysisState, runAnalysis, cancelAnalysis } from '../../analysisFeed.svelte.ts';
  import AnalysisChart from './AnalysisChart.svelte';
  import type { AnalysisChartSeries } from './chartTypes';
  import { copyText, downloadText } from './analysisExport';
  import { t, type MessageKey, type MessageParams } from '../../../lib/i18n/lang.svelte';

  let { logPath, logKind }: { logPath: string; logKind: string } = $props();

  // ---------------- 结果类型（与 crates/logtools/src/scurve_tool.rs 的 schema=1 对应） ----------------
  interface WpEcho {
    name?: string;
    north_m?: number;
    east_m?: number;
    up_m?: number;
    down_m?: number;
  }
  interface Kinematics {
    wp_speed_mps?: number;
    wp_radius_m?: number;
    snap_max_mps4?: number;
    jerk_max_mps3?: number;
    att_rate_limit_jerk_mps3?: number | null;
    att_accel_limit_snap_mps4?: number | null;
    accel_max_mps2?: number;
    accel_z_mps2?: number;
    corner_accel_mps2?: number;
    wp_acc_fallback_used?: boolean;
    wp_acc_cnr_fallback_used?: boolean;
    jerk_limited_by_attitude?: boolean;
    snap_limited_by_attitude?: boolean;
  }
  interface InputsEcho {
    waypoints?: WpEcho[];
    params?: Record<string, number>;
    dt_s?: number;
    max_sim_time_s?: number;
    max_points?: number;
  }
  interface Peaks {
    speed_mps?: number;
    accel_mps2?: number;
    jerk_mps3?: number;
    snap_mps4?: number;
  }
  interface LegCurve {
    t_s?: number[];
    pos_m?: number[];
    vel_mps?: number[];
    accel_mps2?: number[];
    jerk_mps3?: number[];
    snap_mps4?: number[];
  }
  interface Leg {
    index?: number;
    from?: number[];
    to?: number[];
    distance_m?: number;
    duration_s?: number;
    t0_s?: number;
    samples_1d?: number;
    peaks?: Peaks;
    curve?: LegCurve;
  }
  interface Trajectory {
    samples?: number;
    t_s?: number[];
    pos_n_m?: number[];
    pos_e_m?: number[];
    pos_up_m?: number[];
    pos_d_m?: number[];
    vel_n_mps?: number[];
    vel_e_mps?: number[];
    vel_d_mps?: number[];
    vel_mps?: number[];
    accel_n_mps2?: number[];
    accel_e_mps2?: number[];
    accel_d_mps2?: number[];
    accel_mps2?: number[];
    jerk_mps3?: number[];
    leg?: number[];
  }
  interface Metrics {
    legs?: number;
    legs_completed?: number;
    hit_time_limit?: boolean;
    total_time_s?: number;
    mission_distance_m?: number;
    trajectory_distance_m?: number;
    path_time_sum_s?: number;
    peak_speed_mps?: number;
    peak_accel_mps2?: number;
    peak_jerk_mps3?: number;
    peak_climb_mps?: number;
    peak_descent_mps?: number;
    peak_horizontal_speed_mps?: number;
    reached_steps?: number[];
    leg_switch_steps?: number[];
  }
  interface ScurveData {
    schema?: number;
    kind?: string;
    log_used?: boolean;
    model?: string;
    inputs?: InputsEcho;
    kinematics?: Kinematics;
    legs?: Leg[];
    trajectory?: Trajectory;
    metrics?: Metrics;
    warnings?: string[];
  }

  // ---------------- 表单状态 ----------------
  type NumInput = string | number;
  interface WpInput {
    n: NumInput;
    e: NumInput;
    u: NumInput;
  }
  interface FormState {
    WP_SPD: NumInput;
    WP_SPD_UP: NumInput;
    WP_SPD_DN: NumInput;
    WP_RADIUS_M: NumInput;
    WP_ACC: NumInput;
    WP_ACC_CNR: NumInput;
    WP_ACC_Z: NumInput;
    WP_JERK: NumInput;
    ATC_RATE_R_MAX: NumInput;
    ATC_RATE_P_MAX: NumInput;
    ATC_ACC_R_MAX: NumInput;
    ATC_ACC_P_MAX: NumInput;
    ATC_INPUT_TC: NumInput;
  }
  interface AdvState {
    PSC_JERK_NE: NumInput;
    PSC_JERK_D: NumInput;
    PSC_NE_POS_P: NumInput;
    PSC_D_ACC_FLTT: NumInput;
    PSC_D_ACC_FLTE: NumInput;
  }

  const DEF_WPS: WpInput[] = [
    { n: 0, e: 0, u: 300 },
    { n: 300, e: 300, u: 150 },
    { n: 70, e: 35, u: 80 },
    { n: 100, e: 250, u: 80 }
  ];
  const DEF_FORM: FormState = {
    WP_SPD: 10,
    WP_SPD_UP: 2.5,
    WP_SPD_DN: 1.5,
    WP_RADIUS_M: 50,
    WP_ACC: 2.5,
    WP_ACC_CNR: 0,
    WP_ACC_Z: 1.0,
    WP_JERK: 1.0,
    ATC_RATE_R_MAX: 0,
    ATC_RATE_P_MAX: 0,
    ATC_ACC_R_MAX: 1100,
    ATC_ACC_P_MAX: 1100,
    ATC_INPUT_TC: 0.15
  };
  const DEF_ADV: AdvState = {
    PSC_JERK_NE: 5.0,
    PSC_JERK_D: 5.0,
    PSC_NE_POS_P: 1.0,
    PSC_D_ACC_FLTT: 0,
    PSC_D_ACC_FLTE: 20.0
  };

  interface Preset {
    id: string;
    labelKey: MessageKey;
    hintKey: MessageKey;
    form?: Partial<FormState>;
    wps?: { n: number; e: number; u: number }[];
  }
  const PRESETS: Preset[] = [
    {
      id: 'default',
      labelKey: 'full.full-analysis-b.scurve.preset.default.label',
      hintKey: 'full.full-analysis-b.scurve.preset.default.hint'
    },
    {
      id: 'fast_cruise',
      labelKey: 'full.full-analysis-b.scurve.preset.fast.label',
      hintKey: 'full.full-analysis-b.scurve.preset.fast.hint',
      form: { WP_SPD: 15, WP_ACC: 4.0, WP_JERK: 2.0, WP_RADIUS_M: 30 }
    },
    {
      id: 'corner_limit',
      labelKey: 'full.full-analysis-b.scurve.preset.corner.label',
      hintKey: 'full.full-analysis-b.scurve.preset.corner.hint',
      form: {
        WP_SPD: 8,
        WP_ACC: 2.0,
        WP_ACC_CNR: 3.0,
        WP_JERK: 1.5,
        WP_ACC_Z: 1.5,
        WP_SPD_UP: 3.0,
        WP_SPD_DN: 2.0,
        WP_RADIUS_M: 80
      }
    },
    {
      id: 'att_limited',
      labelKey: 'full.full-analysis-b.scurve.preset.att.label',
      hintKey: 'full.full-analysis-b.scurve.preset.att.hint',
      form: {
        ATC_RATE_R_MAX: 30,
        ATC_RATE_P_MAX: 30,
        ATC_ACC_R_MAX: 500,
        ATC_ACC_P_MAX: 500,
        ATC_INPUT_TC: 0.25,
        WP_JERK: 10.0,
        WP_ACC: 3.0,
        WP_SPD: 12
      }
    },
    {
      id: 'straight_horiz',
      labelKey: 'full.full-analysis-b.scurve.preset.horiz.label',
      hintKey: 'full.full-analysis-b.scurve.preset.horiz.hint',
      wps: [
        { n: 0, e: 0, u: 50 },
        { n: 100, e: 0, u: 50 },
        { n: 200, e: 0, u: 50 },
        { n: 200, e: 100, u: 50 }
      ]
    },
    {
      id: 'vertical_climb',
      labelKey: 'full.full-analysis-b.scurve.preset.climb.label',
      hintKey: 'full.full-analysis-b.scurve.preset.climb.hint',
      wps: [
        { n: 0, e: 0, u: 20 },
        { n: 0, e: 0, u: 80 },
        { n: 60, e: 0, u: 80 },
        { n: 60, e: 60, u: 60 }
      ]
    }
  ];

  let form = $state<FormState>({ ...DEF_FORM });
  let adv = $state<AdvState>({ ...DEF_ADV });
  let wps = $state<WpInput[]>(DEF_WPS.map((w) => ({ ...w })));
  let rateFf = $state(true);
  let preset = $state('default');
  type UiNote = { key: MessageKey; params?: MessageParams; labelKey?: MessageKey; hintKey?: MessageKey };
  let note = $state<UiNote | null>(null);
  function noteText(n: UiNote): string {
    if (n.labelKey && n.hintKey) return t(n.key, { label: t(n.labelKey), hint: t(n.hintKey) });
    return t(n.key, n.params);
  }

  const job = $derived(
    analysisState.current['scurve_tool'] ? analysisState.jobs[analysisState.current['scurve_tool']] : undefined
  );
  const data = $derived(job && job.status === 'done' ? (job.result as unknown as ScurveData) : null);
  const pct = $derived(Math.max(0, Math.min(100, job?.pct ?? 0)));
  const logNote = $derived(
    logKind === 'dataflash' && logPath !== ''
      ? t('full.full-analysis-b.scurve.log.opened', { path: logPath })
      : t('full.full-analysis-b.scurve.log.none')
  );

  onDestroy(() => cancelAnalysis('scurve_tool'));

  // ---------------- 小工具 ----------------
  function num(v: NumInput | null | undefined): number | null {
    if (v === '' || v === null || v === undefined) return null;
    const n = Number(v);
    return Number.isFinite(n) ? n : null;
  }
  function fmt(v: number | null | undefined, digits = 3): string {
    return typeof v === 'number' && Number.isFinite(v) ? v.toFixed(digits) : '—';
  }
  function fmtCoord(v: number | null | undefined): string {
    return typeof v === 'number' && Number.isFinite(v) ? String(Math.round(v * 100) / 100) : '—';
  }
  /** NED [N,E,D] → "N / E / Up"（Up = -Down）。 */
  function fmtWp(a: number[] | undefined): string {
    if (!a || a.length < 3) return '—';
    return fmtCoord(a[0]) + ' / ' + fmtCoord(a[1]) + ' / ' + fmtCoord(-a[2]);
  }

  // ---------------- 预设 / 运行 ----------------
  function applyPreset(id: string): void {
    const p = PRESETS.find((x) => x.id === id) ?? PRESETS[0];
    form = { ...DEF_FORM, ...(p.form ?? {}) };
    wps = (p.wps ?? DEF_WPS).map((w) => ({ ...w }));
    adv = { ...DEF_ADV };
    rateFf = true;
    preset = p.id;
    note = { key: 'full.full-analysis-b.scurve.preset.loaded', labelKey: p.labelKey, hintKey: p.hintKey };
  }

  function start(): void {
    note = null;
    const p: Record<string, unknown> = {};
    for (const key of Object.keys(form) as (keyof FormState)[]) {
      const v = num(form[key]);
      if (v === null) {
        note = { key: 'full.full-analysis-b.scurve.note.err.param', params: { key } };
        return;
      }
      p[key] = v;
    }
    const wpKeys: [string, string, string][] = [
      ['first_wp_x', 'first_wp_y', 'first_wp_z'],
      ['curr_wp_x', 'curr_wp_y', 'curr_wp_z'],
      ['next_wp_x', 'next_wp_y', 'next_wp_z'],
      ['last_wp_x', 'last_wp_y', 'last_wp_z']
    ];
    for (let i = 0; i < 4; i++) {
      const w = wps[i];
      const vals: NumInput[] = [w.n, w.e, w.u];
      for (let j = 0; j < 3; j++) {
        const x = num(vals[j]);
        if (x === null) {
          note = { key: 'full.full-analysis-b.scurve.note.err.wp', params: { n: i + 1 } };
          return;
        }
        p[wpKeys[i][j]] = x;
      }
    }
    for (const key of Object.keys(adv) as (keyof AdvState)[]) {
      const v = num(adv[key]);
      if (v === null) {
        note = { key: 'full.full-analysis-b.scurve.note.err.adv', params: { key } };
        return;
      }
      p[key] = v;
    }
    p.ATC_RATE_FF_ENAB = rateFf ? 1 : 0;
    runAnalysis('scurve_tool', p);
  }

  // ---------------- 图表序列 ----------------
  const LEG_COLORS = ['#4aa3ff', '#35d07f', '#ffb020'];

  const horizSeries = $derived.by<AnalysisChartSeries[]>(() => {
    const out: AnalysisChartSeries[] = [];
    const tr = data?.trajectory;
    if (tr?.pos_e_m && tr?.pos_n_m)
      out.push({
        name: t('full.full-analysis-b.scurve.series.target'),
        x: tr.pos_e_m,
        y: tr.pos_n_m,
        color: '#4aa3ff'
      });
    const wpEcho = data?.inputs?.waypoints;
    if (wpEcho?.length) {
      out.push({
        name: t('full.full-analysis-b.scurve.series.waypoint'),
        x: wpEcho.map((w) => w.east_m ?? 0),
        y: wpEcho.map((w) => w.north_m ?? 0),
        color: '#ffb020',
        kind: 'dots'
      });
    }
    return out;
  });

  const altSeries = $derived.by<AnalysisChartSeries[]>(() => {
    const tr = data?.trajectory;
    if (!tr?.t_s || !tr.pos_up_m) return [];
    return [{ name: t('full.full-analysis-b.scurve.series.altUp'), x: tr.t_s, y: tr.pos_up_m, color: '#35d07f' }];
  });

  const velSeries = $derived.by<AnalysisChartSeries[]>(() => {
    const tr = data?.trajectory;
    const out: AnalysisChartSeries[] = [];
    if (!tr?.t_s) return out;
    if (tr.vel_mps)
      out.push({ name: t('full.full-analysis-b.scurve.series.speed'), x: tr.t_s, y: tr.vel_mps, color: '#4aa3ff' });
    if (tr.vel_n_mps && tr.vel_e_mps) {
      out.push({
        name: t('full.full-analysis-b.scurve.series.horizSpeed'),
        x: tr.t_s,
        y: tr.vel_n_mps.map((vn, i) => Math.hypot(vn, tr.vel_e_mps?.[i] ?? 0)),
        color: '#35d07f'
      });
    }
    if (tr.vel_d_mps) {
      out.push({
        name: t('full.full-analysis-b.scurve.series.vertSpeed'),
        x: tr.t_s,
        y: tr.vel_d_mps.map((vd) => -vd),
        color: '#ffb020'
      });
    }
    return out;
  });

  const accSeries = $derived.by<AnalysisChartSeries[]>(() => {
    const tr = data?.trajectory;
    const out: AnalysisChartSeries[] = [];
    if (!tr?.t_s) return out;
    if (tr.accel_mps2)
      out.push({ name: t('full.full-analysis-b.scurve.series.accel'), x: tr.t_s, y: tr.accel_mps2, color: '#ff6b6b' });
    if (tr.accel_d_mps2) {
      out.push({
        name: t('full.full-analysis-b.scurve.series.vertAccel'),
        x: tr.t_s,
        y: tr.accel_d_mps2.map((ad) => -ad),
        color: '#ffb020'
      });
    }
    return out;
  });

  const jerk3dSeries = $derived.by<AnalysisChartSeries[]>(() => {
    const tr = data?.trajectory;
    if (!tr?.t_s || !tr.jerk_mps3) return [];
    return [{ name: t('full.full-analysis-b.scurve.series.jerk'), x: tr.t_s, y: tr.jerk_mps3, color: '#c77dff' }];
  });

  function legSeries(pick: (c: LegCurve) => number[] | undefined): AnalysisChartSeries[] {
    const out: AnalysisChartSeries[] = [];
    for (const [i, leg] of (data?.legs ?? []).entries()) {
      const c = leg.curve;
      const y = c ? pick(c) : undefined;
      if (c?.t_s && y) {
        out.push({
          name: 'Leg ' + (leg.index ?? i + 1),
          x: c.t_s,
          y,
          color: LEG_COLORS[i % LEG_COLORS.length]
        });
      }
    }
    return out;
  }
  const pos1dSeries = $derived(legSeries((c) => c.pos_m));
  const vel1dSeries = $derived(legSeries((c) => c.vel_mps));
  const acc1dSeries = $derived(legSeries((c) => c.accel_mps2));
  const jerk1dSeries = $derived(legSeries((c) => c.jerk_mps3));
  const snap1dSeries = $derived(legSeries((c) => c.snap_mps4));

  // ---------------- 摘要 / 导出 ----------------
  const summaryText = $derived.by(() => {
    if (!data) return '';
    const m = data.metrics ?? {};
    const k = data.kinematics ?? {};
    const lines: string[] = [t('full.full-analysis-b.scurve.sum.title')];
    lines.push(t('full.full-analysis-b.scurve.sum.model'));
    const iw = data.inputs?.waypoints ?? [];
    if (iw.length) {
      lines.push(
        t('full.full-analysis-b.scurve.sum.waypoints', {
          items: iw
            .map(
              (w) => (w.name ?? 'P') + ' N=' + fmt(w.north_m, 1) + ' E=' + fmt(w.east_m, 1) + ' Up=' + fmt(w.up_m, 1)
            )
            .join('; ')
        })
      );
    }
    const ip = data.inputs?.params ?? {};
    lines.push(
      t('full.full-analysis-b.scurve.sum.input', {
        items: Object.entries(ip)
          .map(([key, val]) => key + '=' + val)
          .join(', ')
      })
    );
    lines.push(
      t('full.full-analysis-b.scurve.sum.limits', {
        cruise: fmt(k.wp_speed_mps, 2),
        radius: fmt(k.wp_radius_m, 2),
        jerk: fmt(k.jerk_max_mps3, 3),
        snap: fmt(k.snap_max_mps4, 3),
        accel: fmt(k.accel_max_mps2, 2),
        corner: fmt(k.corner_accel_mps2, 2)
      })
    );
    lines.push(
      t('full.full-analysis-b.scurve.sum.metrics', {
        totalTime: fmt(m.total_time_s, 3),
        missionDistance: fmt(m.mission_distance_m, 2),
        trajectoryDistance: fmt(m.trajectory_distance_m, 2),
        peakSpeed: fmt(m.peak_speed_mps, 3),
        peakAccel: fmt(m.peak_accel_mps2, 3),
        peakJerk: fmt(m.peak_jerk_mps3, 3),
        reached: m.legs_completed ?? 0,
        legs: m.legs ?? 3,
        samples: data.trajectory?.samples ?? 0,
        steps: (m.reached_steps ?? []).join(', ')
      })
    );
    for (const [i, leg] of (data.legs ?? []).entries()) {
      const pk = leg.peaks ?? {};
      lines.push(
        t('full.full-analysis-b.scurve.sum.leg', {
          index: leg.index ?? i + 1,
          from: fmtWp(leg.from),
          to: fmtWp(leg.to),
          distance: fmt(leg.distance_m, 2),
          duration: fmt(leg.duration_s, 3),
          t0: fmt(leg.t0_s, 3),
          samples: leg.samples_1d ?? 0,
          v: fmt(pk.speed_mps, 3),
          a: fmt(pk.accel_mps2, 3),
          j: fmt(pk.jerk_mps3, 3),
          s: fmt(pk.snap_mps4, 3)
        })
      );
    }
    if (data.warnings?.length)
      lines.push(t('full.full-analysis-b.scurve.sum.warn', { items: data.warnings.join(' | ') }));
    return lines.join('\n');
  });

  async function copySummary(): Promise<void> {
    if (summaryText === '') return;
    note = (await copyText(summaryText))
      ? { key: 'full.full-analysis-b.scurve.sum.copied' }
      : { key: 'full.full-analysis-b.scurve.copyFail' };
  }
  function downloadSummaryTxt(): void {
    if (summaryText === '') return;
    downloadText('scurve-summary.txt', summaryText);
    note = { key: 'full.full-analysis-b.scurve.downloaded.summary' };
  }
  function downloadJson(): void {
    if (!data) return;
    downloadText('scurve-result.json', JSON.stringify(data));
    note = { key: 'full.full-analysis-b.scurve.downloaded.json' };
  }
  function trajCsv(): string {
    const tr = data?.trajectory;
    const n = tr?.t_s?.length ?? 0;
    if (!tr || n === 0) return '';
    const cols: [string, number[] | undefined][] = [
      ['t_s', tr.t_s],
      ['pos_n_m', tr.pos_n_m],
      ['pos_e_m', tr.pos_e_m],
      ['pos_up_m', tr.pos_up_m],
      ['vel_n_mps', tr.vel_n_mps],
      ['vel_e_mps', tr.vel_e_mps],
      ['vel_d_mps', tr.vel_d_mps],
      ['vel_mps', tr.vel_mps],
      ['accel_n_mps2', tr.accel_n_mps2],
      ['accel_e_mps2', tr.accel_e_mps2],
      ['accel_d_mps2', tr.accel_d_mps2],
      ['accel_mps2', tr.accel_mps2],
      ['jerk_mps3', tr.jerk_mps3],
      ['leg', tr.leg]
    ];
    const rows: string[] = [cols.map(([name]) => name).join(',')];
    for (let i = 0; i < n; i++) rows.push(cols.map(([, a]) => a?.[i] ?? '').join(','));
    return rows.join('\n');
  }
  function downloadTrajCsv(): void {
    const text = trajCsv();
    if (text === '') return;
    downloadText('scurve-trajectory.csv', text);
    note = { key: 'full.full-analysis-b.scurve.downloaded.traj' };
  }
  function curvesCsv(): string {
    const legs = data?.legs ?? [];
    if (legs.length === 0) return '';
    const rows: string[] = ['leg,t_s,pos_m,vel_mps,accel_mps2,jerk_mps3,snap_mps4'];
    for (const [i, leg] of legs.entries()) {
      const c = leg.curve;
      const n = c?.t_s?.length ?? 0;
      const cols: (number[] | undefined)[] = [c?.t_s, c?.pos_m, c?.vel_mps, c?.accel_mps2, c?.jerk_mps3, c?.snap_mps4];
      for (let j = 0; j < n; j++) rows.push([leg.index ?? i + 1, ...cols.map((a) => a?.[j] ?? '')].join(','));
    }
    return rows.join('\n');
  }
  function downloadCurvesCsv(): void {
    const text = curvesCsv();
    if (text === '') return;
    downloadText('scurve-1d-curves.csv', text);
    note = { key: 'full.full-analysis-b.scurve.downloaded.curves' };
  }
</script>

<div class="scv">
  <div class="bar">
    <span class="plabel">{t('full.full-analysis-b.scurve.preset.label')}</span>
    {#each PRESETS as p (p.id)}
      <button class="btn" class:on={preset === p.id} title={t(p.hintKey)} onclick={() => applyPreset(p.id)}>
        {t(p.labelKey)}
      </button>
    {/each}
    <span class="sp"></span>
    <button class="btn primary" onclick={start} disabled={job?.status === 'running'}>
      {job?.status === 'running' ? t('full.full-analysis-b.scurve.running') : t('full.full-analysis-b.scurve.run')}
    </button>
    {#if job?.status === 'running'}
      <button class="btn" onclick={() => cancelAnalysis('scurve_tool')}>
        {t('full.full-analysis-b.scurve.cancel')}
      </button>
    {/if}
    {#if job?.status === 'done'}<span class="ok">
        {t('full.full-analysis-b.scurve.done', { ms: job.elapsedMs })}
      </span>{/if}
    {#if note}<span class="note">{noteText(note)}</span>{/if}
  </div>
  <div class="logline dim">{logNote}</div>

  <div class="panel">
    <div class="ph">{t('full.full-analysis-b.scurve.panel.waypointsTitle')}</div>
    <div class="wpgrid">
      <table class="tbl wptbl">
        <thead>
          <tr>
            <th>{t('full.full-analysis-b.scurve.th.waypoint')}</th><th>North (m)</th><th>East (m)</th><th>Up (m)</th>
          </tr>
        </thead>
        <tbody>
          {#each wps as w, i (i)}
            <tr>
              <td class="mono">P{i + 1}</td>
              <td><input class="wpn" type="number" step="10" bind:value={w.n} /></td>
              <td><input class="wpn" type="number" step="10" bind:value={w.e} /></td>
              <td><input class="wpn" type="number" step="10" bind:value={w.u} /></td>
            </tr>
          {/each}
        </tbody>
      </table>
      <div class="pgrid">
        <label>
          {t('full.full-analysis-b.scurve.form.wpSpd')}<input type="number" step="0.5" bind:value={form.WP_SPD} />
        </label>
        <label>
          {t('full.full-analysis-b.scurve.form.wpSpdUp')}<input type="number" step="0.5" bind:value={form.WP_SPD_UP} />
        </label>
        <label>
          {t('full.full-analysis-b.scurve.form.wpSpdDn')}<input type="number" step="0.5" bind:value={form.WP_SPD_DN} />
        </label>
        <label>
          {t('full.full-analysis-b.scurve.form.wpRadius')}<input type="number" step="1" bind:value={form.WP_RADIUS_M} />
        </label>
        <label>
          {t('full.full-analysis-b.scurve.form.wpAcc')}<input type="number" step="0.1" bind:value={form.WP_ACC} />
        </label>
        <label>
          {t('full.full-analysis-b.scurve.form.wpAccZ')}<input type="number" step="0.1" bind:value={form.WP_ACC_Z} />
        </label>
        <label>
          {t('full.full-analysis-b.scurve.form.wpJerk')}<input type="number" step="0.1" bind:value={form.WP_JERK} />
        </label>
        <label>
          {t('full.full-analysis-b.scurve.form.wpAccCnr')}<input
            type="number"
            step="0.1"
            bind:value={form.WP_ACC_CNR}
          />
        </label>
        <label>
          {t('full.full-analysis-b.scurve.form.atcRateR')}<input
            type="number"
            step="5"
            bind:value={form.ATC_RATE_R_MAX}
          />
        </label>
        <label>
          {t('full.full-analysis-b.scurve.form.atcRateP')}<input
            type="number"
            step="5"
            bind:value={form.ATC_RATE_P_MAX}
          />
        </label>
        <label>
          {t('full.full-analysis-b.scurve.form.atcAccR')}<input
            type="number"
            step="10"
            bind:value={form.ATC_ACC_R_MAX}
          />
        </label>
        <label>
          {t('full.full-analysis-b.scurve.form.atcAccP')}<input
            type="number"
            step="10"
            bind:value={form.ATC_ACC_P_MAX}
          />
        </label>
        <label>
          {t('full.full-analysis-b.scurve.form.atcTc')}<input
            type="number"
            step="0.01"
            bind:value={form.ATC_INPUT_TC}
          />
        </label>
      </div>
    </div>
    <details class="adv">
      <summary>{t('full.full-analysis-b.scurve.adv.summary')}</summary>
      <div class="pgrid">
        <label class="chk">
          <input type="checkbox" bind:checked={rateFf} />{t('full.full-analysis-b.scurve.adv.rateFf')}
        </label>
        <label>PSC_JERK_NE<input type="number" step="0.5" bind:value={adv.PSC_JERK_NE} /></label>
        <label>PSC_JERK_D<input type="number" step="0.5" bind:value={adv.PSC_JERK_D} /></label>
        <label>PSC_NE_POS_P<input type="number" step="0.1" bind:value={adv.PSC_NE_POS_P} /></label>
        <label>PSC_D_ACC_FLTT<input type="number" step="1" bind:value={adv.PSC_D_ACC_FLTT} /></label>
        <label>PSC_D_ACC_FLTE<input type="number" step="1" bind:value={adv.PSC_D_ACC_FLTE} /></label>
      </div>
      <div class="dim small">
        {t('full.full-analysis-b.scurve.adv.note')}
      </div>
    </details>
    <div class="hint small">
      {t('full.full-analysis-b.scurve.hint.defaults')}
    </div>
  </div>

  {#if job?.status === 'running'}
    <div class="hint">
      {t('full.full-analysis-b.scurve.runningDetail', { stage: job.stage, pct: job.pct.toFixed(0) })}
      <div class="prog"><i style="width:{pct}%"></i></div>
    </div>
  {/if}
  {#if job?.status === 'error'}
    <div class="errbox">
      {t('full.full-analysis-b.scurve.failed', { error: job.error })} <span class="dim">({job.code})</span>
    </div>
  {/if}

  {#if data}
    {#if data.warnings?.length}
      <div class="warnbox">
        {#each data.warnings as w, i (i)}<div>· {w}</div>{/each}
      </div>
    {/if}
    {#if data.metrics?.hit_time_limit}
      <div class="errbox">{t('full.full-analysis-b.scurve.timeLimit')}</div>
    {/if}
    <div class="summary">
      <span>
        <b>{t('full.full-analysis-b.scurve.summary.limitsBold')}</b>
        {t('full.full-analysis-b.scurve.summary.limits', {
          cruise: fmt(data.kinematics?.wp_speed_mps, 2),
          radius: fmt(data.kinematics?.wp_radius_m, 2),
          jerk: fmt(data.kinematics?.jerk_max_mps3, 3),
          snap: fmt(data.kinematics?.snap_max_mps4, 3),
          accel: fmt(data.kinematics?.accel_max_mps2, 2),
          vertical: fmt(data.kinematics?.accel_z_mps2, 2),
          corner: fmt(data.kinematics?.corner_accel_mps2, 2)
        })}
      </span>
      {#if data.kinematics?.jerk_limited_by_attitude || data.kinematics?.snap_limited_by_attitude}
        <span>
          <b>{t('full.full-analysis-b.scurve.summary.attBold')}</b>
          {data.kinematics?.jerk_limited_by_attitude ? t('full.full-analysis-b.scurve.summary.attJerk') : ''}{data
            .kinematics?.jerk_limited_by_attitude && data.kinematics?.snap_limited_by_attitude
            ? t('full.full-analysis-b.scurve.summary.attSep')
            : ''}{data.kinematics?.snap_limited_by_attitude ? t('full.full-analysis-b.scurve.summary.attSnap') : ''}
        </span>
      {/if}
    </div>

    <div class="cards">
      <div class="card">
        <span class="cl">{t('full.full-analysis-b.scurve.card.totalTime')}</span><span class="cv">
          {fmt(data.metrics?.total_time_s, 3)} <i>s</i>
        </span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-b.scurve.card.reached')}</span><span class="cv">
          {data.metrics?.legs_completed ?? 0} / {data.metrics?.legs ?? 3}
          <i>
            {t('full.full-analysis-b.scurve.card.samples3d', {
              n: data.trajectory?.samples ?? 0
            })}
          </i>
        </span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-b.scurve.card.missionDistance')}</span><span class="cv">
          {fmt(data.metrics?.mission_distance_m, 2)} <i>m</i>
        </span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-b.scurve.card.trajectoryLength')}</span><span class="cv">
          {fmt(data.metrics?.trajectory_distance_m, 2)} <i>m</i>
        </span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-b.scurve.card.peakSpeed')}</span><span class="cv">
          {fmt(data.metrics?.peak_speed_mps, 3)}
          <i>
            {t('full.full-analysis-b.scurve.card.peakSpeedDetail', {
              v: fmt(data.metrics?.peak_horizontal_speed_mps, 2)
            })}
          </i>
        </span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-b.scurve.card.peakAccel')}</span><span class="cv">
          {fmt(data.metrics?.peak_accel_mps2, 3)} <i>m/s²</i>
        </span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-b.scurve.card.peakJerk')}</span><span class="cv">
          {fmt(data.metrics?.peak_jerk_mps3, 3)} <i>m/s³</i>
        </span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-b.scurve.card.climbDescent')}</span><span class="cv">
          {fmt(data.metrics?.peak_climb_mps, 2)} / {fmt(data.metrics?.peak_descent_mps, 2)} <i>m/s</i>
        </span>
      </div>
    </div>

    <div class="panel">
      <div class="ph">{t('full.full-analysis-b.scurve.chart3d.title')}</div>
      <AnalysisChart title="" xLabel="East (m)" yLabel="North (m)" series={horizSeries} height={230} />
    </div>
    <div class="grid">
      <div class="panel">
        <div class="ph">{t('full.full-analysis-b.scurve.chart.altTitle')}</div>
        <AnalysisChart
          title=""
          xLabel={t('full.full-analysis-b.scurve.chart.xTime')}
          yLabel="Up (m)"
          series={altSeries}
          height={160}
        />
      </div>
      <div class="panel">
        <div class="ph">{t('full.full-analysis-b.scurve.chart.velTitle')}</div>
        <AnalysisChart
          title=""
          xLabel={t('full.full-analysis-b.scurve.chart.xTime')}
          yLabel="m/s"
          series={velSeries}
          height={160}
        />
      </div>
      <div class="panel">
        <div class="ph">{t('full.full-analysis-b.scurve.chart.accTitle')}</div>
        <AnalysisChart
          title=""
          xLabel={t('full.full-analysis-b.scurve.chart.xTime')}
          yLabel="m/s²"
          series={accSeries}
          height={160}
        />
      </div>
      <div class="panel">
        <div class="ph">{t('full.full-analysis-b.scurve.chart.jerkTitle')}</div>
        <AnalysisChart
          title=""
          xLabel={t('full.full-analysis-b.scurve.chart.xTime')}
          yLabel="m/s³"
          series={jerk3dSeries}
          height={160}
        />
      </div>
    </div>

    <div class="panel">
      <div class="ph">{t('full.full-analysis-b.scurve.chart.curve1dTitle')}</div>
      <div class="grid">
        <div class="panel inner">
          <div class="ph">{t('full.full-analysis-b.scurve.chart.posTitle')}</div>
          <AnalysisChart
            title=""
            xLabel={t('full.full-analysis-b.scurve.chart.xTime')}
            yLabel="m"
            series={pos1dSeries}
            height={150}
          />
        </div>
        <div class="panel inner">
          <div class="ph">{t('full.full-analysis-b.scurve.chart.vel1dTitle')}</div>
          <AnalysisChart
            title=""
            xLabel={t('full.full-analysis-b.scurve.chart.xTime')}
            yLabel="m/s"
            series={vel1dSeries}
            height={150}
          />
        </div>
        <div class="panel inner">
          <div class="ph">{t('full.full-analysis-b.scurve.chart.acc1dTitle')}</div>
          <AnalysisChart
            title=""
            xLabel={t('full.full-analysis-b.scurve.chart.xTime')}
            yLabel="m/s²"
            series={acc1dSeries}
            height={150}
          />
        </div>
        <div class="panel inner">
          <div class="ph">{t('full.full-analysis-b.scurve.chart.jerk1dTitle')}</div>
          <AnalysisChart
            title=""
            xLabel={t('full.full-analysis-b.scurve.chart.xTime')}
            yLabel="m/s³"
            series={jerk1dSeries}
            height={150}
          />
        </div>
        <div class="panel inner">
          <div class="ph">{t('full.full-analysis-b.scurve.chart.snapTitle')}</div>
          <AnalysisChart
            title=""
            xLabel={t('full.full-analysis-b.scurve.chart.xTime')}
            yLabel="m/s⁴"
            series={snap1dSeries}
            height={150}
          />
        </div>
      </div>
    </div>

    <div class="panel">
      <div class="ph">
        {t('full.full-analysis-b.scurve.legs.title')}
      </div>
      <div class="tblwrap">
        <table class="tbl">
          <thead>
            <tr>
              <th>{t('full.full-analysis-b.scurve.th.leg')}</th><th>{t('full.full-analysis-b.scurve.th.start')}</th><th>
                {t('full.full-analysis-b.scurve.th.end')}
              </th><th>{t('full.full-analysis-b.scurve.th.distance')}</th><th>
                {t('full.full-analysis-b.scurve.th.duration')}
              </th><th>{t('full.full-analysis-b.scurve.th.startTime')}</th><th>
                {t('full.full-analysis-b.scurve.th.samples')}
              </th><th>{t('full.full-analysis-b.scurve.th.peakSpeed')}</th><th>
                {t('full.full-analysis-b.scurve.th.peakAccel')}
              </th><th>{t('full.full-analysis-b.scurve.th.peakJerk')}</th><th>
                {t('full.full-analysis-b.scurve.th.peakSnap')}
              </th>
            </tr>
          </thead>
          <tbody>
            {#each data.legs ?? [] as leg, i (i)}
              <tr>
                <td class="mono">Leg {leg.index ?? i + 1}</td>
                <td class="mono">{fmtWp(leg.from)}</td>
                <td class="mono">{fmtWp(leg.to)}</td>
                <td>{fmt(leg.distance_m, 2)}</td>
                <td>{fmt(leg.duration_s, 3)}</td>
                <td>{fmt(leg.t0_s, 3)}</td>
                <td>{leg.samples_1d ?? '—'}</td>
                <td>{fmt(leg.peaks?.speed_mps, 3)}</td>
                <td>{fmt(leg.peaks?.accel_mps2, 3)}</td>
                <td>{fmt(leg.peaks?.jerk_mps3, 3)}</td>
                <td>{fmt(leg.peaks?.snap_mps4, 3)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      <div class="dim small">
        {t('full.full-analysis-b.scurve.legs.foot', {
          steps: (data.metrics?.reached_steps ?? []).join(', ') || '—'
        })}
      </div>
    </div>

    <div class="panel">
      <div class="ph">
        {t('full.full-analysis-b.scurve.export.title')}
      </div>
      <div class="acts">
        <button class="btn" onclick={() => void copySummary()}>
          {t('full.full-analysis-b.scurve.export.copySummary')}
        </button>
        <button class="btn" onclick={downloadJson}>{t('full.full-analysis-b.scurve.export.downloadJson')}</button>
        <button class="btn" onclick={downloadTrajCsv}>{t('full.full-analysis-b.scurve.export.downloadTraj')}</button>
        <button class="btn" onclick={downloadCurvesCsv}>
          {t('full.full-analysis-b.scurve.export.downloadCurves')}
        </button>
        <button class="btn" onclick={downloadSummaryTxt}>
          {t('full.full-analysis-b.scurve.export.downloadSummary')}
        </button>
      </div>
    </div>
  {:else if job?.status !== 'running' && job?.status !== 'error'}
    <div class="hint">
      {t('full.full-analysis-b.scurve.intro.hint')}
    </div>
  {/if}
</div>

<style>
  .scv {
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
    gap: 5px 7px;
    padding: 6px 8px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 5px;
  }
  .plabel {
    color: #8ea4b5;
    white-space: nowrap;
  }
  .sp {
    flex: 1 1 auto;
  }
  .logline {
    font-size: 10px;
    line-height: 1.5;
    padding: 0 2px;
    word-break: break-all;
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
  .btn.on {
    color: #9fd0ff;
    border-color: #2f6fa8;
    background: #0e1d2b;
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
    background: #0e1a24;
    border: 1px solid #1b2a36;
    border-radius: 2px;
    margin-top: 4px;
    overflow: hidden;
  }
  .prog i {
    display: block;
    height: 100%;
    background: #4aa3ff;
    transition: width 0.12s linear;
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
  .cv i {
    font-style: normal;
    font-weight: 400;
    font-size: 9px;
    color: #5d7486;
  }
  .panel {
    min-width: 0;
    padding: 6px 8px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
  }
  .panel.inner {
    background: #080d13;
    border-color: #101a24;
    padding: 4px 6px;
  }
  .ph {
    color: #8ea4b5;
    font-size: 10.5px;
    margin-bottom: 3px;
    line-height: 1.5;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(300px, 1fr));
    gap: 7px;
  }
  .wpgrid {
    display: flex;
    flex-wrap: wrap;
    gap: 7px 12px;
    align-items: flex-start;
  }
  .wptbl {
    width: auto;
    flex: 0 1 auto;
  }
  .wptbl th {
    white-space: nowrap;
  }
  .wpn {
    width: 72px;
    font: inherit;
    font-size: 11px;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 4px;
  }
  .pgrid {
    flex: 1 1 260px;
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(168px, 1fr));
    gap: 4px 9px;
  }
  .pgrid label {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 3px 4px;
    color: #8ea4b5;
    line-height: 1.4;
  }
  .pgrid label.chk {
    color: #b8c7d6;
  }
  .pgrid input[type='number'] {
    width: 68px;
    font: inherit;
    font-size: 11px;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 4px;
  }
  .adv {
    margin-top: 6px;
    padding-top: 4px;
    border-top: 1px dashed #14222d;
  }
  .adv summary {
    cursor: pointer;
    color: #8ea4b5;
    line-height: 1.6;
    margin-bottom: 4px;
  }
  .adv .small {
    margin-top: 4px;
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
    padding: 2px 7px 2px 0;
    border-bottom: 1px solid #14222d;
    white-space: nowrap;
  }
  .tbl td {
    padding: 2.5px 7px 2.5px 0;
    border-bottom: 1px solid #0f1c27;
    color: #9db1c2;
    white-space: nowrap;
  }
  .tbl .mono {
    font-family: ui-monospace, Consolas, monospace;
    color: #b8c7d6;
  }
  .acts {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-top: 5px;
  }
</style>
