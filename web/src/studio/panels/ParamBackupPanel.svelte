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

  let files = $state.raw<(BackupFile | null)[]>([null, null]);
  let fileErrors = $state(['', '']);
  const comparison = $derived(files[0] && files[1] ? compareFiles(files[0], files[1]) : null);

  async function loadComparison(input: HTMLInputElement, index: number): Promise<void> {
    const file = input.files?.[0];
    files = files.map((f, i) => (index === i ? null : f));
    fileErrors[index] = '';
    if (!file) return;
    const parsed = await file
      .text()
      .then(parseBackup)
      .catch(() => null);
    if (input.files?.[0] !== file) return;
    if (!parsed) fileErrors[index] = '无法读取或格式不兼容';
    files = files.map((f, i) => (index === i ? parsed : f));
  }

  let pending = $state<{ name: string; diff: ImportDiff; source: string } | null>(null);
  let selected = $state<string[]>([]);
  let history = $state.raw<typeof writeHistory>([]);
  let format = $state<'json' | 'mp' | 'qgc'>('json');
  let ready = $state(false);
  let previewSession = 0;
  let parseError = $state('');
  let copied = $state('');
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
      parseError = '当前值或连接已变化，无法撤销。';
      return;
    }
    const diff = diffBackup({ version: 1, saved_at: '', params: { [h.name]: h.before } });
    previewSession = parameterSession;
    selected = [h.name];
    filter = group = parseError = '';
    pending = { name: h.name, source: '撤销写入', diff };
  }

  const writable = $derived(ready && snap.phase !== 'writing');

  onMount(() => {
    const release = acquireParams();
    const poll = window.setInterval(() => {
      if (document.hidden) return;
      ready = isBaseTableReady() && paramsState.stage === 'done' && paramsState.received > 0;
      if (pending && previewSession !== parameterSession) {
        pending = null;
        parseError = '连接已变化，请重新导入并核对差异。';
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
      parseError = String(e);
      return;
    }
    const stamp = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19);
    const name = 'rgcs-params-' + stamp + { json: '.json', mp: '.param', qgc: '.params' }[format];
    const blob = new Blob([text], { type: format === 'json' ? 'application/json' : 'text/plain' });
    const path = await exportBlob(name, blob);
    const count = paramsState.received;
    copied =
      '已导出 ' +
      count +
      ' 条 · ' +
      (text.length / 1024).toFixed(1) +
      ' KB · ' +
      name +
      (path === null ? '（服务器副本保存失败）' : '（已保存服务器副本）');
  }

  async function onFile(ev: Event): Promise<void> {
    const input = ev.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    parseError = '';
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
      parseError = '文件无效或无主飞控参数。请检查格式、重复参数名、组件和数值范围。';
      return;
    }
    const diff = diffBackup(parsed);
    const source =
      parsed.format === 'qgc'
        ? 'QGC · 系统 ' + parsed.vehicle + ' · 组件 1 · 跳过其他组件 ' + parsed.skipped + ' 条'
        : (parsed.format?.toUpperCase() ?? 'JSON');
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
        '确认写入以下 ' +
          toWrite.length +
          ' 项（含筛选隐藏项）？\n' +
          toWrite.map((r) => r.name + ' ' + r.before + ' → ' + r.value).join('\n')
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
    <span class="title">参数备份 / 恢复</span>
    <span class="grow"></span>
    <span class="kv">飞控参数 <b>{paramsState.received}</b> 条{paramsState.stage === 'done' ? '' : '（未拉全）'}</span>
  </div>

  <details class="sect">
    <summary>文件对比 · 只读，按原始名称比较</summary>
    {#each ['基准文件', '对照文件'] as label, i (label)}
      <label class="row">
        {label}
        <input
          type="file"
          accept=".json,.param,.params,.parm,.txt,.csv"
          onchange={(e) => loadComparison(e.currentTarget, i)}
        />
        {fileErrors[i]}
      </label>
    {/each}
    {#if comparison}
      <p>差异 {comparison.length} 项 · — 表示该文件无此参数</p>
      <div class="changes">
        {#each comparison as item (item.name)}
          <div>
            <b>{item.name}</b>
            {item.before ?? '—'} → {item.after ?? '—'}
            {#if item.typeChanged}类型 {item.fromType} → {item.toType}{/if}
          </div>
        {/each}
      </div>
    {/if}
  </details>
  {#if !ready}
    <div class="note err">还没有拉到完整参数表：导入按钮禁用（导入需要与飞控现值比对）。</div>
  {/if}

  <div class="sect">
    <h4>导出</h4>
    <p class="dim">导出当前飞控参数，文件名包含时间戳。</p>
    <select aria-label="导出格式" bind:value={format}>
      <option value="json">RGCS · JSON</option>
      <option value="mp">Mission Planner · .param</option>
      <option value="qgc">QGroundControl · .params</option>
    </select>
    <button class="tb" disabled={!writable} onclick={exportNow}>导出参数</button>
    {#if copied !== ''}<span class="ok">{copied}</span>{/if}
  </div>

  <div class="sect">
    <h4>导入</h4>
    <p class="dim">支持 RGCS、Mission Planner、QGroundControl。仅写入勾选的差异项。</p>
    <input
      bind:this={fileInput}
      type="file"
      accept=".json,.param,.params,.parm,.txt,.csv,application/json"
      disabled={!writable}
      onchange={onFile}
    />
    {#if parseError !== ''}<div class="note err">{parseError}</div>{/if}
  </div>

  {#if pending !== null}
    <div class="sect preview">
      <h4>差异预览 · {pending.name} · {pending.source}</h4>
      <div class="diff">
        <span class="d added">未知 <b>{pending.diff.unknown.length}</b></span>
        <span class="d changed">改变 <b>{pending.diff.changed}</b></span>
        <span class="d same">相同 <b>{pending.diff.same}</b></span>
      </div>
      {#if pending.diff.incompatible.length}
        <p class="warn">
          类型或范围不兼容，已跳过 {pending.diff.incompatible.length} 条 · {pending.diff.incompatible
            .slice(0, 8)
            .join(', ')}
        </p>
      {/if}
      {#if pending.diff.changed}
        <div class="row">
          <select bind:value={group} aria-label="差异分组">
            <option value="">全部分组</option>
            {#each groups as g (g)}<option value={g}>{g}</option>{/each}
          </select>
          <input type="search" placeholder="原始名称 / 中文 / English" bind:value={filter} />
          <button class="tb" onclick={() => (selected = [...new Set([...selected, ...visible.map((r) => r.name)])])}>
            选中筛选项 ({visible.length})
          </button>
          <button class="tb" onclick={() => (selected = [])}>取消全选</button>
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
              {#if r.source}<span class="warn">{r.source} 换算为</span>{/if}
              <b>{r.name}</b>
              {getParamMeta(r.name)?.human_name ?? ''}
              {r.before} → {r.value}
              {getParamMeta(r.name)?.units ?? ''}
            </label>
          {/each}
        </div>
        <p class="warn">确认后覆盖所选参数，已写入的值不会自动回滚。</p>
      {/if}
      {#if pending.diff.unknown.length > 0}
        <p class="dim">
          文件里有 {pending.diff.unknown.length} 条参数在飞控上不存在，将被跳过：{pending.diff.unknown
            .slice(0, 5)
            .join(', ')}{pending.diff.unknown.length > 5 ? ' …' : ''}
        </p>
      {/if}
      <div class="row">
        <button class="tb danger" disabled={!writable || !selected.length} onclick={doImport}>
          确认导入 {selected.length} 条
        </button>
        <button class="tb" onclick={cancel}>取消</button>
      </div>
    </div>
  {/if}

  {#if snap.phase === 'writing' || snap.phase === 'done'}
    <div class="sect">
      <h4>写入进度</h4>
      <div class="prog">
        <div class="pbar">
          <div class="pfill" style="width:{snap.total > 0 ? (snap.done / snap.total) * 100 : 0}%"></div>
        </div>
        <span class="pnum">{snap.done} / {snap.total}{snap.failed > 0 ? ' · 失败 ' + snap.failed : ''}</span>
      </div>
      {#if snap.phase === 'writing'}
        <button class="tb" onclick={() => stopImport('已停止后续写入，当前项需重新核对')}>停止后续写入</button>
        <p class="dim">正在写：{snap.current}（串行，等下一条 ack）</p>
      {:else}
        {#if backupState.stopped}<p class="warn">{backupState.stopped}</p>{/if}
        <p class="ok">
          已结束：成功 {snap.done} 条{snap.failed > 0 ? '，失败 ' + snap.failed + ' 条' : ''} · 总耗时 {snap.elapsedMs} ms
        </p>
        {#if backupState.errors.length > 0}
          <div class="errs">
            {#each backupState.errors.slice(0, 10) as e (e.name)}
              <div class="erritem">{e.name}：{e.error}</div>
            {/each}
            {#if backupState.errors.length > 10}
              <div class="dim">… 共 {backupState.errors.length} 条失败</div>
            {/if}
          </div>
        {/if}
        <button class="tb" onclick={resetBackup}>清除结果</button>
      {/if}
    </div>
  {/if}
  {#if history.length}
    <details class="sect">
      <summary>本次会话写入记录 · 最近 {history.length} 条</summary>
      {#each history as h, i (i)}<p>
          {h.time} · {h.name} · {h.before ?? '—'} → {h.ok
            ? (h.after ?? '待核对')
            : '失败'}{#if h.ok && h.before !== null && h.after !== null && h.before !== h.after}
            <button class="tb" disabled={!writable || !!pending} onclick={() => undo(h)}>撤销预览</button>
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
