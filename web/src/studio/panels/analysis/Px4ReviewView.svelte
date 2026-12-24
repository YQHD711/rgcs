<script lang="ts">
  /**
   * PX4 飞行回顾（PX4 Review）原生视图：总览、自动检查、模式/事件与主要曲线。
   *
   * 数据来自 log.analyze("px4_review")（crates/logtools/src/px4_review.rs，schema v1）：
   * - summary：时长/解锁/飞行、高度与速度、距离、电池、执行器、振动、EKF、GPS、RC、CPU、事件计数；
   * - checks：12 条固定检查（ok/info/warn/error；detail 可折叠）；warnings：缺失/回退/非有限说明；
   * - modes：模式分段；events.text：窗口内文本事件（≤50 条）；
   * - charts：attitude/altitude/velocity/battery/actuators/vibration/ekf/gps/rc/cpu，序列等长、每序列 ≤ max_points，非有限为 null。
   *
   * 本视图只读：不发参数、不写飞控、不上传日志。PX4 日志目录（QGroundControl/Logs，界面简称 PX4 日志）仅只读列出并只读打开 .ulg（不复制/不修改/不删除原文件）。
   * 时间区间由工具页 TimeRangeBrush 经 runAnalysis 自动注入；本视图不重复传 time_start_s/time_end_s。
   * 自动运行：当前日志为 .ulg 且 logPath 变化/首次挂载时自动跑一次（lastKey 防重复）；也可点「重新分析」。
   */
  import { onMount, onDestroy, untrack } from 'svelte';
  import {
    analysisState,
    runAnalysis,
    cancelAnalysis,
    runAuxAnalysis,
    cancelAuxAnalysis
  } from '../../analysisFeed.svelte.ts';
  import { logState, requestList, requestQgcList, openQgcLog, openFile } from '../../logFeed';
  import { buildCatalog, loadHiddenKeys, visibleEntries } from '../../logCatalog';
  import AnalysisChart from './AnalysisChart.svelte';
  import LogReview from '../LogReview.svelte';
  import { reviewTimeline } from '../../reviewTimeline';
  import LogEventFilter, { matchesLogEvent, type EventFilter } from '../LogEventFilter.svelte';
  import type { AnalysisChartSeries } from './chartTypes';
  import { copyText, downloadText } from './analysisExport';
  import { currentLocale, t, type MessageKey } from '../../../lib/i18n/lang.svelte';
  import {
    chartLabels,
    SERIES_BUILDERS,
    buildAccelSeries,
    buildActuatorSeries,
    buildAltitudeSeries,
    buildAttitudeSeries,
    buildBattConsumedSeries,
    buildBattPowerSeries,
    buildBattRemainSeries,
    buildBattVoltSeries,
    buildCpuSeries,
    buildEkfSeries,
    buildGpsAccSeries,
    buildGpsFixSeries,
    buildGpsSatSeries,
    buildGyroSeries,
    buildRcChannelSeries,
    buildRcRssiSeries,
    buildVelocitySeries,
    buildVzSeries,
    isNum,
    type ChartKey,
    type Px4Charts
  } from './px4Charts';

  let {
    logPath,
    logKind,
    onLocate,
    eventFilter = $bindable({ query: '', severity: '' })
  }: {
    logPath: string;
    logKind: string;
    onLocate?: (timeUs: number, label: string) => void;
    eventFilter?: EventFilter;
  } = $props();

  type N = number | null;

  interface Px4Parse {
    resync_bytes: number;
    unknown_type: number;
    truncated: number;
    malformed_fmt: number;
    length_mismatch: number;
  }
  interface Px4Log {
    kind: string;
    start_s: number;
    end_s: number;
    duration_s: number;
    info: Record<string, string>;
    records: number;
    topics: number;
    param_count: number;
    parse: Px4Parse;
  }
  interface Px4Window {
    start_s: number;
    end_s: number;
    duration_s: number;
    whole: boolean;
    requested_start_s: N;
    requested_end_s: N;
    clipped: boolean;
  }
  interface Px4BatterySummary {
    min_voltage_v: N;
    max_voltage_v: N;
    min_cell_voltage_v: N;
    cells: N;
    max_cell_delta_v: N;
    max_current_a: N;
    mean_current_a: N;
    max_power_w: N;
    consumed_mah: N;
    remaining_start_pct: N;
    remaining_min_pct: N;
    sample_count: number;
  }
  interface Px4ActuatorsSummary {
    source: string;
    unit: string;
    channels: number;
    max_pct: N;
    mean_pct: N;
    min_channel_mean_pct: N;
    max_channel_mean_pct: N;
    imbalance_pct: N;
    saturation_time_pct: N;
    sample_count: number;
  }
  interface Px4VibrationSummary {
    source: string;
    accel_clip_total: N;
    gyro_clip_total: N;
    accel_vibration_metric_max: N;
    gyro_vibration_metric_max: N;
    vibe_max: N;
    accel_rms_mps2: N;
    accel_max_mps2: N;
    gyro_max_rads: N;
  }
  interface Px4EkfSummary {
    source: string;
    ratios: Record<string, N>;
    max_ratio: N;
    max_ratio_field: string | null;
    over_one_fields: string[];
    non_finite_samples: number;
  }
  interface Px4GpsSummary {
    source: string;
    min_sats: N;
    max_sats: N;
    mean_sats: N;
    max_eph_m: N;
    max_epv_m: N;
    fix_types: number[];
    has_3d_fix: boolean;
    sample_count: number;
  }
  interface Px4RcSummary {
    source: string;
    channel_count: N;
    rssi_min: N;
    rssi_max: N;
    rc_lost_any: boolean;
    sample_count: number;
  }
  interface Px4CpuSummary {
    max_load_pct: N;
    mean_load_pct: N;
    max_ram_pct: N;
    sample_count: number;
  }
  interface Px4EventSummary {
    text_total: number;
    text_errors: number;
    text_warnings: number;
    failsafe_triggered: boolean | null;
  }
  interface Px4Summary {
    duration_s: N;
    armed_s: N;
    flight_s: N;
    mode_count: number;
    max_altitude_m: N;
    min_altitude_m: N;
    max_horizontal_speed_mps: N;
    max_climb_mps: N;
    max_sink_mps: N;
    distance_m: N;
    altitude_source: string | null;
    battery: Px4BatterySummary | null;
    actuators: Px4ActuatorsSummary | null;
    vibration: Px4VibrationSummary | null;
    ekf: Px4EkfSummary | null;
    gps: Px4GpsSummary | null;
    rc: Px4RcSummary | null;
    cpu: Px4CpuSummary | null;
    events: Px4EventSummary;
  }
  interface Px4Mode {
    name: string;
    code: number;
    start_s: number;
    end_s: number;
    duration_s: number;
  }
  interface Px4Check {
    id: string;
    title: string;
    severity: string;
    message: string;
    detail?: string | null;
  }
  interface Px4TextEvent {
    t_s: number;
    level: string;
    message: string;
  }
  interface Px4ReviewData {
    schema: number;
    kind: string;
    model?: string;
    log: Px4Log;
    window: Px4Window;
    summary: Px4Summary;
    modes: Px4Mode[];
    checks: Px4Check[];
    events?: { text?: Px4TextEvent[]; failsafe_time_us?: number | null };
    charts: Px4Charts;
    warnings: string[];
  }

  // ---- PX4 日志聚合选择器（本机日志目录 + QGroundControl/Logs，按内容 kind==='ulog'）：200 ms 轮询镜像 ----
  interface Px4PickEntry {
    key: string;
    source: 'app' | 'qgc';
    name: string;
    size: number;
    mtime: number;
  }
  interface QgcSnapshot {
    loading: boolean;
    loaded: boolean;
    available: boolean;
    directory: string;
    entries: { name: string; size: number; mtime: number; kind: string }[];
    error: string;
  }
  let qgc = $state<QgcSnapshot>({
    loading: true,
    loaded: false,
    available: false,
    directory: '',
    entries: [],
    error: ''
  });
  let px4Picks = $state<Px4PickEntry[]>([]);
  let pickOpening = $state('');
  /** 上一次通过下拉选择的来源：同名文件同时存在于两处时用于高亮正确条目。 */
  let lastPickSource = $state<'app' | 'qgc' | ''>('');
  let logErr = $state('');
  let logLoading = $state(false);
  type PickErr = { sort: 'log'; msg: string } | { sort: 'channel' };
  let pickError = $state<PickErr | null>(null);
  const pickErrorText = $derived.by(() => {
    if (pickError === null) return '';
    return pickError.sort === 'log'
      ? t('full.full-analysis-a.px4.openFailed', { msg: pickError.msg })
      : t('full.full-analysis-a.px4.channelDown');
  });

  function syncQgc(): void {
    const q = logState.qgc;
    if (!q) return;
    const next: QgcSnapshot = {
      loading: q.loading === true,
      loaded: q.loaded === true,
      available: q.available === true,
      directory: q.directory ?? '',
      error: q.error ?? '',
      entries: Array.isArray(q.entries)
        ? q.entries.map((e) => ({
            name: e.name,
            size: e.size,
            mtime: e.mtime,
            kind: (e as { kind?: string }).kind ?? ''
          }))
        : []
    };
    qgc = next;
    // 聚合：本机日志目录文件 + QGroundControl/Logs，按内容 kind==='ulog' 筛 PX4 日志；过滤「仅从列表移除」的隐藏项。
    const hidden = new Set(loadHiddenKeys());
    const cat = visibleEntries(buildCatalog(logState.files, next.entries), hidden).filter((e) => e.firmware === 'px4');
    px4Picks = cat
      .map((e) => ({ key: e.key, source: e.source, name: e.name, size: e.size, mtime: e.mtime }))
      .sort((a, b) => b.mtime - a.mtime || a.name.localeCompare(b.name));
    logErr = logState.error ?? '';
    logLoading = logState.loading === true;
    if (pickOpening !== '' && !logLoading && logErr !== '') {
      pickError = { sort: 'log', msg: logErr };
      pickOpening = '';
    }
  }

  /** 下拉只列 PX4 日志（ulog）；AP .bin 请在「文件」页 →「ArduPilot 日志」打开。 */
  const px4PickCount = $derived(px4Picks.length);
  const px4Note = $derived.by(() => {
    if (pickOpening !== '' && logLoading) return t('full.full-analysis-a.px4.opening', { name: pickOpening });
    if (pickError !== null) return pickErrorText;
    if (qgc.error !== '' && px4Picks.length === 0)
      return t('full.full-analysis-a.px4.qgcErrorHint', { error: qgc.error });
    if (qgc.error !== '' && pickOpening === '' && logErr !== '')
      return t('full.full-analysis-a.px4.qgcError', { error: qgc.error });
    if (px4Picks.length === 0) {
      if (logLoading || (qgc.loading && !qgc.loaded)) return t('full.full-analysis-a.px4.readingLogs');
      return t('full.full-analysis-a.px4.noLogsLong');
    }
    return '';
  });
  function sourceLabel(s: 'app' | 'qgc'): string {
    return s === 'qgc' ? t('full.full-analysis-a.px4.dir.qgc') : t('full.full-analysis-a.px4.dir.local');
  }
  const px4SelectValue = $derived.by(() => {
    if (pickOpening !== '' && px4Picks.some((e) => e.key === pickOpening)) return pickOpening;
    const b = baseName(logPath);
    if (b === '') return '';
    const hit =
      (lastPickSource !== '' && px4Picks.find((e) => e.source === lastPickSource && e.name === b)) ||
      px4Picks.find((e) => e.name === b);
    return hit ? hit.key : '';
  });

  function refreshPx4List(): void {
    requestQgcList();
    requestList();
    syncQgc();
  }
  function pickPx4(e: Event): void {
    const key = (e.currentTarget as HTMLSelectElement).value;
    if (key === '' || pickOpening !== '') return;
    const entry = px4Picks.find((x) => x.key === key);
    if (!entry) return;
    pickError = null;
    pickOpening = key;
    lastPickSource = entry.source;
    const sent = entry.source === 'qgc' ? openQgcLog(entry.name) : openFile(entry.name);
    if (!sent) {
      pickOpening = '';
      pickError = { sort: 'channel' };
    }
    syncQgc();
  }

  // ---- 分析作业状态 ----
  let lastKey = '';
  let lastRunPath = $state('');
  let seenPath = $state('');
  type UiNote = { key: MessageKey; params?: Record<string, string | number> };
  let expNote = $state<UiNote | null>(null);
  const expNoteText = $derived(expNote === null ? '' : t(expNote.key, expNote.params));
  let showAllEvents = $state(false);

  const job = $derived(
    analysisState.current['px4_review'] ? analysisState.jobs[analysisState.current['px4_review']] : undefined
  );
  const data = $derived(job && job.status === 'done' ? (job.result as unknown as Px4ReviewData | null) : null);
  const isUlog = $derived(logKind === 'ulog' && logPath !== '');
  const running = $derived(job?.status === 'running');
  const stale = $derived(!!data && lastRunPath !== '' && lastRunPath !== logPath);
  const ch = $derived(data?.charts ?? null);
  const warnings = $derived(data?.warnings ?? []);
  const checks = $derived(data?.checks ?? []);
  const modes = $derived(data?.modes ?? []);
  const textEvents = $derived(data?.events?.text ?? []);
  const info = $derived(data?.log?.info ?? {});
  const infoEntries = $derived(Object.entries(info).filter(([, v]) => v !== ''));
  const exportName = $derived('PX4Review_' + exportStem(logPath) + '.json');

  function doRun(): void {
    if (!isUlog) return;
    lastKey = logPath;
    lastRunPath = logPath;
    expNote = null;
    runAnalysis('px4_review', {});
  }

  onMount(() => {
    syncQgc();
    requestQgcList();
    requestList();
    const timer = setInterval(syncQgc, 200);
    return () => clearInterval(timer);
  });
  onDestroy(() => {
    // 弹层高分辨率 aux 独立于主作业：卸载时单独取消（主作业仍按原逻辑取消）
    cancelActiveAux();
    cancelAnalysis('px4_review');
  });

  // 切换日志时清掉只属于旧日志的瞬时 UI 状态（结果是否过期由 stale 判定）。
  $effect(() => {
    if (seenPath !== logPath) {
      seenPath = logPath;
      pickOpening = '';
      pickError = null;
      expNote = null;
      showAllEvents = false;
    }
  });

  // 当前日志为 .ulg 且路径变化/首次挂载时自动运行一次；lastKey 防止 progress/结果更新触发重复运行。
  $effect(() => {
    if (logKind !== 'ulog' || logPath === '') {
      lastKey = '';
      return;
    }
    const key = logPath;
    if (key === lastKey) return;
    lastKey = key;
    untrack(() => doRun());
  });

  // ---- 工具函数 ----
  function fmt(v: N | undefined, d = 1): string {
    return isNum(v) ? v.toFixed(d) : '—';
  }
  function fmtInt(v: N | undefined): string {
    return isNum(v) ? Math.round(v).toLocaleString('en-US') : '—';
  }
  function pts(n: number): string {
    return t('full.full-analysis-a.px4.points', { n });
  }
  function fmtSize(v: N | undefined): string {
    if (!isNum(v) || v < 0) return '—';
    if (v >= 1024 * 1024) return (v / (1024 * 1024)).toFixed(2) + ' MB';
    if (v >= 1024) return (v / 1024).toFixed(1) + ' KB';
    return Math.round(v) + ' B';
  }
  function baseName(p: string): string {
    const parts = p.split(/[\\/]/);
    return parts[parts.length - 1] ?? '';
  }
  /** 导出用日志名：去掉末尾 .ulg（大小写不敏感）；其它情况保留完整 basename。 */
  function exportStem(p: string): string {
    const b = baseName(p) || 'log';
    return /\.ulg$/i.test(b) ? b.slice(0, -4) : b;
  }
  // ---- 检查项 ----
  type SevKey = 'error' | 'warn' | 'info' | 'ok';
  const SEV_KEYS: SevKey[] = ['error', 'warn', 'info', 'ok'];
  function sevClass(s: string): SevKey {
    return s === 'error' || s === 'warn' || s === 'ok' ? s : 'info';
  }
  function sevLabel(s: string): string {
    if (s === 'ok') return t('full.full-analysis-a.px4.sev.ok');
    if (s === 'info') return t('full.full-analysis-a.px4.sev.info');
    if (s === 'warn') return t('full.full-analysis-a.px4.sev.warn');
    if (s === 'error') return t('full.full-analysis-a.px4.sev.error');
    return s || t('full.full-analysis-a.px4.sev.info');
  }
  const sevCounts = $derived.by((): Record<SevKey, number> => {
    const c: Record<SevKey, number> = { error: 0, warn: 0, info: 0, ok: 0 };
    for (const x of checks) c[sevClass(x.severity)] += 1;
    return c;
  });

  // ---- 事件级别 ----
  function levelClass(lv: string): 'error' | 'warn' | 'info' {
    const v = (lv ?? '').toLowerCase();
    return v === 'error' ? 'error' : v === 'warn' || v === 'warning' ? 'warn' : 'info';
  }
  function levelLabel(lv: string): string {
    const v = levelClass(lv);
    return v === 'error'
      ? t('full.full-analysis-a.px4.level.error')
      : v === 'warn'
        ? t('full.full-analysis-a.px4.level.warn')
        : t('full.full-analysis-a.px4.level.info');
  }
  const EVENTS_TOP = 12;
  const filteredEvents = $derived(
    textEvents.filter((event) => matchesLogEvent(event.level, event.message, eventFilter))
  );
  const shownEvents = $derived(showAllEvents ? filteredEvents : filteredEvents.slice(0, EVENTS_TOP));

  // ---- 模式时间线 ----
  const MODE_COLORS = ['#4aa3ff', '#35d07f', '#ffb020', '#c77dff', '#7ad7f0', '#ff6b6b', '#e3b96e', '#a9bbc9'];
  function modeColor(i: number): string {
    return MODE_COLORS[i % MODE_COLORS.length];
  }
  function modeTitle(m: Px4Mode): string {
    return t('full.full-analysis-a.px4.modeTitle', {
      name: m.name,
      code: m.code,
      start: fmt(m.start_s, 2),
      end: fmt(m.end_s, 2),
      dur: fmt(m.duration_s, 2)
    });
  }

  // ---- 日志元信息 ----
  const parseNote = $derived.by(() => {
    const p = data?.log?.parse;
    if (!p) return '—';
    const parts: string[] = [];
    if (p.resync_bytes) parts.push('resync ' + p.resync_bytes + ' B');
    if (p.unknown_type) parts.push('unknown ' + p.unknown_type);
    if (p.truncated) parts.push('truncated ' + p.truncated);
    if (p.malformed_fmt) parts.push('malformed ' + p.malformed_fmt);
    if (p.length_mismatch) parts.push('length_mismatch ' + p.length_mismatch);
    return parts.length === 0
      ? t('full.full-analysis-a.px4.parse.ok')
      : t('full.full-analysis-a.px4.parse.bad', { parts: parts.join(' · ') });
  });
  const windowNote = $derived.by(() => {
    const w = data?.window;
    if (!w) return '';
    const bits: string[] = [w.whole ? t('full.full-analysis-a.px4.whole') : t('full.full-analysis-a.px4.partial')];
    if (w.clipped) bits.push(t('full.full-analysis-a.px4.windowClipped'));
    const hasReq = isNum(w.requested_start_s) || isNum(w.requested_end_s);
    if (hasReq)
      bits.push(
        t('full.full-analysis-a.px4.windowRequested', {
          start: fmt(w.requested_start_s, 2),
          end: fmt(w.requested_end_s, 2)
        })
      );
    return bits.join(' · ');
  });

  // ---- 总览卡片 ----
  interface Card {
    label: string;
    value: string;
    unit: string;
    sub: string;
  }
  const cards = $derived.by((): Card[] => {
    const d = data;
    if (!d || !d.summary) return [];
    const s = d.summary;
    const out: Card[] = [];
    out.push({
      label: t('full.full-analysis-a.card.analysisDur'),
      value: fmt(s.duration_s, 1),
      unit: 's',
      sub:
        (d.window?.whole ? t('full.full-analysis-a.px4.whole') : t('full.full-analysis-a.px4.partial')) +
        (d.window?.clipped ? ' · ' + t('full.full-analysis-a.px4.clipped') : '')
    });
    out.push({
      label: t('full.full-analysis-a.card.armedDur'),
      value: fmt(s.armed_s, 1),
      unit: 's',
      sub: isNum(s.armed_s) ? t('full.full-analysis-a.card.armedSubEst') : t('full.full-analysis-a.card.armedSubNone')
    });
    out.push({
      label: t('full.full-analysis-a.card.flightDur'),
      value: fmt(s.flight_s, 1),
      unit: 's',
      sub: isNum(s.flight_s) ? t('full.full-analysis-a.card.flightSub') : t('full.full-analysis-a.card.flightSubNone')
    });
    out.push({
      label: t('full.full-analysis-a.card.maxAlt'),
      value: fmt(s.max_altitude_m, 2),
      unit: 'm',
      sub: t('full.full-analysis-a.card.altSub', { min: fmt(s.min_altitude_m, 2) })
    });
    out.push({
      label: t('full.full-analysis-a.card.maxHvel'),
      value: fmt(s.max_horizontal_speed_mps, 2),
      unit: 'm/s',
      sub: t('full.full-analysis-a.card.hvelSub', { climb: fmt(s.max_climb_mps, 2), sink: fmt(s.max_sink_mps, 2) })
    });
    out.push({
      label: t('full.full-analysis-a.card.hdist'),
      value: fmt(s.distance_m, 1),
      unit: 'm',
      sub: t('full.full-analysis-a.card.hdistSub')
    });

    const b = s.battery;
    if (b) {
      const bits: string[] = [];
      // cells=0 表示 voltage_cell_v 字段存在但全 0（未知串数，核心口径），不能显示成 0S。
      if (isNum(b.cells) && b.cells > 0) bits.push(b.cells + 'S');
      else bits.push(t('full.full-analysis-a.card.cellsUnknown'));
      if (isNum(b.min_cell_voltage_v))
        bits.push(t('full.full-analysis-a.card.minCell', { v: fmt(b.min_cell_voltage_v, 2) }));
      bits.push(t('full.full-analysis-a.card.minRemain', { v: fmt(b.remaining_min_pct, 0) }));
      bits.push(t('full.full-analysis-a.card.consumed', { v: fmt(b.consumed_mah, 0) }));
      out.push({
        label: t('full.full-analysis-a.card.battMin'),
        value: fmt(b.min_voltage_v, 2),
        unit: 'V',
        sub: bits.join(' · ')
      });
    } else {
      out.push({
        label: t('full.full-analysis-a.card.battMin'),
        value: '—',
        unit: '',
        sub: t('full.full-analysis-a.card.noBattery')
      });
    }

    const a = s.actuators;
    if (a && a.channels > 0) {
      out.push({
        label: t('full.full-analysis-a.card.actPeak'),
        value: fmt(a.max_pct, 0),
        unit: '%',
        sub: t('full.full-analysis-a.card.actSub', {
          channels: a.channels,
          sat: fmt(a.saturation_time_pct, 1),
          imb: fmt(a.imbalance_pct, 1)
        })
      });
    } else if (a) {
      out.push({
        label: t('full.full-analysis-a.card.actPeak'),
        value: '—',
        unit: '',
        sub: t('full.full-analysis-a.card.actNoValid')
      });
    } else {
      out.push({
        label: t('full.full-analysis-a.card.actPeak'),
        value: '—',
        unit: '',
        sub: t('full.full-analysis-a.card.actNoData')
      });
    }

    const vb = s.vibration;
    if (vb) {
      const clipKnown = isNum(vb.accel_clip_total) || isNum(vb.gyro_clip_total);
      const clipTotal =
        (isNum(vb.accel_clip_total) ? vb.accel_clip_total : 0) + (isNum(vb.gyro_clip_total) ? vb.gyro_clip_total : 0);
      const bits: string[] = [];
      if (clipKnown)
        bits.push(
          t('full.full-analysis-a.card.vibClip', {
            accel: fmtInt(vb.accel_clip_total),
            gyro: fmtInt(vb.gyro_clip_total)
          })
        );
      if (isNum(vb.accel_vibration_metric_max))
        bits.push(t('full.full-analysis-a.card.vibAccelMetric', { v: fmt(vb.accel_vibration_metric_max, 1) }));
      if (isNum(vb.gyro_vibration_metric_max))
        bits.push(t('full.full-analysis-a.card.vibGyroMetric', { v: fmt(vb.gyro_vibration_metric_max, 2) }));
      if (isNum(vb.vibe_max)) bits.push('vibe ' + fmt(vb.vibe_max, 1));
      if (isNum(vb.accel_rms_mps2)) bits.push('accel RMS ' + fmt(vb.accel_rms_mps2, 2) + ' m/s²');
      out.push({
        label: t('full.full-analysis-a.card.vibClipLabel'),
        value: clipKnown ? fmtInt(clipTotal) : '—',
        unit: clipKnown ? t('full.full-analysis-a.px4.unit.events') : '',
        sub: bits.join(' · ')
      });
    } else {
      out.push({
        label: t('full.full-analysis-a.card.vibClipLabel'),
        value: '—',
        unit: '',
        sub: t('full.full-analysis-a.card.noVibration')
      });
    }

    const e = s.ekf;
    if (e) {
      const bits: string[] = [];
      if (isNum(e.max_ratio)) bits.push(t('full.full-analysis-a.card.ekfField', { field: e.max_ratio_field || '—' }));
      const over = e.over_one_fields ?? [];
      bits.push(
        t('full.full-analysis-a.card.ekfOver', {
          fields:
            over.length > 0 ? over.join(t('full.full-analysis-a.listSep')) : t('full.full-analysis-a.card.ekfOverNone')
        })
      );
      if ((e.non_finite_samples ?? 0) > 0)
        bits.push(t('full.full-analysis-a.card.ekfNonFinite', { n: e.non_finite_samples }));
      out.push({
        label: t('full.full-analysis-a.card.ekfMax'),
        value: fmt(e.max_ratio, 2),
        unit: '',
        sub: bits.join(' · ')
      });
    } else {
      out.push({
        label: t('full.full-analysis-a.card.ekfMax'),
        value: '—',
        unit: '',
        sub: t('full.full-analysis-a.card.ekfNoData')
      });
    }

    const g = s.gps;
    if (g) {
      const val = isNum(g.min_sats) || isNum(g.max_sats) ? fmt(g.min_sats, 0) + '–' + fmt(g.max_sats, 0) : '—';
      const fixes = (g.fix_types ?? []).join('/');
      out.push({
        label: t('full.full-analysis-a.card.gps'),
        value: val,
        unit: t('full.full-analysis-a.px4.unit.sats'),
        sub: t('full.full-analysis-a.card.gpsSub', {
          eph: fmt(g.max_eph_m, 2),
          epv: fmt(g.max_epv_m, 2),
          fix: fixes || '—',
          fix3d: g.has_3d_fix ? t('full.full-analysis-a.card.gps3d') : t('full.full-analysis-a.card.gpsNo3d'),
          samples: fmtInt(g.sample_count)
        })
      });
    } else {
      out.push({
        label: t('full.full-analysis-a.card.gps'),
        value: '—',
        unit: '',
        sub: t('full.full-analysis-a.card.gpsNoData')
      });
    }

    const rc = s.rc;
    if (rc) {
      const rssi = isNum(rc.rssi_min) || isNum(rc.rssi_max) ? fmt(rc.rssi_min, 0) + ' ~ ' + fmt(rc.rssi_max, 0) : '—';
      out.push({
        label: t('full.full-analysis-a.card.rc'),
        value: fmt(rc.channel_count, 0),
        unit: t('full.full-analysis-a.px4.unit.channels'),
        sub: t('full.full-analysis-a.card.rcSub', {
          rssi,
          lost: rc.rc_lost_any ? t('full.full-analysis-a.card.rcLostSeen') : t('full.full-analysis-a.card.rcLostNone'),
          source: rc.source || '—'
        })
      });
    } else {
      out.push({
        label: t('full.full-analysis-a.card.rc'),
        value: '—',
        unit: '',
        sub: t('full.full-analysis-a.card.rcNoData')
      });
    }

    const cpu = s.cpu;
    if (cpu) {
      out.push({
        label: t('full.full-analysis-a.card.cpuPeak'),
        value: fmt(cpu.max_load_pct, 1),
        unit: '%',
        sub: t('full.full-analysis-a.card.cpuSub', {
          mean: fmt(cpu.mean_load_pct, 1),
          ram: fmt(cpu.max_ram_pct, 1)
        })
      });
    } else {
      out.push({
        label: t('full.full-analysis-a.card.cpuPeak'),
        value: '—',
        unit: '',
        sub: t('full.full-analysis-a.card.cpuNoData')
      });
    }

    const mnames = modes.slice(0, 4).map((m) => m.name);
    out.push({
      label: t('full.full-analysis-a.card.modeSegs'),
      value: fmtInt(s.mode_count),
      unit: t('full.full-analysis-a.px4.unit.segments'),
      sub:
        mnames.length > 0
          ? mnames.join(' → ') + (modes.length > 4 ? ' → …' : '')
          : t('full.full-analysis-a.card.noModes')
    });

    const ev = s.events;
    if (ev) {
      const fs =
        ev.failsafe_triggered === null || ev.failsafe_triggered === undefined
          ? t('full.full-analysis-a.card.evUnknown')
          : ev.failsafe_triggered
            ? t('full.full-analysis-a.card.evTriggered')
            : t('full.full-analysis-a.card.evNotTriggered');
      out.push({
        label: t('full.full-analysis-a.card.textEvents'),
        value: fmtInt(ev.text_total),
        unit: t('full.full-analysis-a.px4.unit.entries'),
        sub: t('full.full-analysis-a.card.eventsSub', {
          errors: fmtInt(ev.text_errors),
          warnings: fmtInt(ev.text_warnings),
          fs
        })
      });
    }

    return out;
  });

  // 曲线 builders、18 张图的 key/labels 在 ./px4Charts.ts（纯函数，node --test 覆盖）。
  const localizedChartLabels = $derived(chartLabels(currentLocale()));

  // 主界面：用主 data.charts 走同一套 builder（与改造前口径完全一致）
  const attitudeSeries = $derived(buildAttitudeSeries(ch, currentLocale()));
  const altitudeSeries = $derived(buildAltitudeSeries(ch, currentLocale()));
  const vzSeries = $derived(buildVzSeries(ch, currentLocale()));
  const velocitySeries = $derived(buildVelocitySeries(ch, currentLocale()));
  const battVoltSeries = $derived(buildBattVoltSeries(ch, currentLocale()));
  const battPowerSeries = $derived(buildBattPowerSeries(ch, currentLocale()));
  const battRemainSeries = $derived(buildBattRemainSeries(ch, currentLocale()));
  const battConsumedSeries = $derived(buildBattConsumedSeries(ch, currentLocale()));
  const actuatorSeries = $derived(buildActuatorSeries(ch, currentLocale()));
  const actuatorUnit = $derived(
    ch?.actuators?.unit === 'pwm_us' ? 'PWM µs' : t('full.full-analysis-a.px4.actuatorUnitPct')
  );
  const actuatorYLabel = $derived(ch?.actuators?.unit === 'pwm_us' ? 'PWM µs' : '%');
  const accelSeries = $derived(buildAccelSeries(ch, currentLocale()));
  const gyroSeries = $derived(buildGyroSeries(ch, currentLocale()));
  const ekfSeries = $derived(buildEkfSeries(ch, currentLocale()));
  const gpsSatSeries = $derived(buildGpsSatSeries(ch, currentLocale()));
  const gpsAccSeries = $derived(buildGpsAccSeries(ch, currentLocale()));
  const gpsFixSeries = $derived(buildGpsFixSeries(ch, currentLocale()));
  const rcChannelSeries = $derived(buildRcChannelSeries(ch, currentLocale()));
  const rcRssiSeries = $derived(buildRcRssiSeries(ch, currentLocale()));
  const cpuSeries = $derived(buildCpuSeries(ch, currentLocale()));

  // ---- 弹层高分辨率（aux 请求）：独立于主作业 / 主 data；失败保留本地缩放 ----
  interface ChartRange {
    series: AnalysisChartSeries[];
    start: number;
    end: number;
  }
  /** 当前在途的 aux 高分辨率请求（含 generation，用于丢弃迟到结果）。 */
  let auxActive: { gen: number; reqId: string } | null = null;
  let auxGen = 0;
  let lastMainData: Px4ReviewData | null = null;

  /** 取消在途 aux（新请求 / 主 data 变化 / 卸载时）；generation 递增让旧回调静默作废。 */
  function cancelActiveAux(): void {
    if (auxActive === null) return;
    const rec = auxActive;
    auxActive = null;
    auxGen += 1;
    cancelAuxAnalysis(rec.reqId);
  }

  // 主 data 变化（重新分析 / 切日志 / 时间窗变化）→ 取消在途 aux；弹层由组件在 series 变化时自动关闭/重置。
  // 用对象引用守卫：aux 结果只写独立 aux job，不会让主 data 引用变化而误取消自身。
  $effect(() => {
    const d = data;
    if (d !== lastMainData) {
      lastMainData = d;
      cancelActiveAux();
    }
  });

  /** 把 [startS,endS] 夹到主分析窗口并保证 end>start（至少约 1 ms 或窗口的很小一段）。 */
  function clampAuxRange(d: Px4ReviewData, startS: number, endS: number): [number, number] | null {
    const w = d.window;
    if (!Number.isFinite(w.start_s) || !Number.isFinite(w.end_s) || !(w.end_s > w.start_s)) return null;
    let a = Number.isFinite(startS) ? startS : w.start_s;
    let b = Number.isFinite(endS) ? endS : w.end_s;
    if (a > b) {
      const t = a;
      a = b;
      b = t;
    }
    a = Math.max(w.start_s, Math.min(w.end_s, a));
    b = Math.max(w.start_s, Math.min(w.end_s, b));
    const span = w.end_s - w.start_s;
    const minSpan = Math.min(0.001, span);
    if (b - a < minSpan) {
      const mid = (a + b) / 2;
      a = Math.max(w.start_s, mid - minSpan / 2);
      b = Math.min(w.end_s, a + minSpan);
      a = Math.max(w.start_s, b - minSpan);
    }
    return b > a ? [a, b] : null;
  }

  /**
   * AnalysisChart 的 loadRange 实现（PX4 专用）：
   * - 夹到主分析窗口 → runAuxAnalysis('px4_review', {time_start_s,time_end_s,max_points:2000})；
   * - 成功后用同一 builder 从 aux.charts 构造该图 series，返回 {series, start, end}；
   * - 新请求会 cancel 上一个 aux；被取消/被新请求取代的旧调用静默作废（永不 settle，避免旧提示/旧图）；
   * - 真正的后端失败/空数据 → reject（组件保留本地缩放并显示失败提示）；主 data/job 完全不动。
   */
  async function loadAuxRange(key: ChartKey, startS: number, endS: number): Promise<ChartRange | null> {
    const d = data;
    if (!d) throw new Error(t('full.full-analysis-a.px4.aux.noMain'));
    if (auxActive !== null) cancelActiveAux();
    const range = clampAuxRange(d, startS, endS);
    if (range === null) throw new Error(t('full.full-analysis-a.px4.aux.badRange'));
    const my = ++auxGen;
    const { reqId, promise } = runAuxAnalysis('px4_review', {
      time_start_s: range[0],
      time_end_s: range[1],
      max_points: 2000
    });
    const rec = { gen: my, reqId };
    auxActive = rec;
    try {
      const aux = (await promise) as unknown as Px4ReviewData | null;
      if (auxActive !== rec || auxGen !== my) return await new Promise<never>(() => {});
      auxActive = null;
      if (!aux || !aux.charts || !aux.window) throw new Error(t('full.full-analysis-a.px4.aux.empty'));
      const series = SERIES_BUILDERS[key](aux.charts, currentLocale());
      if (!Array.isArray(series) || series.length === 0) {
        throw new Error(t('full.full-analysis-a.px4.aux.noData'));
      }
      return { series, start: aux.window.start_s, end: aux.window.end_s };
    } catch (err) {
      if (auxActive !== rec || auxGen !== my) return await new Promise<never>(() => {});
      auxActive = null;
      throw err;
    }
  }

  /** 18 张图各一个稳定身份的 loadRange 回调（不随渲染重建，避免弹层因 prop 身份变化被重置）。 */
  const LOAD_RANGE: Record<ChartKey, (startS: number, endS: number) => Promise<ChartRange | null>> = {
    attitude: (s, e) => loadAuxRange('attitude', s, e),
    altitude: (s, e) => loadAuxRange('altitude', s, e),
    vz: (s, e) => loadAuxRange('vz', s, e),
    velocity: (s, e) => loadAuxRange('velocity', s, e),
    battVolt: (s, e) => loadAuxRange('battVolt', s, e),
    battPower: (s, e) => loadAuxRange('battPower', s, e),
    battRemain: (s, e) => loadAuxRange('battRemain', s, e),
    battConsumed: (s, e) => loadAuxRange('battConsumed', s, e),
    actuators: (s, e) => loadAuxRange('actuators', s, e),
    accel: (s, e) => loadAuxRange('accel', s, e),
    gyro: (s, e) => loadAuxRange('gyro', s, e),
    ekf: (s, e) => loadAuxRange('ekf', s, e),
    gpsSat: (s, e) => loadAuxRange('gpsSat', s, e),
    gpsAcc: (s, e) => loadAuxRange('gpsAcc', s, e),
    gpsFix: (s, e) => loadAuxRange('gpsFix', s, e),
    rcChannel: (s, e) => loadAuxRange('rcChannel', s, e),
    rcRssi: (s, e) => loadAuxRange('rcRssi', s, e),
    cpu: (s, e) => loadAuxRange('cpu', s, e)
  };

  // ---- 导出 ----
  function jsonText(): string {
    return data ? JSON.stringify(data, null, 2) : '';
  }
  function summaryText(): string {
    const d = data;
    if (!d) return '';
    const s = d.summary;
    const lines: string[] = [];
    lines.push(t('full.full-analysis-a.px4.summary.title', { name: baseName(logPath) || 'log' }));
    lines.push(
      t('full.full-analysis-a.px4.summary.window', {
        start: fmt(d.window.start_s, 2),
        end: fmt(d.window.end_s, 2),
        dur: fmt(d.window.duration_s, 2),
        scope: d.window.whole ? t('full.full-analysis-a.px4.summary.wholeShort') : t('full.full-analysis-a.px4.partial')
      })
    );
    lines.push(
      t('full.full-analysis-a.px4.summary.flight', {
        armed: fmt(s.armed_s, 1),
        flight: fmt(s.flight_s, 1),
        modes: fmtInt(s.mode_count)
      })
    );
    lines.push(
      t('full.full-analysis-a.px4.summary.extremes', {
        alt: fmt(s.max_altitude_m, 2),
        speed: fmt(s.max_horizontal_speed_mps, 2),
        dist: fmt(s.distance_m, 1)
      })
    );
    if (s.battery) {
      lines.push(
        t('full.full-analysis-a.px4.summary.battery', {
          min: fmt(s.battery.min_voltage_v, 2),
          cell: fmt(s.battery.min_cell_voltage_v, 2),
          remain: fmt(s.battery.remaining_min_pct, 0),
          consumed: fmt(s.battery.consumed_mah, 0)
        })
      );
    }
    if (s.ekf)
      lines.push(
        t('full.full-analysis-a.px4.summary.ekf', {
          ratio: fmt(s.ekf.max_ratio, 2),
          field: s.ekf.max_ratio_field || '—'
        })
      );
    lines.push('');
    for (const c of checks) {
      lines.push(
        t('full.full-analysis-a.px4.summary.check', {
          sev: sevLabel(c.severity),
          title: c.title,
          message: c.message
        })
      );
    }
    return lines.join('\n') + '\n';
  }
  async function copyJson(): Promise<void> {
    if (!data) return;
    expNote = (await copyText(jsonText()))
      ? { key: 'full.full-analysis-a.px4.copyJsonOk' }
      : { key: 'full.full-analysis-a.px4.copyFailed' };
  }
  function downloadJson(): void {
    if (!data) return;
    downloadText(exportName, jsonText(), 'application/json;charset=utf-8');
    expNote = { key: 'full.full-analysis-a.px4.downloaded', params: { name: exportName } };
  }
  async function copySummary(): Promise<void> {
    if (!data) return;
    expNote = (await copyText(summaryText()))
      ? { key: 'full.full-analysis-a.px4.copySummaryOk' }
      : { key: 'full.full-analysis-a.px4.copyFailed' };
  }
</script>

<div class="pxv">
  <div class="top">
    <div class="trow">
      <span class="tlabel">{t('full.full-analysis-a.px4.currentLog')}</span>
      {#if logPath !== ''}
        <span class="tpath" title={logPath}>{logPath}</span>
        {#if logKind === 'ulog'}
          <span class="tag ulog">PX4 ULog</span>
        {:else if logKind !== ''}
          <span class="tag warn">{logKind}</span>
        {/if}
      {:else}
        <span class="dim">{t('full.full-analysis-a.px4.noOpenLog')}</span>
      {/if}
      <span class="ro">{t('full.full-analysis-a.px4.readOnlyNote')}</span>
    </div>
    <div class="trow qgcrow">
      <label class="qsel">
        {t('full.full-analysis-a.px4.logSelect.label')}
        <select
          aria-label={t('full.full-analysis-a.px4.logSelect.label')}
          value={px4SelectValue}
          onchange={pickPx4}
          disabled={px4Picks.length === 0 || pickOpening !== ''}
          title={t('full.full-analysis-a.px4.logSelect.title')}
        >
          {#if px4Picks.length === 0}
            <option value="">
              {logLoading || qgc.loading ? t('full.full-analysis-a.px4.loading') : t('full.full-analysis-a.px4.noLogs')}
            </option>
          {:else}
            <option value="">{t('full.full-analysis-a.px4.pickPlaceholder', { count: px4PickCount })}</option>
            {#each px4Picks as e (e.key)}
              <option
                value={e.key}
                title={t('full.full-analysis-a.px4.optionTitle', {
                  name: e.name,
                  size: fmtSize(e.size),
                  source: sourceLabel(e.source)
                })}
              >
                {e.name} · {fmtSize(e.size)} · {sourceLabel(e.source)}
              </option>
            {/each}
          {/if}
        </select>
      </label>
      <button class="btn" type="button" onclick={refreshPx4List} disabled={qgc.loading}>
        {qgc.loading ? t('full.full-analysis-a.px4.refreshing') : t('full.full-analysis-a.px4.refresh')}
      </button>
      {#if px4Picks.length > 0}
        <span class="dim small qgcdir" title={qgc.directory}>
          {t('full.full-analysis-a.px4.count', { count: px4PickCount })}
        </span>
      {/if}
      <span class="qgctip">{t('full.full-analysis-a.px4.apTip')}</span>
    </div>
    {#if px4Note !== ''}
      <div class="qgcnote" class:err={pickError !== null || (qgc.error !== '' && px4Picks.length === 0)}>{px4Note}</div>
    {/if}
  </div>

  {#if !isUlog}
    <div class="hint">
      <div>
        {#if logPath === ''}
          <b>{t('full.full-analysis-a.px4.needUlog.title')}</b>{t('full.full-analysis-a.px4.needUlog.body')}
        {:else}
          <b>{t('full.full-analysis-a.px4.wrongFormat')}</b>{t('full.full-analysis-a.px4.wrongFormatHead')}<code>
            {logKind || t('full.full-analysis-a.px4.unknown')}
          </code>{t('full.full-analysis-a.px4.wrongFormatTail')}
        {/if}
      </div>
      <div class="dim small">
        {t('full.full-analysis-a.px4.intro')}
      </div>
    </div>
  {:else}
    <div class="runbar">
      <button class="btn primary" type="button" onclick={doRun} disabled={running}>
        {running ? t('full.full-analysis-a.px4.analyzing') : t('full.full-analysis-a.px4.reanalyze')}
      </button>
      {#if running}
        <button class="btn" type="button" onclick={() => cancelAnalysis('px4_review')}>
          {t('full.full-analysis-a.px4.cancel')}
        </button>
        <div class="prog"><div class="pfill" style="width:{Math.max(2, job?.pct ?? 0)}%"></div></div>
        <span class="stage">
          {(job?.stage ?? t('full.full-analysis-a.px4.queued')) + ' · ' + (job?.pct ?? 0).toFixed(0) + '%'}
        </span>
      {:else if job?.status === 'done'}
        <span class="ok">{t('full.full-analysis-a.px4.done', { ms: job.elapsedMs ?? 0 })}</span>
      {/if}
      <span class="dim small runhint">
        {t('full.full-analysis-a.px4.runHint')}
      </span>
    </div>

    {#if job?.status === 'error'}
      {#if job.code === 'cancelled'}
        <div class="warnbox">{t('full.full-analysis-a.px4.cancelled')}</div>
      {:else}
        <div class="errbox">
          {t('full.full-analysis-a.px4.failed')}{job.error || t('full.full-analysis-a.px4.unknownError')}
          <span class="dim">({job.code || 'error'})</span>
          {#if job.code === 'not_ulog'}
            <div class="dim small">{t('full.full-analysis-a.px4.err.notUlog')}</div>
          {:else if job.code === 'bad_params'}
            <div class="dim small">{t('full.full-analysis-a.px4.err.badParams')}</div>
          {:else if job.code === 'no_log'}
            <div class="dim small">{t('full.full-analysis-a.px4.err.noLog')}</div>
          {/if}
        </div>
      {/if}
    {/if}

    {#if stale}
      <div class="warnbox">
        {t('full.full-analysis-a.px4.stale.before')}<b>{logPath}</b>{t('full.full-analysis-a.px4.stale.after')}
      </div>
    {/if}

    {#if running && !data}
      <div class="hint">
        <div>
          {t('full.full-analysis-a.px4.working')}{#if job?.stage}<span class="dim">
              {t('full.full-analysis-a.px4.stageProgress', { stage: job?.stage ?? '', pct: (job.pct ?? 0).toFixed(0) })}
            </span>{/if}
        </div>
      </div>
    {:else if !data && job?.status !== 'error'}
      <div class="hint">
        <div>{t('full.full-analysis-a.px4.emptyHint')}</div>
      </div>
    {/if}

    {#if data}
      {#key data}
        <LogReview
          source="PX4 ULog"
          checks={checks.map((c) => ({ id: c.id, level: c.severity, title: c.title, message: c.message }))}
          availability={{
            gps: !!data.summary.gps,
            battery: !!data.summary.battery,
            vibration: !!data.summary.vibration,
            ekf_innovation: !!data.summary.ekf
          }}
          points={reviewTimeline(
            textEvents,
            modes,
            data.window.start_s,
            data.window.duration_s,
            data.events?.failsafe_time_us
          )}
          duration={data.window.duration_s}
          {onLocate}
        />
      {/key}
      <div class="summary">
        <span>
          <b>{t('full.full-analysis-a.px4.meta.log')}</b>
          {t('full.full-analysis-a.px4.summary.logLine', {
            kind: data.log.kind || 'ulog',
            topics: fmtInt(data.log.topics),
            records: fmtInt(data.log.records),
            params: fmtInt(data.log.param_count)
          })}
        </span>
        <span>
          <b>{t('full.full-analysis-a.px4.meta.window')}</b>
          {t('full.full-analysis-a.px4.summary.windowLine', {
            start: fmt(data.window.start_s, 2),
            end: fmt(data.window.end_s, 2),
            dur: fmt(data.window.duration_s, 2),
            note: windowNote
          })}
        </span>
        {#if job?.elapsedMs !== undefined}<span>
            <b>{t('full.full-analysis-a.px4.meta.elapsed')}</b>
            {job.elapsedMs} ms
          </span>{/if}
        <span>
          <b>{t('full.full-analysis-a.px4.meta.basis')}</b>
          {t('full.full-analysis-a.px4.summary.basisText', { schema: data.schema ?? 1 })}
        </span>
      </div>

      {#if warnings.length > 0}
        <div class="warnbox">
          <b>{t('full.full-analysis-a.px4.warningsTitle', { n: warnings.length })}</b>
          {#each warnings as w, i (i)}<div>· {w}</div>{/each}
        </div>
      {/if}

      <div class="acts export">
        <button class="btn" type="button" onclick={() => void copyJson()}>
          {t('full.full-analysis-a.px4.copyJson')}
        </button>
        <button class="btn" type="button" onclick={downloadJson}>
          {t('full.full-analysis-a.px4.download', { name: exportName })}
        </button>
        <button class="btn" type="button" onclick={() => void copySummary()}>
          {t('full.full-analysis-a.px4.copySummary')}
        </button>
        <span class="dim small">{t('full.full-analysis-a.px4.exportNote')}</span>
        {#if expNote}<span class="ok small">{expNoteText}</span>{/if}
      </div>

      <div class="panel meta">
        <div class="metarow">
          <span>
            <b>{t('full.full-analysis-a.px4.meta.model')}</b>
            {info['sys_name'] || '—'}{#if info['ver_hw']}
              · {info['ver_hw']}{/if}
          </span>
          <span><b>{t('full.full-analysis-a.px4.meta.firmware')}</b> {info['ver_sw'] || '—'}</span>
          <span>
            <b>{t('full.full-analysis-a.px4.meta.logRange')}</b>
            {t('full.full-analysis-a.px4.meta.logRangeText', {
              start: fmt(data.log.start_s, 2),
              end: fmt(data.log.end_s, 2),
              dur: fmt(data.log.duration_s, 2)
            })}
          </span>
          <span><b>{t('full.full-analysis-a.px4.meta.parse')}</b> {parseNote}</span>
        </div>
        {#if infoEntries.length > 0}
          <details class="infofold">
            <summary>{t('full.full-analysis-a.px4.meta.info', { n: infoEntries.length })}</summary>
            <div class="infogrid">
              {#each infoEntries as [k, v] (k)}
                <span class="infok">{k}</span><span class="infov">{v}</span>
              {/each}
            </div>
          </details>
        {/if}
      </div>

      <div class="phrow ovhead">
        <span class="ph">{t('full.full-analysis-a.px4.overview.title', { n: cards.length })}</span>
        <span class="dim small">{t('full.full-analysis-a.px4.overview.sub')}</span>
      </div>
      <div class="cards">
        {#each cards as c (c.label)}
          <div class="card">
            <span class="cl">{c.label}</span>
            <span class="cv">
              {c.value}{#if c.unit !== '' && c.value !== '—'}<i> {c.unit}</i>{/if}
            </span>
            <span class="cs">{c.sub}</span>
          </div>
        {/each}
      </div>

      <div class="panel">
        <div class="phrow">
          <span class="ph">{t('full.full-analysis-a.px4.checks.title', { n: checks.length })}</span>
          <span class="chksum">
            {#each SEV_KEYS as k (k)}
              <span class="sc sev-{k}">{sevLabel(k)} {sevCounts[k]}</span>
            {/each}
          </span>
        </div>
        {#if checks.length === 0}
          <div class="nodata">{t('full.full-analysis-a.px4.checks.none')}</div>
        {:else}
          <div class="checks">
            {#each checks as c (c.id)}
              {@const sv = sevClass(c.severity)}
              <div class="chk sev-{sv}">
                <span class="sbadge {sv}">{sevLabel(c.severity)}</span>
                <div class="cbody">
                  <div class="ctitle-line">
                    <span class="ctitle">{c.title}</span><span class="cid">{c.id}</span>
                  </div>
                  <div class="cmsg">{c.message}</div>
                  {#if c.detail && c.detail !== ''}
                    <details class="cdetail">
                      <summary>{t('full.full-analysis-a.px4.checks.details')}</summary>
                      <div class="cdtext">{c.detail}</div>
                    </details>
                  {/if}
                </div>
              </div>
            {/each}
          </div>
        {/if}
        <div class="dim small">
          {t('full.full-analysis-a.px4.sevLegend.before')}<code>crates/logtools/src/px4_review.rs</code>{t(
            'full.full-analysis-a.px4.sevLegend.after'
          )}
        </div>
      </div>

      <div class="panel">
        <div class="phrow">
          <span class="ph">{t('full.full-analysis-a.px4.modes.title', { n: modes.length })}</span>
          {#if modes.length > 0}
            <span class="dim small">{t('full.full-analysis-a.px4.modes.hint')}</span>
          {/if}
        </div>
        {#if modes.length === 0}
          <div class="nodata">{t('full.full-analysis-a.px4.modes.none')}</div>
        {:else}
          <div class="mtl" role="img" aria-label={t('full.full-analysis-a.px4.modes.aria')}>
            {#each modes as m, i (i)}
              <span
                class="mseg"
                style="flex:{Math.max(m.duration_s, 0.0001)} 1 0;background:{modeColor(i)}"
                title={modeTitle(m)}
              >
                {#if m.duration_s >= (data.window.duration_s || 0) * 0.07}<span class="mlabel">{m.name}</span>{/if}
              </span>
            {/each}
          </div>
          <div class="mlist">
            {#each modes as m, i (i)}
              <span class="mitem" title={modeTitle(m)}>
                <i class="mdot" style="background:{modeColor(i)}"></i>
                {#if onLocate}
                  <button
                    class="btn tiny"
                    onclick={() => onLocate?.(Math.round(m.start_s * 1e6), m.name)}
                    aria-label={t('full.full-analysis-a.px4.modes.locate', { name: m.name })}
                  >
                    {m.name}
                  </button>
                {:else}
                  <b>{m.name}</b>
                {/if}
                <span class="mcode">#{m.code}</span>
                <span class="dim">{fmt(m.start_s, 2)}–{fmt(m.end_s, 2)} s · {fmt(m.duration_s, 2)} s</span>
              </span>
            {/each}
          </div>
        {/if}
      </div>

      <div class="panel">
        <div class="phrow">
          <span class="ph">
            {t('full.full-analysis-a.px4.events.title', {
              n: textEvents.length,
              cap: textEvents.length >= 50 ? t('full.full-analysis-a.px4.events.cap') : ''
            })}
          </span>
          {#if onLocate && data.events?.failsafe_time_us}
            {@const at = data.events.failsafe_time_us}
            <button class="btn tiny" onclick={() => onLocate?.(at, t('full.full-analysis-a.px4.events.failsafe'))}>
              {t('full.full-analysis-a.px4.events.locateFailsafe')}
            </button>
          {/if}
          <span class="dim small">{t('full.full-analysis-a.px4.events.hint')}</span>
        </div>
        {#if textEvents.length === 0}
          <div class="nodata">{t('full.full-analysis-a.px4.events.none')}</div>
        {:else}
          <LogEventFilter bind:filter={eventFilter} count={filteredEvents.length} total={textEvents.length} />
          {#if filteredEvents.length === 0}<div class="nodata">{t('full.full-analysis-a.px4.events.noMatch')}</div>{/if}
          <div class="evlist">
            {#each shownEvents as ev, i (i)}
              <div class="ev {levelClass(ev.level)}">
                {#if onLocate && ev.t_s > 0}
                  <button
                    class="btn tiny evt"
                    onclick={() => onLocate?.(Math.round(ev.t_s * 1e6), ev.message)}
                    aria-label={t('full.full-analysis-a.px4.events.locate', { msg: ev.message })}
                  >
                    {fmt(ev.t_s, 2)} s
                  </button>
                {:else}
                  <span class="evt">{fmt(ev.t_s, 2)} s</span>
                {/if}
                <span class="evl">{levelLabel(ev.level)}</span>
                <span class="evm">{ev.message}</span>
              </div>
            {/each}
          </div>
          {#if filteredEvents.length > EVENTS_TOP}
            <div class="acts">
              <button class="btn tiny" type="button" onclick={() => (showAllEvents = !showAllEvents)}>
                {showAllEvents
                  ? t('full.full-analysis-a.px4.events.collapse')
                  : t('full.full-analysis-a.px4.events.expand', { n: filteredEvents.length })}
              </button>
            </div>
          {/if}
        {/if}
      </div>

      <div class="phrow ovhead">
        <span class="ph">{t('full.full-analysis-a.px4.charts.title')}</span>
        <span class="dim small">{t('full.full-analysis-a.px4.charts.xNote')}</span>
      </div>

      <div class="charts">
        <div class="panel">
          <div class="phrow">
            <span class="ph">{t('full.full-analysis-a.px4.att.title')}</span>
            {#if ch?.attitude}<span class="dim small">{pts(ch.attitude.t_s?.length ?? 0)}</span>{/if}
          </div>
          {#if attitudeSeries.length > 0}
            <AnalysisChart
              title=""
              xLabel={t('full.full-analysis-a.px4.axis.time')}
              yLabel={t('full.full-analysis-a.px4.att.y')}
              series={attitudeSeries}
              height={185}
              label={localizedChartLabels.attitude}
              loadRange={LOAD_RANGE.attitude}
              onmodalclose={cancelActiveAux}
              onreset={cancelActiveAux}
            />
            <div class="dim small">
              {t('full.full-analysis-a.px4.att.note')}
            </div>
          {:else}
            <div class="nodata">{t('full.full-analysis-a.px4.att.none')}</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">{t('full.full-analysis-a.px4.alt.title')}</span>
            {#if ch?.altitude}<span class="dim small">{pts(ch.altitude.t_s?.length ?? 0)}</span>{/if}
          </div>
          {#if altitudeSeries.length + vzSeries.length > 0}
            {#if altitudeSeries.length > 0}
              <div class="subh">{t('full.full-analysis-a.px4.alt.sub')}</div>
              <AnalysisChart
                title=""
                xLabel={t('full.full-analysis-a.px4.axis.time')}
                yLabel={t('full.full-analysis-a.px4.alt.y')}
                series={altitudeSeries}
                height={138}
                label={localizedChartLabels.altitude}
                loadRange={LOAD_RANGE.altitude}
                onmodalclose={cancelActiveAux}
                onreset={cancelActiveAux}
              />
            {/if}
            {#if vzSeries.length > 0}
              <div class="subh">{t('full.full-analysis-a.px4.vz.sub')}</div>
              <AnalysisChart
                title=""
                xLabel={t('full.full-analysis-a.px4.axis.time')}
                yLabel={t('full.full-analysis-a.px4.vz.y')}
                series={vzSeries}
                height={128}
                label={localizedChartLabels.vz}
                loadRange={LOAD_RANGE.vz}
                onmodalclose={cancelActiveAux}
                onreset={cancelActiveAux}
              />
            {/if}
            <div class="dim small">
              {t('full.full-analysis-a.px4.alt.note')}
            </div>
          {:else}
            <div class="nodata">{t('full.full-analysis-a.px4.alt.none')}</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">{t('full.full-analysis-a.px4.vel.title')}</span>
            {#if ch?.velocity}<span class="dim small">{pts(ch.velocity.t_s?.length ?? 0)}</span>{/if}
          </div>
          {#if velocitySeries.length > 0}
            <AnalysisChart
              title=""
              xLabel={t('full.full-analysis-a.px4.axis.time')}
              yLabel={t('full.full-analysis-a.px4.vel.y')}
              series={velocitySeries}
              height={185}
              label={localizedChartLabels.velocity}
              loadRange={LOAD_RANGE.velocity}
              onmodalclose={cancelActiveAux}
              onreset={cancelActiveAux}
            />
            <div class="dim small">
              {t('full.full-analysis-a.px4.vel.note')}
            </div>
          {:else}
            <div class="nodata">{t('full.full-analysis-a.px4.vel.none')}</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">{t('full.full-analysis-a.px4.batt.title')}</span>
            {#if ch?.battery}<span class="dim small">{pts(ch.battery.t_s?.length ?? 0)}</span>{/if}
          </div>
          {#if battVoltSeries.length + battPowerSeries.length + battRemainSeries.length + battConsumedSeries.length > 0}
            <div class="subgrid">
              {#if battVoltSeries.length > 0}
                <div class="subchart">
                  <div class="subh">{t('full.full-analysis-a.px4.batt.voltSub')}</div>
                  <AnalysisChart
                    title=""
                    xLabel={t('full.full-analysis-a.px4.axis.time')}
                    yLabel="V / A"
                    series={battVoltSeries}
                    height={125}
                    label={localizedChartLabels.battVolt}
                    loadRange={LOAD_RANGE.battVolt}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
              {#if battPowerSeries.length > 0}
                <div class="subchart">
                  <div class="subh">{t('full.full-analysis-a.px4.batt.powerSub')}</div>
                  <AnalysisChart
                    title=""
                    xLabel={t('full.full-analysis-a.px4.axis.time')}
                    yLabel={t('full.full-analysis-a.px4.batt.powerY')}
                    series={battPowerSeries}
                    height={125}
                    label={localizedChartLabels.battPower}
                    loadRange={LOAD_RANGE.battPower}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
              {#if battRemainSeries.length > 0}
                <div class="subchart">
                  <div class="subh">{t('full.full-analysis-a.px4.batt.remainSub')}</div>
                  <AnalysisChart
                    title=""
                    xLabel={t('full.full-analysis-a.px4.axis.time')}
                    yLabel={t('full.full-analysis-a.px4.batt.remainY')}
                    series={battRemainSeries}
                    height={125}
                    label={localizedChartLabels.battRemain}
                    loadRange={LOAD_RANGE.battRemain}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
              {#if battConsumedSeries.length > 0}
                <div class="subchart">
                  <div class="subh">{t('full.full-analysis-a.px4.batt.consumedSub')}</div>
                  <AnalysisChart
                    title=""
                    xLabel={t('full.full-analysis-a.px4.axis.time')}
                    yLabel={t('full.full-analysis-a.px4.batt.consumedY')}
                    series={battConsumedSeries}
                    height={125}
                    label={localizedChartLabels.battConsumed}
                    loadRange={LOAD_RANGE.battConsumed}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
            </div>
            <div class="dim small">
              {t('full.full-analysis-a.px4.batt.note')}
            </div>
          {:else}
            <div class="nodata">{t('full.full-analysis-a.px4.batt.none')}</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">{t('full.full-analysis-a.px4.act.title', { unit: actuatorUnit })}</span>
            {#if ch?.actuators}
              <span class="dim small">
                {t('full.full-analysis-a.px4.act.counts', {
                  n: ch.actuators.t_s?.length ?? 0,
                  ch: actuatorSeries.length
                })}
              </span>
            {/if}
          </div>
          {#if actuatorSeries.length > 0}
            <AnalysisChart
              title=""
              xLabel={t('full.full-analysis-a.px4.axis.time')}
              yLabel={actuatorYLabel}
              series={actuatorSeries}
              height={185}
              label={localizedChartLabels.actuators}
              loadRange={LOAD_RANGE.actuators}
              onmodalclose={cancelActiveAux}
              onreset={cancelActiveAux}
            />
            <div class="dim small">
              {t('full.full-analysis-a.px4.act.noteSource', {
                source: data.summary.actuators?.source ?? '—',
                unit: actuatorUnit
              })}{#if ch?.actuators?.unit === 'pwm_us'}{t('full.full-analysis-a.px4.act.notePwm')}{/if}{t(
                'full.full-analysis-a.px4.act.noteRest'
              )}
            </div>
          {:else}
            <div class="nodata">
              {t('full.full-analysis-a.px4.act.none')}
            </div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">{t('full.full-analysis-a.px4.vib.title')}</span>
            {#if ch?.vibration}<span class="dim small">{pts(ch.vibration.t_s?.length ?? 0)}</span>{/if}
          </div>
          {#if accelSeries.length + gyroSeries.length > 0}
            {#if accelSeries.length > 0}
              <div class="subh">{t('full.full-analysis-a.px4.accel.sub')}</div>
              <AnalysisChart
                title=""
                xLabel={t('full.full-analysis-a.px4.axis.time')}
                yLabel={t('full.full-analysis-a.px4.accel.y')}
                series={accelSeries}
                height={140}
                label={localizedChartLabels.accel}
                loadRange={LOAD_RANGE.accel}
                onmodalclose={cancelActiveAux}
                onreset={cancelActiveAux}
              />
            {/if}
            {#if gyroSeries.length > 0}
              <div class="subh">{t('full.full-analysis-a.px4.gyro.sub')}</div>
              <AnalysisChart
                title=""
                xLabel={t('full.full-analysis-a.px4.axis.time')}
                yLabel={t('full.full-analysis-a.px4.gyro.y')}
                series={gyroSeries}
                height={130}
                label={localizedChartLabels.gyro}
                loadRange={LOAD_RANGE.gyro}
                onmodalclose={cancelActiveAux}
                onreset={cancelActiveAux}
              />
            {/if}
            <div class="dim small">
              {t('full.full-analysis-a.px4.vib.note', { source: data.summary.vibration?.source ?? '—' })}
            </div>
          {:else}
            <div class="nodata">{t('full.full-analysis-a.px4.vib.none')}</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">{t('full.full-analysis-a.px4.ekf.title')}</span>
            {#if ch?.ekf}<span class="dim small">{pts(ch.ekf.t_s?.length ?? 0)}</span>{/if}
          </div>
          {#if ekfSeries.length > 0}
            <AnalysisChart
              title=""
              xLabel={t('full.full-analysis-a.px4.axis.time')}
              yLabel={t('full.full-analysis-a.px4.ekf.y')}
              series={ekfSeries}
              height={185}
              label={localizedChartLabels.ekf}
              loadRange={LOAD_RANGE.ekf}
              onmodalclose={cancelActiveAux}
              onreset={cancelActiveAux}
            />
            <div class="dim small">
              {t('full.full-analysis-a.px4.ekf.noteSource', {
                source: data.summary.ekf?.source ?? 'estimator_status'
              })}
              {#if (data.summary.ekf?.over_one_fields ?? []).length > 0}
                {t('full.full-analysis-a.px4.ekf.overFields', {
                  fields: data.summary.ekf?.over_one_fields?.join(t('full.full-analysis-a.listSep')) ?? ''
                })}
              {:else if data.summary.ekf}
                {t('full.full-analysis-a.px4.ekf.noOver')}
              {/if}
            </div>
          {:else}
            <div class="nodata">{t('full.full-analysis-a.px4.ekf.none')}</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">{t('full.full-analysis-a.px4.gps.title')}</span>
            {#if ch?.gps}<span class="dim small">{pts(ch.gps.t_s?.length ?? 0)}</span>{/if}
          </div>
          {#if gpsSatSeries.length + gpsAccSeries.length + gpsFixSeries.length > 0}
            <div class="subgrid">
              {#if gpsSatSeries.length > 0}
                <div class="subchart">
                  <div class="subh">{t('full.full-analysis-a.px4.gpsSat.sub')}</div>
                  <AnalysisChart
                    title=""
                    xLabel={t('full.full-analysis-a.px4.axis.time')}
                    yLabel={t('full.full-analysis-a.px4.gpsSat.y')}
                    series={gpsSatSeries}
                    height={118}
                    label={localizedChartLabels.gpsSat}
                    loadRange={LOAD_RANGE.gpsSat}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
              {#if gpsAccSeries.length > 0}
                <div class="subchart">
                  <div class="subh">{t('full.full-analysis-a.px4.gpsAcc.sub')}</div>
                  <AnalysisChart
                    title=""
                    xLabel={t('full.full-analysis-a.px4.axis.time')}
                    yLabel="m"
                    series={gpsAccSeries}
                    height={118}
                    label={localizedChartLabels.gpsAcc}
                    loadRange={LOAD_RANGE.gpsAcc}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
              {#if gpsFixSeries.length > 0}
                <div class="subchart">
                  <div class="subh">{t('full.full-analysis-a.px4.gpsFix.sub')}</div>
                  <AnalysisChart
                    title=""
                    xLabel={t('full.full-analysis-a.px4.axis.time')}
                    yLabel="fix"
                    series={gpsFixSeries}
                    height={118}
                    label={localizedChartLabels.gpsFix}
                    loadRange={LOAD_RANGE.gpsFix}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
            </div>
            <div class="dim small">
              {t('full.full-analysis-a.px4.gps.note', {
                source: data.summary.gps?.source ?? 'vehicle_gps_position',
                fixes: data.summary.gps?.fix_types?.join('/') || '—',
                fix3d: data.summary.gps?.has_3d_fix
                  ? t('full.full-analysis-a.px4.gps.yes')
                  : t('full.full-analysis-a.px4.gps.no')
              })}
            </div>
          {:else}
            <div class="nodata">{t('full.full-analysis-a.px4.gps.none')}</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">{t('full.full-analysis-a.card.rc')}</span>
            {#if ch?.rc}<span class="dim small">{pts(ch.rc.t_s?.length ?? 0)}</span>{/if}
          </div>
          {#if rcChannelSeries.length + rcRssiSeries.length > 0}
            {#if rcChannelSeries.length > 0}
              <div class="subh">
                {t('full.full-analysis-a.px4.rc.channelsTitle', {
                  source:
                    data.summary.rc?.source === 'manual_control_setpoint'
                      ? t('full.full-analysis-a.px4.rc.sourceManual')
                      : t('full.full-analysis-a.px4.rc.sourceInput')
                })}
              </div>
              <AnalysisChart
                title=""
                xLabel={t('full.full-analysis-a.px4.axis.time')}
                yLabel={t('full.full-analysis-a.px4.rc.channelY')}
                series={rcChannelSeries}
                height={140}
                label={localizedChartLabels.rcChannel}
                loadRange={LOAD_RANGE.rcChannel}
                onmodalclose={cancelActiveAux}
                onreset={cancelActiveAux}
              />
            {/if}
            {#if rcRssiSeries.length > 0}
              <div class="subh">{t('full.full-analysis-a.px4.rc.rssiSub')}</div>
              <AnalysisChart
                title=""
                xLabel={t('full.full-analysis-a.px4.axis.time')}
                yLabel="RSSI"
                series={rcRssiSeries}
                height={118}
                label={localizedChartLabels.rcRssi}
                loadRange={LOAD_RANGE.rcRssi}
                onmodalclose={cancelActiveAux}
                onreset={cancelActiveAux}
              />
            {/if}
            <div class="dim small">
              {t('full.full-analysis-a.px4.rc.note', {
                source: data.summary.rc?.source ?? '—',
                channels: data.summary.rc?.channel_count ?? '—',
                lost: data.summary.rc?.rc_lost_any
                  ? t('full.full-analysis-a.px4.rc.lostSeen')
                  : t('full.full-analysis-a.px4.rc.lostNone')
              })}
            </div>
          {:else}
            <div class="nodata">{t('full.full-analysis-a.px4.rc.none')}</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">{t('full.full-analysis-a.px4.cpu.title')}</span>
            {#if ch?.cpu}<span class="dim small">{pts(ch.cpu.t_s?.length ?? 0)}</span>{/if}
          </div>
          {#if cpuSeries.length > 0}
            <AnalysisChart
              title=""
              xLabel={t('full.full-analysis-a.px4.axis.time')}
              yLabel={t('full.full-analysis-a.px4.cpu.y')}
              series={cpuSeries}
              height={185}
              label={localizedChartLabels.cpu}
              loadRange={LOAD_RANGE.cpu}
              onmodalclose={cancelActiveAux}
              onreset={cancelActiveAux}
            />
            <div class="dim small">
              {t('full.full-analysis-a.px4.cpu.note')}
            </div>
          {:else}
            <div class="nodata">{t('full.full-analysis-a.px4.cpu.none')}</div>
          {/if}
        </div>
      </div>

      <div class="limits">
        <b>{t('full.full-analysis-a.px4.limits.title')}</b>
        <div>
          {t('full.full-analysis-a.px4.limits.p1')}
        </div>
        <div>
          {t('full.full-analysis-a.px4.limits.p2a')}<b>{t('full.full-analysis-a.px4.limits.p2b')}</b>{t(
            'full.full-analysis-a.px4.limits.p2c'
          )}<code>crates/logtools/src/px4_review.rs</code>{t('full.full-analysis-a.px4.limits.p2d')}
        </div>
        <div>
          {t('full.full-analysis-a.px4.limits.p3')}
        </div>
        <div>
          {t('full.full-analysis-a.px4.limits.p4')}
        </div>
        <div>
          {t('full.full-analysis-a.px4.limits.p5')}
        </div>
      </div>
    {/if}
  {/if}
</div>

<style>
  .pxv {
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
  .top {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 6px 8px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 5px;
  }
  .trow {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 8px;
    min-width: 0;
  }
  .tlabel {
    color: #5d7486;
    font-size: 10px;
    white-space: nowrap;
  }
  .tpath {
    color: #dbe2ee;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 10.5px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: min(100%, 520px);
  }
  .tag {
    font-size: 9px;
    color: #6fa8d8;
    background: #0e1d2b;
    border: 1px solid #1e3a52;
    border-radius: 3px;
    padding: 0 4px;
    line-height: 1.6;
    white-space: nowrap;
  }
  .tag.ulog {
    color: #4fd68b;
    background: #0a1d14;
    border-color: #1b4a31;
  }
  .tag.warn {
    color: #e3b96e;
    background: #1a1307;
    border-color: #5c451b;
  }
  .ro {
    margin-left: auto;
    color: #8ea4b5;
    font-size: 10px;
    white-space: nowrap;
  }
  .qgcrow {
    gap: 4px 6px;
  }
  .qsel {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: #8ea4b5;
    font-size: 10.5px;
    white-space: nowrap;
    min-width: 0;
  }
  .qsel select {
    font: inherit;
    font-size: 11px;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 4px;
    width: 360px;
    max-width: 100%;
    min-width: 0;
    text-overflow: ellipsis;
  }
  .qsel select:disabled {
    color: #6d8294;
    opacity: 0.75;
  }
  .qgcdir {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: min(100%, 420px);
  }
  .qgctip {
    color: #5d7486;
    font-size: 10px;
    line-height: 1.6;
    white-space: nowrap;
  }
  .qgcnote {
    color: #8ea4b5;
    font-size: 10px;
    line-height: 1.55;
    padding-left: 1px;
  }
  .qgcnote.err {
    color: #ffb3b3;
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
  .btn.tiny {
    font-size: 10px;
    padding: 1px 6px;
  }
  .runbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding: 2px 2px;
  }
  .runhint {
    color: #5d7486;
  }
  .prog {
    flex: 0 0 130px;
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
  code {
    color: #9fd0ff;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 0 4px;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 10px;
  }
  .hint {
    color: #8ea4b5;
    line-height: 1.7;
    padding: 8px 4px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .hint b {
    color: #dbe2ee;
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
  .warnbox b {
    color: #ffcf77;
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
  .acts {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 5px;
    margin-top: 4px;
  }
  .acts.export {
    margin-top: 0;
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
  .phrow.ovhead {
    margin-bottom: 0;
    padding: 0 2px;
    justify-content: flex-start;
  }
  .ph {
    color: #8ea4b5;
    font-size: 10.5px;
    line-height: 1.5;
  }
  .meta {
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .metarow {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 12px;
    color: #8ea4b5;
    line-height: 1.65;
  }
  .metarow b {
    color: #c9d5e1;
    font-weight: 600;
    margin-right: 2px;
  }
  .infofold summary {
    cursor: pointer;
    color: #6fa8d8;
    font-size: 10px;
    line-height: 1.6;
    user-select: none;
  }
  .infofold[open] summary {
    margin-bottom: 2px;
  }
  .infogrid {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: 1px 10px;
    margin-top: 2px;
    font-size: 10px;
    line-height: 1.6;
  }
  .infok {
    color: #5d7486;
    font-family: ui-monospace, Consolas, monospace;
  }
  .infov {
    color: #b8c7d6;
    word-break: break-all;
  }
  .cards {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
  }
  .card {
    flex: 1 1 172px;
    min-width: 152px;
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
    line-height: 1.55;
    word-break: break-word;
  }
  .nodata {
    padding: 14px 10px;
    color: #5d7486;
    font-size: 10.5px;
    line-height: 1.6;
    text-align: center;
    background: #080d13;
    border: 1px dashed #1b2a36;
    border-radius: 4px;
  }
  .chksum {
    display: inline-flex;
    flex-wrap: wrap;
    gap: 3px 4px;
  }
  .sc {
    font-size: 9px;
    line-height: 1.6;
    padding: 0 5px;
    border-radius: 8px;
    border: 1px solid #1b2a36;
    color: #8ea4b5;
    background: #080d13;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }
  .sc.sev-ok {
    color: #4fd68b;
    background: #0a1d14;
    border-color: #1b4a31;
  }
  .sc.sev-info {
    color: #6fa8d8;
    background: #0e1d2b;
    border-color: #1e3a52;
  }
  .sc.sev-warn {
    color: #ffcf77;
    background: #1a1307;
    border-color: #38290f;
  }
  .sc.sev-error {
    color: #ffb3b3;
    background: #1a0a0a;
    border-color: #4a1212;
  }
  .checks {
    display: flex;
    flex-direction: column;
    gap: 3px;
    margin-bottom: 4px;
  }
  .chk {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    padding: 4px 7px 4px 6px;
    background: #080d13;
    border: 1px solid #14222d;
    border-left-width: 3px;
    border-radius: 3px;
  }
  .chk.sev-ok {
    border-left-color: #35d07f;
  }
  .chk.sev-info {
    border-left-color: #4aa3ff;
  }
  .chk.sev-warn {
    border-left-color: #ffb020;
  }
  .chk.sev-error {
    border-left-color: #ff6b6b;
  }
  .sbadge {
    flex: 0 0 auto;
    font-size: 9px;
    line-height: 1.7;
    padding: 0 5px;
    border-radius: 3px;
    border: 1px solid #1b2a36;
    color: #8ea4b5;
    background: #0a1219;
    white-space: nowrap;
    margin-top: 1px;
  }
  .sbadge.ok {
    color: #4fd68b;
    background: #0a1d14;
    border-color: #1b4a31;
  }
  .sbadge.info {
    color: #6fa8d8;
    background: #0e1d2b;
    border-color: #1e3a52;
  }
  .sbadge.warn {
    color: #ffcf77;
    background: #1a1307;
    border-color: #38290f;
  }
  .sbadge.error {
    color: #ffb3b3;
    background: #1a0a0a;
    border-color: #4a1212;
  }
  .cbody {
    min-width: 0;
    flex: 1 1 auto;
  }
  .ctitle-line {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 2px 6px;
  }
  .ctitle {
    color: #dbe2ee;
    font-size: 11px;
    font-weight: 600;
    line-height: 1.55;
  }
  .cid {
    color: #5d7486;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 9px;
  }
  .cmsg {
    color: #b8c7d6;
    line-height: 1.65;
    word-break: break-word;
  }
  .cdetail {
    margin-top: 2px;
  }
  .cdetail summary {
    cursor: pointer;
    color: #6fa8d8;
    font-size: 10px;
    line-height: 1.6;
    user-select: none;
  }
  .cdtext {
    margin-top: 2px;
    color: #8ea4b5;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 10px;
    line-height: 1.6;
    white-space: pre-wrap;
    word-break: break-word;
    background: #070d13;
    border: 1px solid #101a24;
    border-radius: 3px;
    padding: 3px 5px;
  }
  .mtl {
    display: flex;
    height: 18px;
    border: 1px solid #14222d;
    border-radius: 3px;
    overflow: hidden;
    background: #070d13;
  }
  .mseg {
    display: flex;
    align-items: center;
    justify-content: center;
    min-width: 0;
    overflow: hidden;
    opacity: 0.86;
  }
  .mlabel {
    color: #06090d;
    font-size: 9px;
    font-weight: 700;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    padding: 0 3px;
    line-height: 1.6;
  }
  .mlist {
    display: flex;
    flex-wrap: wrap;
    gap: 3px 12px;
    margin-top: 5px;
  }
  .mitem {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 10px;
    color: #b8c7d6;
    white-space: nowrap;
    line-height: 1.6;
  }
  .mitem b {
    font-weight: 600;
    color: #dbe2ee;
  }
  .mdot {
    display: inline-block;
    width: 7px;
    height: 7px;
    border-radius: 2px;
  }
  .mcode {
    color: #5d7486;
    font-size: 9px;
    font-family: ui-monospace, Consolas, monospace;
  }
  .evlist {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .ev {
    display: flex;
    align-items: baseline;
    gap: 6px;
    padding: 2px 5px;
    background: #080d13;
    border-left: 2px solid #2f6fa8;
    border-radius: 2px;
    line-height: 1.6;
  }
  .ev.warn {
    border-left-color: #ffb020;
  }
  .ev.error {
    border-left-color: #ff6b6b;
  }
  .evt {
    flex: 0 0 auto;
    color: #5d7486;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 9.5px;
    white-space: nowrap;
  }
  .evl {
    flex: 0 0 auto;
    font-size: 9px;
    white-space: nowrap;
    color: #6fa8d8;
  }
  .ev.warn .evl {
    color: #ffcf77;
  }
  .ev.error .evl {
    color: #ffb3b3;
  }
  .evm {
    min-width: 0;
    color: #b8c7d6;
    word-break: break-word;
  }
  .charts {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(320px, 1fr));
    gap: 8px;
  }
  .subgrid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(170px, 1fr));
    gap: 4px 8px;
  }
  .subchart {
    min-width: 0;
  }
  .subh {
    color: #8ea4b5;
    font-size: 10px;
    line-height: 1.55;
    margin: 4px 0 1px;
  }
  .limits {
    padding: 5px 7px;
    background: #080d13;
    border: 1px solid #14222d;
    border-radius: 4px;
    color: #8ea4b5;
    font-size: 10px;
    line-height: 1.75;
  }
  .limits b {
    color: #c9d5e1;
    font-weight: 600;
    display: block;
    margin-bottom: 2px;
  }
  @media (max-width: 600px) {
    .charts {
      grid-template-columns: 1fr;
    }
    .ro {
      margin-left: 0;
    }
    .card {
      flex: 1 1 140px;
      min-width: 130px;
    }
  }
</style>
