/**
 * 飞控消息（STATUSTEXT）的环形缓冲。
 *
 * 为什么单独一个文件而不是塞进某个面板：
 * 消息面板、状态栏、可能的桌面通知都要读它，而且**面板卸载后消息不能丢**
 * （用户切走再切回来还要看到刚才那条 Arming failed）。
 *
 * 服务端在 `publish_raw` 里把 STATUSTEXT 单独推到 control 通道，
 * 所以**不需要订阅 raw 也能收到**——这是有意的，飞控的回话不该被订阅状态挡住。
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
import type { StatustextFrame } from '../lib/decode';

export interface MessageEntry {
  /** 递增 id，用作列表 key（同一秒内可能有多条相同文本） */
  id: number;
  severity: number;
  text: string;
  sysid: number;
  compid: number;
  /** 服务器收到该帧的 Unix 秒 */
  t: number;
}

/** 保留条数。飞控刷屏时（比如反复尝试解锁失败）500 条够回看，再多就是浪费内存 */
const CAP = 500;

let buf: MessageEntry[] = [];
let nextId = 1;
let version = 0;
const listeners = new Set<() => void>();

/** MAV_SEVERITY 的中文名（0 最严重） */
export const SEVERITY_NAMES = [
  tr('full.full-studio.messagesFeed.emergency'),
  tr('full.full-studio.messagesFeed.alert'),
  tr('full.full-studio.messagesFeed.critical'),
  tr('full.full-studio.messagesFeed.error'),
  tr('full.full-studio.messagesFeed.warning'),
  tr('full.full-studio.messagesFeed.notice'),
  tr('full.full-studio.messagesFeed.info'),
  tr('full.full-studio.messagesFeed.debug')
] as const;

export function severityName(s: number): string {
  const i = Math.round(s);
  return SEVERITY_NAMES[i] ?? tr('full.full-studio.messagesFeed.unknown');
}

/**
 * 按严重程度给颜色。0-2 红、3 橙、4 黄、5 蓝、6 灰、7 更暗。
 * 用**程度**而不是固定色，是为了让"一眼扫到红色"就等于"有严重问题"。
 */
export function severityColor(s: number): string {
  const i = Math.round(s);
  if (i <= 2) return '#ff5c5c';
  if (i === 3) return '#ff8c42';
  if (i === 4) return '#d9a441';
  if (i === 5) return '#4aa3ff';
  if (i === 6) return '#8aa4bb';
  return '#5d7486';
}

export function ingestStatustext(f: StatustextFrame): void {
  if (f.text === '') return;
  buf.push({
    id: nextId++,
    severity: f.severity,
    text: f.text,
    sysid: f.sysid,
    compid: f.compid,
    t: f.t
  });
  if (buf.length > CAP) buf = buf.slice(buf.length - CAP);
  version++;
  for (const l of listeners) l();
}

export function messages(): MessageEntry[] {
  return buf;
}

export function messageVersion(): number {
  return version;
}

export function clearMessages(): void {
  buf = [];
  version++;
  for (const l of listeners) l();
}

export function onMessages(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}
