<script lang="ts">
  /**
   * 文件管理面板（proto/files.md）：应用数据目录的集中入口。
   *
   * 四个白名单目录：
   *   - 日志：data/logs（打开分析 / 导入 / 导出 / 删除 / 重命名 / 清理旧日志）
   *   - 固件缓存：data/firmware（列文件 / 下载 / 删除 / 导入 / 清理）
   *   - 导出文件：data/exports（所有面板导出时自动同步一份到这里，可再次下载）
   *   - 瓦片缓存：data/tiles（只显示总量，支持按天数清理或整体清空）
   *
   * 状态来自 filesFeed 单例（普通对象）：每 200 ms 镜像一次给响应式快照。
   * 危险操作（删除 / 清理 / 清空缓存）都要求二次确认；正在解析的日志由服务端拒绝删除/改名。
   */
  import { onMount } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import {
    filesDownloadUrl,
    filesState,
    formatBytes,
    requestFilesClean,
    requestFilesDelete,
    requestFilesList,
    requestFilesRename,
    uploadFileToRoot,
    type FileEntry,
    type FileRoot
  } from '../filesFeed';

  /** 文件根目录显示名：按后端 root id 走词典（EN/中文），未知 id 回退后端 label。 */
  function rootName(root: FileRoot): string {
    const map: Record<string, MessageKey> = {
      logs: 'full.full-studio.files.root.logs',
      firmware: 'full.full-studio.files.root.firmware',
      exports: 'full.full-studio.files.root.exports',
      tiles: 'full.full-studio.files.root.tiles'
    };
    const key = map[root.id];
    return key !== undefined ? t(key) : rootName(root);
  }
  import { t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';

  /** 界面提示：存 key(+params) / 结构化数据，切换语言后重新渲染；后端原文放 raw。 */
  type UiText = { key: MessageKey; params?: Record<string, string | number> } | { raw: string };
  function uiText(x: UiText | null): string {
    if (x === null) return '';
    return 'key' in x ? t(x.key, x.params) : x.raw;
  }
  type UploadNote =
    { kind: 'ok'; count: number; root: string } | { kind: 'partial'; errs: { error: string | null; name: string }[] };

  interface Snap {
    available: boolean;
    received: boolean;
    loading: boolean;
    busy: boolean;
    roots: FileRoot[];
    error: string;
    note: string;
  }

  function snapshot(): Snap {
    return {
      available: filesState.available,
      received: filesState.received,
      loading: filesState.loading,
      busy: filesState.busy,
      error: filesState.error,
      note: filesState.note,
      roots: filesState.roots.map((r) => ({ ...r, entries: r.entries.map((e) => ({ ...e })) }))
    };
  }

  let snap = $state<Snap>(snapshot());
  let picked = new SvelteSet<string>();
  let deleteAsk = $state(false);
  let cleanAsk = $state<{ root: string; days: number } | null>(null);
  let cleanDays = $state('30');
  let renameAsk = $state<{ root: string; from: string; draft: string } | null>(null);
  let renameError = $state<UiText | null>(null);
  let uploading = $state(false);
  let uploadNote = $state<UploadNote | null>(null);

  function uploadNoteText(n: UploadNote): string {
    if (n.kind === 'ok') return t('full.full-rest-a.files.upload.ok', { count: n.count, root: n.root });
    const list = n.errs
      .slice(0, 3)
      .map((e) =>
        t('full.full-rest-a.files.upload.errItem', {
          error: e.error ?? t('full.full-rest-a.files.upload.failed'),
          name: e.name
        })
      )
      .join(t('full.full-rest-a.files.upload.sep'));
    return t('full.full-rest-a.files.upload.partial', { list });
  }

  const keyOf = (root: string, name: string): string => root + '\u0000' + name;

  /** 只保留仍然存在的勾选，避免删除/刷新后残留幽灵选择 */
  const livePicked = $derived.by(() => {
    const out: { root: FileRoot; entry: FileEntry }[] = [];
    for (const root of snap.roots) {
      for (const e of root.entries) {
        if (picked.has(keyOf(root.id, e.name))) out.push({ root, entry: e });
      }
    }
    return out;
  });
  const pickedBytes = $derived(livePicked.reduce((s, x) => s + x.entry.size, 0));
  const totalBytes = $derived(snap.roots.reduce((s, r) => s + r.bytes, 0));
  const totalCount = $derived(snap.roots.reduce((s, r) => s + r.count, 0));

  function togglePick(root: string, name: string): void {
    const k = keyOf(root, name);
    if (picked.has(k)) picked.delete(k);
    else picked.add(k);
    deleteAsk = false;
  }

  function pickAll(root: FileRoot, on: boolean): void {
    for (const e of root.entries) {
      if (e.open) continue;
      const k = keyOf(root.id, e.name);
      if (on) picked.add(k);
      else picked.delete(k);
    }
    deleteAsk = false;
  }

  function allPicked(root: FileRoot): boolean {
    const selectable = root.entries.filter((e) => !e.open);
    return selectable.length > 0 && selectable.every((e) => picked.has(keyOf(root.id, e.name)));
  }

  function refresh(): void {
    requestFilesList();
    snap = snapshot();
  }

  function confirmClean(root: FileRoot): void {
    if (cleanAsk === null || cleanAsk.root !== root.id) return;
    requestFilesClean(root.id, cleanAsk.days);
    cleanAsk = null;
    snap = snapshot();
  }

  function openClean(root: FileRoot): void {
    if (root.aggregate) {
      cleanAsk = { root: root.id, days: 0 };
      return;
    }
    const d = Number(cleanDays);
    if (!Number.isInteger(d) || d < 1 || d > 3650) return;
    cleanAsk = { root: root.id, days: d };
  }

  function startRename(root: FileRoot, e: FileEntry): void {
    renameError = null;
    renameAsk = { root: root.id, from: e.name, draft: e.name };
  }

  function confirmRename(): void {
    if (renameAsk === null) return;
    const to = renameAsk.draft.trim();
    if (to === '' || to === renameAsk.from) {
      renameAsk = null;
      return;
    }
    if (to.includes('/') || to.includes('\\') || to.includes('..')) {
      renameError = { key: 'full.full-rest-a.files.renameError' };
      return;
    }
    requestFilesRename(renameAsk.root, renameAsk.from, to);
    renameAsk = null;
    renameError = null;
    snap = snapshot();
  }

  async function onUpload(root: FileRoot, ev: Event): Promise<void> {
    const input = ev.currentTarget as HTMLInputElement;
    const list = Array.from(input.files ?? []);
    input.value = '';
    if (list.length === 0) return;
    uploading = true;
    uploadNote = null;
    const errs: { error: string | null; name: string }[] = [];
    for (const f of list) {
      const r = await uploadFileToRoot(root.id, f);
      if (!r.ok) errs.push({ error: r.error ?? null, name: f.name });
    }
    uploading = false;
    uploadNote =
      errs.length === 0 ? { kind: 'ok', count: list.length, root: rootName(root) } : { kind: 'partial', errs };
    refresh();
  }

  function fmtDate(ms: number): string {
    if (!Number.isFinite(ms) || ms <= 0) return '—';
    const d = new Date(ms);
    const p2 = (n: number): string => String(n).padStart(2, '0');
    return (
      d.getFullYear() +
      '-' +
      p2(d.getMonth() + 1) +
      '-' +
      p2(d.getDate()) +
      ' ' +
      p2(d.getHours()) +
      ':' +
      p2(d.getMinutes())
    );
  }

  function acceptOf(rootId: string): string {
    if (rootId === 'logs') return '.bin,.ulg,.tlog,.mcap';
    if (rootId === 'firmware') return '.apj,.px4,.bin,.fw';
    return '';
  }

  onMount(() => {
    requestFilesList();
    snap = snapshot();
    const poll = window.setInterval(() => {
      snap = snapshot();
    }, 200);
    return () => window.clearInterval(poll);
  });
</script>

<div class="files">
  <div class="topbar">
    <b class="title">{t('full.full-rest-a.files.title')}</b>
    <span class="dim">{t('full.full-rest-a.files.total', { count: totalCount, size: formatBytes(totalBytes) })}</span>
    <span class="grow"></span>
    {#if snap.busy || snap.loading || uploading}<span class="dim">{t('full.full-rest-a.files.processing')}</span>{/if}
    <button class="tb" type="button" disabled={snap.loading || uploading} onclick={refresh}>
      {t('full.full-rest-a.files.refresh')}
    </button>
  </div>

  {#if !snap.available}
    <div class="notice err">{t('full.full-rest-a.files.notConnected')}</div>
  {/if}
  {#if snap.error !== ''}
    <div class="notice err" role="alert">{snap.error}</div>
  {/if}
  {#if snap.note !== ''}
    <div class="notice ok">{snap.note}</div>
  {/if}
  {#if uploadNote !== null}
    <div class="notice" class:err={uploadNote.kind === 'partial'}>{uploadNoteText(uploadNote)}</div>
  {/if}

  {#if livePicked.length > 0}
    <div class="selbar">
      <span>
        {t('full.full-rest-a.files.selected', {
          n: livePicked.length,
          size: formatBytes(pickedBytes)
        })}
      </span>
      <span class="grow"></span>
      <button
        class="tb"
        type="button"
        onclick={() => {
          picked.clear();
          deleteAsk = false;
        }}
      >
        {t('full.full-rest-a.files.clearSelection')}
      </button>
      {#if !deleteAsk}
        <button class="tb danger" type="button" disabled={snap.busy} onclick={() => (deleteAsk = true)}>
          {t('full.full-rest-a.files.deleteSelected')}
        </button>
      {:else}
        <span class="warn">{t('full.full-rest-a.files.deleteConfirm')}</span>
        <button
          class="tb danger"
          type="button"
          disabled={snap.busy}
          onclick={() => {
            // 按根分组删除：一次请求一个根
            const groups = new Map<string, string[]>();
            for (const x of livePicked) {
              const arr = groups.get(x.root.id) ?? [];
              arr.push(x.entry.name);
              groups.set(x.root.id, arr);
            }
            for (const [rootId, names] of groups) {
              requestFilesDelete(rootId, names);
              for (const n of names) picked.delete(keyOf(rootId, n));
            }
            deleteAsk = false;
            snap = snapshot();
          }}
        >
          {t('full.full-rest-a.files.confirmDelete', { n: livePicked.length })}
        </button>
        <button class="tb" type="button" onclick={() => (deleteAsk = false)}>{t('full.full-rest-a.rc.cancel')}</button>
      {/if}
    </div>
  {/if}

  {#if snap.roots.length === 0}
    <div class="empty">{snap.loading ? t('full.full-rest-a.files.loading') : t('full.full-rest-a.files.empty')}</div>
  {:else}
    <div class="roots">
      {#each snap.roots as root (root.id)}
        <section class="card" data-root={root.id}>
          <div class="head">
            <b class="rname">{rootName(root)}</b>
            <span class="badge">
              {t('full.full-rest-a.files.countBadge', { n: root.count, size: formatBytes(root.bytes) })}
            </span>
            <code class="path" title={root.path}>{root.path}</code>
            <span class="grow"></span>
            {#if root.writable}
              <label class="tb upload" class:disabled={uploading || snap.busy}>
                {uploading ? t('full.full-rest-a.files.uploading') : t('full.full-rest-a.files.import')}
                <input
                  type="file"
                  multiple
                  accept={acceptOf(root.id)}
                  disabled={uploading || snap.busy}
                  onchange={(e) => onUpload(root, e)}
                />
              </label>
            {/if}
            {#if root.aggregate}
              <button
                class="tb danger"
                type="button"
                disabled={snap.busy || root.count === 0}
                onclick={() => openClean(root)}
              >
                {t('full.full-rest-a.files.clearCache')}
              </button>
            {:else}
              <label class="days" title={t('full.full-rest-a.files.days.title')}>
                {t('full.full-rest-a.files.days.keep')}
                <input type="number" min="1" max="3650" bind:value={cleanDays} disabled={snap.busy} />
                {t('full.full-rest-a.files.days.suffix')}
              </label>
              <button class="tb" type="button" disabled={snap.busy || root.count === 0} onclick={() => openClean(root)}>
                {t('full.full-rest-a.files.cleanOld')}
              </button>
            {/if}
          </div>

          {#if cleanAsk !== null && cleanAsk.root === root.id}
            <div class="confirm">
              {#if root.aggregate}
                <span class="warn">
                  {t('full.full-rest-a.files.clean.aggregate', {
                    root: rootName(root),
                    count: root.count,
                    size: formatBytes(root.bytes)
                  })}
                </span>
              {:else}
                <span class="warn">
                  {t('full.full-rest-a.files.clean.files', {
                    root: rootName(root),
                    days: cleanAsk.days
                  })}
                </span>
              {/if}
              <span class="grow"></span>
              <button class="tb danger" type="button" disabled={snap.busy} onclick={() => confirmClean(root)}>
                {root.aggregate ? t('full.full-rest-a.files.confirmClear') : t('full.full-rest-a.files.confirmClean')}
              </button>
              <button class="tb" type="button" onclick={() => (cleanAsk = null)}>
                {t('full.full-rest-a.rc.cancel')}
              </button>
            </div>
          {/if}

          {#if root.aggregate}
            <div class="dim aggHint">
              {t('full.full-rest-a.files.aggHint')}
            </div>
          {:else if !root.exists}
            <div class="empty">{t('full.full-rest-a.files.dirNotCreated')}</div>
          {:else if root.entries.length === 0}
            <div class="empty">
              {t('full.full-rest-a.files.dirEmpty')}{root.id === 'exports'
                ? t('full.full-rest-a.files.dirEmptyExports')
                : ''}
            </div>
          {:else}
            <div class="listhead">
              <label class="selall">
                <input
                  type="checkbox"
                  checked={allPicked(root)}
                  aria-label={t('full.full-rest-a.files.selectAllAria', { label: rootName(root) })}
                  onchange={(e) => pickAll(root, e.currentTarget.checked)}
                />
                {t('full.full-rest-a.files.selectAll')}
              </label>
              {#if root.count > root.entries.length}
                <span class="dim">
                  {t('full.full-rest-a.files.truncated', {
                    n: root.entries.length,
                    total: root.count
                  })}
                </span>
              {/if}
            </div>
            <div class="rows">
              {#each root.entries as e (e.name)}
                <div class="frow" class:renaming={renameAsk?.root === root.id && renameAsk?.from === e.name}>
                  <input
                    type="checkbox"
                    checked={picked.has(keyOf(root.id, e.name))}
                    disabled={e.open}
                    aria-label={t('full.full-rest-a.files.selectAria', { name: e.name })}
                    title={e.open ? t('full.full-rest-a.files.logOpen') : t('full.full-rest-a.files.selectToDelete')}
                    onchange={() => togglePick(root.id, e.name)}
                  />
                  {#if renameAsk !== null && renameAsk.root === root.id && renameAsk.from === e.name}
                    <input
                      class="renameinput"
                      type="text"
                      bind:value={renameAsk.draft}
                      aria-label={t('full.full-rest-a.files.renameNew')}
                      onkeydown={(ev) => {
                        if (ev.key === 'Enter') confirmRename();
                        if (ev.key === 'Escape') renameAsk = null;
                      }}
                    />
                    <button class="tb" type="button" onclick={confirmRename}>{t('full.full-rest-a.files.ok')}</button>
                    <button class="tb" type="button" onclick={() => (renameAsk = null)}>
                      {t('full.full-rest-a.rc.cancel')}
                    </button>
                  {:else}
                    <span class="nm" title={e.name + ' · ' + fmtDate(e.mtime) + ' · ' + formatBytes(e.size)}>
                      {e.name}
                      {#if e.open}<span class="tag">{t('full.full-rest-a.files.tag.parsing')}</span>{/if}
                    </span>
                    <span class="meta">{formatBytes(e.size)}</span>
                    <span class="meta date">{fmtDate(e.mtime)}</span>
                    <a
                      class="tb link"
                      href={filesDownloadUrl(root.id, e.name)}
                      download={e.name}
                      title={t('full.full-rest-a.files.downloadTitle')}
                    >
                      {t('full.full-rest-a.files.download')}
                    </a>
                    {#if root.id === 'logs'}
                      <button
                        class="tb"
                        type="button"
                        disabled={e.open}
                        title={e.open
                          ? t('full.full-rest-a.files.rename.titleOpen')
                          : t('full.full-rest-a.files.rename.title')}
                        onclick={() => startRename(root, e)}
                      >
                        {t('full.full-rest-a.files.rename')}
                      </button>
                    {/if}
                    <button
                      class="tb danger"
                      type="button"
                      disabled={e.open || snap.busy}
                      title={e.open ? t('full.full-rest-a.files.logOpen') : t('full.full-rest-a.files.deleteTitle')}
                      onclick={() => {
                        picked.add(keyOf(root.id, e.name));
                        deleteAsk = true;
                      }}
                    >
                      {t('full.full-rest-a.files.delete')}
                    </button>
                  {/if}
                </div>
              {/each}
            </div>
            {#if renameError !== null}<div class="notice err">{uiText(renameError)}</div>{/if}
          {/if}
        </section>
      {/each}
    </div>
  {/if}

  <div class="footnote">
    {t('full.full-rest-a.files.footnote')}
  </div>
</div>

<style>
  .files {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 8px;
    height: 100%;
    overflow: auto;
    color: #c9d7e2;
    font-size: 11px;
  }
  .topbar,
  .selbar,
  .head,
  .confirm,
  .listhead {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .title {
    font-size: 12px;
    font-weight: 600;
    color: #d6e6f5;
  }
  .grow {
    flex: 1 1 auto;
  }
  .dim {
    color: #7f95a8;
  }
  .warn {
    color: #f0b429;
  }
  .tb {
    padding: 2px 8px;
    border: 1px solid #24303d;
    border-radius: 3px;
    background: #121b24;
    color: #c9d7e2;
    font-size: 11px;
    cursor: pointer;
    text-decoration: none;
  }
  .tb:hover:not(:disabled) {
    border-color: #3a5065;
    color: #eaf4ff;
  }
  .tb:disabled,
  .tb.disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }
  .tb.danger {
    color: #ff8b8b;
    border-color: #4a2228;
  }
  .tb.link {
    color: #7fd3ff;
  }
  .upload {
    position: relative;
    overflow: hidden;
    display: inline-block;
  }
  .upload input[type='file'] {
    position: absolute;
    inset: 0;
    opacity: 0;
    cursor: pointer;
    width: 100%;
  }
  .notice {
    padding: 4px 8px;
    border-radius: 3px;
    border: 1px solid #24303d;
    background: #121b24;
    color: #9db2c4;
    line-height: 1.55;
  }
  .notice.ok {
    color: #35d07f;
    border-color: #1f6b43;
    background: #0f2419;
  }
  .notice.err {
    color: #ff8b8b;
    border-color: #6b2128;
    background: #2a1216;
  }
  .selbar {
    padding: 5px 8px;
    border: 1px solid #1b2a36;
    border-radius: 4px;
    background: #101c26;
  }
  .roots {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px;
    background: #0d1922;
    border: 1px solid #1b2a36;
    border-radius: 4px;
  }
  .rname {
    font-size: 12px;
    color: #d6e6f5;
  }
  .badge {
    padding: 1px 8px;
    border: 1px solid #2a3845;
    border-radius: 999px;
    font-size: 11px;
    color: #9db2c4;
    background: #121b24;
  }
  .path {
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: #6f8699;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 10px;
  }
  .days {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    color: #7f95a8;
  }
  .days input {
    width: 46px;
    padding: 1px 4px;
    border: 1px solid #24303d;
    border-radius: 3px;
    background: #0b141c;
    color: #d6e6f5;
    font-size: 11px;
  }
  .confirm {
    padding: 5px 8px;
    border: 1px solid #4a3b1c;
    border-radius: 4px;
    background: #1b170d;
  }
  .listhead {
    justify-content: space-between;
    color: #7f95a8;
  }
  .selall {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    cursor: pointer;
  }
  .rows {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .frow {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 3px 4px;
    border-radius: 3px;
    min-height: 22px;
  }
  .frow:hover {
    background: #111e28;
  }
  .nm {
    flex: 1 1 auto;
    min-width: 90px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: #d6e6f5;
  }
  .tag {
    margin-left: 4px;
    padding: 0 5px;
    border-radius: 999px;
    border: 1px solid #23506b;
    background: #0d2230;
    color: #7fd3ff;
    font-size: 10px;
  }
  .meta {
    flex: 0 0 auto;
    color: #8ca2b5;
    font-variant-numeric: tabular-nums;
    min-width: 56px;
    text-align: right;
  }
  .meta.date {
    min-width: 96px;
    color: #6f8699;
  }
  .renameinput {
    flex: 1 1 auto;
    min-width: 100px;
    padding: 2px 5px;
    border: 1px solid #2b4a63;
    border-radius: 3px;
    background: #0b141c;
    color: #eaf4ff;
    font-size: 11px;
  }
  .empty {
    padding: 8px;
    color: #7f95a8;
    text-align: center;
  }
  .aggHint {
    line-height: 1.55;
  }
  .footnote {
    color: #6f8699;
    line-height: 1.55;
  }
</style>
