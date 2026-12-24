/**
 * 全局界面文案（P1）：en = 源语言，zh-CN = 译文；纯函数，不依赖 Svelte，可被 node:test 直接测。
 *
 * 约定（docs/DECISIONS.md D-028 / docs/I18N.md）：
 *   * key 是英文语义 key（命名空间.对象.字段），不用中文原文当 key；
 *   * 所有 locale 的 key 集合、占位符 {name} 必须一致（scripts/check-ui-i18n.mjs 门禁）；
 *   * 查不到当前 locale 的条目时回退 en，再回退 key 本身 —— 永不抛异常、永不空白；
 *   * 插值由本文件显式替换 {name}；数量/日期等交给 Intl.*，不在词典里拼字符串。
 */
import en from '../../locales/en.json' with { type: 'json' };
import zhCN from '../../locales/zh-CN.json' with { type: 'json' };

export type UiLocale = 'en' | 'zh-CN';
export type MessageKey = keyof typeof en;
export type MessageParams = Record<string, string | number>;

const CATALOGS: Record<UiLocale, Record<string, string>> = {
  en: en as Record<string, string>,
  'zh-CN': zhCN as Record<string, string>
};

/** 取一条文案并替换 {name} 占位符。未知占位符原样保留（门禁会挡住 en/zh 不一致）。 */
export function translate(locale: UiLocale, key: MessageKey, params?: MessageParams): string {
  const catalog = CATALOGS[locale] ?? CATALOGS.en;
  const template = catalog[key] ?? CATALOGS.en[key] ?? String(key);
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (whole, name: string) =>
    Object.prototype.hasOwnProperty.call(params, name) ? String(params[name]) : whole
  );
}

export function catalogKeys(): MessageKey[] {
  return Object.keys(en) as MessageKey[];
}

export function hasMessage(key: string): key is MessageKey {
  return Object.prototype.hasOwnProperty.call(en, key);
}
