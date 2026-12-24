<script lang="ts">
  /** RotationCheck 原生视图：ArduPilot 标准旋转 / 自定义 Roll-Pitch-Yaw 的旋转矩阵、三轴指向、欧拉角与日志安装方向检查。 */
  import { onDestroy, onMount } from 'svelte';
  import { analysisState, runAnalysis, cancelAnalysis } from '../../analysisFeed.svelte.ts';
  import { copyText, downloadText } from './analysisExport';
  import { t, type MessageKey } from '../../../lib/i18n/lang.svelte';

  let { logPath, logKind }: { logPath: string; logKind: string } = $props();

  interface EulerDeg {
    roll: number;
    pitch: number;
    yaw: number;
  }
  interface CatalogItem {
    id: number;
    name: string;
    enum_name?: string | null;
    euler_input_deg?: number[] | null;
    is_custom?: boolean;
  }
  interface CheckItem {
    id: string;
    ok: boolean;
    severity?: string;
    message: string;
    detail?: Record<string, unknown>;
  }
  interface AxisMapping {
    sensor_axis: string;
    sensor_meaning?: string;
    sensor_meaning_zh?: string;
    rotated_vector: number[];
    points_to: string;
    points_to_axis: string;
    points_to_sign: number;
    alignment: number;
    pure: boolean;
    description: string;
  }
  interface VizAxis {
    key: string;
    axis_title?: string;
    meaning?: string;
    color?: string;
    reference_end?: number[];
    rotated_end?: number[];
    rotated_unit?: number[];
  }
  interface StandardMatch {
    matched: boolean;
    ids: number[];
    names?: string[];
    best_id?: number | null;
    best_name?: string | null;
    max_abs_error?: number | null;
    closest_id?: number | null;
    closest_name?: string | null;
    closest_max_abs_error?: number | null;
  }
  interface EulerFixPart {
    applied?: boolean;
    upstream_roundtrip_max_abs?: number;
    roundtrip_max_abs?: number;
  }
  interface LogOrient {
    param: string;
    present: boolean;
    raw_value: number | null;
    valid: boolean;
    is_custom?: boolean;
    rotation_id: number | null;
    name: string | null;
    enum_name?: string | null;
    custom_euler_deg?: EulerDeg | null;
    custom_params?: string[] | null;
    matches_selected: boolean | null;
    note?: string;
  }
  interface LogCompass {
    index: number;
    suffix?: string;
    orient: LogOrient;
    external_param: string;
    external: number | null;
    external_class: string;
    use_param: string;
    use: number | null;
    enabled: boolean | null;
    device_id_param?: string;
    device_id?: number | null;
    effective_source: string;
    effective_rotation_id: number | null;
    effective_name: string | null;
    effective_is_custom?: boolean;
    effective_custom_euler_deg?: EulerDeg | null;
    matches_selected: boolean | null;
    note?: string;
  }
  interface LogContext {
    present: boolean;
    log_params_available?: boolean;
    param_values_source?: string;
    ahrs: LogOrient;
    compasses: LogCompass[];
    comparison?: {
      selected_matches_ahrs: boolean | null;
      matching_compasses: number[];
      mismatching_compasses: number[];
      unknown_compasses: number[];
    };
    changed_during_log?: string[];
  }
  interface RotationData {
    schema?: number;
    kind?: string;
    mode: string;
    source: string;
    rotation: { id: number | null; name: string; enum_name?: string | null; is_custom?: boolean };
    catalog?: CatalogItem[];
    euler_input_deg: EulerDeg;
    euler_deg: EulerDeg;
    euler_upstream_deg?: EulerDeg;
    euler_312_deg?: EulerDeg;
    euler_312_upstream_deg?: EulerDeg;
    euler_fix?: { '321'?: EulerFixPart; '312'?: EulerFixPart };
    matrix: number[][];
    axis_mapping?: AxisMapping[];
    standard_match?: StandardMatch | null;
    checks?: CheckItem[];
    visualization?: { origin_size?: number; arrow_length?: number; axes?: VizAxis[] };
    log_context?: LogContext | null;
    warnings?: string[];
  }

  const AXIS_UI_COLOR: Record<string, string> = { x: '#4aa3ff', y: '#ff6b6b', z: '#35d07f' };
  function axisLabel(k: string): string | undefined {
    if (k === 'x') return t('full.full-analysis-a.rc.axis.x');
    if (k === 'y') return t('full.full-analysis-a.rc.axis.y');
    if (k === 'z') return t('full.full-analysis-a.rc.axis.z');
    return undefined;
  }
  function extLabel(v: string): string {
    if (v === 'internal') return t('full.full-analysis-a.rc.ext.internal');
    if (v === 'external') return t('full.full-analysis-a.rc.ext.external');
    if (v === 'forced_external') return t('full.full-analysis-a.rc.ext.forced');
    if (v === 'unknown') return t('full.full-analysis-a.rc.ext.unknown');
    return v;
  }
  function compassSourceLabel(v: string): string {
    if (v === 'ahrs_orientation') return t('full.full-analysis-a.rc.compassSource.ahrs');
    if (v === 'compass_orient') return t('full.full-analysis-a.rc.compassSource.compassOrient');
    if (v === 'unknown') return t('full.full-analysis-a.rc.compassSource.unknown');
    return v;
  }
  const CX = 190;
  const CY = 150;
  const SCALE = 250;

  // ---- 输入状态（表单型工具；无日志也可用） ----
  let rotationSel = $state('0');
  let roll = $state<string | number>(0);
  let pitch = $state<string | number>(0);
  let yaw = $state<string | number>(0);
  let useLogAhrs = $state(false);
  type UiNote = { key: MessageKey; params?: Record<string, string | number> };
  let note = $state<UiNote | null>(null);
  function noteText(n: UiNote | null): string {
    return n ? t(n.key, n.params) : '';
  }
  let lastSig = $state('');
  let lastLogPath = $state('');
  // 仅首次结果用于回填表单，之后不再覆盖用户输入（普通变量，不参与响应式）。
  let synced = false;

  const job = $derived(
    analysisState.current['rotation_check'] ? analysisState.jobs[analysisState.current['rotation_check']] : undefined
  );
  const data = $derived(job && job.status === 'done' ? (job.result as unknown as RotationData) : null);
  const canUseLog = $derived(logKind === 'dataflash' && logPath !== '');
  const catalog = $derived(data?.catalog ?? []);
  const warnings = $derived(data?.warnings ?? []);
  const checks = $derived(data?.checks ?? []);
  const matrix = $derived(data?.matrix ?? []);
  const axisMapping = $derived(data?.axis_mapping ?? []);
  const stdMatch = $derived(data?.standard_match ?? null);
  const logCtx = $derived(data?.log_context ?? null);
  const fix321 = $derived(data?.euler_fix?.['321'] ?? null);
  const fix312 = $derived(data?.euler_fix?.['312'] ?? null);
  const anyFix = $derived(!!(fix321?.applied || fix312?.applied));
  const okCount = $derived(checks.filter((c) => c.ok).length);
  const customMode = $derived(!(useLogAhrs && canUseLog) && (rotationSel === '101' || rotationSel === '102'));
  const jsonText = $derived(data ? JSON.stringify(data, null, 2) : '');

  interface SvgAxis {
    key: string;
    color: string;
    ref: [number, number];
    rot: [number, number];
    label: string;
    lx: number;
    ly: number;
    anchor: 'start' | 'end' | 'middle';
  }

  function project(v: number[] | undefined): [number, number] {
    const x = v?.[0] ?? 0;
    const y = v?.[1] ?? 0;
    const z = v?.[2] ?? 0;
    // 等轴投影：X 前 → 右上，Y 右 → 左上，Z 下 → 下；与后端 visualization.reference_end / rotated_end 对应。
    return [CX + (x - y) * 0.8660254 * SCALE, CY + (-(x + y) * 0.5 + z * 0.8) * SCALE];
  }

  const svgAxes = $derived.by(() => {
    const out: SvgAxis[] = [];
    for (const a of data?.visualization?.axes ?? []) {
      const ref = project(a.reference_end);
      const rot = project(a.rotated_end);
      const dx = rot[0] - CX;
      const dy = rot[1] - CY;
      const len = Math.hypot(dx, dy) || 1;
      const anchor: SvgAxis['anchor'] = dx > 8 ? 'start' : dx < -8 ? 'end' : 'middle';
      out.push({
        key: a.key,
        color: AXIS_UI_COLOR[a.key] ?? a.color ?? '#c9d5e1',
        ref,
        rot,
        label: a.key.toUpperCase() + ' ' + (axisLabel(a.key) ?? a.meaning ?? ''),
        lx: rot[0] + (dx / len) * 12,
        ly: rot[1] + (dy / len) * 12 + (dy >= 0 ? 3 : 0),
        anchor
      });
    }
    return out;
  });

  interface EulerRow {
    key: string;
    label: string;
    vals: EulerDeg | null | undefined;
    note: string;
    warn: boolean;
  }
  const eulerRows = $derived.by(() => {
    const rows: EulerRow[] = [];
    if (!data) return rows;
    rows.push({
      key: 'input',
      label: t('full.full-analysis-a.rc.euler.input.label'),
      vals: data.euler_input_deg,
      note: t('full.full-analysis-a.rc.euler.input.note'),
      warn: false
    });
    rows.push({
      key: '321',
      label: t('full.full-analysis-a.rc.euler.321.label'),
      vals: data.euler_deg,
      note: t('full.full-analysis-a.rc.euler.321.note'),
      warn: false
    });
    rows.push({
      key: '321u',
      label: t('full.full-analysis-a.rc.euler.321u.label'),
      vals: data.euler_upstream_deg ?? null,
      note: t('full.full-analysis-a.rc.euler.321u.note'),
      warn: !!fix321?.applied
    });
    rows.push({
      key: '312',
      label: t('full.full-analysis-a.rc.euler.312.label'),
      vals: data.euler_312_deg ?? null,
      note: t('full.full-analysis-a.rc.euler.312.note'),
      warn: false
    });
    rows.push({
      key: '312u',
      label: t('full.full-analysis-a.rc.euler.312u.label'),
      vals: data.euler_312_upstream_deg ?? null,
      note: t('full.full-analysis-a.rc.euler.312u.note'),
      warn: !!fix312?.applied
    });
    return rows;
  });

  const staleText = $derived.by(() => {
    if (!data) return '';
    if (data.log_context && !canUseLog) {
      return t('full.full-analysis-a.rc.stale.noLog');
    }
    if (lastLogPath === logPath) return '';
    const from =
      lastLogPath === ''
        ? t('full.full-analysis-a.rc.stale.notRead')
        : t('full.full-analysis-a.rc.stale.logPath', { path: lastLogPath });
    return t('full.full-analysis-a.rc.stale.text', {
      from,
      current: logPath === '' ? t('full.full-analysis-a.rc.stale.noOpen') : logPath
    });
  });

  function angleVal(v: string | number): number | null {
    if (v === '' || v === null || v === undefined) return null;
    const n = Number(v);
    return Number.isFinite(n) ? n : null;
  }

  function fmt(v: number | null | undefined, d = 3): string {
    if (v === null || v === undefined || !Number.isFinite(v)) return '—';
    return (Object.is(v, -0) ? 0 : v).toFixed(d);
  }

  function sigNow(): string {
    if (useLogAhrs && canUseLog) return '{}';
    if (rotationSel === '101' || rotationSel === '102') {
      return ['custom', rotationSel, angleVal(roll) ?? 'bad', angleVal(pitch) ?? 'bad', angleVal(yaw) ?? 'bad'].join(
        ':'
      );
    }
    return 'rot:' + rotationSel;
  }
  const signature = $derived(sigNow());
  const dirty = $derived(!!data && lastSig !== '' && signature !== lastSig);

  function modeLabel(m: string): string {
    return m === 'standard'
      ? t('full.full-analysis-a.rc.mode.standard')
      : m === 'custom'
        ? t('full.full-analysis-a.rc.mode.custom')
        : m;
  }
  function sourceLabel(s: string): string {
    return s === 'params'
      ? t('full.full-analysis-a.rc.source.params')
      : s === 'log_ahrs'
        ? t('full.full-analysis-a.rc.source.logAhrs')
        : s === 'default'
          ? t('full.full-analysis-a.rc.source.default')
          : s;
  }
  function sevClass(c: CheckItem): string {
    if (c.severity === 'warn') return 'warn';
    if (c.severity === 'error') return 'bad';
    if (c.severity === 'info') return 'info';
    return c.ok ? 'ok' : 'bad';
  }
  function sevText(c: CheckItem): string {
    if (c.severity === 'warn') return t('full.full-analysis-a.rc.sev.warn');
    if (c.severity === 'error') return t('full.full-analysis-a.rc.sev.error');
    if (c.severity === 'info') return t('full.full-analysis-a.rc.sev.info');
    return c.ok ? t('full.full-analysis-a.rc.sev.pass') : t('full.full-analysis-a.rc.sev.fail');
  }
  function sevIcon(c: CheckItem): string {
    if (c.severity === 'warn') return '⚠';
    if (c.severity === 'error') return '✕';
    if (c.severity === 'info') return 'ℹ';
    return c.ok ? '✓' : '✕';
  }
  function matchText(v: boolean | null | undefined): string {
    return v === true
      ? t('full.full-analysis-a.rc.match.same')
      : v === false
        ? t('full.full-analysis-a.rc.match.diff')
        : t('full.full-analysis-a.rc.match.unknown');
  }
  function matchClass(v: boolean | null | undefined): string {
    return v === true ? 'ok' : v === false ? 'bad' : 'dim';
  }

  function start(): void {
    note = null;
    const p: Record<string, unknown> = {};
    if (useLogAhrs) {
      if (!canUseLog) {
        note = { key: 'full.full-analysis-a.rc.note.noLog' };
        return;
      }
      // 空参数：后端按当前日志 AHRS_ORIENTATION（含自定义角度参数）选择。
    } else {
      const rid = Number(rotationSel);
      if (!Number.isInteger(rid)) {
        note = { key: 'full.full-analysis-a.rc.note.pickRotation' };
        return;
      }
      p.rotation = rid;
      if (rid === 101 || rid === 102) {
        const r = angleVal(roll);
        const pt = angleVal(pitch);
        const yw = angleVal(yaw);
        if (r === null || pt === null || yw === null) {
          note = { key: 'full.full-analysis-a.rc.note.customAngles' };
          return;
        }
        p.roll = r;
        p.pitch = pt;
        p.yaw = yw;
      }
    }
    synced = true;
    lastSig = sigNow();
    lastLogPath = logPath;
    runAnalysis('rotation_check', p);
  }

  async function copyJson(): Promise<void> {
    if (!jsonText) return;
    note = (await copyText(jsonText))
      ? { key: 'full.full-analysis-a.rc.note.copied' }
      : { key: 'full.full-analysis-a.rc.note.copyFailed' };
  }
  function downloadJson(): void {
    if (!data || !jsonText) return;
    const tag = data.rotation.id !== null ? String(data.rotation.id) : 'custom';
    downloadText('RotationCheck_' + tag + '.json', jsonText, 'application/json;charset=utf-8');
  }

  onMount(() => {
    // 已有进行中/已完成作业时直接沿用；否则自动用 {} 运行一次以取得旋转目录（有日志时同时取日志 AHRS 方向）。
    if (job && (job.status === 'running' || job.status === 'done')) return;
    if (canUseLog) {
      useLogAhrs = true;
      rotationSel = '0';
      lastSig = '{}';
      lastLogPath = logPath;
      runAnalysis('rotation_check', {});
    } else {
      useLogAhrs = false;
      rotationSel = '0';
      lastSig = 'rot:0';
      lastLogPath = logPath;
      runAnalysis('rotation_check', { rotation: 0 });
    }
  });

  $effect(() => {
    if (!data || synced) return;
    synced = true;
    const d = data;
    useLogAhrs = d.source === 'log_ahrs' && canUseLog;
    if (d.mode === 'standard' && d.rotation.id !== null && d.rotation.id >= 0 && d.rotation.id <= 43) {
      rotationSel = String(d.rotation.id);
    } else if (d.mode === 'custom') {
      rotationSel = d.rotation.id === 102 ? '102' : '101';
      roll = d.euler_input_deg.roll;
      pitch = d.euler_input_deg.pitch;
      yaw = d.euler_input_deg.yaw;
    }
    lastSig = sigNow();
    lastLogPath = logPath;
  });

  // 勾选「使用当前日志 AHRS 方向」并得到结果后，把表单字段同步为该日志方向，方便取消勾选后继续微调。
  $effect(() => {
    if (!data || !useLogAhrs || !canUseLog || data.source !== 'log_ahrs') return;
    if (data.mode === 'standard' && data.rotation.id !== null) {
      rotationSel = String(data.rotation.id);
    } else if (data.mode === 'custom') {
      rotationSel = data.rotation.id === 102 ? '102' : '101';
      roll = data.euler_input_deg.roll;
      pitch = data.euler_input_deg.pitch;
      yaw = data.euler_input_deg.yaw;
    }
  });

  $effect(() => {
    if (!canUseLog && useLogAhrs) useLogAhrs = false;
  });

  onDestroy(() => {
    cancelAnalysis('rotation_check');
  });
</script>

<div class="xv">
  {#if logPath !== '' && !canUseLog}
    <div class="hint">
      {t('full.full-analysis-a.rc.wrongLog.before')}<b>{logKind || t('full.full-analysis-a.rc.unknownFormat')}</b>{t(
        'full.full-analysis-a.rc.wrongLog.mid'
      )}<code>.bin</code>{t('full.full-analysis-a.rc.wrongLog.after')}
    </div>
  {/if}

  <div class="bar">
    <label class="chk" title={t('full.full-analysis-a.rc.useLog.title')}>
      <input type="checkbox" bind:checked={useLogAhrs} disabled={!canUseLog} />{t(
        'full.full-analysis-a.rc.useLog.label'
      )}
    </label>
    <label>
      {t('full.full-analysis-a.rc.rotateLabel')}
      <select bind:value={rotationSel} disabled={(useLogAhrs && canUseLog) || catalog.length === 0}>
        {#if catalog.length === 0}
          <option value={rotationSel}>{t('full.full-analysis-a.rc.loadingCatalog')}</option>
        {/if}
        {#each catalog as c (c.id)}
          <option value={String(c.id)}>{c.is_custom ? c.name : '#' + c.id + ' ' + c.name}</option>
        {/each}
      </select>
    </label>
    {#if customMode}
      <label>Roll °<input type="number" step="any" bind:value={roll} /></label>
      <label>Pitch °<input type="number" step="any" bind:value={pitch} /></label>
      <label>Yaw °<input type="number" step="any" bind:value={yaw} /></label>
    {/if}
    <button class="btn primary" onclick={start} disabled={job?.status === 'running'}>
      {job?.status === 'running'
        ? t('full.full-analysis-a.rc.run.running')
        : data
          ? t('full.full-analysis-a.rc.run.recompute')
          : t('full.full-analysis-a.rc.run.start')}
    </button>
    {#if job?.status === 'running'}
      <button class="btn" onclick={() => cancelAnalysis('rotation_check')}>
        {t('full.full-analysis-a.rc.run.cancel')}
      </button>
      <div class="prog"><div class="pfill" style="width:{job.pct}%"></div></div>
      <span class="stage">{job.stage} · {job.pct.toFixed(0)}%</span>
    {:else if job?.status === 'done'}
      <span class="ok">{t('full.full-analysis-a.rc.run.done', { ms: job.elapsedMs })}</span>
    {/if}
    {#if note}<span class="note">{noteText(note)}</span>{/if}
  </div>

  {#if useLogAhrs && canUseLog}
    <div class="hint small">
      {t('full.full-analysis-a.rc.useLog.hint')}
    </div>
  {/if}
  {#if dirty && job?.status !== 'running'}
    <div class="note small">{t('full.full-analysis-a.rc.dirty')}</div>
  {/if}

  {#if job?.status === 'error'}
    <div class="errbox">{t('full.full-analysis-a.rc.failed')}{job.error} <span class="dim">({job.code})</span></div>
  {/if}
  {#if staleText}
    <div class="warnbox">{staleText}</div>
  {/if}

  {#if !data}
    {#if job?.status === 'running'}
      <div class="hint">
        {t('full.full-analysis-a.rc.running', {
          stage: job.stage,
          pct: job.pct.toFixed(0),
          extra: catalog.length === 0 ? t('full.full-analysis-a.rc.running.first') : ''
        })}
      </div>
    {:else if job?.status !== 'error'}
      <div class="hint">
        {t('full.full-analysis-a.rc.intro.before')}<code>.bin</code>{t('full.full-analysis-a.rc.intro.after')}
      </div>
    {/if}
  {:else}
    {#if warnings.length > 0}
      <div class="warnbox">
        <b>{t('full.full-analysis-a.rc.warnings')}</b>
        {#each warnings as w, i (i)}<div>· {w}</div>{/each}
      </div>
    {/if}

    <div class="summary">
      <span>
        <b>{t('full.full-analysis-a.rc.summary.current')}</b>
        {data.rotation.id !== null ? '#' + data.rotation.id + ' ' : ''}{data.rotation.name}{t(
          'full.full-analysis-a.rc.summary.currentSuffix',
          {
            mode: modeLabel(data.mode),
            source: sourceLabel(data.source)
          }
        )}
      </span>
      {#if stdMatch?.matched}
        <span>
          <b>{t('full.full-analysis-a.rc.summary.equiv')}</b>
          {stdMatch.ids.map((id) => '#' + id).join(t('full.full-analysis-a.rc.listSep'))}
        </span>
      {:else if stdMatch}
        <span>
          <b>{t('full.full-analysis-a.rc.summary.standardMatch')}</b>
          {t('full.full-analysis-a.rc.summary.noStandardMatch', {
            id: stdMatch.closest_id ?? '—',
            name: stdMatch.closest_name ?? '—'
          })}
        </span>
      {/if}
      {#if logCtx}
        <span>
          <b>{t('full.full-analysis-a.rc.summary.logAhrs')}</b>
          {logCtx.ahrs.raw_value !== null
            ? 'AHRS_ORIENTATION=' + fmt(logCtx.ahrs.raw_value, 0)
            : t('full.full-analysis-a.rc.summary.ahrsNotRecorded')}
          {#if logCtx.ahrs.name}{t('full.full-analysis-a.rc.wrapParen', { v: logCtx.ahrs.name })}{/if}
        </span>
      {/if}
    </div>

    <div class="cards">
      <div class="card">
        <span class="cl">{t('full.full-analysis-a.rc.card.modeSource')}</span>
        <span class="cv">{modeLabel(data.mode)} <i>{sourceLabel(data.source)}</i></span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-a.rc.card.euler321')}</span>
        <span class="cv">
          {fmt(data.euler_deg.roll, 2)}° / {fmt(data.euler_deg.pitch, 2)}° / {fmt(data.euler_deg.yaw, 2)}°
          <i>Roll / Pitch / Yaw</i>
        </span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-a.rc.card.checks')}</span>
        <span class="cv" class:good={okCount === checks.length} class:badc={okCount < checks.length}>
          {t('full.full-analysis-a.rc.card.passCount', { ok: okCount, total: checks.length })}
          <i>{anyFix ? t('full.full-analysis-a.rc.card.gimbalFix') : t('full.full-analysis-a.rc.card.matrixMatch')}</i>
        </span>
      </div>
      <div class="card">
        <span class="cl">{t('full.full-analysis-a.rc.card.standardMatchTitle')}</span>
        <span class="cv">
          {#if stdMatch?.matched}
            {stdMatch.best_name ?? '—'}
            <i>
              {stdMatch.ids.length > 1
                ? t('full.full-analysis-a.rc.card.equivIds', {
                    ids: stdMatch.ids.map((id) => '#' + id).join(t('full.full-analysis-a.rc.listSep'))
                  })
                : '#' + (stdMatch.best_id ?? '—')}
            </i>
          {:else}
            {t('full.full-analysis-a.rc.card.nonStandard')}
            <i>
              {t('full.full-analysis-a.rc.card.closest', {
                id: stdMatch?.closest_id ?? '—',
                name: stdMatch?.closest_name ?? '—'
              })}
            </i>
          {/if}
        </span>
      </div>
    </div>

    <div class="two">
      <div class="panel">
        <div class="ph">{t('full.full-analysis-a.rc.viz.title')}</div>
        <svg class="axis-svg" viewBox="0 0 380 300" role="img" aria-label={t('full.full-analysis-a.rc.viz.aria')}>
          <defs>
            {#each svgAxes as a (a.key)}
              <marker
                id={'rc-arrow-' + a.key}
                viewBox="0 0 10 10"
                refX="8.5"
                refY="5"
                markerWidth="9"
                markerHeight="9"
                markerUnits="userSpaceOnUse"
                orient="auto-start-reverse"
              >
                <path d="M 0 0 L 10 5 L 0 10 z" fill={a.color} />
              </marker>
            {/each}
          </defs>
          <line x1={CX - 118} y1={CY} x2={CX + 118} y2={CY} stroke="#14222d" stroke-width="1" />
          <line x1={CX} y1={CY - 92} x2={CX} y2={CY + 92} stroke="#14222d" stroke-width="1" />
          {#each svgAxes as a (a.key)}
            <line
              x1={CX}
              y1={CY}
              x2={a.ref[0]}
              y2={a.ref[1]}
              stroke={a.color}
              stroke-opacity="0.38"
              stroke-width="1.5"
              stroke-dasharray="4 4"
            />
            <line
              x1={CX}
              y1={CY}
              x2={a.rot[0]}
              y2={a.rot[1]}
              stroke={a.color}
              stroke-width="2.6"
              stroke-linecap="round"
              marker-end={'url(#rc-arrow-' + a.key + ')'}
            />
            <circle cx={a.rot[0]} cy={a.rot[1]} r="2.7" fill={a.color} />
            <text x={a.lx} y={a.ly} text-anchor={a.anchor} fill={a.color} class="axis-lab">{a.label}</text>
          {/each}
          <circle cx={CX} cy={CY} r="3.2" fill="#0a1219" stroke="#8ea4b5" stroke-width="1.2" />
        </svg>
        <div class="legend">
          {#each svgAxes as a (a.key)}
            <span><i class="sw" style="background:{a.color}"></i>{a.label}</span>
          {/each}
          <span class="dim">
            {t('full.full-analysis-a.rc.viz.solid', { len: fmt(data.visualization?.arrow_length ?? 0.3, 1) })}
          </span>
          <span class="dim">
            {t('full.full-analysis-a.rc.viz.dashed', { len: fmt(data.visualization?.origin_size ?? 0.2, 1) })}
          </span>
        </div>
        <div class="dim small">
          {t('full.full-analysis-a.rc.viz.note')}
        </div>
      </div>

      <div class="panel">
        <div class="ph">{t('full.full-analysis-a.rc.matrix.title')}</div>
        <table class="tbl matrix-tbl">
          <thead>
            <tr>
              <th>{t('full.full-analysis-a.rc.matrix.corner')}</th><th>{t('full.full-analysis-a.rc.matrix.x')}</th><th>
                {t('full.full-analysis-a.rc.matrix.y')}
              </th><th>{t('full.full-analysis-a.rc.matrix.z')}</th>
            </tr>
          </thead>
          <tbody>
            {#each matrix as row, i (i)}
              <tr>
                <td class="mono dim">{['a', 'b', 'c'][i] ?? i}</td>
                {#each row as v, j (j)}
                  <td class="mono">{fmt(v, 5)}</td>
                {/each}
              </tr>
            {/each}
          </tbody>
        </table>
        <div class="ph sub">{t('full.full-analysis-a.rc.axisTable.title')}</div>
        <div class="tblwrap">
          <table class="tbl">
            <thead>
              <tr>
                <th>{t('full.full-analysis-a.rc.axisTable.sensorAxis')}</th>
                <th>{t('full.full-analysis-a.rc.axisTable.rotatedVector')}</th>
                <th>{t('full.full-analysis-a.rc.axisTable.pointsTo')}</th>
                <th>{t('full.full-analysis-a.rc.axisTable.alignment')}</th>
                <th>{t('full.full-analysis-a.rc.axisTable.note')}</th>
              </tr>
            </thead>
            <tbody>
              {#each axisMapping as a (a.sensor_axis)}
                <tr>
                  <td class="mono">{a.sensor_axis.toUpperCase()} {a.sensor_meaning_zh ?? ''}</td>
                  <td class="mono">{a.rotated_vector.map((v) => fmt(v, 4)).join(', ')}</td>
                  <td>
                    <span class="dir">{a.points_to}</span>
                    <span class="dim">({a.points_to_sign > 0 ? '+' : '-'}{a.points_to_axis.toUpperCase()})</span>
                  </td>
                  <td>
                    {fmt(a.alignment, 3)}
                    {#if a.pure}<span class="tag ok">{t('full.full-analysis-a.rc.axisTable.pure')}</span>{:else}<span
                        class="tag info"
                      >
                        {t('full.full-analysis-a.rc.axisTable.oblique')}
                      </span>{/if}
                  </td>
                  <td class="wrap">{a.description}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      </div>
    </div>

    <div class="panel">
      <div class="ph">{t('full.full-analysis-a.rc.euler.title')}</div>
      <div class="tblwrap">
        <table class="tbl euler-tbl">
          <thead>
            <tr>
              <th>{t('full.full-analysis-a.rc.euler.set')}</th>
              <th>Roll °</th>
              <th>Pitch °</th>
              <th>Yaw °</th>
              <th>{t('full.full-analysis-a.rc.col.note')}</th>
            </tr>
          </thead>
          <tbody>
            {#each eulerRows as r (r.key)}
              <tr class:warnrow={r.warn}>
                <td class="mono">{r.label}</td>
                <td class="mono">{fmt(r.vals?.roll, 3)}</td>
                <td class="mono">{fmt(r.vals?.pitch, 3)}</td>
                <td class="mono">{fmt(r.vals?.yaw, 3)}</td>
                <td class="dim wrap">{r.note}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      {#if anyFix}
        <div class="warnbox small">
          <div>
            {t('full.full-analysis-a.rc.euler.gimbalNote')}
          </div>
          {#if fix321?.applied}
            <div>
              {t('full.full-analysis-a.rc.euler.fix321', {
                upstream: fmt(fix321.upstream_roundtrip_max_abs, 3),
                canonical: fmt(fix321.roundtrip_max_abs, 6)
              })}
            </div>
          {/if}
          {#if fix312?.applied}
            <div>
              {t('full.full-analysis-a.rc.euler.fix312', {
                upstream: fmt(fix312.upstream_roundtrip_max_abs, 3),
                canonical: fmt(fix312.roundtrip_max_abs, 6)
              })}
            </div>
          {/if}
        </div>
      {/if}
    </div>

    <div class="panel">
      <div class="ph">{t('full.full-analysis-a.rc.checks.title', { ok: okCount, total: checks.length })}</div>
      <div class="checklist">
        {#each checks as c (c.id)}
          <div class="checkline {sevClass(c)}">
            <span class="cico">{sevIcon(c)}</span>
            <span class="ctag">{sevText(c)}</span>
            <span class="cmsg">{c.message}</span>
          </div>
        {/each}
      </div>
    </div>

    {#if logCtx}
      <div class="panel">
        <div class="ph">{t('full.full-analysis-a.rc.log.title')}</div>
        {#if logCtx.log_params_available === false}
          <div class="warnbox small">{t('full.full-analysis-a.rc.log.noParams')}</div>
        {/if}
        <div class="logrow">
          <span class="tag {logCtx.ahrs.valid ? 'ok' : 'warn'}">{t('full.full-analysis-a.rc.log.onboardImu')}</span>
          <span class="mono">
            {logCtx.ahrs.param} = {logCtx.ahrs.raw_value !== null ? fmt(logCtx.ahrs.raw_value, 0) : '—'}
          </span>
          <span>{logCtx.ahrs.name ?? t('full.full-analysis-a.rc.log.invalidMissing')}</span>
          {#if logCtx.ahrs.valid && logCtx.ahrs.rotation_id !== null}
            <span class="dim mono">#{logCtx.ahrs.rotation_id}</span>
          {/if}
          {#if logCtx.ahrs.is_custom && logCtx.ahrs.custom_euler_deg}
            <span class="mono dim">
              roll {fmt(logCtx.ahrs.custom_euler_deg.roll, 1)}° / pitch {fmt(logCtx.ahrs.custom_euler_deg.pitch, 1)}° /
              yaw {fmt(logCtx.ahrs.custom_euler_deg.yaw, 1)}°
            </span>
          {/if}
          <span class="match {matchClass(logCtx.ahrs.matches_selected)}">
            {t('full.full-analysis-a.rc.log.selectedPrefix', { m: matchText(logCtx.ahrs.matches_selected) })}
          </span>
        </div>
        {#if logCtx.ahrs.note}<div class="lognote small">{logCtx.ahrs.note}</div>{/if}
        {#if logCtx.comparison}
          <div class="summary">
            <span>
              <b>{t('full.full-analysis-a.rc.log.compareTitle')}</b> AHRS {matchText(
                logCtx.comparison.selected_matches_ahrs
              )}
            </span>
            <span>
              <b>{t('full.full-analysis-a.rc.log.matchingCompasses')}</b>
              {logCtx.comparison.matching_compasses.length > 0
                ? logCtx.comparison.matching_compasses.map((i) => '#' + i).join(t('full.full-analysis-a.rc.listSep'))
                : t('full.full-analysis-a.rc.log.none')}
            </span>
            <span>
              <b>{t('full.full-analysis-a.rc.log.mismatchingCompasses')}</b>
              {logCtx.comparison.mismatching_compasses.length > 0
                ? logCtx.comparison.mismatching_compasses.map((i) => '#' + i).join(t('full.full-analysis-a.rc.listSep'))
                : t('full.full-analysis-a.rc.log.none')}
            </span>
            {#if logCtx.comparison.unknown_compasses.length > 0}
              <span>
                <b>{t('full.full-analysis-a.rc.log.unknownCompasses')}</b>
                {logCtx.comparison.unknown_compasses.map((i) => '#' + i).join(t('full.full-analysis-a.rc.listSep'))}
              </span>
            {/if}
          </div>
        {/if}
        {#if logCtx.compasses.length === 0}
          <div class="dim small">{t('full.full-analysis-a.rc.log.noCompassParams')}</div>
        {:else}
          <div class="tblwrap">
            <table class="tbl compass-tbl">
              <thead>
                <tr>
                  <th>{t('full.full-analysis-a.rc.compass.index')}</th>
                  <th>{t('full.full-analysis-a.rc.compass.external')}</th>
                  <th>{t('full.full-analysis-a.rc.compass.orientParam')}</th>
                  <th>{t('full.full-analysis-a.rc.compass.effective')}</th>
                  <th>{t('full.full-analysis-a.rc.compass.enabled')}</th>
                  <th>{t('full.full-analysis-a.rc.compass.vsSelected')}</th>
                  <th>{t('full.full-analysis-a.rc.col.note')}</th>
                </tr>
              </thead>
              <tbody>
                {#each logCtx.compasses as c (c.index)}
                  <tr>
                    <td class="mono">#{c.index}</td>
                    <td>
                      {extLabel(c.external_class)}
                      <span class="dim">（{c.external_param}={c.external !== null ? fmt(c.external, 0) : '—'}）</span>
                    </td>
                    <td class="mono">
                      {c.orient.param}={c.orient.raw_value !== null ? fmt(c.orient.raw_value, 0) : '—'}
                      {#if c.orient.name}（{c.orient.name}）{/if}
                    </td>
                    <td>
                      <span class="dim">{compassSourceLabel(c.effective_source)}</span>
                      <div>
                        {c.effective_name ?? '—'}
                        {#if c.effective_name && c.effective_rotation_id !== null}
                          <span class="dim mono">#{c.effective_rotation_id}</span>
                        {/if}
                        {#if c.effective_is_custom && c.effective_custom_euler_deg}
                          <span class="dim mono">
                            ({fmt(c.effective_custom_euler_deg.roll, 1)}°, {fmt(
                              c.effective_custom_euler_deg.pitch,
                              1
                            )}°, {fmt(c.effective_custom_euler_deg.yaw, 1)}°)
                          </span>
                        {/if}
                      </div>
                    </td>
                    <td>
                      {#if c.enabled === null}—{:else if c.enabled}{t(
                          'full.full-analysis-a.rc.compass.enabledOn'
                        )}{:else}<span class="dim">{t('full.full-analysis-a.rc.compass.enabledOff')}</span>{/if}
                    </td>
                    <td><span class="match {matchClass(c.matches_selected)}">{matchText(c.matches_selected)}</span></td>
                    <td class="wrap">{c.note}</td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        {/if}
        {#if logCtx.changed_during_log && logCtx.changed_during_log.length > 0}
          <div class="warnbox small">
            {t('full.full-analysis-a.rc.log.changedDuring', {
              list: logCtx.changed_during_log.join(t('full.full-analysis-a.rc.listSep'))
            })}
          </div>
        {/if}
      </div>
    {:else}
      <div class="hint">
        {t('full.full-analysis-a.rc.noCtx.before')}<code>.bin</code>{t('full.full-analysis-a.rc.noCtx.after')}
      </div>
    {/if}

    <div class="panel">
      <div class="ph">{t('full.full-analysis-a.rc.export.title')}</div>
      <div class="acts">
        <button class="btn" onclick={() => void copyJson()}>{t('full.full-analysis-a.rc.export.copy')}</button>
        <button class="btn" onclick={downloadJson}>{t('full.full-analysis-a.rc.export.download')}</button>
        <span class="dim small">{t('full.full-analysis-a.rc.export.note')}</span>
      </div>
      <div class="dim small notes">
        {t('full.full-analysis-a.rc.export.conventions')}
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
  code {
    color: #9fd0ff;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 0 4px;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 10px;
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
    gap: 3px;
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
    max-width: 220px;
  }
  .bar select:disabled {
    opacity: 0.55;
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
    line-height: 1.65;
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
    line-height: 1.65;
    word-break: break-word;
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
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
  }
  .card {
    flex: 1 1 150px;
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
    margin-left: 3px;
  }
  .cv.good {
    color: #35d07f;
  }
  .cv.badc {
    color: #ffb020;
  }
  .two {
    display: grid;
    grid-template-columns: minmax(0, 0.92fr) minmax(0, 1.08fr);
    gap: 6px;
  }
  @media (max-width: 720px) {
    .two {
      grid-template-columns: 1fr;
    }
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
  .ph.sub {
    margin-top: 7px;
    color: #8ea4b5;
  }
  .axis-svg {
    display: block;
    width: 100%;
    max-width: 430px;
    height: auto;
    margin: 0 auto;
  }
  .axis-lab {
    font-size: 10px;
    font-family: ui-monospace, Consolas, monospace;
    font-weight: 600;
  }
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 3px 10px;
    color: #9db1c2;
    padding: 2px 0;
  }
  .legend .sw {
    display: inline-block;
    width: 10px;
    height: 3px;
    border-radius: 2px;
    margin-right: 3px;
    vertical-align: middle;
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
    border-bottom: 1px solid #0f1c27;
    color: #9db1c2;
    vertical-align: top;
    white-space: nowrap;
  }
  .tbl td.mono {
    font-family: ui-monospace, Consolas, monospace;
    color: #b8c7d6;
  }
  .tbl td.wrap {
    white-space: normal;
    line-height: 1.55;
    min-width: 150px;
  }
  .tbl tr.warnrow td {
    color: #e3c98e;
    background: #141007;
  }
  .matrix-tbl td.mono {
    color: #dbe2ee;
  }
  .dir {
    color: #e6eef7;
    font-weight: 600;
  }
  .tag {
    display: inline-block;
    font-size: 9px;
    border-radius: 3px;
    padding: 0 4px;
    border: 1px solid #1e3a52;
    color: #6fa8d8;
    background: #0e1d2b;
    white-space: nowrap;
  }
  .tag.ok {
    color: #35d07f;
    border-color: #12512f;
    background: #06180f;
  }
  .tag.info {
    color: #6fa8d8;
    border-color: #1e3a52;
    background: #0e1d2b;
  }
  .tag.warn {
    color: #ffb020;
    border-color: #5c451b;
    background: #1a1307;
  }
  .checklist {
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .checkline {
    display: flex;
    align-items: flex-start;
    gap: 5px;
    line-height: 1.6;
  }
  .cico {
    flex: 0 0 auto;
    width: 12px;
    text-align: center;
    font-weight: 700;
  }
  .ctag {
    flex: 0 0 auto;
    font-size: 9px;
    border-radius: 3px;
    padding: 0 4px;
    margin-top: 2px;
    border: 1px solid transparent;
    white-space: nowrap;
  }
  .cmsg {
    color: #b8c7d6;
    word-break: break-word;
  }
  .checkline.ok .cico,
  .checkline.ok .ctag {
    color: #35d07f;
  }
  .checkline.ok .ctag {
    border-color: #12512f;
    background: #06180f;
  }
  .checkline.info .cico,
  .checkline.info .ctag {
    color: #6fa8d8;
  }
  .checkline.info .ctag {
    border-color: #1e3a52;
    background: #0e1d2b;
  }
  .checkline.warn .cico,
  .checkline.warn .ctag {
    color: #ffb020;
  }
  .checkline.warn .ctag {
    border-color: #5c451b;
    background: #1a1307;
  }
  .checkline.bad .cico,
  .checkline.bad .ctag {
    color: #ff6b6b;
  }
  .checkline.bad .ctag {
    border-color: #4a1212;
    background: #1a0a0a;
  }
  .logrow {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 3px 9px;
    line-height: 1.7;
    padding: 2px 0;
  }
  .lognote {
    color: #8ea4b5;
    margin-bottom: 3px;
  }
  .match {
    font-weight: 600;
  }
  .match.ok {
    color: #35d07f;
  }
  .match.bad {
    color: #ff6b6b;
  }
  .match.dim {
    color: #5d7486;
    font-weight: 400;
  }
  .compass-tbl td {
    line-height: 1.55;
  }
  .acts {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 5px;
    margin: 4px 0;
  }
  .notes {
    line-height: 1.7;
    margin-top: 2px;
  }
</style>
