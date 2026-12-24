<script lang="ts">
  /** LogFinder 原生视图：按飞控硬件 ID 分组日志、参数变化追踪（扫描 RGCS 日志目录）。 */
  import { onDestroy } from 'svelte';
  import { analysisState, runAnalysis, cancelAnalysis } from '../../analysisFeed.svelte.ts';
  import { t } from '../../../lib/i18n/lang.svelte';

  let { logPath, logKind }: { logPath: string; logKind: string } = $props();
  let note = $state('');
  let includeParams = $state(true);
  let recursive = $state(true);
  let expanded = $state<Record<string, boolean>>({});

  interface LFLog {
    name?: string;
    rel_path?: string;
    size?: number;
    firmware?: string;
    param_count?: number;
    params_changed?: number | null;
    flight_time_s?: number | null;
    distance_traveled_m?: number | null;
    start_time_utc?: string;
    crash_dump?: boolean;
    watchdog?: boolean;
  }
  interface LFChange {
    name?: string;
    kind?: string;
    from?: unknown;
    to?: unknown;
    values?: { log?: string; value?: unknown }[];
  }
  interface LFGroup {
    hardware_id?: string;
    board_name?: string;
    firmware?: string;
    flight_controller?: string;
    log_count?: number;
    logs?: LFLog[];
    param_changes?: LFChange[];
    total_param_diff?: { added?: number; missing?: number; changed?: number } | null;
  }
  interface LFData {
    directory?: string;
    groups?: LFGroup[];
    other_files?: { name?: string; rel_path?: string; size?: number }[];
    summary?: { logs_found?: number; logs_parsed?: number; groups?: number; other_files?: number };
    warnings?: string[];
  }
  const job = $derived(
    analysisState.current['log_finder'] ? analysisState.jobs[analysisState.current['log_finder']] : undefined
  );
  const data = $derived(job && job.status === 'done' ? (job.result as unknown as LFData) : null);
  const groups = $derived(data?.groups ?? []);

  onDestroy(() => cancelAnalysis('log_finder'));
  function start(): void {
    note = '';
    runAnalysis('log_finder', { include_params: includeParams, recursive });
  }
  function fmtSize(n: number | undefined): string {
    if (n === undefined) return '—';
    return n >= 1048576 ? (n / 1048576).toFixed(2) + ' MB' : (n / 1024).toFixed(0) + ' KB';
  }
  function toggle(id: string): void {
    expanded = { ...expanded, [id]: !expanded[id] };
  }
  const show = (id: string) => expanded[id] === true;
</script>

<div class="lv">
  <div class="bar">
    <button class="btn primary" onclick={start} disabled={job?.status === 'running'}>
      {job?.status === 'running'
        ? t('full.full-analysis-b.logFinder.run.running')
        : data
          ? t('full.full-analysis-b.logFinder.run.rescan')
          : t('full.full-analysis-b.logFinder.run.scan')}
    </button>
    <label class="chk">
      <input type="checkbox" bind:checked={recursive} />{t('full.full-analysis-b.logFinder.form.recursive')}
    </label>
    <label class="chk">
      <input type="checkbox" bind:checked={includeParams} />{t('full.full-analysis-b.logFinder.form.includeParams')}
    </label>
    {#if job?.status === 'done'}<span class="ok">
        {t('full.full-analysis-b.logFinder.run.done', { ms: job.elapsedMs })}
      </span>{/if}
    {#if data?.summary}<span class="dim">
        {t('full.full-analysis-b.logFinder.summary', {
          logs: data.summary.logs_found ?? 0,
          groups: data.summary.groups ?? 0,
          parsed: data.summary.logs_parsed ?? 0
        })}
      </span>{/if}
    {#if note}<span class="note">{note}</span>{/if}
  </div>
  {#if job?.status === 'running'}<div class="hint">
      {t('full.full-analysis-b.logFinder.running', { stage: job.stage, pct: job.pct.toFixed(0) })}
    </div>{/if}
  {#if job?.status === 'error'}<div class="errbox">
      {t('full.full-analysis-b.logFinder.failed', { error: job.error })} <span class="dim">({job.code})</span>
    </div>{/if}
  {#if data}
    {#if data.warnings?.length}<div class="warnbox">
        {#each data.warnings.slice(0, 12) as w, i (i)}<div>· {w}</div>{/each}
      </div>{/if}
    {#if groups.length === 0}<div class="hint">{t('full.full-analysis-b.logFinder.noParsable')}</div>{/if}
    {#each groups as g (g.hardware_id ?? '')}
      {@const id = g.hardware_id ?? ''}
      <div class="panel group">
        <div class="ghead">
          <div>
            <b>{g.board_name ?? g.hardware_id ?? t('full.full-analysis-b.logFinder.unknownHardware')}</b><span
              class="dim"
            >
              {id}
            </span>
          </div>
          <div class="dim small">
            {g.firmware ?? g.flight_controller ?? ''} · {t('full.full-analysis-b.logFinder.logCount', {
              n: g.log_count ?? g.logs?.length ?? 0
            })}
          </div>
        </div>
        <table class="tbl">
          <thead>
            <tr>
              <th>{t('full.full-analysis-b.logFinder.th.file')}</th><th>
                {t('full.full-analysis-b.logFinder.th.size')}
              </th><th>{t('full.full-analysis-b.logFinder.th.flightTime')}</th><th>
                {t('full.full-analysis-b.logFinder.th.distance')}
              </th><th>{t('full.full-analysis-b.logFinder.th.paramChanges')}</th><th>
                {t('full.full-analysis-b.logFinder.th.firmware')}
              </th>
            </tr>
          </thead>
          <tbody>
            {#each g.logs ?? [] as l (l.rel_path ?? l.name ?? '')}
              <tr>
                <td class="mono">
                  {l.name ?? '—'}{#if l.crash_dump}
                    <span class="badge">crash_dump</span>{/if}{#if l.watchdog}
                    <span class="badge">watchdog</span>{/if}
                </td>
                <td>{fmtSize(l.size)}</td><td>{l.flight_time_s?.toFixed(0) ?? '—'}</td><td>
                  {l.distance_traveled_m?.toFixed(1) ?? '—'}
                </td>
                <td>{l.params_changed ?? '—'}</td><td class="dim">{l.firmware ?? ''}</td>
              </tr>
            {/each}
          </tbody>
        </table>
        {#if g.param_changes?.length}
          <div class="chghead">
            <button class="btn" onclick={() => toggle(id)}>
              {show(id)
                ? t('full.full-analysis-b.logFinder.changes.collapse', { n: g.param_changes.length })
                : t('full.full-analysis-b.logFinder.changes.expand', { n: g.param_changes.length })}
            </button>
            {#if g.total_param_diff}<span class="dim small">
                {t('full.full-analysis-b.logFinder.changes.diff', {
                  added: g.total_param_diff.added ?? 0,
                  missing: g.total_param_diff.missing ?? 0,
                  changed: g.total_param_diff.changed ?? 0
                })}
              </span>{/if}
          </div>
          {#if show(id)}
            <table class="tbl">
              <thead>
                <tr>
                  <th>{t('full.full-analysis-b.logFinder.th.param')}</th><th>
                    {t('full.full-analysis-b.logFinder.th.kind')}
                  </th><th>{t('full.full-analysis-b.logFinder.th.from')}</th><th>
                    {t('full.full-analysis-b.logFinder.th.to')}
                  </th>
                </tr>
              </thead>
              <tbody>
                {#each g.param_changes as p (p.name ?? '')}
                  <tr>
                    <td class="mono">{p.name ?? '—'}</td><td>{p.kind ?? ''}</td><td>{p.from ?? '—'}</td><td>
                      {p.to ?? '—'}
                    </td>
                  </tr>
                {/each}
              </tbody>
            </table>
          {/if}
        {/if}
      </div>
    {/each}
    {#if data.other_files?.length}
      <div class="panel">
        <div class="ph">{t('full.full-analysis-b.logFinder.other.title')}</div>
        <div class="dim small">
          {data.other_files
            .map(
              (f) =>
                `${f.rel_path ?? f.name ?? '?'}${t('full.full-analysis-b.logFinder.paren', { v: fmtSize(f.size) })}`
            )
            .join(t('full.full-analysis-b.logFinder.listSep'))}
        </div>
      </div>
    {/if}
  {:else if job?.status !== 'running' && job?.status !== 'error'}
    <div class="hint">
      {t('full.full-analysis-b.logFinder.intro.a')}{logPath ||
        t('full.full-analysis-b.logFinder.intro.notOpen')}{logKind ? ' · ' + logKind : ''}{t(
        'full.full-analysis-b.logFinder.intro.b'
      )}
    </div>
  {/if}
</div>

<style>
  .lv {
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
    gap: 5px 10px;
    padding: 6px 8px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 5px;
  }
  .bar label.chk {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    color: #b8c7d6;
    white-space: nowrap;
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
  .panel {
    min-width: 0;
    padding: 6px 8px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
  }
  .ghead {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    justify-content: space-between;
    gap: 3px 10px;
    margin-bottom: 4px;
  }
  .ghead b {
    color: #e6eef7;
    font-size: 12px;
  }
  .ph {
    color: #8ea4b5;
    font-size: 10.5px;
    margin-bottom: 3px;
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
  .tbl .mono {
    font-family: ui-monospace, Consolas, monospace;
    color: #b8c7d6;
  }
  .badge {
    font-size: 9px;
    color: #ffb020;
    border: 1px solid #5c451b;
    border-radius: 3px;
    padding: 0 3px;
    margin-left: 3px;
  }
  .chghead {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 8px;
    margin-top: 5px;
  }
</style>
