/**
 * 发行版（editions）运行期视图。
 *
 * 唯一真源是仓库根的 editions.json：每档的 panels 是相对上一档的增量
 * （core 为本档全部，standard 在 core 上追加，extended 再追加）。
 * 这里只做读取、解析与累计，不维护第二份面板名单。
 *
 * 构建期由 VITE_EDITION 选择发行版；未设置或非法时回退清单里的 default。
 * 未设置时 default = extended，所以开发、现有测试与默认构建的行为保持不变。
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
import manifestJson from '../../../editions.json' with { type: 'json' };

export interface EditionEntry {
  id: string;
  name: string;
  english?: string;
  description?: string;
  panels: readonly string[];
}

export interface EditionManifest {
  default: string;
  editions: readonly EditionEntry[];
  domains?: Readonly<Record<string, readonly string[]>>;
}

export const EDITION_MANIFEST: EditionManifest = manifestJson as EditionManifest;

/** 清单里实际声明的 id（当前为 core / standard / extended） */
export type EditionId = string;

/** 未设置 / 非法 id 回退清单 default；清单本身异常时退回第一档 */
export function resolveEdition(manifest: EditionManifest, id: string | null | undefined): EditionEntry {
  const wanted = typeof id === 'string' ? id.trim() : '';
  const hit = wanted === '' ? undefined : manifest.editions.find((e) => e.id === wanted);
  if (hit !== undefined) return hit;
  const fallback = manifest.editions.find((e) => e.id === manifest.default) ?? manifest.editions[0];
  if (fallback === undefined) throw new Error(tr('full.full-studio.edition.editionsJsonMustDeclareAt'));
  return fallback;
}

/** 某档相对上一档累计启用的面板集合（按清单顺序累加，到目标档为止） */
export function cumulativePanels(manifest: EditionManifest, id: string | null | undefined): Set<string> {
  const target = resolveEdition(manifest, id);
  const out = new Set<string>();
  for (const edition of manifest.editions) {
    for (const type of edition.panels) out.add(type);
    if (edition.id === target.id) break;
  }
  return out;
}

/** 纯函数：指定发行版下某面板类型是否启用（不含别名解析） */
export function panelEnabledIn(manifest: EditionManifest, id: string | null | undefined, type: string): boolean {
  return cumulativePanels(manifest, id).has(type);
}

/** 发行版在清单中的顺序；未声明的 id 返回 -1 */
export function editionRank(manifest: EditionManifest, id: string | null | undefined): number {
  if (typeof id !== 'string' || id.trim() === '') return -1;
  return manifest.editions.findIndex((e) => e.id === id.trim());
}

/**
 * 纯函数：id 这一档是否达到 min 档（清单顺序 core < standard < extended）。
 * 未知的 min 或当前 id 一律视为未达到，避免误开更高档的功能。
 */
export function atLeast(manifest: EditionManifest, id: string | null | undefined, min: EditionId): boolean {
  // 当前 id 未设置 / 非法时与 cumulativePanels 一样回退清单 default；min 必须是清单声明的档位。
  const target = resolveEdition(manifest, id);
  const rank = editionRank(manifest, target.id);
  const need = editionRank(manifest, min);
  return rank >= 0 && need >= 0 && rank >= need;
}

/** 某档累计的 domains（清单里的 domains 同样是相对上一档的增量） */
export function cumulativeDomains(manifest: EditionManifest, id: string | null | undefined): Set<string> {
  const target = resolveEdition(manifest, id);
  const domains = manifest.domains ?? {};
  const out = new Set<string>();
  for (const edition of manifest.editions) {
    for (const domain of domains[edition.id] ?? []) out.add(domain);
    if (edition.id === target.id) break;
  }
  return out;
}

/** 构建期注入的发行版 id；只有 VITE_ 前缀会被 Vite 暴露。Vite 在构建时替换这个成员访问 */
const envEdition: string | undefined = import.meta.env.VITE_EDITION;

/** 实际生效的发行版条目（未设置 / 非法回退清单 default = extended） */
export const EDITION: EditionEntry = resolveEdition(EDITION_MANIFEST, envEdition);
export const EDITION_ID: EditionId = EDITION.id;
export const EDITION_NAME: string = EDITION.name;
export const EDITION_ENGLISH: string = EDITION.english ?? EDITION.id;

/** 当前发行版累计启用的面板类型（清单是唯一真源） */
export const enabledPanelTypes: ReadonlySet<string> = cumulativePanels(EDITION_MANIFEST, EDITION_ID);

/** 当前发行版累计启用的后端域（domain-ai / domain-recorder 只在 extended） */
export const enabledDomains: ReadonlySet<string> = cumulativeDomains(EDITION_MANIFEST, EDITION_ID);

/** 面板类型是否在当前发行版启用。别名链解析在 registry.getPanel 里保留 */
export function isPanelEnabled(type: string): boolean {
  return enabledPanelTypes.has(type);
}

/** 当前发行版是否达到 min 档（'standard' | 'extended'，也接受清单里的其它 id） */
export function editionAtLeast(min: EditionId): boolean {
  return atLeast(EDITION_MANIFEST, EDITION_ID, min);
}

/** 某个后端域是否在当前发行版启用 */
export function isDomainEnabled(domain: string): boolean {
  return enabledDomains.has(domain);
}

export const isCoreEdition: boolean = EDITION_ID === 'core';
export const isStandardEdition: boolean = EDITION_ID === 'standard';
export const isExtendedEdition: boolean = EDITION_ID === 'extended';
