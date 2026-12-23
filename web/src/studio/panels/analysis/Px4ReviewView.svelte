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
  interface AttitudeChart {
    t_s: N[];
    roll_deg: N[];
    pitch_deg: N[];
    yaw_deg: N[];
    roll_sp_deg?: N[] | null;
    pitch_sp_deg?: N[] | null;
    yaw_sp_deg?: N[] | null;
  }
  interface AltitudeChart {
    t_s: N[];
    alt_m: N[];
    alt_sp_m?: N[] | null;
    vz_mps: N[];
    vz_sp_mps?: N[] | null;
  }
  interface VelocityChart {
    t_s: N[];
    speed_mps: N[];
    vx_mps: N[];
    vy_mps: N[];
    speed_sp_mps?: N[] | null;
  }
  interface BatteryChart {
    t_s: N[];
    voltage_v: N[];
    current_a: N[];
    remaining_pct?: N[] | null;
    consumed_mah: N[];
    power_w: N[];
  }
  interface ActuatorsChart {
    t_s: N[];
    labels: string[];
    channels: N[][];
    unit: string;
  }
  interface VibrationChart {
    t_s: N[];
    accel_x_mps2: N[];
    accel_y_mps2: N[];
    accel_z_mps2: N[];
    gyro_x_rads?: N[] | null;
    gyro_y_rads?: N[] | null;
    gyro_z_rads?: N[] | null;
  }
  interface EkfChart {
    t_s: N[];
    ratios: Record<string, N[] | null>;
    over_one?: number[] | null;
  }
  interface GpsChart {
    t_s: N[];
    sats: N[];
    eph_m: N[];
    epv_m?: N[] | null;
    fix_type: N[];
  }
  interface RcChart {
    t_s: N[];
    labels: string[];
    channels: N[][];
    rssi?: N[] | null;
  }
  interface CpuChart {
    t_s: N[];
    load_pct: N[];
    ram_pct: N[];
  }
  interface Px4Charts {
    attitude: AttitudeChart | null;
    altitude: AltitudeChart | null;
    velocity: VelocityChart | null;
    battery: BatteryChart | null;
    actuators: ActuatorsChart | null;
    vibration: VibrationChart | null;
    ekf: EkfChart | null;
    gps: GpsChart | null;
    rc: RcChart | null;
    cpu: CpuChart | null;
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
  let pickError = $state('');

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
      pickError = logErr;
      pickOpening = '';
    }
  }

  /** 下拉只列 PX4 日志（ulog）；AP .bin 请在「文件」页 →「ArduPilot 日志」打开。 */
  const px4PickCount = $derived(px4Picks.length);
  const px4Note = $derived.by(() => {
    if (pickOpening !== '' && logLoading) return '正在打开 ' + pickOpening + ' …';
    if (pickError !== '') return '打开失败：' + pickError;
    if (qgc.error !== '' && px4Picks.length === 0)
      return 'PX4 日志：' + qgc.error + '（不影响在「文件」页手工打开/导入 .ulg）';
    if (qgc.error !== '' && pickOpening === '' && logErr !== '') return 'PX4 日志：' + qgc.error;
    if (px4Picks.length === 0) {
      if (logLoading || (qgc.loading && !qgc.loaded)) return '正在读取 PX4 日志…';
      return '没有 PX4 日志（已扫描本机日志目录与 QGroundControl/Logs）；AP .bin 日志请在「文件」页 →「ArduPilot 日志」打开，或在「文件」页导入 .ulg。';
    }
    return '';
  });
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
    pickError = '';
    pickOpening = key;
    lastPickSource = entry.source;
    const sent = entry.source === 'qgc' ? openQgcLog(entry.name) : openFile(entry.name);
    if (!sent) {
      pickOpening = '';
      pickError = '无法打开（日志通道未连接）';
    }
    syncQgc();
  }

  // ---- 分析作业状态 ----
  let lastKey = '';
  let lastRunPath = $state('');
  let seenPath = $state('');
  let expNote = $state('');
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
    expNote = '';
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
      pickError = '';
      expNote = '';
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
  function isNum(v: unknown): v is number {
    return typeof v === 'number' && Number.isFinite(v);
  }
  function fmt(v: N | undefined, d = 1): string {
    return isNum(v) ? v.toFixed(d) : '—';
  }
  function fmtInt(v: N | undefined): string {
    return isNum(v) ? Math.round(v).toLocaleString('en-US') : '—';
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
  function xOf(a: (N | undefined)[] | null | undefined): number[] {
    return (a ?? []).map((v) => (isNum(v) ? v : NaN));
  }
  function hasFinite(a: (N | undefined)[] | null | undefined): boolean {
    return !!a && a.some((v) => isNum(v));
  }

  // ---- 检查项 ----
  type SevKey = 'error' | 'warn' | 'info' | 'ok';
  const SEV_KEYS: SevKey[] = ['error', 'warn', 'info', 'ok'];
  const SEV_LABEL: Record<string, string> = { ok: '通过', info: '提示', warn: '警告', error: '错误' };
  function sevClass(s: string): SevKey {
    return s === 'error' || s === 'warn' || s === 'ok' ? s : 'info';
  }
  function sevLabel(s: string): string {
    return SEV_LABEL[s] ?? s ?? '提示';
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
    return v === 'error' ? '错误' : v === 'warn' ? '警告' : '信息';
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
    return (
      m.name +
      '（#' +
      m.code +
      '） ' +
      fmt(m.start_s, 2) +
      '–' +
      fmt(m.end_s, 2) +
      ' s · ' +
      fmt(m.duration_s, 2) +
      ' s'
    );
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
    return parts.length === 0 ? '解析完整（无异常计数）' : '解析异常：' + parts.join(' · ');
  });
  const windowNote = $derived.by(() => {
    const w = data?.window;
    if (!w) return '';
    const bits: string[] = [w.whole ? '整段日志' : '部分区间'];
    if (w.clipped) bits.push('请求区间已裁剪到日志范围');
    const hasReq = isNum(w.requested_start_s) || isNum(w.requested_end_s);
    if (hasReq) bits.push('请求 ' + fmt(w.requested_start_s, 2) + '–' + fmt(w.requested_end_s, 2) + ' s');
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
      label: '分析时长',
      value: fmt(s.duration_s, 1),
      unit: 's',
      sub: (d.window?.whole ? '整段日志' : '部分区间') + (d.window?.clipped ? ' · 已裁剪到日志范围' : '')
    });
    out.push({
      label: '解锁时长',
      value: fmt(s.armed_s, 1),
      unit: 's',
      sub: isNum(s.armed_s) ? 'actuator_armed / arming_state 零阶保持估计' : '无 actuator_armed / vehicle_status 数据'
    });
    out.push({
      label: '飞行时长',
      value: fmt(s.flight_s, 1),
      unit: 's',
      sub: isNum(s.flight_s) ? 'vehicle_land_detected.landed==0 并集' : '无 vehicle_land_detected 数据'
    });
    out.push({
      label: '最大高度',
      value: fmt(s.max_altitude_m, 2),
      unit: 'm',
      sub: '最低 ' + fmt(s.min_altitude_m, 2) + ' m · 相对 EKF 局部原点（向上为正）'
    });
    out.push({
      label: '最大水平速度',
      value: fmt(s.max_horizontal_speed_mps, 2),
      unit: 'm/s',
      sub: '最大爬升 ' + fmt(s.max_climb_mps, 2) + ' / 最大下降 ' + fmt(s.max_sink_mps, 2) + ' m/s'
    });
    out.push({
      label: '水平距离',
      value: fmt(s.distance_m, 1),
      unit: 'm',
      sub: '相邻局部位置样本水平位移累加'
    });

    const b = s.battery;
    if (b) {
      const bits: string[] = [];
      // cells=0 表示 voltage_cell_v 字段存在但全 0（未知串数，核心口径），不能显示成 0S。
      if (isNum(b.cells) && b.cells > 0) bits.push(b.cells + 'S');
      else bits.push('串数未知');
      if (isNum(b.min_cell_voltage_v)) bits.push('最低电芯 ' + fmt(b.min_cell_voltage_v, 2) + ' V');
      bits.push('最低剩余 ' + fmt(b.remaining_min_pct, 0) + '%');
      bits.push('消耗 ' + fmt(b.consumed_mah, 0) + ' mAh');
      out.push({ label: '电池最低电压', value: fmt(b.min_voltage_v, 2), unit: 'V', sub: bits.join(' · ') });
    } else {
      out.push({ label: '电池最低电压', value: '—', unit: '', sub: '无 battery_status 数据' });
    }

    const a = s.actuators;
    if (a && a.channels > 0) {
      out.push({
        label: '执行器峰值',
        value: fmt(a.max_pct, 0),
        unit: '%',
        sub:
          a.channels +
          ' 通道 · 饱和占比 ' +
          fmt(a.saturation_time_pct, 1) +
          '% · 通道不均衡 ' +
          fmt(a.imbalance_pct, 1) +
          '%'
      });
    } else if (a) {
      out.push({
        label: '执行器峰值',
        value: '—',
        unit: '',
        sub: '无有效执行器通道（channels=0，control 全为 0 或全缺）'
      });
    } else {
      out.push({ label: '执行器峰值', value: '—', unit: '', sub: '无执行器输出数据' });
    }

    const vb = s.vibration;
    if (vb) {
      const clipKnown = isNum(vb.accel_clip_total) || isNum(vb.gyro_clip_total);
      const clipTotal =
        (isNum(vb.accel_clip_total) ? vb.accel_clip_total : 0) + (isNum(vb.gyro_clip_total) ? vb.gyro_clip_total : 0);
      const bits: string[] = [];
      if (clipKnown)
        bits.push('加速度 ' + fmtInt(vb.accel_clip_total) + ' / 陀螺 ' + fmtInt(vb.gyro_clip_total) + ' 次');
      if (isNum(vb.accel_vibration_metric_max)) bits.push('accel 指标 ' + fmt(vb.accel_vibration_metric_max, 1));
      if (isNum(vb.gyro_vibration_metric_max)) bits.push('gyro 指标 ' + fmt(vb.gyro_vibration_metric_max, 2));
      if (isNum(vb.vibe_max)) bits.push('vibe ' + fmt(vb.vibe_max, 1));
      if (isNum(vb.accel_rms_mps2)) bits.push('accel RMS ' + fmt(vb.accel_rms_mps2, 2) + ' m/s²');
      out.push({
        label: '振动夹振',
        value: clipKnown ? fmtInt(clipTotal) : '—',
        unit: clipKnown ? '次' : '',
        sub: bits.join(' · ')
      });
    } else {
      out.push({ label: '振动夹振', value: '—', unit: '', sub: '无振动数据' });
    }

    const e = s.ekf;
    if (e) {
      const bits: string[] = [];
      if (isNum(e.max_ratio)) bits.push('字段 ' + (e.max_ratio_field || '—'));
      const over = e.over_one_fields ?? [];
      bits.push('超 1 字段：' + (over.length > 0 ? over.join('、') : '无'));
      if ((e.non_finite_samples ?? 0) > 0) bits.push('非有限样本 ' + e.non_finite_samples);
      out.push({ label: 'EKF 最大创新比', value: fmt(e.max_ratio, 2), unit: '', sub: bits.join(' · ') });
    } else {
      out.push({ label: 'EKF 最大创新比', value: '—', unit: '', sub: '无 estimator_status 数据' });
    }

    const g = s.gps;
    if (g) {
      const val = isNum(g.min_sats) || isNum(g.max_sats) ? fmt(g.min_sats, 0) + '–' + fmt(g.max_sats, 0) : '—';
      const fixes = (g.fix_types ?? []).join('/');
      out.push({
        label: 'GPS 卫星 / 精度',
        value: val,
        unit: '颗',
        sub:
          'eph ≤ ' +
          fmt(g.max_eph_m, 2) +
          ' m · epv ≤ ' +
          fmt(g.max_epv_m, 2) +
          ' m · fix ' +
          (fixes || '—') +
          (g.has_3d_fix ? ' · 3D' : ' · 无 3D') +
          ' · ' +
          fmtInt(g.sample_count) +
          ' 样本'
      });
    } else {
      out.push({ label: 'GPS 卫星 / 精度', value: '—', unit: '', sub: '无 GPS 数据' });
    }

    const rc = s.rc;
    if (rc) {
      const rssi = isNum(rc.rssi_min) || isNum(rc.rssi_max) ? fmt(rc.rssi_min, 0) + ' ~ ' + fmt(rc.rssi_max, 0) : '—';
      out.push({
        label: 'RC 通道 / RSSI',
        value: fmt(rc.channel_count, 0),
        unit: '通道',
        sub:
          'RSSI ' +
          rssi +
          ' · ' +
          (rc.rc_lost_any ? '出现 rc_lost / rc_failsafe' : '未见 rc_lost / rc_failsafe') +
          ' · ' +
          (rc.source || '—')
      });
    } else {
      out.push({ label: 'RC 通道 / RSSI', value: '—', unit: '', sub: '无 RC 数据' });
    }

    const cpu = s.cpu;
    if (cpu) {
      out.push({
        label: 'CPU 峰值负载',
        value: fmt(cpu.max_load_pct, 1),
        unit: '%',
        sub: '均值 ' + fmt(cpu.mean_load_pct, 1) + '% · RAM 峰值 ' + fmt(cpu.max_ram_pct, 1) + '%'
      });
    } else {
      out.push({ label: 'CPU 峰值负载', value: '—', unit: '', sub: '无 cpuload 数据' });
    }

    const mnames = modes.slice(0, 4).map((m) => m.name);
    out.push({
      label: '飞行模式段',
      value: fmtInt(s.mode_count),
      unit: '段',
      sub: mnames.length > 0 ? mnames.join(' → ') + (modes.length > 4 ? ' → …' : '') : '无模式数据'
    });

    const ev = s.events;
    if (ev) {
      const fs =
        ev.failsafe_triggered === null || ev.failsafe_triggered === undefined
          ? '未知'
          : ev.failsafe_triggered
            ? '触发'
            : '未触发';
      out.push({
        label: '文本事件',
        value: fmtInt(ev.text_total),
        unit: '条',
        sub: '错误 ' + fmtInt(ev.text_errors) + ' · 警告 ' + fmtInt(ev.text_warnings) + ' · failsafe ' + fs
      });
    }

    return out;
  });

  // ---- 曲线 builders（纯函数：主界面用 data.charts，弹层高分辨率用 aux data.charts 走同一套） ----
  // 每张图一个纯函数（只依赖传入的 charts，不读组件状态）；同一 key 的 builder 既用于主界面 $derived，
  // 也用于 loadRange 里 aux 结果的 series 构造，保证两处口径/颜色/名称完全一致（18 张图一一对应）。
  function buildAttitudeSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.attitude;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
    const x = xOf(c.t_s);
    const out: AnalysisChartSeries[] = [];
    if (hasFinite(c.roll_deg)) out.push({ name: '滚转', x, y: c.roll_deg, color: '#4aa3ff' });
    if (hasFinite(c.pitch_deg)) out.push({ name: '俯仰', x, y: c.pitch_deg, color: '#35d07f' });
    if (hasFinite(c.yaw_deg)) out.push({ name: '偏航', x, y: c.yaw_deg, color: '#ffb020' });
    if (hasFinite(c.roll_sp_deg)) out.push({ name: '滚转设定', x, y: c.roll_sp_deg ?? [], color: '#9fd0ff' });
    if (hasFinite(c.pitch_sp_deg)) out.push({ name: '俯仰设定', x, y: c.pitch_sp_deg ?? [], color: '#8fe3b6' });
    if (hasFinite(c.yaw_sp_deg)) out.push({ name: '偏航设定', x, y: c.yaw_sp_deg ?? [], color: '#ffd98a' });
    return out;
  }

  function buildAltitudeSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.altitude;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
    const x = xOf(c.t_s);
    const out: AnalysisChartSeries[] = [];
    if (hasFinite(c.alt_m)) out.push({ name: '高度', x, y: c.alt_m, color: '#4aa3ff' });
    if (hasFinite(c.alt_sp_m)) out.push({ name: '高度设定', x, y: c.alt_sp_m ?? [], color: '#9fd0ff' });
    return out;
  }
  function buildVzSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.altitude;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
    const x = xOf(c.t_s);
    const out: AnalysisChartSeries[] = [];
    if (hasFinite(c.vz_mps)) out.push({ name: '垂速', x, y: c.vz_mps, color: '#35d07f' });
    if (hasFinite(c.vz_sp_mps)) out.push({ name: '垂速设定', x, y: c.vz_sp_mps ?? [], color: '#8fe3b6' });
    return out;
  }

  function buildVelocitySeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.velocity;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
    const x = xOf(c.t_s);
    const out: AnalysisChartSeries[] = [];
    if (hasFinite(c.speed_mps)) out.push({ name: '水平速度', x, y: c.speed_mps, color: '#4aa3ff' });
    if (hasFinite(c.speed_sp_mps)) out.push({ name: '水平速度设定', x, y: c.speed_sp_mps ?? [], color: '#9fd0ff' });
    if (hasFinite(c.vx_mps)) out.push({ name: 'vx 北向', x, y: c.vx_mps, color: '#35d07f' });
    if (hasFinite(c.vy_mps)) out.push({ name: 'vy 东向', x, y: c.vy_mps, color: '#ffb020' });
    return out;
  }

  function buildBattVoltSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.battery;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
    const x = xOf(c.t_s);
    const out: AnalysisChartSeries[] = [];
    if (hasFinite(c.voltage_v)) out.push({ name: '电压', x, y: c.voltage_v, color: '#4aa3ff' });
    if (hasFinite(c.current_a)) out.push({ name: '电流', x, y: c.current_a, color: '#ffb020' });
    return out;
  }
  function buildBattPowerSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.battery;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.power_w)) return [];
    return [{ name: '功率', x: xOf(c.t_s), y: c.power_w, color: '#c77dff' }];
  }
  function buildBattRemainSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.battery;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.remaining_pct)) return [];
    return [{ name: '剩余电量', x: xOf(c.t_s), y: c.remaining_pct ?? [], color: '#35d07f' }];
  }
  function buildBattConsumedSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.battery;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.consumed_mah)) return [];
    return [{ name: '已消耗电量', x: xOf(c.t_s), y: c.consumed_mah, color: '#e3b96e' }];
  }

  function buildActuatorSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.actuators;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !Array.isArray(c.channels)) return [];
    const x = xOf(c.t_s);
    const out: AnalysisChartSeries[] = [];
    c.channels.forEach((arr, i) => {
      if (!hasFinite(arr)) return;
      out.push({ name: c.labels?.[i] ?? 'M' + (i + 1), x, y: arr });
    });
    return out;
  }

  function buildAccelSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.vibration;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
    const x = xOf(c.t_s);
    const out: AnalysisChartSeries[] = [];
    if (hasFinite(c.accel_x_mps2)) out.push({ name: 'accel X', x, y: c.accel_x_mps2, color: '#4aa3ff' });
    if (hasFinite(c.accel_y_mps2)) out.push({ name: 'accel Y', x, y: c.accel_y_mps2, color: '#35d07f' });
    if (hasFinite(c.accel_z_mps2)) out.push({ name: 'accel Z', x, y: c.accel_z_mps2, color: '#ffb020' });
    return out;
  }
  function buildGyroSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.vibration;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
    const x = xOf(c.t_s);
    const out: AnalysisChartSeries[] = [];
    if (hasFinite(c.gyro_x_rads)) out.push({ name: 'gyro X', x, y: c.gyro_x_rads ?? [], color: '#7ad7f0' });
    if (hasFinite(c.gyro_y_rads)) out.push({ name: 'gyro Y', x, y: c.gyro_y_rads ?? [], color: '#c77dff' });
    if (hasFinite(c.gyro_z_rads)) out.push({ name: 'gyro Z', x, y: c.gyro_z_rads ?? [], color: '#e3b96e' });
    return out;
  }

  // ---- 曲线：EKF 创新比 ----
  const EKF_ORDER = ['pos', 'vel', 'hgt', 'hdg', 'mag', 'tas', 'hagl', 'beta'];
  const EKF_LABELS: Record<string, string> = {
    pos: 'pos 位置',
    vel: 'vel 速度',
    hgt: 'hgt 高度',
    hdg: 'hdg 航向',
    mag: 'mag 磁力计',
    tas: 'tas 空速',
    hagl: 'hagl 离地',
    beta: 'beta 侧滑'
  };
  function buildEkfSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.ekf;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
    const x = xOf(c.t_s);
    const ratios = c.ratios ?? {};
    const keys = [
      ...EKF_ORDER.filter((k) => Object.prototype.hasOwnProperty.call(ratios, k)),
      ...Object.keys(ratios).filter((k) => !EKF_ORDER.includes(k))
    ];
    const out: AnalysisChartSeries[] = [];
    for (const k of keys) {
      const arr = ratios[k];
      if (hasFinite(arr)) out.push({ name: EKF_LABELS[k] ?? k, x, y: arr ?? [] });
    }
    return out;
  }

  function buildGpsSatSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.gps;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.sats)) return [];
    return [{ name: '卫星数', x: xOf(c.t_s), y: c.sats, color: '#4aa3ff' }];
  }
  function buildGpsAccSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.gps;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
    const x = xOf(c.t_s);
    const out: AnalysisChartSeries[] = [];
    if (hasFinite(c.eph_m)) out.push({ name: 'eph 水平', x, y: c.eph_m, color: '#ffb020' });
    if (hasFinite(c.epv_m)) out.push({ name: 'epv 垂直', x, y: c.epv_m ?? [], color: '#c77dff' });
    return out;
  }
  function buildGpsFixSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.gps;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.fix_type)) return [];
    return [{ name: 'fix_type', x: xOf(c.t_s), y: c.fix_type, color: '#35d07f' }];
  }

  function buildRcChannelSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.rc;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !Array.isArray(c.channels)) return [];
    const x = xOf(c.t_s);
    const out: AnalysisChartSeries[] = [];
    c.channels.forEach((arr, i) => {
      if (!hasFinite(arr)) return;
      out.push({ name: c.labels?.[i] ?? 'CH' + (i + 1), x, y: arr });
    });
    return out;
  }
  function buildRcRssiSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.rc;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0 || !hasFinite(c.rssi)) return [];
    return [{ name: 'RSSI', x: xOf(c.t_s), y: c.rssi ?? [], color: '#ffb020' }];
  }

  function buildCpuSeries(cs: Px4Charts | null | undefined): AnalysisChartSeries[] {
    const c = cs?.cpu;
    if (!c || !Array.isArray(c.t_s) || c.t_s.length === 0) return [];
    const x = xOf(c.t_s);
    const out: AnalysisChartSeries[] = [];
    if (hasFinite(c.load_pct)) out.push({ name: 'CPU 负载', x, y: c.load_pct, color: '#4aa3ff' });
    if (hasFinite(c.ram_pct)) out.push({ name: 'RAM 使用', x, y: c.ram_pct, color: '#c77dff' });
    return out;
  }

  /** 18 张图的 key（与 AnalysisChart 调用一一对应；loadRange 用它从 aux charts 取同一张图）。 */
  type ChartKey =
    | 'attitude'
    | 'altitude'
    | 'vz'
    | 'velocity'
    | 'battVolt'
    | 'battPower'
    | 'battRemain'
    | 'battConsumed'
    | 'actuators'
    | 'accel'
    | 'gyro'
    | 'ekf'
    | 'gpsSat'
    | 'gpsAcc'
    | 'gpsFix'
    | 'rcChannel'
    | 'rcRssi'
    | 'cpu';

  const SERIES_BUILDERS: Record<ChartKey, (cs: Px4Charts | null | undefined) => AnalysisChartSeries[]> = {
    attitude: buildAttitudeSeries,
    altitude: buildAltitudeSeries,
    vz: buildVzSeries,
    velocity: buildVelocitySeries,
    battVolt: buildBattVoltSeries,
    battPower: buildBattPowerSeries,
    battRemain: buildBattRemainSeries,
    battConsumed: buildBattConsumedSeries,
    actuators: buildActuatorSeries,
    accel: buildAccelSeries,
    gyro: buildGyroSeries,
    ekf: buildEkfSeries,
    gpsSat: buildGpsSatSeries,
    gpsAcc: buildGpsAccSeries,
    gpsFix: buildGpsFixSeries,
    rcChannel: buildRcChannelSeries,
    rcRssi: buildRcRssiSeries,
    cpu: buildCpuSeries
  };

  /** 弹层标题（18 张图各自可区分；传给 AnalysisChart 的 label）。 */
  const CHART_LABELS: Record<ChartKey, string> = {
    attitude: '姿态：实测 vs 设定',
    altitude: '高度',
    vz: '垂速',
    velocity: '速度',
    battVolt: '电池电压 / 电流',
    battPower: '电池功率',
    battRemain: '电池剩余电量',
    battConsumed: '电池已消耗电量',
    actuators: '执行器通道',
    accel: '振动：三轴加速度',
    gyro: '振动：三轴角速度',
    ekf: 'EKF 新息测试比',
    gpsSat: 'GPS 卫星数',
    gpsAcc: 'GPS 定位精度 eph / epv',
    gpsFix: 'GPS 定位类型',
    rcChannel: 'RC 遥控通道',
    rcRssi: 'RC RSSI',
    cpu: 'CPU / RAM 占用'
  };

  // 主界面：用主 data.charts 走同一套 builder（与改造前口径完全一致）
  const attitudeSeries = $derived(buildAttitudeSeries(ch));
  const altitudeSeries = $derived(buildAltitudeSeries(ch));
  const vzSeries = $derived(buildVzSeries(ch));
  const velocitySeries = $derived(buildVelocitySeries(ch));
  const battVoltSeries = $derived(buildBattVoltSeries(ch));
  const battPowerSeries = $derived(buildBattPowerSeries(ch));
  const battRemainSeries = $derived(buildBattRemainSeries(ch));
  const battConsumedSeries = $derived(buildBattConsumedSeries(ch));
  const actuatorSeries = $derived(buildActuatorSeries(ch));
  const actuatorUnit = $derived(ch?.actuators?.unit === 'pwm_us' ? 'PWM µs' : '输出 %');
  const actuatorYLabel = $derived(ch?.actuators?.unit === 'pwm_us' ? 'PWM µs' : '%');
  const accelSeries = $derived(buildAccelSeries(ch));
  const gyroSeries = $derived(buildGyroSeries(ch));
  const ekfSeries = $derived(buildEkfSeries(ch));
  const gpsSatSeries = $derived(buildGpsSatSeries(ch));
  const gpsAccSeries = $derived(buildGpsAccSeries(ch));
  const gpsFixSeries = $derived(buildGpsFixSeries(ch));
  const rcChannelSeries = $derived(buildRcChannelSeries(ch));
  const rcRssiSeries = $derived(buildRcRssiSeries(ch));
  const cpuSeries = $derived(buildCpuSeries(ch));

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
    if (!d) throw new Error('没有主分析结果');
    if (auxActive !== null) cancelActiveAux();
    const range = clampAuxRange(d, startS, endS);
    if (range === null) throw new Error('可见区间无效');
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
      if (!aux || !aux.charts || !aux.window) throw new Error('高分辨率结果为空');
      const series = SERIES_BUILDERS[key](aux.charts);
      if (!Array.isArray(series) || series.length === 0) {
        throw new Error('该区间内没有此图的高分辨率数据');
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
    lines.push('PX4 飞行回顾 · ' + (baseName(logPath) || 'log'));
    lines.push(
      '窗口: ' +
        fmt(d.window.start_s, 2) +
        '–' +
        fmt(d.window.end_s, 2) +
        ' s（' +
        fmt(d.window.duration_s, 2) +
        ' s，' +
        (d.window.whole ? '整段' : '部分区间') +
        '）'
    );
    lines.push(
      '解锁: ' + fmt(s.armed_s, 1) + ' s · 飞行: ' + fmt(s.flight_s, 1) + ' s · 模式: ' + fmtInt(s.mode_count) + ' 段'
    );
    lines.push(
      '最大高度: ' +
        fmt(s.max_altitude_m, 2) +
        ' m · 最大水平速度: ' +
        fmt(s.max_horizontal_speed_mps, 2) +
        ' m/s · 水平距离: ' +
        fmt(s.distance_m, 1) +
        ' m'
    );
    if (s.battery) {
      lines.push(
        '电池: 最低 ' +
          fmt(s.battery.min_voltage_v, 2) +
          ' V · 最低电芯 ' +
          fmt(s.battery.min_cell_voltage_v, 2) +
          ' V · 最低剩余 ' +
          fmt(s.battery.remaining_min_pct, 0) +
          '% · 消耗 ' +
          fmt(s.battery.consumed_mah, 0) +
          ' mAh'
      );
    }
    if (s.ekf) lines.push('EKF 最大创新比: ' + fmt(s.ekf.max_ratio, 2) + '（' + (s.ekf.max_ratio_field || '—') + '）');
    lines.push('');
    for (const c of checks) {
      lines.push('[' + sevLabel(c.severity) + '] ' + c.title + '：' + c.message);
    }
    return lines.join('\n') + '\n';
  }
  async function copyJson(): Promise<void> {
    if (!data) return;
    expNote = (await copyText(jsonText())) ? '已复制结果 JSON' : '复制失败：剪贴板不可用';
  }
  function downloadJson(): void {
    if (!data) return;
    downloadText(exportName, jsonText(), 'application/json;charset=utf-8');
    expNote = '已下载 ' + exportName;
  }
  async function copySummary(): Promise<void> {
    if (!data) return;
    expNote = (await copyText(summaryText())) ? '已复制摘要' : '复制失败：剪贴板不可用';
  }
</script>

<div class="pxv">
  <div class="top">
    <div class="trow">
      <span class="tlabel">当前日志</span>
      {#if logPath !== ''}
        <span class="tpath" title={logPath}>{logPath}</span>
        {#if logKind === 'ulog'}
          <span class="tag ulog">PX4 ULog</span>
        {:else if logKind !== ''}
          <span class="tag warn">{logKind}</span>
        {/if}
      {:else}
        <span class="dim">（未打开日志）</span>
      {/if}
      <span class="ro">仅读取分析，不修改/不复制原文件（本机日志目录 / QGroundControl/Logs）</span>
    </div>
    <div class="trow qgcrow">
      <label class="qsel">
        PX4 日志
        <select
          aria-label="PX4 日志"
          value={px4SelectValue}
          onchange={pickPx4}
          disabled={px4Picks.length === 0 || pickOpening !== ''}
          title="PX4 日志：本机日志目录 + QGroundControl/Logs 中按内容识别的 ULog；选择后打开并自动运行回顾（不会修改/复制原文件）"
        >
          {#if px4Picks.length === 0}
            <option value="">{logLoading || qgc.loading ? '读取中…' : '没有 PX4 日志'}</option>
          {:else}
            <option value="">选择 PX4 日志（{px4PickCount}）…</option>
            {#each px4Picks as e (e.key)}
              <option
                value={e.key}
                title={e.name +
                  ' · ' +
                  fmtSize(e.size) +
                  ' · ' +
                  (e.source === 'qgc' ? 'QGroundControl/Logs' : '本机日志目录')}
              >
                {e.name} · {fmtSize(e.size)} · {e.source === 'qgc' ? 'QGroundControl/Logs' : '本机日志目录'}
              </option>
            {/each}
          {/if}
        </select>
      </label>
      <button class="btn" type="button" onclick={refreshPx4List} disabled={qgc.loading}>
        {qgc.loading ? '刷新中…' : '刷新'}
      </button>
      {#if px4Picks.length > 0}
        <span class="dim small qgcdir" title={qgc.directory}>
          共 {px4PickCount} 个 PX4 日志（本机日志目录 + QGroundControl/Logs）
        </span>
      {/if}
      <span class="qgctip">AP .bin 请在「文件」页 →「ArduPilot 日志」打开</span>
    </div>
    {#if px4Note !== ''}
      <div class="qgcnote" class:err={pickError !== '' || (qgc.error !== '' && px4Picks.length === 0)}>{px4Note}</div>
    {/if}
  </div>

  {#if !isUlog}
    <div class="hint">
      <div>
        {#if logPath === ''}
          <b>需要 PX4 ULog（.ulg）日志。</b>可在上方「PX4 日志」选择器选取，或在左侧「文件」页 →「PX4 日志」打开/导入
          .ulg 文件。
        {:else}
          <b>当前日志不是 PX4 ULog（.ulg）</b>，当前格式：<code>{logKind || '未知'}</code>。PX4 飞行回顾仅支持
          .ulg；可在上方「PX4 日志」选择器选取，或在「文件」页 →「PX4 日志」打开/导入 .ulg 文件。
        {/if}
      </div>
      <div class="dim small">
        PX4 飞行回顾是本机原生分析（仅读取 ULog，不修改原文件）：解析 ULog
        后给出总览、启发式自动检查与姿态/高度/速度/电池/执行器/振动/EKF/GPS/RC/CPU
        曲线；不上传日志，不写飞控。旧固件（仅有 estimator_status、缺少 battery/GPS
        等）也能运行，缺失的数据会明确显示「该日志没有 X 数据」。
      </div>
    </div>
  {:else}
    <div class="runbar">
      <button class="btn primary" type="button" onclick={doRun} disabled={running}>
        {running ? '分析中…' : '重新分析'}
      </button>
      {#if running}
        <button class="btn" type="button" onclick={() => cancelAnalysis('px4_review')}>取消</button>
        <div class="prog"><div class="pfill" style="width:{Math.max(2, job?.pct ?? 0)}%"></div></div>
        <span class="stage">{job?.stage ?? '已排队'} · {(job?.pct ?? 0).toFixed(0)}%</span>
      {:else if job?.status === 'done'}
        <span class="ok">完成 · {job.elapsedMs} ms</span>
      {/if}
      <span class="dim small runhint">
        时间区间由上方「应用时间区间」经 runAnalysis 自动注入；修改区间后请点「重新分析」。
      </span>
    </div>

    {#if job?.status === 'error'}
      {#if job.code === 'cancelled'}
        <div class="warnbox">已取消本次分析；可点「重新分析」重新运行。</div>
      {:else}
        <div class="errbox">
          分析失败：{job.error || '未知错误'} <span class="dim">({job.code || 'error'})</span>
          {#if job.code === 'not_ulog'}
            <div class="dim small">当前日志不是 PX4 ULog（.ulg）；请重新选择 .ulg 日志后再试。</div>
          {:else if job.code === 'bad_params'}
            <div class="dim small">时间区间无效（例如与日志范围无重叠或起止倒置）；请调整上方时间区间后重新分析。</div>
          {:else if job.code === 'no_log'}
            <div class="dim small">尚无已打开的日志；请先在「文件」页打开或在上方「PX4 日志」选择器选取 .ulg。</div>
          {/if}
        </div>
      {/if}
    {/if}

    {#if stale}
      <div class="warnbox">
        下方结果来自先前分析的日志，不是当前日志 <b>{logPath}</b>；请点「重新分析」。
      </div>
    {/if}

    {#if running && !data}
      <div class="hint">
        <div>
          正在解析 ULog topics 并汇总统计、计算自动检查与曲线… {#if job?.stage}<span class="dim">
              （{job.stage} · {(job.pct ?? 0).toFixed(0)}%）
            </span>{/if}
        </div>
      </div>
    {:else if !data && job?.status !== 'error'}
      <div class="hint">
        <div>点击「重新分析」：解析当前 .ulg，生成总览卡片、自动检查、模式/事件与主要曲线。</div>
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
          <b>日志</b>
          {data.log.kind || 'ulog'} · {fmtInt(data.log.topics)} topics · {fmtInt(data.log.records)} 记录 · {fmtInt(
            data.log.param_count
          )} 参数
        </span>
        <span>
          <b>分析区间</b>
          {fmt(data.window.start_s, 2)}–{fmt(data.window.end_s, 2)} s（{fmt(data.window.duration_s, 2)} s · {windowNote}）
        </span>
        {#if job?.elapsedMs !== undefined}<span><b>耗时</b> {job.elapsedMs} ms</span>{/if}
        <span><b>口径</b> RGCS 原生重算 · schema {data.schema ?? 1}</span>
      </div>

      {#if warnings.length > 0}
        <div class="warnbox">
          <b>提示（{warnings.length} 条）</b>
          {#each warnings as w, i (i)}<div>· {w}</div>{/each}
        </div>
      {/if}

      <div class="acts export">
        <button class="btn" type="button" onclick={() => void copyJson()}>复制 JSON</button>
        <button class="btn" type="button" onclick={downloadJson}>下载 {exportName}</button>
        <button class="btn" type="button" onclick={() => void copySummary()}>复制摘要</button>
        <span class="dim small">导出内容为本次分析窗口的结果（无参数写回，不含任何写飞控动作）</span>
        {#if expNote}<span class="ok small">{expNote}</span>{/if}
      </div>

      <div class="panel meta">
        <div class="metarow">
          <span>
            <b>机型 / 飞控</b>
            {info['sys_name'] || '—'}{#if info['ver_hw']}
              · {info['ver_hw']}{/if}
          </span>
          <span><b>固件</b> {info['ver_sw'] || '—'}</span>
          <span>
            <b>日志范围</b>
            {fmt(data.log.start_s, 2)}–{fmt(data.log.end_s, 2)} s（时长 {fmt(data.log.duration_s, 2)} s）
          </span>
          <span><b>解析</b> {parseNote}</span>
        </div>
        {#if infoEntries.length > 0}
          <details class="infofold">
            <summary>日志 info 元数据（{infoEntries.length} 项）</summary>
            <div class="infogrid">
              {#each infoEntries as [k, v] (k)}
                <span class="infok">{k}</span><span class="infov">{v}</span>
              {/each}
            </div>
          </details>
        {/if}
      </div>

      <div class="phrow ovhead">
        <span class="ph">总览（{cards.length} 项；null / 缺失显示 —）</span>
        <span class="dim small">统计均在时间窗内、抽稀前全分辨率数据上计算</span>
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
          <span class="ph">自动检查（{checks.length} 项 · RGCS 启发式阈值，仅辅助排查）</span>
          <span class="chksum">
            {#each SEV_KEYS as k (k)}
              <span class="sc sev-{k}">{SEV_LABEL[k]} {sevCounts[k]}</span>
            {/each}
          </span>
        </div>
        {#if checks.length === 0}
          <div class="nodata">本次结果没有检查项。</div>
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
                      <summary>细节</summary>
                      <div class="cdtext">{c.detail}</div>
                    </details>
                  {/if}
                </div>
              </div>
            {/each}
          </div>
        {/if}
        <div class="dim small">
          严重级别：错误 / 警告 / 提示 / 通过；缺数据时给「提示」而不误报错误。判定阈值见各检查项 detail 与
          <code>crates/logtools/src/px4_review.rs</code> 模块头；自动检查不替代试飞与人工判读。
        </div>
      </div>

      <div class="panel">
        <div class="phrow">
          <span class="ph">飞行模式时间线（{modes.length} 段 · commander_state → vehicle_status.nav_state 回退）</span>
          {#if modes.length > 0}
            <span class="dim small">色块宽度 ∝ 持续时长；悬停查看起止/时长</span>
          {/if}
        </div>
        {#if modes.length === 0}
          <div class="nodata">该日志没有模式数据（commander_state / vehicle_status 缺失或窗口内无样本）。</div>
        {:else}
          <div class="mtl" role="img" aria-label="飞行模式时间线">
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
                    aria-label={'定位模式 ' + m.name}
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
          <span class="ph">事件文字（{textEvents.length} 条{textEvents.length >= 50 ? ' · 上限 50' : ''}）</span>
          {#if onLocate && data.events?.failsafe_time_us}
            {@const at = data.events.failsafe_time_us}
            <button class="btn tiny" onclick={() => onLocate?.(at, '失效保护')}>定位失效保护</button>
          {/if}
          <span class="dim small">窗口内日志文本事件：按 error &gt; warn &gt; info 优先级取前 50 条，再按时间升序</span>
        </div>
        {#if textEvents.length === 0}
          <div class="nodata">该窗口内没有文本事件。</div>
        {:else}
          <LogEventFilter bind:filter={eventFilter} count={filteredEvents.length} total={textEvents.length} />
          {#if filteredEvents.length === 0}<div class="nodata">没有符合筛选条件的事件。</div>{/if}
          <div class="evlist">
            {#each shownEvents as ev, i (i)}
              <div class="ev {levelClass(ev.level)}">
                {#if onLocate && ev.t_s > 0}
                  <button
                    class="btn tiny evt"
                    onclick={() => onLocate?.(Math.round(ev.t_s * 1e6), ev.message)}
                    aria-label={'定位事件 ' + ev.message}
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
                {showAllEvents ? '收起' : '展开全部 ' + filteredEvents.length + ' 条'}
              </button>
            </div>
          {/if}
        {/if}
      </div>

      <div class="phrow ovhead">
        <span class="ph">主要曲线（每序列 ≤ max_points 抽稀、保留首末；非有限值画为断开/null）</span>
        <span class="dim small">横轴 = ULog 原始时间 s（time_us/1e6），与日志曲线/时间区间同一坐标</span>
      </div>

      <div class="charts">
        <div class="panel">
          <div class="phrow">
            <span class="ph">姿态：实测 vs 设定（°）</span>
            {#if ch?.attitude}<span class="dim small">{ch.attitude.t_s?.length ?? 0} 点</span>{/if}
          </div>
          {#if attitudeSeries.length > 0}
            <AnalysisChart
              title=""
              xLabel="时间 s"
              yLabel="角度 °"
              series={attitudeSeries}
              height={185}
              label={CHART_LABELS.attitude}
              loadRange={LOAD_RANGE.attitude}
              onmodalclose={cancelActiveAux}
              onreset={cancelActiveAux}
            />
            <div class="dim small">
              实测：vehicle_attitude q[0..3] → 321
              欧拉角（roll/pitch/yaw，deg）；设定：vehicle_attitude_setpoint（四元数或
              roll/pitch/yaw_body），按最近时间对齐（|Δt| ≤ 0.25 s）；无设定数据时不画设定曲线。
            </div>
          {:else}
            <div class="nodata">该日志没有姿态数据（vehicle_attitude 缺失或窗口内无样本）。</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">高度 / 垂速（向上为正）</span>
            {#if ch?.altitude}<span class="dim small">{ch.altitude.t_s?.length ?? 0} 点</span>{/if}
          </div>
          {#if altitudeSeries.length + vzSeries.length > 0}
            {#if altitudeSeries.length > 0}
              <div class="subh">高度（m）· alt_m = −z，相对 EKF 局部原点</div>
              <AnalysisChart
                title=""
                xLabel="时间 s"
                yLabel="高度 m"
                series={altitudeSeries}
                height={138}
                label={CHART_LABELS.altitude}
                loadRange={LOAD_RANGE.altitude}
                onmodalclose={cancelActiveAux}
                onreset={cancelActiveAux}
              />
            {/if}
            {#if vzSeries.length > 0}
              <div class="subh">垂速（m/s）· 正 = 爬升，vz = −vehicle_local_position.vz</div>
              <AnalysisChart
                title=""
                xLabel="时间 s"
                yLabel="垂速 m/s"
                series={vzSeries}
                height={128}
                label={CHART_LABELS.vz}
                loadRange={LOAD_RANGE.vz}
                onmodalclose={cancelActiveAux}
                onreset={cancelActiveAux}
              />
            {/if}
            <div class="dim small">
              基准为 vehicle_local_position 采样；高度/垂速设定取 vehicle_local_position_setpoint（最近时间对齐 ≤ 0.25
              s，无则 不画）。最大高度/爬升/下降见总览卡片。
            </div>
          {:else}
            <div class="nodata">该日志没有高度/垂速数据（vehicle_local_position 缺失或窗口内无样本）。</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">速度（m/s）</span>
            {#if ch?.velocity}<span class="dim small">{ch.velocity.t_s?.length ?? 0} 点</span>{/if}
          </div>
          {#if velocitySeries.length > 0}
            <AnalysisChart
              title=""
              xLabel="时间 s"
              yLabel="速度 m/s"
              series={velocitySeries}
              height={185}
              label={CHART_LABELS.velocity}
              loadRange={LOAD_RANGE.velocity}
              onmodalclose={cancelActiveAux}
              onreset={cancelActiveAux}
            />
            <div class="dim small">
              水平速度 = hypot(vx, vy)；设定来自 vehicle_local_position_setpoint.vx_sp/vy_sp（最近对齐 ≤ 0.25 s）；vx/vy
              为局部坐标北/东分量。
            </div>
          {:else}
            <div class="nodata">该日志没有速度数据（vehicle_local_position 缺失或窗口内无样本）。</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">电池（电压 / 电流 / 功率 / 电量）</span>
            {#if ch?.battery}<span class="dim small">{ch.battery.t_s?.length ?? 0} 点</span>{/if}
          </div>
          {#if battVoltSeries.length + battPowerSeries.length + battRemainSeries.length + battConsumedSeries.length > 0}
            <div class="subgrid">
              {#if battVoltSeries.length > 0}
                <div class="subchart">
                  <div class="subh">电压（V）/ 电流（A）</div>
                  <AnalysisChart
                    title=""
                    xLabel="时间 s"
                    yLabel="V / A"
                    series={battVoltSeries}
                    height={125}
                    label={CHART_LABELS.battVolt}
                    loadRange={LOAD_RANGE.battVolt}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
              {#if battPowerSeries.length > 0}
                <div class="subchart">
                  <div class="subh">功率（W）= 电压 × 电流</div>
                  <AnalysisChart
                    title=""
                    xLabel="时间 s"
                    yLabel="功率 W"
                    series={battPowerSeries}
                    height={125}
                    label={CHART_LABELS.battPower}
                    loadRange={LOAD_RANGE.battPower}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
              {#if battRemainSeries.length > 0}
                <div class="subchart">
                  <div class="subh">剩余电量（%）= remaining × 100</div>
                  <AnalysisChart
                    title=""
                    xLabel="时间 s"
                    yLabel="剩余 %"
                    series={battRemainSeries}
                    height={125}
                    label={CHART_LABELS.battRemain}
                    loadRange={LOAD_RANGE.battRemain}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
              {#if battConsumedSeries.length > 0}
                <div class="subchart">
                  <div class="subh">已消耗电量（mAh）= discharged_mah</div>
                  <AnalysisChart
                    title=""
                    xLabel="时间 s"
                    yLabel="消耗 mAh"
                    series={battConsumedSeries}
                    height={125}
                    label={CHART_LABELS.battConsumed}
                    loadRange={LOAD_RANGE.battConsumed}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
            </div>
            <div class="dim small">
              数据来自 battery_status；剩余电量百分比、最低电芯电压、最大压差、消耗 mAh
              与功率见总览/电池检查项；电芯数按 voltage_cell_v 中 &gt; 0.5 V 的个数估计，全 0 / 缺失时视为未知（不显示
              0S；电池检查项会按电压/估算串数给出参考最低电芯，并在 detail 说明）。
            </div>
          {:else}
            <div class="nodata">该日志没有电池数据（battery_status 缺失或窗口内无样本）。</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">执行器通道（{actuatorUnit}）</span>
            {#if ch?.actuators}
              <span class="dim small">{ch.actuators.t_s?.length ?? 0} 点 · {actuatorSeries.length} 通道</span>
            {/if}
          </div>
          {#if actuatorSeries.length > 0}
            <AnalysisChart
              title=""
              xLabel="时间 s"
              yLabel={actuatorYLabel}
              series={actuatorSeries}
              height={185}
              label={CHART_LABELS.actuators}
              loadRange={LOAD_RANGE.actuators}
              onmodalclose={cancelActiveAux}
              onreset={cancelActiveAux}
            />
            <div class="dim small">
              来源：{data.summary.actuators?.source ?? '—'} · 单位：{actuatorUnit}{#if ch?.actuators?.unit === 'pwm_us'}
                （PWM µs 按 (v−1000)/10 换算为百分比）{/if}。饱和占比 = 任一通道 ≥ 95% 的采样占比；通道不均衡 = 每采样
              max−min 的时间均值。饱和占比 ≥ 20% 或通道不均衡 ≥ 30% 为「错误」阈值，≥ 5% / ≥ 15% 为「警告」阈值（RGCS
              启发式）。
            </div>
          {:else}
            <div class="nodata">
              该日志没有执行器数据（actuator_motors / actuator_outputs 缺失、通道全为 0 或窗口内无样本）。
            </div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">振动：三轴加速度与角速度</span>
            {#if ch?.vibration}<span class="dim small">{ch.vibration.t_s?.length ?? 0} 点</span>{/if}
          </div>
          {#if accelSeries.length + gyroSeries.length > 0}
            {#if accelSeries.length > 0}
              <div class="subh">加速度 X / Y / Z（m/s²）· 来自 sensor_combined</div>
              <AnalysisChart
                title=""
                xLabel="时间 s"
                yLabel="加速度 m/s²"
                series={accelSeries}
                height={140}
                label={CHART_LABELS.accel}
                loadRange={LOAD_RANGE.accel}
                onmodalclose={cancelActiveAux}
                onreset={cancelActiveAux}
              />
            {/if}
            {#if gyroSeries.length > 0}
              <div class="subh">角速度 X / Y / Z（rad/s）</div>
              <AnalysisChart
                title=""
                xLabel="时间 s"
                yLabel="角速度 rad/s"
                series={gyroSeries}
                height={130}
                label={CHART_LABELS.gyro}
                loadRange={LOAD_RANGE.gyro}
                onmodalclose={cancelActiveAux}
                onreset={cancelActiveAux}
              />
            {/if}
            <div class="dim small">
              振动源：{data.summary.vibration?.source ?? '—'}；夹振计数/振动指标/vibe 最大值见总览与振动检查项（来自
              vehicle_imu_status / estimator_status）。夹振计数 &gt; 0，或 accel 指标 / vibe 最大值 &gt; 30
              时为「警告」阈值（RGCS 启发式）；角速度字段缺失时只画加速度。
            </div>
          {:else}
            <div class="nodata">该日志没有振动数据（sensor_combined 的 accel/gyro 缺失或窗口内无样本）。</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">EKF 新息测试比（test ratios）</span>
            {#if ch?.ekf}<span class="dim small">{ch.ekf.t_s?.length ?? 0} 点</span>{/if}
          </div>
          {#if ekfSeries.length > 0}
            <AnalysisChart
              title=""
              xLabel="时间 s"
              yLabel="测试比"
              series={ekfSeries}
              height={185}
              label={CHART_LABELS.ekf}
              loadRange={LOAD_RANGE.ekf}
              onmodalclose={cancelActiveAux}
              onreset={cancelActiveAux}
            />
            <div class="dim small">
              来源：{data.summary.ekf?.source ?? 'estimator_status'}；各字段取有限值最大值。测试比 &gt; 1
              提示新息超出预期（可能传感器/模型异常，警告），&gt; 5 为「错误」阈值（RGCS
              启发式）；请结合字段与飞行阶段判读。
              {#if (data.summary.ekf?.over_one_fields ?? []).length > 0}
                当前超 1 字段：{data.summary.ekf?.over_one_fields?.join('、')}。
              {:else if data.summary.ekf}
                当前没有超 1 的字段。
              {/if}
            </div>
          {:else}
            <div class="nodata">该日志没有 EKF 创新比数据（estimator_status 缺失、ratio 字段全缺或窗口内无样本）。</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">GPS：卫星数 / 精度 / 定位类型</span>
            {#if ch?.gps}<span class="dim small">{ch.gps.t_s?.length ?? 0} 点</span>{/if}
          </div>
          {#if gpsSatSeries.length + gpsAccSeries.length + gpsFixSeries.length > 0}
            <div class="subgrid">
              {#if gpsSatSeries.length > 0}
                <div class="subchart">
                  <div class="subh">卫星数（satellites_used）</div>
                  <AnalysisChart
                    title=""
                    xLabel="时间 s"
                    yLabel="颗"
                    series={gpsSatSeries}
                    height={118}
                    label={CHART_LABELS.gpsSat}
                    loadRange={LOAD_RANGE.gpsSat}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
              {#if gpsAccSeries.length > 0}
                <div class="subchart">
                  <div class="subh">精度估计 eph / epv（m，越小越好）</div>
                  <AnalysisChart
                    title=""
                    xLabel="时间 s"
                    yLabel="m"
                    series={gpsAccSeries}
                    height={118}
                    label={CHART_LABELS.gpsAcc}
                    loadRange={LOAD_RANGE.gpsAcc}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
              {#if gpsFixSeries.length > 0}
                <div class="subchart">
                  <div class="subh">定位类型 fix_type（≥ 3 = 3D 定位）</div>
                  <AnalysisChart
                    title=""
                    xLabel="时间 s"
                    yLabel="fix"
                    series={gpsFixSeries}
                    height={118}
                    label={CHART_LABELS.gpsFix}
                    loadRange={LOAD_RANGE.gpsFix}
                    onmodalclose={cancelActiveAux}
                    onreset={cancelActiveAux}
                  />
                </div>
              {/if}
            </div>
            <div class="dim small">
              来源：{data.summary.gps?.source ?? 'vehicle_gps_position'}；fix 类型 {data.summary.gps?.fix_types?.join(
                '/'
              ) || '—'}（3D 定位：{data.summary.gps?.has_3d_fix ? '是' : '否'}）。卫星数 &lt; 6 或 eph &gt; 5 m
              为警告阈值（启发式）；无 GPS 的日志（如仅室内/光流）会明确显示无数据。
            </div>
          {:else}
            <div class="nodata">该日志没有 GPS 数据（vehicle_gps_position 缺失或窗口内无样本）。</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">RC 通道 / RSSI</span>
            {#if ch?.rc}<span class="dim small">{ch.rc.t_s?.length ?? 0} 点</span>{/if}
          </div>
          {#if rcChannelSeries.length + rcRssiSeries.length > 0}
            {#if rcChannelSeries.length > 0}
              <div class="subh">
                遥控通道（{data.summary.rc?.source === 'manual_control_setpoint'
                  ? 'manual_control_setpoint：Roll / Pitch / Yaw / Throttle'
                  : 'input_rc：前 N 通道（上限 8）'}）
              </div>
              <AnalysisChart
                title=""
                xLabel="时间 s"
                yLabel="通道值"
                series={rcChannelSeries}
                height={140}
                label={CHART_LABELS.rcChannel}
                loadRange={LOAD_RANGE.rcChannel}
                onmodalclose={cancelActiveAux}
                onreset={cancelActiveAux}
              />
            {/if}
            {#if rcRssiSeries.length > 0}
              <div class="subh">RSSI（input_rc.rssi）</div>
              <AnalysisChart
                title=""
                xLabel="时间 s"
                yLabel="RSSI"
                series={rcRssiSeries}
                height={118}
                label={CHART_LABELS.rcRssi}
                loadRange={LOAD_RANGE.rcRssi}
                onmodalclose={cancelActiveAux}
                onreset={cancelActiveAux}
              />
            {/if}
            <div class="dim small">
              来源：{data.summary.rc?.source ?? '—'}；通道数 {data.summary.rc?.channel_count ?? '—'}；rc_lost /
              rc_failsafe：{data.summary.rc?.rc_lost_any ? '出现过' : '未见'}。仅 manual_control_setpoint 时无 RSSI。
            </div>
          {:else}
            <div class="nodata">该日志没有 RC 数据（input_rc / manual_control_setpoint 缺失或窗口内无样本）。</div>
          {/if}
        </div>

        <div class="panel">
          <div class="phrow">
            <span class="ph">CPU / RAM 占用（%）</span>
            {#if ch?.cpu}<span class="dim small">{ch.cpu.t_s?.length ?? 0} 点</span>{/if}
          </div>
          {#if cpuSeries.length > 0}
            <AnalysisChart
              title=""
              xLabel="时间 s"
              yLabel="占用 %"
              series={cpuSeries}
              height={185}
              label={CHART_LABELS.cpu}
              loadRange={LOAD_RANGE.cpu}
              onmodalclose={cancelActiveAux}
              onreset={cancelActiveAux}
            />
            <div class="dim small">
              来自 cpuload.load 与 ram_usage（0..1 → ×100%）；CPU 峰值 ≥ 80% 警告、≥ 95% 错误，RAM 仅展示（见 CPU
              检查项）。
            </div>
          {:else}
            <div class="nodata">该日志没有 CPU 负载数据（cpuload 缺失或窗口内无样本）。</div>
          {/if}
        </div>
      </div>

      <div class="limits">
        <b>口径与免责声明</b>
        <div>
          · 仅本地分析：本工具仅读取当前已打开的 ULog 与 PX4
          日志目录（QGroundControl/Logs；不修改、不复制、不上传原文件），不向飞控下发任何参数或指令。
        </div>
        <div>
          · 自动检查是 RGCS 的启发式规则，用于快速定位可疑迹象，<b>不替代试飞、厂家检查单或正式事故调查</b>；电池阈值按
          LiPo 风格估计（最低电芯 &lt; 3.5 V 警告、&lt; 3.2 V 错误；最低剩余 &lt; 20% 警告、&lt; 10%
          错误），其他化学体系仅作参考；其余阈值见各检查项 detail 与 <code>crates/logtools/src/px4_review.rs</code> 模块头。
        </div>
        <div>
          · 时间基准为 ULog 原始 time_us/1e6
          秒（与日志曲线/时间区间同一坐标）；统计与检查在有效分析窗口内、抽稀前全分辨率数据上计算；曲线按 max_points
          均匀抽稀并保留首末，非有限值写 null（并在 warnings 说明）。
        </div>
        <div>
          · 参考口径：PX4 Flight Review（开源的 PX4 日志回顾实现；pyulog 解析与测试比/振动检查思路）。RGCS 为独立 Rust
          原生重算（rgcs-native-px4-review-rust），不向 logs.px4.io 上传任何数据；与参考实现的口径差异见
          docs/NATIVE-ANALYSIS.md。
        </div>
        <div>
          · 高度相对 EKF 局部原点（向上为正，可能为负）；速度/距离取水平分量；模式名称/编号：commander_state.main_state
          用 commander 表，无则回退 vehicle_status.nav_state（按字段格式区分新旧 PX4 nav 表，未知编号显示 mode
          N；详见模块头）；actuator_outputs 的 PWM 单位按数值推断（详见 warnings）。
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
