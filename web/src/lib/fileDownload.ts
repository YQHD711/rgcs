/**
 * 统一导出 / 下载（proto/files.md §4）。
 *
 * 原来各面板各写一份 `createObjectURL + a.download`：桌面壳（Tauri WebView）
 * 与部分 Android WebView 会静默拦截 `blob:` 下载，导出的任务 / 参数备份 / 报告
 * 就不知道去哪了。现在统一走这里：
 *
 *   1. 浏览器下载（Chrome / Edge / 移动浏览器照旧弹下载）；
 *   2. **同时**把同一份内容写到服务端 `data/exports/`（POST /files/upload?root=exports）。
 *      写到本地后：即使 WebView 拦了下载，「文件管理」面板也能看到并再次下载；
 *      在局域网另一台设备（iPad）上导出时，文件落在主机 data/exports，不会丢。
 *
 * 服务端写副本是尽力而为（失败不影响浏览器下载）；返回值只给需要显示路径的调用方。
 */

import { translate, type MessageKey, type UiLocale } from './i18n/translate.ts';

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
function readToken(): string {
  try {
    if (typeof localStorage === 'undefined') return '';
    return localStorage.getItem('rgcs.token') ?? '';
  } catch {
    return '';
  }
}

/** 只触发浏览器下载（不落服务端副本）。 */
export function triggerBrowserDownload(filename: string, blob: Blob): void {
  if (typeof document === 'undefined' || typeof URL === 'undefined') return;
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  a.rel = 'noopener';
  a.style.display = 'none';
  // 临时挂到 DOM 再点击：部分浏览器对游离 <a> 的下载接管不可靠
  document.body.appendChild(a);
  a.click();
  a.remove();
  // 延迟撤销：立刻 revoke 可能让浏览器还没开始读 Blob 就失效，下载被取消
  setTimeout(() => URL.revokeObjectURL(url), 1500);
}

export interface ExportSaveResult {
  ok: boolean;
  /** 服务端 data/exports 下的绝对路径（成功时） */
  path?: string;
  error?: string;
}

/** 把导出内容写到服务端 `data/exports/<filename>`（不留浏览器下载）。 */
export async function saveCopyToExports(filename: string, blob: Blob): Promise<ExportSaveResult> {
  if (typeof fetch === 'undefined')
    return { ok: false, error: tr('full.full-studio.fileDownload.fetchIsNotSupportedIn') };
  const q = new URLSearchParams({ root: 'exports', name: filename });
  const tk = readToken();
  if (tk !== '') q.set('token', tk);
  try {
    const res = await fetch('/files/upload?' + q.toString(), { method: 'POST', body: blob });
    let body: Record<string, unknown> | null = null;
    try {
      body = (await res.json()) as Record<string, unknown>;
    } catch {
      body = null;
    }
    if (!res.ok || body === null || body.ok !== true) {
      const detail = body !== null && typeof body.error === 'string' ? body.error : 'HTTP ' + res.status;
      return { ok: false, error: detail };
    }
    return { ok: true, path: typeof body.path === 'string' ? body.path : '' };
  } catch (e) {
    return { ok: false, error: e instanceof Error ? e.message : String(e) };
  }
}

/**
 * 导出入口：浏览器下载 + 落服务端副本（副本失败静默，只在控制台留一条 warn）。
 * 需要向用户显示服务端保存路径时用 `exportBlob`。
 */
export function downloadBlob(filename: string, blob: Blob): void {
  triggerBrowserDownload(filename, blob);
  void saveCopyToExports(filename, blob).then((r) => {
    if (!r.ok)
      console.warn(
        tr('full.full-studio.fileDownload.exportFailedToSaveThe') +
          (r.error ?? tr('full.full-studio.fileDownload.unknownReason'))
      );
  });
}

/** 同 downloadBlob，但返回服务端副本路径（失败返回 null）。 */
export async function exportBlob(filename: string, blob: Blob): Promise<string | null> {
  triggerBrowserDownload(filename, blob);
  const r = await saveCopyToExports(filename, blob);
  return r.ok ? (r.path ?? '') : null;
}

export function downloadTextFile(filename: string, text: string, mime = 'text/plain;charset=utf-8'): void {
  downloadBlob(filename, new Blob([text], { type: mime }));
}
