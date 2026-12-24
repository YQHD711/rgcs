<script lang="ts">
  /**
   * 参数备份 / 恢复面板。
   *
   * 导出：把 paramsFeed 里所有**有值**的参数导成 JSON（文件名带时间戳）。
   * 导入：选文件 → 解析 → **先预览差异** → 二次确认 → 串行逐条 params.set。
   *
   * 串行这一点不可省：服务端参数写入是逐条请求-应答，一次发几百条会被直接 failed
   * （PITFALLS A3）。队列逻辑在 studio/paramBackup.ts，这里只负责展示与确认。
   */
  import { onMount } from 'svelte';
  import { exportBlob } from '../../lib/fileDownload';
  import {
    backupState,
    buildBackupText,
    diffBackup,
    compareFiles,
    type BackupFile,
    parseBackup,
    resetBackup,
    startImport,
    stopImport,
    type ImportDiff
  } from '../paramBackup';
  import {
    acquireParams,
    getParamMeta,
    getParamValue,
    isBaseTableReady,
    parameterSession,
    paramsState,
    writeHistory
  } from '../paramsFeed';
  import { t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';

  /** 界面提示：存 key(+params) 以便切换语言后重新渲染；原始错误放进 raw。 */
  type UiText = { key: MessageKey; params?: Record<string, string | number> } | { raw: string };
  function uiText(x: UiText | null): string {
    if (x === null) return '';
    return 'key' in x ? t(x.key, x.params) : x.raw;
  }

  const COMPARE_LABEL_KEYS: MessageKey[] = [
    'full.full-rest-a.backup.compare.base',
    'full.full-rest-a.backup.compare.other'
  ];

  let files = $state.raw<(BackupFile | null)[]>([null, null]);
  let fileErrors = $state<(UiText | null)[]>([null, null]);
  const comparison = $derived(files[0] && files[1] ? compareFiles(files[0], files[1]) : null);

  async function loadComparison(input: HTMLInputElement, index: number): Promise<void> {
    const file = input.files?.[0];
    files = files.map((f, i) => (index === i ? null : f));
    fileErrors[index] = null;
    if (!file) return;
    const parsed = await file
      .text()
      .then(parseBackup)
      .catch(() => null);
    if (input.files?.[0] !== file) return;
    if (!parsed) fileErrors[index] = { key: 'full.full-rest-a.backup.fileError' };
    files = files.map((f, i) => (index === i ? parsed : f));
  }

  let pending = $state<{ name: string; diff: ImportDiff; source: UiText } | null>(null);
  let selected = $state<string[]>([]);
  let history = $state.raw<typeof writeHistory>([]);
  let format = $state<'json' | 'mp' | 'qgc'>('json');
  let ready = $state(false);
  let previewSession = 0;
  let parseError = $state<UiText | null>(null);
  let copied = $state<UiText | null>(null);
  let fileInput: HTMLInputElement | undefined = $state();
  let snap = $state({ done: 0, total: 0, failed: 0, phase: 'idle', current: '', elapsedMs: 0, errors: 0 });

  let filter = $state('');
  let group = $state('');
  const changes = $derived(pending?.diff.toWrite ?? []);
  const groups = $derived([...new Set(changes.map((r) => r.name.split('_')[0]))].sort());
  const visible = $derived(
    changes.filter((r) => {
      if (group && r.name.split('_')[0] !== group) return false;
      const meta = getParamMeta(r.name);
      return [r.name, r.source, meta?.human_name, meta?.human_name_en, meta?.documentation, meta?.documentation_en]
        .join(' ')
        .toLowerCase()
        .includes(filter.trim().toLowerCase());
    })
  );

  function undo(h: (typeof writeHistory)[number]): void {
    if (
      !writable ||
      !writeHistory.some((item) => item === h) ||
      h.before === null ||
      h.after === null ||
      getParamValue(h.name) !== h.after
    ) {
      parseError = { key: 'full.full-rest-a.backup.undoUnavailable' };
      return;
    }
    const diff = diffBackup({ version: 1, saved_at: '', params: { [h.name]: h.before } });
    previewSession = parameterSession;
    selected = [h.name];
    filter = '';
    group = '';
    parseError = null;
    pending = { name: h.name, source: { key: 'full.full-rest-a.backup.source.undo' }, diff };
  }

  const writable = $derived(ready && snap.phase !== 'writing');

  onMount(() => {
    const release = acquireParams();
    const poll = window.setInterval(() => {
      if (document.hidden) return;
      ready = isBaseTableReady() && paramsState.stage === 'done' && paramsState.received > 0;
      if (pending && previewSession !== parameterSession) {
        pending = null;
        parseError = { key: 'full.full-rest-a.backup.connectionChanged' };
      }
      if (history[0] !== writeHistory[0] || history.length !== writeHistory.length) history = writeHistory.slice();
      snap = {
        done: backupState.done,
        total: backupState.total,
        failed: backupState.failed,
        phase: backupState.phase,
        current: backupState.current,
        elapsedMs: backupState.elapsedMs,
        errors: backupState.errors.length
      };
    }, 250);
    return () => {
      window.clearInterval(poll);
      release();
    };
  });

  async function exportNow(): Promise<void> {
    let text: string;
    try {
      text = buildBackupText(format);
    } catch (e) {
      parseError = { raw: String(e) };
      return;
    }
    const stamp = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19);
    const name = 'rgcs-params-' + stamp + { json: '.json', mp: '.param', qgc: '.params' }[format];
    const blob = new Blob([text], { type: format === 'json' ? 'application/json' : 'text/plain' });
    const path = await exportBlob(name, blob);
    const count = paramsState.received;
    copied = {
      key: path === null ? 'full.full-rest-a.backup.exportedNoServer' : 'full.full-rest-a.backup.exportedSaved',
      params: { count, kb: (text.length / 1024).toFixed(1), name }
    };
  }

  async function onFile(ev: Event): Promise<void> {
    const input = ev.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    parseError = null;
    pending = null;
    if (file === undefined) return;
    input.value = '';
    filter = group = '';
    selected = [];
    previewSession = parameterSession;
    const text = await file.text().catch(() => '');
    if (previewSession !== parameterSession || backupState.phase === 'writing') return;
    const parsed = parseBackup(text);
    if (parsed === null) {
      parseError = { key: 'full.full-rest-a.backup.invalid' };
      return;
    }
    const diff = diffBackup(parsed);
    const source: UiText =
      parsed.format === 'qgc'
        ? {
            key: 'full.full-rest-a.backup.source.qgc',
            params: { vehicle: parsed.vehicle ?? '—', skipped: parsed.skipped ?? '—' }
          }
        : { raw: parsed.format?.toUpperCase() ?? 'JSON' };
    pending = { name: file.name, diff, source };
    backupState.diff = diff;
    backupState.phase = 'preview';
    backupState.fileName = file.name;
  }

  function doImport(): void {
    if (pending === null) return;
    if (!writable || !selected.length || previewSession !== parameterSession) return;
    const toWrite = pending.diff.toWrite.filter((r) => selected.includes(r.name));
    if (
      !window.confirm(
        t('full.full-rest-a.backup.confirmImport', {
          n: toWrite.length,
          list: toWrite.map((r) => r.name + ' ' + r.before + ' → ' + r.value).join('\n')
        })
      )
    )
      return;
    startImport({ ...pending.diff, toWrite }, pending.name);
    pending = null;
    if (fileInput !== undefined) fileInput.value = '';
  }

  function cancel(): void {
    pending = null;
    if (fileInput !== undefined) fileInput.value = '';
    resetBackup();
  }
</script>

<div class="pb">
  <div class="bar">
    <span class="title">{t('full.full-rest-a.backup.title')}</span>
    <span class="grow"></span>
    <span class="kv">
      {t('full.full-rest-a.backup.kv.before')}<b>{paramsState.received}</b>{t(
        'full.full-rest-a.backup.kv.after'
      )}{paramsState.stage === 'done' ? '' : t('full.full-rest-a.backup.kv.incomplete')}
    </span>
  </div>

  <details class="sect">
    <summary>{t('full.full-rest-a.backup.compare.summary')}</summary>
    {#each COMPARE_LABEL_KEYS as labelKey, i (labelKey)}
      <label class="row">
        {t(labelKey)}
        <input
          type="file"
          accept=".json,.param,.params,.parm,.txt,.csv"
          onchange={(e) => loadComparison(e.currentTarget, i)}
        />
        {uiText(fileErrors[i] ?? null)}
      </label>
    {/each}
    {#if comparison}
      <p>{t('full.full-rest-a.backup.compare.diff', { n: comparison.length })}</p>
      <div class="changes">
        {#each comparison as item (item.name)}
          <div>
            <b>{item.name}</b>
            {item.before ?? '—'} → {item.after ?? '—'}
            {#if item.typeChanged}{t('full.full-rest-a.backup.compare.type', {
                from: item.fromType ?? '—',
                to: item.toType ?? '—'
              })}{/if}
          </div>
        {/each}
      </div>
    {/if}
  </details>
  {#if !ready}
    <div class="note err">{t('full.full-rest-a.backup.notReady')}</div>
  {/if}

  <div class="sect">
    <h4>{t('full.full-rest-a.backup.export.title')}</h4>
    <p class="dim">{t('full.full-rest-a.backup.export.hint')}</p>
    <select aria-label={t('full.full-rest-a.backup.export.format')} bind:value={format}>
      <option value="json">RGCS · JSON</option>
      <option value="mp">Mission Planner · .param</option>
      <option value="qgc">QGroundControl · .params</option>
    </select>
    <button class="tb" disabled={!writable} onclick={exportNow}>{t('full.full-rest-a.backup.export.button')}</button>
    {#if copied !== null}<span class="ok">{uiText(copied)}</span>{/if}
  </div>

  <div class="sect">
    <h4>{t('full.full-rest-a.backup.import.title')}</h4>
    <p class="dim">{t('full.full-rest-a.backup.import.hint')}</p>
    <input
      bind:this={fileInput}
      type="file"
      accept=".json,.param,.params,.parm,.txt,.csv,application/json"
      disabled={!writable}
      onchange={onFile}
    />
    {#if parseError !== null}<div class="note err">{uiText(parseError)}</div>{/if}
  </div>

  {#if pending !== null}
    <div class="sect preview">
      <h4>{t('full.full-rest-a.backup.preview.title', { name: pending.name, source: uiText(pending.source) })}</h4>
      <div class="diff">
        <span class="d added">
          {t('full.full-rest-a.backup.diff.unknownBefore')}<b>{pending.diff.unknown.length}</b>
        </span>
        <span class="d changed">{t('full.full-rest-a.backup.diff.changedBefore')}<b>{pending.diff.changed}</b></span>
        <span class="d same">{t('full.full-rest-a.backup.diff.sameBefore')}<b>{pending.diff.same}</b></span>
      </div>
      {#if pending.diff.incompatible.length}
        <p class="warn">
          {t('full.full-rest-a.backup.incompatible', {
            n: pending.diff.incompatible.length,
            list: pending.diff.incompatible.slice(0, 8).join(', ')
          })}
        </p>
      {/if}
      {#if pending.diff.changed}
        <div class="row">
          <select bind:value={group} aria-label={t('full.full-rest-a.backup.group.label')}>
            <option value="">{t('full.full-rest-a.backup.group.all')}</option>
            {#each groups as g (g)}<option value={g}>{g}</option>{/each}
          </select>
          <input type="search" placeholder={t('full.full-rest-a.backup.filter.placeholder')} bind:value={filter} />
          <button class="tb" onclick={() => (selected = [...new Set([...selected, ...visible.map((r) => r.name)])])}>
            {t('full.full-rest-a.backup.selectVisible', { n: visible.length })}
          </button>
          <button class="tb" onclick={() => (selected = [])}>{t('full.full-rest-a.backup.cancelAll')}</button>
        </div>
        <div class="changes">
          {#each visible as r (r.name)}
            <label>
              <input
                type="checkbox"
                checked={selected.includes(r.name)}
                onchange={(e) =>
                  (selected = e.currentTarget.checked ? [...selected, r.name] : selected.filter((n) => n !== r.name))}
              />
              {#if r.source}<span class="warn">
                  {t('full.full-rest-a.backup.converted', { source: r.source })}
                </span>{/if}
              <b>{r.name}</b>
              {getParamMeta(r.name)?.human_name ?? ''}
              {r.before} → {r.value}
              {getParamMeta(r.name)?.units ?? ''}
            </label>
          {/each}
        </div>
        <p class="warn">{t('full.full-rest-a.backup.overwrite')}</p>
      {/if}
      {#if pending.diff.unknown.length > 0}
        <p class="dim">
          {t('full.full-rest-a.backup.unknownCount', {
            n: pending.diff.unknown.length,
            list: pending.diff.unknown.slice(0, 5).join(', ') + (pending.diff.unknown.length > 5 ? ' …' : '')
          })}
        </p>
      {/if}
      <div class="row">
        <button class="tb danger" disabled={!writable || !selected.length} onclick={doImport}>
          {t('full.full-rest-a.backup.confirmImportButton', { n: selected.length })}
        </button>
        <button class="tb" onclick={cancel}>{t('full.full-rest-a.rc.cancel')}</button>
      </div>
    </div>
  {/if}

  {#if snap.phase === 'writing' || snap.phase === 'done'}
    <div class="sect">
      <h4>{t('full.full-rest-a.backup.progress.title')}</h4>
      <div class="prog">
        <div class="pbar">
          <div class="pfill" style="width:{snap.total > 0 ? (snap.done / snap.total) * 100 : 0}%"></div>
        </div>
        <span class="pnum">
          {snap.done} / {snap.total}{snap.failed > 0 ? t('full.full-rest-a.backup.failSuffix', { n: snap.failed }) : ''}
        </span>
      </div>
      {#if snap.phase === 'writing'}
        <button class="tb" onclick={() => stopImport(t('full.full-rest-a.backup.stopped'))}>
          {t('full.full-rest-a.rc.stopWrites')}
        </button>
        <p class="dim">{t('full.full-rest-a.backup.writing', { name: snap.current })}</p>
      {:else}
        {#if backupState.stopped}<p class="warn">{backupState.stopped}</p>{/if}
        <p class="ok">
          {snap.failed > 0
            ? t('full.full-rest-a.backup.doneFailed', {
                done: snap.done,
                failed: snap.failed,
                ms: snap.elapsedMs
              })
            : t('full.full-rest-a.backup.doneOk', { done: snap.done, ms: snap.elapsedMs })}
        </p>
        {#if backupState.errors.length > 0}
          <div class="errs">
            {#each backupState.errors.slice(0, 10) as e (e.name)}
              <div class="erritem">{e.name}：{e.error}</div>
            {/each}
            {#if backupState.errors.length > 10}
              <div class="dim">{t('full.full-rest-a.backup.errorCount', { n: backupState.errors.length })}</div>
            {/if}
          </div>
        {/if}
        <button class="tb" onclick={resetBackup}>{t('full.full-rest-a.backup.clear')}</button>
      {/if}
    </div>
  {/if}
  {#if history.length}
    <details class="sect">
      <summary>{t('full.full-rest-a.backup.history.summary', { n: history.length })}</summary>
      {#each history as h, i (i)}<p>
          {h.time} · {h.name} · {h.before ?? '—'} → {h.ok
            ? (h.after ?? t('full.full-rest-a.backup.history.pending'))
            : t(
                'full.full-rest-a.backup.history.failed'
              )}{#if h.ok && h.before !== null && h.after !== null && h.before !== h.after}
            <button class="tb" disabled={!writable || !!pending} onclick={() => undo(h)}>
              {t('full.full-rest-a.backup.undoPreview')}
            </button>
          {/if}
        </p>{/each}
    </details>
  {/if}
</div>

<style>
  .pb select,
  .pb :global(.fsel-btn) {
    background: #112334;
    border: 1px solid #365065;
    color: #cfe6fa;
    border-radius: 6px;
    padding: 6px;
  }
  .pb > * {
    flex-shrink: 0;
  }
  summary {
    cursor: pointer;
    color: #86cffa;
  }
  .changes > div {
    padding: 5px;
    border-bottom: 1px solid #233343;
  }
  .changes > div b {
    display: inline-block;
  }
  input[type='search'] {
    background: #0c171f;
    color: #c9d7e2;
    border: 1px solid #2a4256;
    border-radius: 5px;
  }
  .changes {
    max-height: 35vh;
    overflow: auto;
    margin: 8px 0;
  }
  .changes label {
    display: flex;
    flex-wrap: wrap;
    gap: 10px;
    padding: 6px;
    align-items: center;
    border-bottom: 1px solid #233343;
  }
  .changes b {
    min-width: 16ch;
    font-family: monospace;
  }
  .pb {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    overflow-y: auto;
    font-size: 11px;
    padding-bottom: 10px;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 3px 6px;
    border-bottom: 1px solid #101a24;
    flex: 0 0 auto;
  }
  .title {
    color: #c9d7e2;
  }
  .grow {
    flex: 1 1 auto;
  }
  .kv {
    color: #5d7486;
    font-size: 11px;
  }
  .kv b {
    color: #c9d7e2;
  }
  .note {
    padding: 2px 8px;
    font-size: 11px;
  }
  .note.err {
    color: #ff6b6b;
    background: #1a0a0a;
  }
  .sect {
    padding: 6px 8px;
    border-bottom: 1px solid #0d161e;
  }
  .sect h4 {
    margin: 0 0 4px;
    font-size: 11px;
    color: #79c0ff;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
    margin: 2px 0 6px;
    line-height: 1.5;
  }
  .tb {
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 9px;
    cursor: pointer;
  }
  .tb:disabled {
    opacity: 0.35;
    cursor: not-allowed;
  }
  .tb.danger {
    color: #ff9d9d;
    border-color: #4a1212;
  }
  .ok {
    color: #35d07f;
    font-size: 11px;
    margin-left: 8px;
  }
  .diff {
    display: flex;
    gap: 14px;
    margin: 4px 0;
    font-size: 11px;
  }
  .d {
    color: #5d7486;
  }
  .d b {
    color: #c9d7e2;
  }
  .d.added b {
    color: #ffb020;
  }
  .d.changed b {
    color: #4aa3ff;
  }
  .warn {
    color: #ffb020;
    font-size: 11px;
    margin: 4px 0;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 6px;
  }
  .prog {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 4px 0;
  }
  .pbar {
    flex: 1 1 auto;
    height: 6px;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    overflow: hidden;
  }
  .pfill {
    height: 100%;
    background: #35d07f;
    transition: width 0.12s linear;
  }
  .pnum {
    color: #c9d7e2;
    font-size: 11px;
    font-variant-numeric: tabular-nums;
  }
  .errs {
    margin-top: 4px;
    font-size: 11px;
  }
  .erritem {
    color: #ff6b6b;
  }
  input[type='file'] {
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    max-width: 100%;
  }
</style>
