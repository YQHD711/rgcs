/**
 * 参数备份 / 恢复（docs/PANEL_DSL.md §8 的"参数备份"面板）。
 *
 * 两个要点：
 *   1. **导入必须串行**（PITFALLS A3）：后端参数写入是逐条请求-应答，
 *      一次发几百条会被服务端直接 failed。这里排队：发一条 → 等 ack → 发下一条。
 *   2. **先预览差异再写**：导入前把"新增/改变/相同"算清楚给用户看，
 *      因为恢复会覆盖飞控上的现值，这是不可逆操作。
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
import { allKnownValues, getParamValue, onWriteSettled, shortestF32, submitWrite } from './paramsFeed.ts';

export interface BackupFile {
  format?: 'mp' | 'qgc' | 'json';
  skipped?: number;
  vehicle?: number;
  types?: Record<string, number>;
  version: number;
  saved_at: string;
  params: Record<string, number>;
}

export interface ImportDiff {
  added: number;
  changed: number;
  same: number;
  /** 仅允许写入已有且类型匹配的差异项。 */
  toWrite: { name: string; value: number; before: number; source?: string }[];
  incompatible: string[];
  /** 文件里有、但飞控上不存在的参数 */
  unknown: string[];
}

export const backupState = {
  phase: 'idle' as 'idle' | 'preview' | 'writing' | 'done',
  total: 0,
  done: 0,
  failed: 0,
  current: '',
  errors: [] as { name: string; error: string }[],
  userIdle: true,
  /** 导入开始到结束的墙钟耗时 */
  elapsedMs: 0,
  fileName: '',
  stopped: '',
  /** 当前预览的差异 */
  diff: null as ImportDiff | null
};

/** 导出：只导有值的参数（没值的不该出现在备份里） */
export function buildBackup(): BackupFile {
  const params: Record<string, number> = {};
  for (const kv of allKnownValues()) params[kv.name] = kv.value;
  return { version: 1, saved_at: new Date().toISOString(), params };
}

export function buildBackupText(format: 'mp' | 'qgc' | 'json' = 'json'): string {
  if (format === 'json') return JSON.stringify(buildBackup(), null, 2);
  const rows = allKnownValues();
  const id = getParamValue('SYSID_THISMAV') ?? getParamValue('MAV_SYS_ID') ?? 1;
  const lines = format === 'qgc' ? ['# Vehicle-Id\tComponent-Id\tName\tValue\tType'] : [];
  for (const { name, value, type } of rows) {
    if (!Number.isFinite(value)) throw new Error(name + tr('full.full-studio.paramBackup.hasAnInvalidValue'));
    if (format === 'qgc' && !validValue(value, type))
      throw new Error(name + tr('full.full-studio.paramBackup.lacksAValidMavlinkType'));
    const number = type === 9 ? shortestF32(value) : String(value);
    lines.push(format === 'mp' ? name + ',' + number : [id, 1, name, number, type].join('\t'));
  }
  return lines.join('\r\n') + '\r\n';
}

function validValue(value: number, type: number): boolean {
  if (!Number.isFinite(value) || !Number.isInteger(type) || type < 1 || type > 10) return false;
  if (type >= 9) return type === 10 || Number.isFinite(Math.fround(value));
  const signed = type % 2 === 0;
  const bits = 8 * 2 ** Math.floor((type - 1) / 2);
  const bound = 2 ** (bits - Number(signed));
  return Number.isSafeInteger(value) && value >= (signed ? -bound : 0) && value < bound;
}

export function parseBackup(text: string): BackupFile | null {
  const source = text.trim();
  const params: Record<string, number> = Object.create(null);
  const types: Record<string, number> = Object.create(null);
  const file: BackupFile = { version: 1, saved_at: '', params, skipped: 0, types };
  const add = (name: string, value: number) => {
    if (!/^[A-Za-z0-9_]{1,16}$/.test(name) || name in params || !Number.isFinite(value)) return false;
    params[name] = value;
    return true;
  };
  if (source.startsWith('{')) {
    try {
      const o = JSON.parse(source);
      if (!o.params || typeof o.params !== 'object' || Array.isArray(o.params)) return null;
      for (const [name, value] of Object.entries(o.params)) {
        if (typeof value !== 'number' || !add(name, value)) return null;
      }
      file.format = 'json';
      file.saved_at = String(o.saved_at ?? '');
    } catch {
      return null;
    }
  } else {
    for (const raw of source.split(/\r?\n/)) {
      const line = raw.replace(/[#;].*$/, '').trim();
      if (!line) continue;
      const fields = line.includes(',') ? line.split(',').map((s) => s.trim()) : line.split(/\s+/);
      if (line.includes(',') && fields.length !== 2) return null;
      const format = fields.length === 5 ? 'qgc' : 'mp';
      if (file.format && file.format !== format) return null;
      file.format = format;
      if (fields.length !== 2 && fields.length !== 5) return null;
      const name = fields[format === 'mp' ? 0 : 2]!;
      const token = fields[format === 'mp' ? 1 : 3]!;
      if (!/^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(token)) return null;
      const value = Number(token);
      if (format === 'qgc') {
        const vehicle = Number(fields[0]);
        const component = Number(fields[1]);
        const type = Number(fields[4]);
        if (
          ![vehicle, component].every((id) => Number.isInteger(id) && id > 0 && id <= 255) ||
          (file.vehicle !== undefined && file.vehicle !== vehicle) ||
          !validValue(value, type)
        )
          return null;
        file.vehicle = vehicle;
        if (component !== 1) {
          file.skipped = (file.skipped ?? 0) + 1;
          continue;
        }
        types[name] = type;
      }
      if (!add(name, value)) return null;
    }
  }
  return Object.keys(params).length ? file : null;
}

/** 与当前飞控值比对（不写任何东西） */
export function compareFiles(a: BackupFile, b: BackupFile) {
  const names = new Set([...Object.keys(a.params), ...Object.keys(b.params)]);
  return [...names].sort().flatMap((name) => {
    const before = a.params[name],
      after = b.params[name];
    const fromType = a.types?.[name],
      toType = b.types?.[name];
    const typeChanged = fromType !== undefined && toType !== undefined && fromType !== toType;
    return before === after && !typeChanged ? [] : [{ name, before, after, typeChanged, fromType, toType }];
  });
}

const metricNames: Record<string, string> = {
  RTL_ALT: 'RTL_ALT_M',
  RTL_ALT_FINAL: 'RTL_ALT_FINAL_M',
  RTL_CLIMB_MIN: 'RTL_CLIMB_MIN_M',
  RTL_SPEED: 'RTL_SPEED_MS',
  LAND_SPEED: 'LAND_SPD_MS',
  LAND_SPEED_HIGH: 'LAND_SPD_HIGH_MS',
  LAND_ALT_LOW: 'LAND_ALT_LOW_M',
  LOIT_ACC_MAX: 'LOIT_ACC_MAX_M',
  LOIT_BRK_ACCEL: 'LOIT_BRK_ACC_M',
  LOIT_BRK_JERK: 'LOIT_BRK_JRK_M'
};

export function diffBackup(file: BackupFile): ImportDiff {
  const current = new Map(allKnownValues().map((kv) => [kv.name, kv]));
  const diff: ImportDiff = { added: 0, changed: 0, same: 0, toWrite: [], unknown: [], incompatible: [] };
  for (const [source, raw] of Object.entries(file.params)) {
    const old = Object.keys(metricNames).find((k) => metricNames[k] === source);
    const alias = old ?? metricNames[source];
    const mapped = !current.has(source) && alias && current.has(alias) && !Object.hasOwn(file.params, alias);
    const name = mapped ? alias : source;
    const converted = old ? raw * 100 : raw / 100;
    const value = mapped ? Number(converted.toPrecision(12)) : raw;
    const cur = current.get(name);
    if (cur === undefined) {
      diff.unknown.push(name);
      continue;
    }
    if (!validValue(value, cur.type) || (!mapped && file.types?.[name] && cur.type && file.types[name] !== cur.type)) {
      diff.incompatible.push(name);
      continue;
    }
    if (cur.type === 9 ? Math.fround(cur.value) === Math.fround(value) : cur.value === value) {
      diff.same++;
    } else {
      diff.changed++;
      diff.toWrite.push({ name, value, before: cur.value, ...(mapped ? { source } : {}) });
    }
  }
  return diff;
}

// ---------------------------------------------------------------------------
// 串行写入
// ---------------------------------------------------------------------------

let queue: ImportDiff['toWrite'] = [];
let current: ImportDiff['toWrite'][number] | undefined;

export function stopImport(reason: string): void {
  if (backupState.phase !== 'writing') return;
  queue = [];
  backupState.stopped = reason;
  finish();
}
let startedAt = 0;
let unsubscribe: (() => void) | null = null;

/** 发队列里的下一条；队列空就收尾 */
function pump(): void {
  if (backupState.phase !== 'writing' || current) return;
  if (queue.length === 0 || backupState.done + backupState.failed >= backupState.total) {
    finish();
    return;
  }
  const next = queue.shift();
  if (next === undefined) {
    finish();
    return;
  }
  if (getParamValue(next.name) !== next.before) {
    stopImport(next.name + tr('full.full-studio.paramBackup.hasChangedPreviewAgain'));
    return;
  }
  current = next;
  backupState.current = next.name;
  const ok = submitWrite(next.name, next.value);
  if (!ok) {
    stopImport(next.name + tr('full.full-studio.paramBackup.wasNotSentCheckThe'));
  }
}

function finish(): void {
  if (backupState.phase !== 'writing') return;
  current = undefined;
  backupState.phase = 'done';
  backupState.current = '';
  backupState.elapsedMs = Math.round(performance.now() - startedAt);
  if (unsubscribe !== null) {
    unsubscribe();
    unsubscribe = null;
  }
}

/** 开始写入：先预览过的文件才会走到这里 */
export function startImport(diff: ImportDiff, fileName: string): void {
  if (backupState.phase === 'writing') return;
  backupState.stopped = '';
  backupState.diff = diff;
  backupState.fileName = fileName;
  backupState.total = diff.toWrite.length;
  backupState.done = 0;
  backupState.failed = 0;
  backupState.errors = [];
  backupState.current = '';
  backupState.phase = 'writing';
  backupState.elapsedMs = 0;
  queue = diff.toWrite.slice();
  startedAt = performance.now();

  if (unsubscribe !== null) unsubscribe();
  // 每落定一条就推下一条 —— 这就是"串行"的全部机制
  unsubscribe = onWriteSettled((name, ok, error) => {
    if (!current || name !== current.name) return;
    const actual = getParamValue(name);
    if (!ok || actual === null || Math.fround(actual) !== Math.fround(current.value)) {
      backupState.failed++;
      backupState.errors.push({ name, error: error || tr('full.full-studio.paramBackup.readBackValueDiffersFrom') });
      stopImport(name + tr('full.full-studio.paramBackup.failedReadBackVerificationRemaining'));
      return;
    }
    backupState.done++;
    current = undefined;
    setTimeout(pump, 0);
  });

  if (queue.length === 0) {
    finish();
    return;
  }
  pump();
}

export function resetBackup(): void {
  if (backupState.phase === 'writing') return;
  backupState.phase = 'idle';
  backupState.diff = null;
  backupState.errors = [];
  backupState.total = 0;
  backupState.done = 0;
  backupState.failed = 0;
  backupState.current = '';
  queue = [];
  if (unsubscribe !== null) {
    unsubscribe();
    unsubscribe = null;
  }
}
