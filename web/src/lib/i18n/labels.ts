/** 预设显示名/分组/摘要的 locale 解析（P1 顶栏布局下拉用）：只改显示，不改 presets.ts 的稳定 id 与存储值。 */
import { hasMessage, translate, type MessageKey, type UiLocale } from './translate.ts';

export function presetName(id: string, fallback: string, locale: UiLocale): string {
  const key = `preset.${id}.name`;
  return hasMessage(key) ? translate(locale, key) : fallback;
}

export function presetSummary(id: string, fallback: string, locale: UiLocale): string {
  const key = `preset.${id}.summary`;
  return hasMessage(key) ? translate(locale, key) : fallback;
}

const GROUP_KEYS: Record<string, MessageKey> = {
  飞行操作: 'preset.group.flightOps',
  装机与校准: 'preset.group.buildCal',
  调校与诊断: 'preset.group.tuningDiag',
  配置与安全: 'preset.group.configSafety',
  规划与数据: 'preset.group.planData'
};

export function presetGroupLabel(group: string, fallback: string, locale: UiLocale): string {
  const key = GROUP_KEYS[group];
  return key ? translate(locale, key) : fallback;
}

export function shortcutGroupLabel(kind: 'favorites' | 'recent', locale: UiLocale): string {
  return translate(locale, kind === 'favorites' ? 'shell.layout.groupFavorites' : 'shell.layout.groupRecent');
}
