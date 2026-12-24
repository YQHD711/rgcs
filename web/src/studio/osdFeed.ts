/**
 * OSD 屏幕通道（osd.* 控制帧）—— 离线编辑/导入导出逻辑 + 在线读写的客户端状态。
 *
 * 后端实现见 `crates/server/src/osd.rs`（数据模型、校验、MAVLink 状态机）。
 * 这里镜像同一套离线格式规则，保证没有服务端/链路时也能编辑、保存 JSON、导入导出 .param。
 *
 * 接线（由 lead 在 App.svelte 完成）：
 *   1. `onControl` 里调用 `ingestOsdFrame(frame)`（未知控制帧由 decode.ts 原样透传）；
 *   2. 可选：`setOsdTransport(text => link.sendControl(text))`；不设时回退到 commandFeed 的
 *      `sendRawFrame`（App 已经给 commandFeed 注入 transport）。
 *   3. 可选：链路状态变化时 `setOsdAvailable(state === 'connected' && datasource !== 'replay')`。
 *      （不接也能工作：面板会低频 `osd.get` 轮询可用性。）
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
import { sendRawFrame } from './commandFeed';

export type OsdVehicle = 'Plane' | 'Copter' | 'Rover';
export const OSD_VEHICLES: readonly OsdVehicle[] = ['Plane', 'Copter', 'Rover'];
export const OSD_SCREENS: readonly [5, 6] = [5, 6];
export const OSD_SLOTS_PER_SCREEN = 9;

export interface OsdSlot {
  name: string;
  min: string;
  max: string;
  increment: string;
  config_type: number;
  enabled: boolean;
  source: string;
  /** 飞控中的当前值（仅在线读取/写入后有） */
  current?: number;
  /** EN 未读到：该槽位不进入基线，禁止写 */
  en_unknown?: boolean;
}

export type OsdSlotMap = Record<string, OsdSlot>;
/** 元数据条目：[name, low|null, high|null, inc|null] */
export type OsdParamMeta = [string, string | null, string | null, string | null];

export interface OsdIssue {
  key: string;
  field: string;
  message: string;
}

export interface OsdLogLine {
  t: number;
  kind: 'info' | 'success' | 'warning';
  text: string;
}

export interface OsdDiff {
  key: string;
  screen: number;
  index: number;
  kind: 'disable' | 'assign' | 'rename' | 'type' | 'range';
  before: string;
  after: string;
}

export interface OsdValidationResult {
  ok: boolean;
  errors: OsdIssue[];
  warnings: string[];
}

// ---------------------------------------------------------------------------
// 槽位键 / 标签
// ---------------------------------------------------------------------------

export function slotKey(screen: number, index: number): string {
  return screen + ':' + index;
}

export function allSlotKeys(): string[] {
  const out: string[] = [];
  for (const screen of OSD_SCREENS) for (let i = 1; i <= OSD_SLOTS_PER_SCREEN; i++) out.push(slotKey(screen, i));
  return out;
}

export function screenSlotKeys(screen: number): string[] {
  const out: string[] = [];
  for (let i = 1; i <= OSD_SLOTS_PER_SCREEN; i++) out.push(slotKey(screen, i));
  return out;
}

export function isOsdVehicle(v: unknown): v is OsdVehicle {
  return v === 'Plane' || v === 'Copter' || v === 'Rover';
}

export function configTypeLabel(t: number, locale: UiLocale = runtimeLocale()): string {
  switch (t) {
    case 0:
      return translate(locale, 'full.full-studio.osdFeed.plainValue');
    case 1:
      return translate(locale, 'full.full-studio.osdFeed.serialProtocol');
    case 2:
      return translate(locale, 'full.full-studio.osdFeed.servoFunction');
    case 3:
      return translate(locale, 'full.full-studio.osdFeed.auxiliaryFunction');
    case 4:
      return translate(locale, 'full.full-studio.osdFeed.flightMode');
    case 5:
      return translate(locale, 'full.full-studio.osdFeed.failsafeAction');
    case 6:
      return translate(locale, 'full.full-studio.osdFeed.failsafeAction1');
    case 7:
      return translate(locale, 'full.full-studio.osdFeed.failsafeAction2');
    default:
      return translate(locale, 'full.full-studio.osdFeed.unknownType');
  }
}

export function sourceLabel(source: string, locale: UiLocale = runtimeLocale()): string {
  switch (source) {
    case 'Offline':
      return translate(locale, 'full.full-studio.osdFeed.offline');
    case 'Edited':
      return translate(locale, 'full.full-studio.osdFeed.edited');
    case 'Cleared':
      return translate(locale, 'full.full-studio.osdFeed.cleared');
    case 'JSON file':
      return translate(locale, 'full.full-studio.osdFeed.jsonFile');
    case 'FC read':
      return translate(locale, 'full.full-studio.osdFeed.readFromFc');
    case 'FC read (unassigned)':
      return translate(locale, 'full.full-studio.osdFeed.unassignedOnFc');
    case 'FC read (EN unknown)':
      return translate(locale, 'full.full-studio.osdFeed.enNotRead');
    default:
      return source || translate(locale, 'full.full-studio.osdFeed.offline');
  }
}

// ---------------------------------------------------------------------------
// 离线模型 / 校验（与 Rust 侧同一套规则）
// ---------------------------------------------------------------------------

export function emptySlot(source = 'Offline'): OsdSlot {
  return { name: '', min: '', max: '', increment: '', config_type: 0, enabled: false, source };
}

export function newOsdSlots(source = 'Offline'): OsdSlotMap {
  const out: OsdSlotMap = {};
  for (const key of allSlotKeys()) out[key] = emptySlot(source);
  return out;
}

export function cloneSlot(s: OsdSlot): OsdSlot {
  const out: OsdSlot = {
    name: s.name,
    min: s.min,
    max: s.max,
    increment: s.increment,
    config_type: s.config_type,
    enabled: s.enabled,
    source: s.source
  };
  if (s.current !== undefined) out.current = s.current;
  if (s.en_unknown) out.en_unknown = true;
  return out;
}

export function cloneSlots(slots: OsdSlotMap): OsdSlotMap {
  const out: OsdSlotMap = {};
  for (const key of allSlotKeys()) out[key] = cloneSlot(slots[key] ?? emptySlot());
  return out;
}

const DECIMAL_RE = /^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/;

function parseNum(s: string): number | null {
  const t = (s ?? '').trim();
  if (t === '' || !DECIMAL_RE.test(t)) return null;
  const n = Number(t);
  return Number.isFinite(n) ? n : null;
}

/** JS Number() 宽容语义（空串=0），只用于 f32 近似比较。 */
function jsNumber(s: string): number | null {
  const t = (s ?? '').trim();
  if (t === '') return 0;
  if (!DECIMAL_RE.test(t)) return null;
  const n = Number(t);
  return Number.isFinite(n) ? n : null;
}

export function sameNumber(a: string, b: string): boolean {
  const x = jsNumber(a);
  const y = jsNumber(b);
  if (x === null || y === null) return false;
  const fx = Math.fround(x);
  const fy = Math.fround(y);
  if (!Number.isFinite(fx) || !Number.isFinite(fy)) return false;
  if (fx === fy) return true;
  return Math.abs(fx - fy) <= Math.max(Math.abs(fx), Math.abs(fy)) * Math.pow(2, -23);
}

export function slotChanged(desired: OsdSlot, original: OsdSlot): boolean {
  if (desired.enabled !== original.enabled) return true;
  if (!desired.enabled) return false;
  if (desired.name.trim().toUpperCase() !== original.name.trim().toUpperCase()) return true;
  if (Number(desired.config_type || 0) !== Number(original.config_type || 0)) return true;
  return (
    !sameNumber(desired.min, original.min) ||
    !sameNumber(desired.max, original.max) ||
    !sameNumber(desired.increment, original.increment)
  );
}

export function validateSlots(slots: OsdSlotMap, locale: UiLocale = runtimeLocale()): OsdIssue[] {
  const out: OsdIssue[] = [];
  const push = (key: string, field: string, message: string): void => {
    out.push({ key, field, message });
  };
  for (const key of allSlotKeys()) {
    const s = slots[key];
    if (!s || !s.enabled) continue;
    if (s.name.trim() === '')
      push(key, 'name', translate(locale, 'full.full-studio.osdFeed.enabledButNoParameterName'));
    const lo = parseNum(s.min);
    const hi = parseNum(s.max);
    const inc = parseNum(s.increment);
    if (lo === null) push(key, 'min', translate(locale, 'full.full-studio.osdFeed.minimumMustBeANon'));
    if (hi === null) push(key, 'max', translate(locale, 'full.full-studio.osdFeed.maximumMustBeANon'));
    if (inc === null) push(key, 'increment', translate(locale, 'full.full-studio.osdFeed.incrementMustBeANon'));
    if (lo !== null && hi !== null && lo > hi)
      push(key, 'min', translate(locale, 'full.full-studio.osdFeed.minimumCannotBeGreaterThan'));
    if (inc !== null && inc <= 0)
      push(key, 'increment', translate(locale, 'full.full-studio.osdFeed.enabledSlotsMustHaveAn'));
    if (s.config_type > 7) push(key, 'config_type', translate(locale, 'full.full-studio.osdFeed.slotTypeMustBe0'));
  }
  return out;
}

export function metaToMap(entries: readonly OsdParamMeta[] | undefined): Map<string, OsdParamMeta> {
  const m = new Map<string, OsdParamMeta>();
  if (entries) for (const e of entries) if (Array.isArray(e) && typeof e[0] === 'string') m.set(e[0], e);
  return m;
}

/** 只填空的 min/max/increment；返回填充字段数。会原地修改 slots。 */
export function fillMissingRanges(slots: OsdSlotMap, meta: ReadonlyMap<string, OsdParamMeta>): number {
  let count = 0;
  for (const key of allSlotKeys()) {
    const s = slots[key];
    if (!s || !s.name) continue;
    const m = meta.get(s.name);
    if (!m) continue;
    const fields: Array<['min' | 'max' | 'increment', number]> = [
      ['min', 1],
      ['max', 2],
      ['increment', 3]
    ];
    for (const [field, idx] of fields) {
      const v = m[idx];
      if (s[field] === '' && v !== null && v !== undefined && v !== '') {
        s[field] = v;
        count++;
      }
    }
  }
  return count;
}

// ---------------------------------------------------------------------------
// JSON 项目 / .param
// ---------------------------------------------------------------------------

function valueText(v: unknown): string {
  if (v === null || v === undefined) return '';
  if (typeof v === 'string') return v;
  if (typeof v === 'number' || typeof v === 'boolean') return String(v);
  return '';
}

function truthy(v: unknown): boolean {
  if (v === null || v === undefined || v === false || v === 0 || v === '') return false;
  return true;
}

/** 一个 JSON 槽位对象 → OsdSlot（与上游 loadJson 语义一致）。 */
export function slotFromRaw(raw: Record<string, unknown>, defaultSource = 'JSON file'): OsdSlot {
  const name = valueText(raw.name).toUpperCase();
  const enabled = raw.enabled === undefined ? name !== '' : truthy(raw.enabled);
  const ctRaw = Number(raw.config_type);
  const config_type = Number.isFinite(ctRaw) ? Math.min(255, Math.max(0, Math.trunc(ctRaw))) : 0;
  const source = typeof raw.source === 'string' && raw.source !== '' ? raw.source : defaultSource;
  return {
    name,
    min: valueText(raw.min),
    max: valueText(raw.max),
    increment: valueText(raw.increment),
    config_type,
    enabled,
    source
  };
}

export interface ParsedProject {
  vehicle: OsdVehicle;
  slots: OsdSlotMap;
  warnings: string[];
}

export function parseProject(
  text: string,
  fallbackVehicle: OsdVehicle,
  locale: UiLocale = runtimeLocale()
): { ok: true; project: ParsedProject } | { ok: false; error: string } {
  let data: unknown;
  try {
    data = JSON.parse(text);
  } catch (e) {
    return {
      ok: false,
      error:
        translate(locale, 'full.full-studio.osdFeed.jsonParseFailed') + (e instanceof Error ? e.message : String(e))
    };
  }
  if (data === null || typeof data !== 'object' || Array.isArray(data))
    return { ok: false, error: translate(locale, 'full.full-studio.osdFeed.jsonTopLevelMustBe') };
  const obj = data as Record<string, unknown>;
  const rawSlots = obj.slots;
  if (rawSlots === null || typeof rawSlots !== 'object' || Array.isArray(rawSlots)) {
    return { ok: false, error: 'Missing slots object' };
  }
  const slots = newOsdSlots();
  const src = rawSlots as Record<string, unknown>;
  for (const key of allSlotKeys()) {
    const raw = src[key];
    if (raw !== null && typeof raw === 'object' && !Array.isArray(raw)) {
      slots[key] = slotFromRaw(raw as Record<string, unknown>, 'JSON file');
    }
  }
  const vehicle: OsdVehicle = isOsdVehicle(obj.vehicle) ? obj.vehicle : fallbackVehicle;
  return { ok: true, project: { vehicle, slots, warnings: [] } };
}

export function serializeProject(slots: OsdSlotMap, vehicle: OsdVehicle): string {
  const outSlots: Record<string, unknown> = {};
  for (const key of allSlotKeys()) {
    const s = slots[key] ?? emptySlot();
    outSlots[key] = {
      name: s.name,
      min: s.min,
      max: s.max,
      increment: s.increment,
      config_type: s.config_type || 0,
      enabled: s.enabled === true,
      source: s.source
    };
  }
  return JSON.stringify({ format: 1, vehicle, slots: outSlots }, null, 2) + '\n';
}

export function importParamText(
  slots: OsdSlotMap,
  text: string,
  locale: UiLocale = runtimeLocale()
): { slots: OsdSlotMap; count: number; warnings: string[] } {
  const next = cloneSlots(slots);
  const warnings: string[] = [];
  let count = 0;
  const re = /^OSD([56])_PARAM([1-9])_(MIN|MAX|INCR|EN)$/;
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (line === '' || line.startsWith('#')) continue;
    const parts = line.split(/[\s,=]+/).filter((p) => p !== '');
    if (parts.length < 2) continue;
    const m = re.exec(parts[0]);
    if (!m) continue;
    const key = m[1] + ':' + m[2];
    const s = next[key];
    if (!s) continue;
    const value = parts[1];
    if (m[3] === 'EN') {
      const n = parseNum(value);
      if (n === null) {
        warnings.push(
          key +
            ': ' +
            parts[0] +
            translate(locale, 'full.full-studio.osdFeed.value') +
            value +
            translate(locale, 'full.full-studio.osdFeed.isNotANumberIgnored')
        );
        continue;
      }
      s.enabled = n !== 0;
      count++;
    } else {
      const field = m[3] === 'MIN' ? 'min' : m[3] === 'MAX' ? 'max' : 'increment';
      s[field] = value;
      count++;
    }
  }
  return { slots: next, count, warnings };
}

export function exportParamText(
  slots: OsdSlotMap,
  locale: UiLocale = runtimeLocale()
): { ok: true; text: string } | { ok: false; error: string } {
  const lines: string[] = [
    '# RGCS OSD screen: numeric slot settings ONLY',
    '# WARNING: This file does not set OSD slot parameter names (KEY/IDX/GRP).',
    '# Verify all assignments on the FC before using these settings.'
  ];
  for (const screen of OSD_SCREENS) {
    for (let index = 1; index <= OSD_SLOTS_PER_SCREEN; index++) {
      const key = slotKey(screen, index);
      const s = slots[key] ?? emptySlot();
      const prefix = 'OSD' + screen + '_PARAM' + index + '_';
      lines.push(prefix + 'EN,' + (s.enabled ? 1 : 0));
      const fields: Array<['min' | 'max' | 'increment', string]> = [
        ['min', 'MIN'],
        ['max', 'MAX'],
        ['increment', 'INCR']
      ];
      for (const [field, suffix] of fields) {
        const value = (s[field] ?? '').trim();
        if (value === '') continue;
        if (parseNum(value) === null) {
          return {
            ok: false,
            error:
              'OSD' +
              screen +
              translate(locale, 'full.full-studio.osdFeed.slot') +
              index +
              ': ' +
              suffix +
              translate(locale, 'full.full-studio.osdFeed.isNotAValidNumber') +
              value +
              translate(locale, 'full.full-studio.osdFeed.exportCancelled')
          };
        }
        lines.push(prefix + suffix + ',' + value);
      }
    }
  }
  return { ok: true, text: lines.join('\n') + '\n' };
}

/** 对比编辑器与上次飞控基线，产出写入确认对话框用的差异列表（服务端会再独立计算一次）。 */
export function diffSlots(
  desired: OsdSlotMap,
  baseline: OsdSlotMap | null,
  locale: UiLocale = runtimeLocale()
): OsdDiff[] {
  const out: OsdDiff[] = [];
  if (!baseline) return out;
  for (const key of allSlotKeys()) {
    const b = baseline[key];
    const d = desired[key];
    if (!b || !d || !slotChanged(d, b)) continue;
    const [scr, idx] = key.split(':');
    const screen = Number(scr);
    const index = Number(idx);
    const rangeText = (s: OsdSlot): string =>
      s.min + '..' + s.max + translate(locale, 'full.full-studio.osdFeed.step') + s.increment;
    const baseDesc = b.name
      ? b.enabled
        ? b.name +
          translate(locale, 'full.full-studio.osdFeed.msg') +
          rangeText(b) +
          translate(locale, 'full.full-studio.osdFeed.msg2')
        : translate(locale, 'full.full-studio.osdFeed.disabled') +
          b.name +
          translate(locale, 'full.full-studio.osdFeed.msg2')
      : translate(locale, 'full.full-studio.osdFeed.unassigned');
    if (!d.enabled) {
      out.push({
        key,
        screen,
        index,
        kind: 'disable',
        before: baseDesc,
        after: translate(locale, 'full.full-studio.osdFeed.disableWritesEn0Only')
      });
    } else if (!b.enabled) {
      out.push({
        key,
        screen,
        index,
        kind: 'assign',
        before: baseDesc,
        after:
          d.name +
          translate(locale, 'full.full-studio.osdFeed.msg') +
          rangeText(d) +
          translate(locale, 'full.full-studio.osdFeed.msg2')
      });
    } else if (d.name.trim().toUpperCase() !== b.name.trim().toUpperCase()) {
      out.push({ key, screen, index, kind: 'rename', before: b.name, after: d.name });
    } else if (Number(d.config_type || 0) !== Number(b.config_type || 0)) {
      out.push({
        key,
        screen,
        index,
        kind: 'type',
        before: configTypeLabel(Number(b.config_type || 0)),
        after: configTypeLabel(Number(d.config_type || 0))
      });
    } else {
      out.push({ key, screen, index, kind: 'range', before: rangeText(b), after: rangeText(d) });
    }
  }
  return out;
}

export function formatCurrent(v: number | undefined): string {
  if (v === undefined || !Number.isFinite(v)) return '—';
  return String(Number(v.toPrecision(7)));
}

// ---------------------------------------------------------------------------
// 在线状态（osd.* 帧）
// ---------------------------------------------------------------------------

export interface OsdFeedSnapshot {
  available: boolean;
  busy: boolean;
  op: '' | 'read' | 'write' | 'set';
  stage: string;
  done: number;
  total: number;
  reqId: string;
  error: string;
  warnings: string[];
  readId: string | null;
  baselineReady: boolean;
  baselineSlots: OsdSlotMap | null;
  baselineSeq: number;
  vehicle: OsdVehicle | null;
  /** 自上次 read/write.result 后的槽位快照 */
  slots: OsdSlotMap | null;
  resultSeq: number;
  /** osd.get 返回的状态快照（用于面板首次挂载） */
  stateSlots: OsdSlotMap | null;
  stateSeq: number;
  fcParamCount: number;
  meta: Partial<Record<OsdVehicle, OsdParamMeta[]>>;
  metaSeq: number;
  metaPending: '' | OsdVehicle;
  validation: OsdValidationResult | null;
  validationSeq: number;
  log: OsdLogLine[];
}

export const osdFeed: OsdFeedSnapshot = {
  available: false,
  busy: false,
  op: '',
  stage: '',
  done: 0,
  total: 0,
  reqId: '',
  error: '',
  warnings: [],
  readId: null,
  baselineReady: false,
  baselineSlots: null,
  baselineSeq: 0,
  vehicle: null,
  slots: null,
  resultSeq: 0,
  stateSlots: null,
  stateSeq: 0,
  fcParamCount: 0,
  meta: {},
  metaSeq: 0,
  metaPending: '',
  validation: null,
  validationSeq: 0,
  log: []
};

let transport: ((text: string) => boolean) | null = null;

export function setOsdTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

function sendFrame(obj: Record<string, unknown>): boolean {
  try {
    if (transport !== null) return transport(JSON.stringify(obj));
    return sendRawFrame(obj);
  } catch {
    return false;
  }
}

function addLog(kind: OsdLogLine['kind'], text: string): void {
  osdFeed.log = [...osdFeed.log.slice(-199), { t: Date.now(), kind, text }];
}

export function clearOsdLog(): void {
  osdFeed.log = [];
}

/** 面板层（导入/导出/自动填充等）追加活动日志。 */
export function addOsdLog(kind: OsdLogLine['kind'], text: string): void {
  addLog(kind, text);
}

function setBaseline(slots: OsdSlotMap | null, readId: string | null, ready: boolean): void {
  osdFeed.baselineSlots = slots;
  osdFeed.readId = readId;
  osdFeed.baselineReady = ready;
  osdFeed.baselineSeq++;
}

function baselineFrom(slots: OsdSlotMap | null, keys: string[], ready: boolean): OsdSlotMap | null {
  if (!ready || !slots) return null;
  const out: OsdSlotMap = {};
  for (const key of allSlotKeys()) {
    if (keys.includes(key) && slots[key]) out[key] = cloneSlot(slots[key]);
  }
  return out;
}

/** 可选的链路状态接线；不接时面板靠 osd.get 轮询得知 available。 */
export function setOsdAvailable(v: boolean): void {
  if (osdFeed.available === v) return;
  osdFeed.available = v;
  if (!v) {
    if (osdFeed.busy) {
      osdFeed.busy = false;
      osdFeed.op = '';
      osdFeed.stage = '';
      addLog('warning', tr('full.full-studio.osdFeed.linkDisconnectedOsdOperationAborted'));
    }
    setBaseline(null, null, false);
  }
}

export function requestOsdGet(): boolean {
  return sendFrame({ type: 'osd.get' });
}

export function requestOsdMeta(vehicle: OsdVehicle, locale: UiLocale = runtimeLocale()): boolean {
  if (osdFeed.meta[vehicle]) return true;
  if (osdFeed.metaPending === vehicle) return true;
  osdFeed.metaPending = vehicle;
  const ok = sendFrame({ type: 'osd.meta', vehicle });
  if (!ok) {
    osdFeed.metaPending = '';
    addLog(
      'warning',
      translate(locale, 'full.full-studio.osdFeed.cannotRequest') +
        vehicle +
        translate(locale, 'full.full-studio.osdFeed.parameterMetadataConnectionUnavailableParameter')
    );
  }
  return ok;
}

export function requestOsdRead(reqId: string, locale: UiLocale = runtimeLocale()): boolean {
  if (osdFeed.busy) return false;
  osdFeed.error = '';
  osdFeed.warnings = [];
  if (!sendFrame({ type: 'osd.read', req_id: reqId })) {
    osdFeed.error = translate(locale, 'full.full-studio.osdFeed.connectionUnavailableOsdReadRequest');
    return false;
  }
  osdFeed.busy = true;
  osdFeed.op = 'read';
  osdFeed.stage = 'queued';
  osdFeed.done = 0;
  osdFeed.total = 0;
  osdFeed.reqId = reqId;
  addLog('info', translate(locale, 'full.full-studio.osdFeed.requesting18OsdSlotsFrom'));
  return true;
}

export function requestOsdWrite(
  reqId: string,
  readId: string,
  slots: OsdSlotMap,
  locale: UiLocale = runtimeLocale()
): boolean {
  if (osdFeed.busy) return false;
  osdFeed.error = '';
  osdFeed.warnings = [];
  const wire: Record<string, unknown> = {};
  for (const key of allSlotKeys()) {
    const s = slots[key] ?? emptySlot();
    wire[key] = {
      name: s.name,
      min: s.min,
      max: s.max,
      increment: s.increment,
      config_type: s.config_type || 0,
      enabled: s.enabled === true,
      source: s.source
    };
  }
  if (!sendFrame({ type: 'osd.write', req_id: reqId, read_id: readId, confirm: true, slots: wire })) {
    osdFeed.error = translate(locale, 'full.full-studio.osdFeed.connectionUnavailableOsdWriteRequest');
    return false;
  }
  osdFeed.busy = true;
  osdFeed.op = 'write';
  osdFeed.stage = 'queued';
  osdFeed.done = 0;
  osdFeed.total = 0;
  osdFeed.reqId = reqId;
  addLog('info', translate(locale, 'full.full-studio.osdFeed.writeConfirmedByTheUser'));
  return true;
}

/** 离线校验（osd.set）：不写飞控、不改链路状态，只让服务端规范化并校验当前工程。 */
export function requestOsdSet(vehicle: OsdVehicle, slots: OsdSlotMap, locale: UiLocale = runtimeLocale()): boolean {
  const project: Record<string, unknown> = { format: 1, vehicle, slots: {} };
  const out: Record<string, unknown> = {};
  for (const key of allSlotKeys()) {
    const s = slots[key] ?? emptySlot();
    out[key] = {
      name: s.name,
      min: s.min,
      max: s.max,
      increment: s.increment,
      config_type: s.config_type || 0,
      enabled: s.enabled === true,
      source: s.source
    };
  }
  project.slots = out;
  if (!sendFrame({ type: 'osd.set', project })) {
    addLog('warning', translate(locale, 'full.full-studio.osdFeed.connectionUnavailableCannotRequestServer'));
    return false;
  }
  osdFeed.op = 'set';
  return true;
}

function asRecord(v: unknown): Record<string, unknown> | null {
  return v !== null && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
}

function parseStateSlots(raw: unknown): OsdSlotMap | null {
  const obj = asRecord(raw);
  if (!obj) return null;
  const out: OsdSlotMap = {};
  for (const key of allSlotKeys()) {
    const r = asRecord(obj[key]);
    if (!r) {
      out[key] = emptySlot();
      continue;
    }
    const s = slotFromRaw(r, 'Offline');
    if (typeof r.current === 'number' && Number.isFinite(r.current)) s.current = r.current;
    if (r.en_unknown === true) s.en_unknown = true;
    out[key] = s;
  }
  return out;
}

function parseKeys(raw: unknown): string[] {
  return Array.isArray(raw) ? raw.filter((k): k is string => typeof k === 'string' && allSlotKeys().includes(k)) : [];
}

function progressText(stage: string, op: string, done: number, total: number): string {
  if (stage === 'params') return tr('full.full-studio.osdFeed.readingTheFlightControllerParameter');
  if (stage === 'slots') return tr('full.full-studio.osdFeed.readingOsdSlots') + done + '/' + total;
  if (stage === 'writing') return tr('full.full-studio.osdFeed.writingAndReadingBackOsd') + done + '/' + total;
  if (stage === 'queued')
    return op === 'write'
      ? tr('full.full-studio.osdFeed.writeRequestQueued')
      : tr('full.full-studio.osdFeed.readRequestQueued');
  return tr('full.full-studio.osdFeed.osdOperationInProgress');
}

/** 消费一帧 osd.* 控制帧；返回 true 表示已处理。 */
export function ingestOsdFrame(
  frame: { type: string } & Record<string, unknown>,
  locale: UiLocale = runtimeLocale()
): boolean {
  switch (frame.type) {
    case 'osd.state': {
      const available = frame.available === true;
      osdFeed.available = available;
      if (!available) {
        setBaseline(null, null, false);
        return true;
      }
      const slots = parseStateSlots(frame.slots);
      const ready = frame.baseline_ready === true;
      const readId = typeof frame.read_id === 'string' ? frame.read_id : null;
      const keys = parseKeys(frame.baseline_keys);
      if (slots) {
        osdFeed.stateSlots = slots;
        osdFeed.stateSeq++;
        osdFeed.baselineSlots = baselineFrom(slots, keys, ready && readId !== null);
        osdFeed.readId = ready ? readId : null;
        osdFeed.baselineReady = ready && readId !== null;
        osdFeed.baselineSeq++;
      }
      if (isOsdVehicle(frame.vehicle)) osdFeed.vehicle = frame.vehicle;
      if (typeof frame.fc_param_count === 'number') osdFeed.fcParamCount = frame.fc_param_count;
      return true;
    }
    case 'osd.meta': {
      const vehicle = isOsdVehicle(frame.vehicle) ? frame.vehicle : null;
      if (!vehicle || !Array.isArray(frame.params)) return true;
      const entries = frame.params.filter((e): e is OsdParamMeta => Array.isArray(e) && typeof e[0] === 'string');
      osdFeed.meta = { ...osdFeed.meta, [vehicle]: entries };
      if (osdFeed.metaPending === vehicle) osdFeed.metaPending = '';
      osdFeed.metaSeq++;
      return true;
    }
    case 'osd.queued': {
      if (typeof frame.op === 'string') osdFeed.op = frame.op === 'write' ? 'write' : 'read';
      osdFeed.busy = true;
      osdFeed.stage = 'queued';
      if (typeof frame.req_id === 'string') osdFeed.reqId = frame.req_id;
      return true;
    }
    case 'osd.progress': {
      if (typeof frame.req_id === 'string' && osdFeed.reqId !== '' && frame.req_id !== osdFeed.reqId) return true;
      const op = frame.op === 'write' ? 'write' : 'read';
      const stage = typeof frame.stage === 'string' ? frame.stage : '';
      const prevStage = osdFeed.stage;
      osdFeed.busy = true;
      osdFeed.op = op;
      osdFeed.stage = stage;
      osdFeed.done = typeof frame.done === 'number' ? frame.done : 0;
      osdFeed.total = typeof frame.total === 'number' ? frame.total : 0;
      if (stage !== prevStage) addLog('info', progressText(stage, op, osdFeed.done, osdFeed.total));
      return true;
    }
    case 'osd.read.result': {
      osdFeed.busy = false;
      osdFeed.op = '';
      osdFeed.stage = 'done';
      osdFeed.error = '';
      osdFeed.available = true;
      const warnings = Array.isArray(frame.warnings)
        ? frame.warnings.filter((w): w is string => typeof w === 'string')
        : [];
      osdFeed.warnings = warnings;
      const slots = parseStateSlots(frame.slots);
      const ready = frame.baseline_ready === true;
      const readId = typeof frame.read_id === 'string' ? frame.read_id : null;
      const keys = parseKeys(frame.baseline_keys);
      if (isOsdVehicle(frame.vehicle)) osdFeed.vehicle = frame.vehicle;
      if (typeof frame.fc_param_count === 'number') osdFeed.fcParamCount = frame.fc_param_count;
      if (slots) {
        osdFeed.slots = slots;
        osdFeed.stateSlots = slots;
        osdFeed.resultSeq++;
        osdFeed.baselineSlots = baselineFrom(slots, keys, ready && readId !== null);
      }
      osdFeed.readId = ready ? readId : null;
      osdFeed.baselineReady = ready && readId !== null;
      osdFeed.baselineSeq++;
      const n = Object.values(slots ?? {}).filter((s) => s.name !== '' || s.enabled).length;
      addLog(
        ready ? 'success' : 'warning',
        ready
          ? translate(locale, 'full.full-studio.osdFeed.readComplete') +
              n +
              translate(locale, 'full.full-studio.osdFeed.assignedSlotsWriteBaselineEstablished') +
              (readId ?? '') +
              translate(locale, 'full.full-studio.osdFeed.msg2')
          : translate(locale, 'full.full-studio.osdFeed.readCompleteButNoWritable') +
              (warnings[warnings.length - 1] ?? translate(locale, 'full.full-studio.osdFeed.checkTheMessagesAndRead'))
      );
      for (const w of warnings) addLog('warning', w);
      return true;
    }
    case 'osd.write.result': {
      osdFeed.busy = false;
      osdFeed.op = '';
      osdFeed.stage = 'done';
      osdFeed.error = '';
      osdFeed.available = true;
      const written = Array.isArray(frame.written)
        ? frame.written.filter((k): k is string => typeof k === 'string')
        : [];
      const warnings = Array.isArray(frame.warnings)
        ? frame.warnings.filter((w): w is string => typeof w === 'string')
        : [];
      osdFeed.warnings = warnings;
      const slots = parseStateSlots(frame.slots);
      const readId = typeof frame.read_id === 'string' ? frame.read_id : null;
      const keys = parseKeys(frame.baseline_keys);
      const ready = readId !== null;
      if (slots) {
        osdFeed.slots = slots;
        osdFeed.stateSlots = slots;
        osdFeed.resultSeq++;
        osdFeed.baselineSlots = baselineFrom(slots, keys, ready);
      }
      osdFeed.readId = readId;
      osdFeed.baselineReady = ready;
      osdFeed.baselineSeq++;
      addLog(
        'success',
        written.length > 0
          ? translate(locale, 'full.full-studio.osdFeed.writeComplete') +
              written.length +
              translate(locale, 'full.full-studio.osdFeed.slotsReadBackAndVerified') +
              written.join(', ') +
              translate(locale, 'full.full-studio.osdFeed.baselineUpdated')
          : translate(locale, 'full.full-studio.osdFeed.noSlotsNeedWritingAlready')
      );
      for (const w of warnings) addLog('warning', w);
      return true;
    }
    case 'osd.error': {
      const op = frame.op === 'write' ? 'write' : frame.op === 'read' ? 'read' : '';
      const code = typeof frame.code === 'string' ? frame.code : 'error';
      const message =
        typeof frame.message === 'string'
          ? frame.message
          : translate(locale, 'full.full-studio.osdFeed.osdOperationFailed');
      osdFeed.busy = false;
      osdFeed.op = '';
      osdFeed.stage = 'failed';
      osdFeed.error = message;
      if (code === 'not_supported') osdFeed.available = false;
      // 读失败/写失败/断链：服务端基线已作废（或尚未建立），必须重新读取。
      const invalidates =
        op === 'read' || code === 'write_failed' || code === 'disconnected' || code === 'not_read' || code === 'stale';
      if (invalidates) setBaseline(null, null, false);
      addLog(
        'warning',
        (op === 'write'
          ? translate(locale, 'full.full-studio.osdFeed.writeFailed')
          : op === 'read'
            ? translate(locale, 'full.full-studio.osdFeed.readFailed')
            : translate(locale, 'full.full-studio.osdFeed.osd')) + message
      );
      return true;
    }
    case 'osd.project': {
      if (osdFeed.op === 'set') osdFeed.op = '';
      const errors = Array.isArray(frame.errors) ? (frame.errors as OsdIssue[]) : [];
      const warnings = Array.isArray(frame.warnings)
        ? frame.warnings.filter((w): w is string => typeof w === 'string')
        : [];
      osdFeed.validation = { ok: frame.ok === true, errors, warnings };
      osdFeed.validationSeq++;
      addLog(
        frame.ok === true ? 'success' : 'warning',
        frame.ok === true
          ? translate(locale, 'full.full-studio.osdFeed.serverValidationPassedTheCurrent')
          : translate(locale, 'full.full-studio.osdFeed.serverValidationFound') +
              errors.length +
              translate(locale, 'full.full-studio.osdFeed.problems')
      );
      for (const e of errors) addLog('warning', (e.key ? e.key + ' ' : '') + e.message);
      return true;
    }
    default:
      return false;
  }
}
