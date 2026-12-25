/**
 * 界面语言（中 / 英）与「取哪种文案」的入口。
 *
 * ## 为什么需要开关
 *
 * 中文是默认（面向国内现场），但**英文原文必须能一键看回来**：
 *   * 拿参数名/枚举名去搜官方文档、论坛、GitHub issue，只有英文对得上；
 *   * 怀疑某条译文不准时，要能和固件定义逐字对照；
 *   * 联调时和飞控厂商沟通，对方只认英文。
 *
 * 所以不是"翻译掉英文"，而是"中文在前、原文随时可切"。
 *
 * ## 数据从哪来
 *
 * `paramsFeed` 在收到元数据时本地化一次：`human_name` / `values[].text` 是中文，
 * 原文留在 `human_name_en` / `text_en`。这里只按当前语言挑一个，不做翻译计算
 * （渲染热路径上零开销）。
 *
 * 纯逻辑在 display.ts（可单测），本文件只持状态。
 */

import { pickDoc, pickEnum, pickEnumPair, pickName, type Lang } from './display.ts';
import { translate, type MessageKey, type MessageParams, type UiLocale } from './translate.ts';

export type { Lang, MessageKey, MessageParams, UiLocale };

const LS_KEY = 'rgcs.lang';

function load(): Lang {
  if (typeof localStorage === 'undefined') return 'zh';
  return localStorage.getItem(LS_KEY) === 'en' ? 'en' : 'zh';
}

let lang = $state<Lang>(load());

/** 后端的 HTTP 请求语言（cookie `rgcs.locale`；server 的 locale_scope 中间件读取，D-032）。 */
function syncLocaleCookie(v: Lang): void {
  try {
    if (typeof document !== 'undefined') {
      document.cookie = `rgcs.locale=${v === 'en' ? 'en' : 'zh-CN'}; path=/; SameSite=Lax`;
    }
  } catch {
    /* 非浏览器环境（node:test）忽略 */
  }
}
syncLocaleCookie(lang);

export function currentLang(): Lang {
  return lang;
}

export function setLang(v: Lang): void {
  lang = v;
  if (typeof localStorage !== 'undefined') localStorage.setItem(LS_KEY, v);
  syncLocaleCookie(v);
}

export function toggleLang(): void {
  setLang(lang === 'zh' ? 'en' : 'zh');
}

/**
 * 全局界面语言（P1 / D-028）。
 *
 * `lang`（'zh' | 'en'）仍是唯一状态：它既驱动参数/枚举/字段文案（display.ts / fieldLabels.ts），
 * 也驱动界面词典（t()）—— 不再有第二套语言开关。`currentLocale()` 对外用标准 locale 标签
 * （zh-CN / en）；localStorage 仍写旧值 rgcs.lang='zh'|'en'，升级不丢用户选择。
 */
export function currentLocale(): UiLocale {
  return lang === 'en' ? 'en' : 'zh-CN';
}

export function setLocale(v: UiLocale): void {
  setLang(v === 'en' ? 'en' : 'zh');
}

/** 界面文案：t('shell.link.open') / t('connection.retry.in', { s: 3 })。读取 $state lang，模板中自动响应。 */
export function t(key: MessageKey, params?: MessageParams): string {
  return translate(currentLocale(), key, params);
}

/** 参数说明文字（human_name） */
export function paramText(
  m: { human_name?: string; human_name_en?: string } | null | undefined,
  fallback = ''
): string {
  return pickName(m, lang, fallback);
}

/** 枚举 / 位掩码文字 */
export function enumText(v: { text: string; text_en?: string }): string {
  return pickEnum(v, lang);
}

/** 「中文（原文）」形式 */
export function enumTextPair(v: { text: string; text_en?: string }): string {
  return pickEnumPair(v, lang);
}

/**
 * 参数完整说明。
 *
 * 未译的条目按 pickDoc 的约定回退原文 —— 现场排查时英文说明仍然可用，
 * 比显示空白强。译文与原文都由 localizeMeta 在收帧时准备好。
 */
export function docText(
  m: { documentation?: string; documentation_en?: string } | null | undefined,
  fallback = ''
): string {
  return pickDoc(m, lang, fallback);
}
