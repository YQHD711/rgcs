/**
 * 日志文件目录（按固件类型自动分类）的纯逻辑。
 *
 * 2026-12-16 用户要求：不要按「地面站 / RGCS 日志」分来源，日志应该按固件类型
 * （ArduPilot DataFlash / PX4 ULog）识别成两个列表；列表可移除（仅隐藏于 RGCS 列表）
 * 或同时删除磁盘文件。
 *
 * 数据来源：
 *   - app = 本机日志目录（--log-dir，导入/下载/远端下载的副本都在这里；mtime 秒）
 *   - qgc = QGroundControl/Logs（外部日志目录；mtime 毫秒）
 * 每个条目的 kind 由服务端按**文件内容魔数**嗅探（不是扩展名）：
 *   dataflash → ArduPilot；ulog → PX4；tlog/mcap/unknown → 其它（不进两个固件列表，折叠在「其它文件」）。
 *
 * 这个文件不依赖 Svelte / DOM（除 localStorage 可选项），可直接用 node --test 测。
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
export type LogSource = 'app' | 'qgc';
export type Firmware = 'ap' | 'px4' | 'other';

export interface CatalogFileLike {
  name: string;
  size: number;
  /** app 目录是 Unix 秒；qgc 目录是毫秒（buildCatalog 统一成秒） */
  mtime: number;
  kind?: string;
}

export interface CatalogEntry {
  /** 稳定 key：source:name（同一文件名在两个目录也互不冲突） */
  key: string;
  source: LogSource;
  name: string;
  size: number;
  /** 统一成 Unix 秒（qgc 的毫秒 / 1000） */
  mtime: number;
  /** 服务端按魔数嗅探：dataflash / ulog / tlog / mcap / unknown */
  kind: string;
  firmware: Firmware;
  /** 仅从列表移除时持久化的键：source|name|size|mtimeMs（文件变了会重新出现） */
  hiddenKey: string;
}

export function firmwareOfKind(kind: string | undefined): Firmware {
  if (kind === 'dataflash') return 'ap';
  if (kind === 'ulog') return 'px4';
  return 'other';
}

export function firmwareLabel(fw: Firmware): string {
  if (fw === 'ap') return tr('full.full-studio.logCatalog.ardupilotLog');
  if (fw === 'px4') return tr('full.full-studio.logCatalog.px4Log');
  return tr('full.full-studio.logCatalog.other');
}

export function kindLabel(kind: string | undefined): string {
  switch (kind) {
    case 'dataflash':
      return 'ArduPilot DataFlash';
    case 'ulog':
      return 'PX4 ULog';
    case 'tlog':
      return 'MAVLink tlog';
    case 'mcap':
      return 'MCAP';
    default:
      return tr('full.full-studio.logCatalog.unrecognized');
  }
}

export function hiddenKeyOf(source: LogSource, name: string, size: number, mtimeSec: number): string {
  return source + '|' + name + '|' + size + '|' + Math.round(mtimeSec * 1000);
}

/** 合并两个目录的扫描结果：kind 决定固件分类（不看扩展名/来源）；mtime 统一成秒。 */
export function buildCatalog(
  appFiles: readonly CatalogFileLike[],
  qgcEntries: readonly CatalogFileLike[]
): CatalogEntry[] {
  const out: CatalogEntry[] = [];
  for (const f of appFiles) {
    const kind = f.kind !== undefined && f.kind !== '' ? f.kind : 'unknown';
    out.push({
      key: 'app:' + f.name,
      source: 'app',
      name: f.name,
      size: f.size,
      mtime: f.mtime,
      kind,
      firmware: firmwareOfKind(kind),
      hiddenKey: hiddenKeyOf('app', f.name, f.size, f.mtime)
    });
  }
  for (const f of qgcEntries) {
    const kind = f.kind !== undefined && f.kind !== '' ? f.kind : 'unknown';
    // QGC 的 mtime 是毫秒 → 统一成秒（显示/分组/排序与 app 目录同一把尺子）
    const mtime = f.mtime / 1000;
    out.push({
      key: 'qgc:' + f.name,
      source: 'qgc',
      name: f.name,
      size: f.size,
      mtime,
      kind,
      firmware: firmwareOfKind(kind),
      hiddenKey: hiddenKeyOf('qgc', f.name, f.size, mtime)
    });
  }
  return out;
}

/** 过滤掉「仅从列表移除」的条目。hidden 是 hiddenKey 集合。 */
export function visibleEntries(entries: readonly CatalogEntry[], hidden: ReadonlySet<string>): CatalogEntry[] {
  return entries.filter((e) => !hidden.has(e.hiddenKey));
}

export function entriesForFirmware<T extends { firmware: Firmware }>(entries: readonly T[], fw: Firmware): T[] {
  return entries.filter((e) => e.firmware === fw);
}

const HIDDEN_STORE = 'rgcs.logHidden.v1';

/** 读本机隐藏列表（localStorage；不可用/坏 JSON → 空）。 */
export function loadHiddenKeys(): string[] {
  try {
    if (typeof localStorage === 'undefined') return [];
    const raw = localStorage.getItem(HIDDEN_STORE);
    if (raw === null) return [];
    const arr: unknown = JSON.parse(raw);
    if (!Array.isArray(arr)) return [];
    return arr.filter((x): x is string => typeof x === 'string' && x !== '');
  } catch {
    return [];
  }
}

export function saveHiddenKeys(keys: Iterable<string>): void {
  try {
    if (typeof localStorage === 'undefined') return;
    const arr = [...new Set(keys)];
    if (arr.length === 0) localStorage.removeItem(HIDDEN_STORE);
    else localStorage.setItem(HIDDEN_STORE, JSON.stringify(arr));
  } catch {
    // 隐私模式/配额满：不阻塞列表操作
  }
}

export type RemoteLogOrder = 'original' | 'newest' | 'oldest' | 'largest';

export function remoteLogList<T extends { id: number; time_utc: number; size: number }>(
  entries: readonly T[],
  order: RemoteLogOrder,
  query: string
): T[] {
  const id = query.trim().replace(/^#/, '');
  const rows = entries.filter((e) => String(e.id).includes(id));
  if (order === 'original') return rows;
  return rows.sort((a, b) => {
    if (order === 'largest') return b.size - a.size || b.id - a.id;
    if (!a.time_utc || !b.time_utc) return b.time_utc - a.time_utc || b.id - a.id;
    return (order === 'newest' ? b.time_utc - a.time_utc : a.time_utc - b.time_utc) || b.id - a.id;
  });
}
