/**
 * 应用数据文件管理通道（proto/files.md）。
 *
 * 列表 / 删除 / 清理 / 重命名走主 `/ws` 的 JSON 控制帧（由 App.svelte 的 onControl 喂进来）；
 * 上传与下载走 HTTP `/files/upload`、`/files/download`。和 logFeed 同一约定：普通对象单例，
 * 面板自己镜像成响应式，不把高频遥测那套塞进来。
 */

import { translate, type MessageKey, type UiLocale } from '../lib/i18n/translate.ts';

/** 纯模块不在 Svelte 运行时里：优先显式 locale；省略时读 setLang 写入的 rgcs.lang（Node/测试下回退 zh-CN）。 */
function runtimeLocale(): UiLocale {
  try {
    const ls = (globalThis as { localStorage?: { getItem(k: string): string | null } }).localStorage;
    return ls?.getItem('rgcs.lang') === 'en' ? 'en' : 'zh-CN';
  } catch {
    return 'zh-CN';
  }
}
const tr = (key: MessageKey, params?: Record<string, string | number>): string =>
  translate(runtimeLocale(), key, params);
export interface FileEntry {
  name: string;
  size: number;
  /** Unix 毫秒 */
  mtime: number;
  ext: string;
  /** 正在被日志分析解析（仅 logs 根） */
  open: boolean;
}

export interface FileRoot {
  id: string;
  label: string;
  /** 服务端绝对路径（只读展示，便于用户知道文件到底在哪） */
  path: string;
  exists: boolean;
  writable: boolean;
  aggregate: boolean;
  count: number;
  bytes: number;
  entries: FileEntry[];
}

export interface FilesState {
  available: boolean;
  received: boolean;
  loading: boolean;
  busy: boolean;
  roots: FileRoot[];
  error: string;
  note: string;
}

export const filesState: FilesState = {
  available: false,
  received: false,
  loading: false,
  busy: false,
  roots: [],
  error: '',
  note: ''
};

let transport: ((text: string) => boolean) | null = null;

export function setFilesTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

export function setFilesAvailable(v: boolean): void {
  filesState.available = v;
  if (!v) filesState.loading = false;
}

function activate(): void {
  if (!filesState.available) filesState.available = true;
}

function send(json: string): boolean {
  if (transport === null) {
    filesState.error = tr('full.full-studio.filesFeed.noConnectionAvailable');
    filesState.busy = false;
    filesState.loading = false;
    return false;
  }
  const ok = transport(json);
  if (!ok) {
    filesState.error = tr('full.full-studio.filesFeed.failedToSendControlFrame');
    filesState.busy = false;
    filesState.loading = false;
  }
  return ok;
}

function asNum(v: unknown, dflt = 0): number {
  return typeof v === 'number' && Number.isFinite(v) ? v : dflt;
}

function asStr(v: unknown, dflt = ''): string {
  return typeof v === 'string' ? v : dflt;
}

function normalizeEntries(raw: unknown): FileEntry[] {
  if (!Array.isArray(raw)) return [];
  const out: FileEntry[] = [];
  for (const x of raw) {
    if (x === null || typeof x !== 'object') continue;
    const o = x as Record<string, unknown>;
    const name = asStr(o.name);
    if (name === '') continue;
    out.push({
      name,
      size: Math.max(0, asNum(o.size)),
      mtime: asNum(o.mtime),
      ext: asStr(o.ext),
      open: o.open === true
    });
  }
  return out;
}

/** 防御式归一化 `files.list` 帧：坏条目丢弃，缺字段给安全默认值。 */
export function normalizeRoots(raw: unknown): FileRoot[] {
  if (!Array.isArray(raw)) return [];
  const out: FileRoot[] = [];
  for (const x of raw) {
    if (x === null || typeof x !== 'object') continue;
    const o = x as Record<string, unknown>;
    const id = asStr(o.id);
    if (id === '') continue;
    out.push({
      id,
      label: asStr(o.label, id),
      path: asStr(o.path),
      exists: o.exists === true,
      writable: o.writable === true,
      aggregate: o.aggregate === true,
      count: Math.max(0, Math.trunc(asNum(o.count))),
      bytes: Math.max(0, asNum(o.bytes)),
      entries: normalizeEntries(o.entries)
    });
  }
  return out;
}

export function requestFilesList(): boolean {
  activate();
  filesState.loading = true;
  filesState.error = '';
  return send(JSON.stringify({ type: 'files.list' }));
}

export function requestFilesDelete(root: string, names: string[]): boolean {
  if (names.length === 0) return false;
  activate();
  filesState.busy = true;
  filesState.error = '';
  filesState.note = '';
  return send(JSON.stringify({ type: 'files.delete', root, names }));
}

export function requestFilesClean(root: string, days: number): boolean {
  activate();
  filesState.busy = true;
  filesState.error = '';
  filesState.note = '';
  return send(JSON.stringify({ type: 'files.clean', root, days }));
}

export function requestFilesRename(root: string, from: string, to: string): boolean {
  activate();
  filesState.busy = true;
  filesState.error = '';
  filesState.note = '';
  return send(JSON.stringify({ type: 'files.rename', root, from, to }));
}

/** 与 ws.ts 同一个 localStorage 键（rgcs.token）；没有 token 时返回空串。 */
function readToken(): string {
  try {
    if (typeof localStorage === 'undefined') return '';
    return localStorage.getItem('rgcs.token') ?? '';
  } catch {
    return '';
  }
}

/** 拼下载 URL（带 token，`<a href>` 不能加请求头）。 */
export function filesDownloadUrl(root: string, name: string): string {
  const q = new URLSearchParams({ root, name });
  const tk = readToken();
  if (tk !== '') q.set('token', tk);
  return '/files/download?' + q.toString();
}

export interface UploadResult {
  ok: boolean;
  name?: string;
  size?: number;
  path?: string;
  error?: string;
}

/** 上传一个文件到指定根（logs 走服务端扩展名白名单与魔数嗅探）。 */
export async function uploadFileToRoot(root: string, file: File): Promise<UploadResult> {
  filesState.error = '';
  filesState.note = '';
  const q = new URLSearchParams({ root, name: file.name });
  const tk = readToken();
  if (tk !== '') q.set('token', tk);
  let res: Response;
  try {
    res = await fetch('/files/upload?' + q.toString(), { method: 'POST', body: file });
  } catch (e) {
    return {
      ok: false,
      error: tr('full.full-studio.filesFeed.uploadFailed') + (e instanceof Error ? e.message : String(e))
    };
  }
  let body: Record<string, unknown> | null = null;
  try {
    body = (await res.json()) as Record<string, unknown>;
  } catch {
    body = null;
  }
  if (!res.ok || body === null || body.ok !== true) {
    const detail = body !== null && typeof body.error === 'string' ? body.error : 'HTTP ' + res.status;
    return { ok: false, error: tr('full.full-studio.filesFeed.uploadFailed') + detail };
  }
  return {
    ok: true,
    name: asStr(body.name, file.name),
    size: asNum(body.size, file.size),
    path: asStr(body.path)
  };
}

/** 吃掉一条 `files.*` 帧；是本模块的帧返回 true。 */
export function ingestFilesFrame(frame: { type: string } & Record<string, unknown>): boolean {
  switch (frame.type) {
    case 'files.list':
      filesState.roots = normalizeRoots(frame.roots);
      filesState.received = true;
      filesState.loading = false;
      filesState.busy = false;
      filesState.error = '';
      return true;
    case 'files.deleted': {
      const removed = Array.isArray(frame.removed) ? frame.removed.length : 0;
      const failed = Array.isArray(frame.failed) ? frame.failed : [];
      const freed = asNum(frame.freed);
      filesState.busy = false;
      filesState.note =
        freed > 0
          ? tr('full.full-studio.filesFeed.deletedFilesFreed', { p0: removed, p1: formatBytes(freed) })
          : tr('full.full-studio.filesFeed.deletedFiles', { p0: removed });
      if (failed.length > 0) {
        const first = failed[0] as Record<string, unknown> | null;
        const nm = first !== null && typeof first === 'object' ? asStr(first.name) : '';
        const rsn = first !== null && typeof first === 'object' ? asStr(first.reason) : '';
        filesState.error = tr('full.full-studio.filesFeed.deletionsFailed', {
          p0: failed.length,
          p1: nm
            ? tr('full.full-studio.filesFeed.parenOpen') +
              nm +
              (rsn ? tr('full.full-studio.filesFeed.colon') + rsn : '') +
              tr('full.full-studio.filesFeed.parenClose')
            : ''
        });
      }
      filesState.loading = true;
      send(JSON.stringify({ type: 'files.list' }));
      return true;
    }
    case 'files.cleaned': {
      const removed = Math.max(0, Math.trunc(asNum(frame.removed)));
      const freed = asNum(frame.freed);
      const days = Math.max(0, Math.trunc(asNum(frame.days)));
      const failed = Array.isArray(frame.failed) ? frame.failed : [];
      filesState.busy = false;
      filesState.note =
        removed > 0
          ? tr('full.full-studio.filesFeed.cleanedFilesFreed', { p0: removed, p1: formatBytes(freed) }) +
            (days > 0 ? tr('full.full-studio.filesFeed.olderThanDays', { p0: days }) : '')
          : days > 0
            ? tr('full.full-studio.filesFeed.noFilesOlderThanDays', { p0: days })
            : tr('full.full-studio.filesFeed.noFilesToClean');
      if (failed.length > 0)
        filesState.error = tr('full.full-studio.filesFeed.filesFailedToClean', { p0: failed.length });
      filesState.loading = true;
      send(JSON.stringify({ type: 'files.list' }));
      return true;
    }
    case 'files.renamed':
      filesState.busy = false;
      filesState.note = tr('full.full-studio.filesFeed.renamed', { p0: asStr(frame.from), p1: asStr(frame.to) });
      filesState.loading = true;
      send(JSON.stringify({ type: 'files.list' }));
      return true;
    case 'files.error':
      filesState.busy = false;
      filesState.loading = false;
      filesState.error = asStr(frame.message, tr('full.full-studio.filesFeed.fileOperationFailed'));
      return true;
    default:
      return false;
  }
}

/** 字节数 → 人类可读（和后端日志面板一致的 1024 进制）。 */
export function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return '0 B';
  if (n < 1024) return n.toFixed(0) + ' B';
  if (n < 1024 * 1024) return (n / 1024).toFixed(1) + ' KB';
  if (n < 1024 * 1024 * 1024) return (n / 1024 / 1024).toFixed(1) + ' MB';
  return (n / 1024 / 1024 / 1024).toFixed(2) + ' GB';
}
