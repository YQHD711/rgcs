<script lang="ts">
  /** HardwareReport 原生视图：硬件/固件概览、参数集导出、传感器偏移、内嵌文件/任务。 */
  import { onDestroy } from 'svelte';
  import { analysisState, runAnalysis, cancelAnalysis } from '../../analysisFeed.svelte.ts';
  import { copyText, downloadText } from './analysisExport';
  import { t, type MessageKey, type MessageParams } from '../../../lib/i18n/lang.svelte';

  let { logPath, logKind }: { logPath: string; logKind: string } = $props();
  type UiNote = { key: MessageKey; params?: MessageParams };
  let note = $state<UiNote | null>(null);
  let paramSet = $state('all');
  let loadingFile = $state(false);
  let fileInput: HTMLInputElement | undefined = $state();

  interface HWData {
    input?: { kind?: string };
    hardware?: {
      flight_controller?: string;
      board_id?: number;
      board_name?: string;
      vehicle?: string;
      vehicle_key?: string;
      param_count?: number;
      inertial_sensors?: Record<string, unknown>[];
      compasses?: Record<string, unknown>[];
      barometers?: Record<string, unknown>[];
      gps?: Record<string, unknown>[];
      outputs?: { servo_count?: number } | null;
      can_devices?: Record<string, unknown>[];
      frame?: { name?: string; value?: string | number; label?: string }[];
    };
    firmware?: {
      fw_string?: string | null;
      os_string?: string | null;
      fw_hash?: string | null;
      version_check?: string;
    };
    parameter_sets?: Record<string, { count?: number; text?: string; available?: boolean; note?: string }>;
    param_changes?: { name?: string; changes?: { time_s?: number; value?: number }[] }[];
    sensor_offsets?: {
      has_plot?: boolean;
      max_offset?: number;
      sensors?: { name?: string; kind?: string; x?: number; y?: number; z?: number }[];
    };
    waypoints?: {
      missions?: { name?: string; command_total?: number; item_count?: number; items?: unknown[] }[];
      fences?: unknown[];
      rally?: unknown[];
    } | null;
    files?: { name?: string; size?: number; encoding?: string; content_omitted?: boolean }[] | null;
    log_stats?: { duration_s?: number; start_time_utc?: string; records?: number } | null;
    warnings?: string[];
  }
  const job = $derived(
    analysisState.current['hardware_report'] ? analysisState.jobs[analysisState.current['hardware_report']] : undefined
  );
  const data = $derived(job && job.status === 'done' ? (job.result as unknown as HWData) : null);
  const canRun = $derived(logKind === 'dataflash' && logPath !== '');
  const hw = $derived(data?.hardware ?? null);
  const sets = $derived(data?.parameter_sets ?? {});
  const setNames: { id: string; labelKey: MessageKey }[] = [
    { id: 'all', labelKey: 'full.full-analysis-b.hardware.set.all' },
    { id: 'changed', labelKey: 'full.full-analysis-b.hardware.set.changed' },
    { id: 'minimal', labelKey: 'full.full-analysis-b.hardware.set.minimal' }
  ];
  const currentSet = $derived(sets[paramSet] ?? null);
  const warnings = $derived([
    ...(data?.warnings ?? []),
    ...(data?.firmware?.version_check === 'offline' ? [t('full.full-analysis-b.hardware.offlineWarning')] : [])
  ]);

  onDestroy(() => cancelAnalysis('hardware_report'));
  function start(): void {
    note = null;
    runAnalysis('hardware_report', {});
  }
  async function onPick(ev: Event): Promise<void> {
    const file = (ev.currentTarget as HTMLInputElement).files?.[0];
    if (!file) return;
    note = null;
    loadingFile = true;
    try {
      const text = await file.text();
      runAnalysis('hardware_report', { param_text: text });
    } catch (e) {
      note = {
        key: 'full.full-analysis-b.hardware.err.readFile',
        params: { msg: e instanceof Error ? e.message : String(e) }
      };
    } finally {
      loadingFile = false;
      if (fileInput) fileInput.value = '';
    }
  }
  async function copySet(): Promise<void> {
    if (!currentSet?.text) return;
    note = (await copyText(currentSet.text))
      ? { key: 'full.full-analysis-b.hardware.copiedSet', params: { set: paramSet } }
      : { key: 'full.full-analysis-b.hardware.copyFail' };
  }
  /** 参考 JSON 里 device 是对象（{name,type,bus_type,...}），个别字段是字符串/数字；显示成短文本。 */
  function devName(v: unknown): string {
    if (v === null || v === undefined) return '?';
    if (typeof v === 'string' || typeof v === 'number') return String(v);
    if (typeof v === 'object') {
      const o = v as Record<string, unknown>;
      const parts = [o.name, o.type, o.devtype, o.sensor_id, o.bus_type, o.bus].filter(
        (x) => typeof x === 'string' || typeof x === 'number'
      );
      return parts.length > 0 ? parts.map(String).join(' / ') : 'device';
    }
    return String(v);
  }

  function dlSet(): void {
    if (currentSet?.text) downloadText(`hardware_${paramSet}.param`, currentSet.text);
  }
</script>

<div class="hv">
  <div class="bar">
    <button class="btn primary" onclick={start} disabled={!canRun || job?.status === 'running'}>
      {job?.status === 'running'
        ? t('full.full-analysis-b.hardware.btn.generating')
        : t('full.full-analysis-b.hardware.btn.generate')}
    </button>
    <span class="dim">
      {t('full.full-analysis-b.hardware.source.label')}{data?.input?.kind === 'param'
        ? t('full.full-analysis-b.hardware.source.paramFile')
        : logPath || t('full.full-analysis-b.hardware.source.noLog')}
    </span>
    <span class="grow"></span>
    <input bind:this={fileInput} type="file" accept=".param,.parm,.txt" style="display:none" onchange={onPick} />
    <button class="btn" onclick={() => fileInput?.click()} disabled={loadingFile || job?.status === 'running'}>
      {t('full.full-analysis-b.hardware.btn.fromParam')}
    </button>
    {#if job?.status === 'done'}<span class="ok">
        {t('full.full-analysis-b.hardware.done', { ms: job.elapsedMs })}
      </span>{/if}
    {#if note}<span class="note">{t(note.key, note.params)}</span>{/if}
  </div>
  {#if !canRun && !data}<div class="hint">
      {t('full.full-analysis-b.hardware.noLogHint')}
    </div>{/if}
  {#if job?.status === 'running'}<div class="hint">
      {t('full.full-analysis-b.hardware.progress', { stage: job.stage, pct: job.pct.toFixed(0) })}
    </div>{/if}
  {#if job?.status === 'error'}<div class="errbox">
      {t('full.full-analysis-b.hardware.failed', { error: job.error })} <span class="dim">({job.code})</span>
    </div>{/if}
  {#if data}
    {#if warnings.length}<div class="warnbox">
        {#each warnings as w, i (i)}<div>· {w}</div>{/each}
      </div>{/if}
    {#if hw}
      <div class="cards">
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.hardware.card.fc')}</span><span class="cv">
            {hw.flight_controller ?? '—'}
          </span><span class="cs">
            {hw.board_name ?? (hw.board_id !== undefined ? `board ${hw.board_id}` : '')}
          </span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.hardware.card.vehicle')}</span><span class="cv">
            {hw.vehicle ?? '—'}
          </span><span class="cs">
            {hw.vehicle_key ?? ''}
          </span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.hardware.card.firmware')}</span><span class="cv smallcv">
            {data.firmware?.fw_string ?? '—'}
          </span><span class="cs">
            {data.firmware?.fw_hash ?? ''}
          </span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.hardware.card.sensors')}</span><span class="cv">
            {t('full.full-analysis-b.hardware.card.imuCompass', {
              imu: hw.inertial_sensors?.length ?? 0,
              compass: hw.compasses?.length ?? 0
            })}
          </span><span class="cs">
            {t('full.full-analysis-b.hardware.card.paramOutputs', {
              params: hw.param_count ?? '—',
              outputs: hw.outputs?.servo_count ?? '—'
            })}
          </span>
        </div>
        <div class="card">
          <span class="cl">{t('full.full-analysis-b.hardware.card.log')}</span><span class="cv">
            {data.log_stats?.duration_s?.toFixed(1) ?? '—'} <i>s</i>
          </span><span class="cs">{data.log_stats?.start_time_utc ?? ''}</span>
        </div>
      </div>
    {/if}
    {#if hw?.inertial_sensors?.length || hw?.compasses?.length || hw?.gps?.length || hw?.barometers?.length}
      <div class="panel">
        <div class="ph">{t('full.full-analysis-b.hardware.sensors.title')}</div>
        <div class="dim small">
          {#if hw.inertial_sensors?.length}{t('full.full-analysis-b.hardware.sensors.imu')}{hw.inertial_sensors
              .map((s) => `${devName(s.gyro_device ?? s.gyro_id)} / ${devName(s.acc_device ?? s.acc_id)}`)
              .join(t('full.full-analysis-b.hardware.listSep'))}
          {/if}
          {#if hw.compasses?.length}<br />{t('full.full-analysis-b.hardware.sensors.compass')}{hw.compasses
              .map(
                (c) =>
                  `${devName(c.device ?? c.id)}${t('full.full-analysis-b.hardware.wrap', {
                    v: c.external
                      ? t('full.full-analysis-b.hardware.sensors.external')
                      : t('full.full-analysis-b.hardware.sensors.internal')
                  })}`
              )
              .join(t('full.full-analysis-b.hardware.listSep'))}
          {/if}
          {#if hw.gps?.length}<br />{t('full.full-analysis-b.hardware.sensors.gps')}{hw.gps
              .map(
                (g) =>
                  `${String(g.type_name ?? g.type ?? '?')}${g.node_id !== undefined ? ' node ' + String(g.node_id) : ''}`
              )
              .join(t('full.full-analysis-b.hardware.listSep'))}
          {/if}
          {#if hw.barometers?.length}<br />{t('full.full-analysis-b.hardware.sensors.barometers')}{hw.barometers
              .map((b) => devName(b.device ?? b.id))
              .join(t('full.full-analysis-b.hardware.listSep'))}
          {/if}
        </div>
      </div>
    {/if}
    {#if sets.all || sets.changed || sets.minimal}
      <div class="panel">
        <div class="ptabs">
          {#each setNames as n (n.id)}<button
              class="ptab"
              class:on={paramSet === n.id}
              onclick={() => (paramSet = n.id)}
            >
              {t(n.labelKey)}{t('full.full-analysis-b.hardware.wrap', { v: sets[n.id]?.count ?? '—' })}
            </button>{/each}
        </div>
        {#if currentSet?.available === false}
          <div class="hint">{currentSet?.note ?? t('full.full-analysis-b.hardware.paramSet.unavailable')}</div>
        {:else}
          <pre class="raw">{currentSet?.text ?? t('full.full-analysis-b.hardware.paramSet.empty')}</pre>
          <div class="acts">
            <button class="btn" onclick={() => void copySet()} disabled={!currentSet?.text}>
              {t('full.full-analysis-b.hardware.paramSet.copy')}
            </button>
            <button class="btn" onclick={dlSet} disabled={!currentSet?.text}>
              {t('full.full-analysis-b.hardware.paramSet.download')}
            </button>
            <span class="dim small">
              {t('full.full-analysis-b.hardware.paramSet.foot', { n: currentSet?.count ?? 0 })}
            </span>
          </div>
        {/if}
      </div>
    {/if}
    {#if data.sensor_offsets?.has_plot && data.sensor_offsets.sensors?.length}
      <div class="panel">
        <div class="ph">
          {t('full.full-analysis-b.hardware.offsets.title', { max: data.sensor_offsets.max_offset?.toFixed(3) ?? '—' })}
        </div>
        <table class="tbl">
          <thead>
            <tr>
              <th>{t('full.full-analysis-b.hardware.offsets.sensor')}</th><th>
                {t('full.full-analysis-b.hardware.offsets.kind')}
              </th><th>X</th><th>Y</th><th>Z</th>
            </tr>
          </thead><tbody>
            {#each data.sensor_offsets.sensors as s, i (i)}<tr>
                <td>{s.name ?? '—'}</td><td>{s.kind ?? ''}</td><td>{s.x?.toFixed(3) ?? '—'}</td><td>
                  {s.y?.toFixed(3) ?? '—'}
                </td><td>{s.z?.toFixed(3) ?? '—'}</td>
              </tr>{/each}
          </tbody>
        </table>
      </div>
    {/if}
    {#if data.waypoints?.missions?.length || data.files?.length}
      <div class="panel">
        <div class="ph">{t('full.full-analysis-b.hardware.tasks.title')}</div>
        <div class="dim small">
          {#if data.waypoints?.missions?.length}{t(
              'full.full-analysis-b.hardware.tasks.prefix'
            )}{data.waypoints.missions
              .map(
                (m) =>
                  `${m.name ?? '?'}${t('full.full-analysis-b.hardware.tasks.item', {
                    n: m.item_count ?? m.items?.length ?? 0
                  })}`
              )
              .join(t('full.full-analysis-b.hardware.listSep'))}{/if}
          {#if data.files?.length}<br />{t('full.full-analysis-b.hardware.files.prefix')}{data.files
              .map(
                (f) =>
                  `${f.name ?? '?'}${t('full.full-analysis-b.hardware.wrap', {
                    v: `${f.size ?? 0} B${f.encoding === 'omitted' ? t('full.full-analysis-b.hardware.files.omitted') : ''}`
                  })}`
              )
              .join(t('full.full-analysis-b.hardware.listSep'))}{/if}
        </div>
      </div>
    {/if}
    {#if data.param_changes?.length}
      <div class="panel">
        <div class="ph">{t('full.full-analysis-b.hardware.changes.title', { n: data.param_changes.length })}</div>
        <div class="dim small">
          {data.param_changes
            .slice(0, 30)
            .map((p) => `${p.name}${t('full.full-analysis-b.hardware.changes.count', { n: p.changes?.length ?? 0 })}`)
            .join(t('full.full-analysis-b.hardware.listSep'))}{data.param_changes.length > 30 ? ' …' : ''}
        </div>
      </div>
    {/if}
  {:else if job?.status !== 'running' && job?.status !== 'error'}
    <div class="hint">
      {t('full.full-analysis-b.hardware.emptyHint')}
    </div>
  {/if}
</div>

<style>
  .hv {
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
  .grow {
    flex: 1;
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
    line-height: 1.6;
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
  .cv.smallcv {
    font-size: 11px;
  }
  .cv i {
    font-style: normal;
    font-weight: 400;
    font-size: 9px;
    color: #5d7486;
  }
  .cs {
    color: #5d7486;
    font-size: 9.5px;
    word-break: break-all;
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
  .ptabs {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-bottom: 4px;
  }
  .ptab {
    font: inherit;
    font-size: 11px;
    color: #9db1c2;
    background: #071018;
    border: 1px solid #1b2a36;
    border-radius: 4px;
    padding: 3px 8px;
    cursor: pointer;
  }
  .ptab.on {
    color: #06090d;
    background: #4aa3ff;
    border-color: #4aa3ff;
  }
  .raw {
    margin: 0;
    max-height: 170px;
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
