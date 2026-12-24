/**
 * 自定义警告（对应 MP 的 Warning Manager）。
 *
 * **为什么需要**：写死的阈值一定会误报或漏报——大桨和小桨的合理振动值不是一回事，
 * 6S 和 4S 电池的低压线也不一样。让用户自己定阈值，比我们猜强。
 *
 * 存储位置：`node.config.alarms`（属于某个面板的配置，随预设一起导出/分享）。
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
import { FIELDS } from '../lib/fields';

export interface Alarm {
  id: string;
  /** 监控哪个遥测字段（用 id，不用名字——PITFALLS C3） */
  fieldId: number;
  /**
   * 比较方式：
   *   lt     低于阈值触发（电池电压、RSSI）
   *   gt     高于阈值触发（振动、电流）
   *   abs_gt 绝对值高于阈值触发（振动三轴都有正负）
   */
  op: 'lt' | 'gt' | 'abs_gt';
  value: number;
  /** warn = 黄色提示，fail = 红色。两者都只是提示，不阻止动作 */
  level: 'warn' | 'fail';
  /** 显示文案；留空时自动生成 */
  text: string;
}

export const OP_NAMES: Record<Alarm['op'], string> = {
  get lt() {
    return tr('full.full-studio.alarms.below');
  },
  get gt() {
    return tr('full.full-studio.alarms.above');
  },
  get abs_gt() {
    return tr('full.full-studio.alarms.absoluteValueAbove');
  }
};

export function fieldName(id: number): string {
  const f = FIELDS.find((x) => x.id === id);
  return f ? f.name : '#' + id;
}

export function fieldUnit(id: number): string {
  const f = FIELDS.find((x) => x.id === id);
  return f ? f.unit : '';
}

/** 自动生成的文案（用户没填 text 时用） */
export function alarmText(a: Alarm): string {
  if (a.text.trim() !== '') return a.text.trim();
  return fieldName(a.fieldId) + ' ' + OP_NAMES[a.op] + ' ' + a.value + ' ' + fieldUnit(a.fieldId);
}

/**
 * 从 config 里读出警告列表。**做完整校验**——配置可能来自导入的 JSON，
 * 字段 id 不存在、op 拼错都要能容错，否则一条坏数据会让整个面板白屏。
 */
export function readAlarms(config: Record<string, unknown>): Alarm[] {
  const raw = config.alarms;
  if (!Array.isArray(raw)) return [];
  const out: Alarm[] = [];
  for (const item of raw) {
    if (item === null || typeof item !== 'object') continue;
    const o = item as Record<string, unknown>;
    const fieldId = typeof o.fieldId === 'number' ? o.fieldId : NaN;
    const op = o.op;
    const value = typeof o.value === 'number' ? o.value : NaN;
    if (!Number.isFinite(fieldId) || !Number.isFinite(value)) continue;
    if (op !== 'lt' && op !== 'gt' && op !== 'abs_gt') continue;
    if (FIELDS.every((f) => f.id !== fieldId)) continue;
    out.push({
      id: typeof o.id === 'string' ? o.id : 'a' + fieldId + '_' + out.length,
      fieldId,
      op,
      value,
      level: o.level === 'fail' ? 'fail' : 'warn',
      text: typeof o.text === 'string' ? o.text : ''
    });
  }
  return out;
}

/** 一条警告的当前状态 */
export interface AlarmHit {
  alarm: Alarm;
  fired: boolean;
  /** 当前值；没数据时是 null */
  current: number | null;
}

/** 求值：给一份 Float32Array 与'是否见过该字段'的判断，返回每条警告的状态 */
export function evalAlarms(alarms: Alarm[], v: Float32Array, seen: (id: number) => boolean): AlarmHit[] {
  const out: AlarmHit[] = [];
  for (const a of alarms) {
    if (!seen(a.fieldId)) {
      out.push({ alarm: a, fired: false, current: null });
      continue;
    }
    const cur = v[a.fieldId] ?? null;
    if (cur === null || !Number.isFinite(cur)) {
      out.push({ alarm: a, fired: false, current: null });
      continue;
    }
    const fired = a.op === 'lt' ? cur < a.value : a.op === 'gt' ? cur > a.value : Math.abs(cur) > a.value;
    out.push({ alarm: a, fired, current: cur });
  }
  return out;
}

/** 新警告的默认值（有点脑子的起始值，省得用户从空白开始填） */
export function newAlarm(existing: Alarm[]): Alarm {
  return {
    id: 'a' + Date.now().toString(36) + existing.length,
    fieldId: 21,
    op: 'lt',
    value: 14,
    level: 'fail',
    text: ''
  };
}
