/**
 * provider 表：**唯一数据源是 data/providers.yaml**（T0-015 实测产物），
 * 这里只负责把它读进来并做最小解析，绝不在这里硬编码任何 URL / crs。
 *
 * 为什么用 ?raw 导入而不是运行时 fetch：
 *   - 离线（iPad 现场无网、无后端）时 fetch 一个静态文件反而会引入一个新的失败点；
 *   - 构建期就把内容打进 bundle，dev / preview / 生产行为一致；
 *   - 数据仍然只有一份（仓库里的 YAML），改了 YAML 重新构建即可，
 *     不存在"代码里还有一份抄本"的漂移风险。
 *
 * 为什么自己写一个精简 YAML 解析：这个文件的结构是固定的三件套
 * （顶层 providers: 列表 + 每项 key: value + 折叠块 evidence），
 * 为了它引入一个 YAML 库不值得。解析器只认这个子集，遇到不认识的行会抛错，
 * 不会静默吞掉——宁可构建失败，也不要带着错的 provider 表上线。
 */

import { hasMessage, translate, type MessageKey, type UiLocale } from './i18n/translate.ts';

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

/** 地图源显示名：按 id 查词典（EN/中文），未收录的新源回退 YAML 原名。 */
export function providerName(p: { id: string; name: string }, locale?: UiLocale): string {
  const key = `full.full-studio.providers.name.${p.id}`;
  return hasMessage(key) ? translate(locale ?? runtimeLocale(), key as MessageKey) : p.name;
}
import yamlText from '../../../data/providers.yaml?raw';

export type Crs = 'WGS84' | 'GCJ-02' | 'BD-09';
export type TileScheme = 'xyz' | 'tms';

export interface Provider {
  id: string;
  name: string;
  /** 含 {z}/{x}/{y} 占位符；可能含 {1-4} 这类子域范围写法；quadkey 方案用 {quadkey} */
  urlTemplate: string;
  /** 叠加层模板（混合图）。给了就画在底图之上，必须带 alpha 通道 */
  overlayTemplate?: string;
  /** 瓦片编号方案：xyz（默认）或 quadkey（必应） */
  schemeType: 'xyz' | 'quadkey';
  /**
   * 该源实际提供的最高级别。
   *
   * 高德卫星只到 18：再往上上游返回的是一张**印着「此区域无卫星图」的 200 PNG**，
   * 不按上限截断的话，放大就是满屏灰块。超限时用父层瓦片放大显示（糊，但不是空白）。
   */
  maxZoom: number;
  crs: Crs;
  tileScheme: TileScheme;
  /** high / medium —— 来自实测结论的强度，UI 上要能区分 */
  confidence: string;
  attribution: string;
  /** reference = 被 T0-015 当作 WGS84/XYZ 真值基准的那条 */
  role?: string;
  notes?: string;
}

interface RawEntry {
  [key: string]: string;
}

/**
 * 极简 YAML 子集解析器：只处理 providers: 下的列表，
 * 每项是 `key: value`，value 可以是普通标量或 `>-` 折叠块。
 */
function parseProvidersYaml(text: string): RawEntry[] {
  const out: RawEntry[] = [];
  let current: RawEntry | null = null;
  let folding: { key: string; parts: string[] } | null = null;

  const flushFolding = () => {
    if (folding && current) {
      current[folding.key] = folding.parts.join(' ').replace(/\s+/g, ' ').trim();
      folding = null;
    }
  };

  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.replace(/\s+$/, '');
    const trimmed = line.trim();
    if (trimmed === '' || trimmed.startsWith('#')) continue;

    // 折叠块的后续内容（比 key 缩进更深的普通行）
    if (folding) {
      if (/^\s{4,}\S/.test(line) && !/^\s*-\s/.test(line)) {
        folding.parts.push(trimmed);
        continue;
      }
      flushFolding();
    }

    if (trimmed === 'providers:') continue;

    const itemMatch = /^\s*-\s+([A-Za-z0-9_-]+):\s*(.*)$/.exec(line);
    if (itemMatch) {
      flushFolding();
      current = {};
      out.push(current);
      const [, k, v] = itemMatch;
      current[k] = v;
      continue;
    }

    const kv = /^\s+([A-Za-z0-9_-]+):\s*(.*)$/.exec(line);
    if (kv) {
      if (!current) throw new Error(tr('full.full-studio.providers.providersYamlStructureErrorKey') + kv[1]);
      const [, k, v] = kv;
      if (v === '>-' || v === '>' || v === '|' || v === '|-') {
        folding = { key: k, parts: [] };
        current[k] = '';
      } else {
        current[k] = v;
      }
      continue;
    }

    throw new Error(tr('full.full-studio.providers.providersYamlUnparseableLine') + JSON.stringify(rawLine));
  }
  flushFolding();

  // 校验：缺字段直接抛，别让半成品 provider 进到渲染层
  for (const p of out) {
    for (const field of ['id', 'name', 'url_template', 'crs', 'tile_scheme']) {
      if (!p[field]) {
        throw new Error(
          tr('full.full-studio.providers.providersYamlMissingField') +
            field +
            tr('full.full-studio.providers.provider') +
            (p.id ?? '?') +
            tr('full.full-studio.providers.msg')
        );
      }
    }
    const crs = p.crs;
    if (crs !== 'WGS84' && crs !== 'GCJ-02' && crs !== 'BD-09') {
      throw new Error(
        tr('full.full-studio.providers.providersYaml') + p.id + tr('full.full-studio.providers.hasAnUnknownCrs') + crs
      );
    }
    const scheme = p.tile_scheme;
    if (scheme !== 'xyz' && scheme !== 'tms') {
      throw new Error(
        tr('full.full-studio.providers.providersYaml') +
          p.id +
          tr('full.full-studio.providers.hasAnUnknownTileScheme') +
          scheme
      );
    }
    const st = p.scheme_type;
    if (st !== undefined && st !== 'xyz' && st !== 'quadkey') {
      throw new Error(
        tr('full.full-studio.providers.providersYaml') +
          p.id +
          tr('full.full-studio.providers.hasAnUnknownSchemeType') +
          st
      );
    }
    // quadkey 方案必须有 {quadkey} 占位符，否则永远请求同一个瓦片
    if (st === 'quadkey' && !p.url_template.includes('{quadkey}')) {
      throw new Error(
        tr('full.full-studio.providers.providersYaml') +
          p.id +
          tr('full.full-studio.providers.declaresQuadkeyButTheTemplate')
      );
    }
    // 叠加层必须是能叠的：模板里不能是 quadkey 之外的花样，这条留给运行时检查 alpha
    if (p.overlay_template && !p.overlay_template.includes('{')) {
      throw new Error(
        tr('full.full-studio.providers.providersYaml') +
          p.id +
          tr('full.full-studio.providers.overlayTemplateHasNoPlaceholder')
      );
    }
  }
  return out;
}

function normalize(raw: RawEntry): Provider {
  return {
    id: raw.id,
    name: raw.name,
    urlTemplate: raw.url_template,
    overlayTemplate: raw.overlay_template,
    schemeType: (raw.scheme_type as 'xyz' | 'quadkey') ?? 'xyz',
    crs: raw.crs as Crs,
    maxZoom: Number.parseInt(raw.max_zoom ?? '19', 10) || 19,
    tileScheme: raw.tile_scheme as TileScheme,
    confidence: raw.confidence ?? '',
    attribution: raw.attribution ?? '',
    role: raw.role,
    notes: raw.notes
  };
}

export const PROVIDERS: Provider[] = parseProvidersYaml(yamlText).map(normalize);

/**
 * 默认 provider = **高德路网（GCJ-02）**。
 *
 * 为什么不用 role: reference 的 OSM：
 *   1. 这个地面站是给国内现场用的，高德在国内有路网细节，OSM 在国内同一区域几乎是空白；
 *   2. 实测过 tile.openstreetmap.org 在国内直连超时（只有 openstreetmap.de / fr-hot 能通），
 *      默认用一条随时可能连不上的源不合适；
 *   3. 坐标系风险不因此增加——UI 上会同时显示 provider 名和 crs，
 *      而且 geo.ts 有单测把 GCJ-02 偏移钉死在实测值上。
 * ?provider=xxx 可以随时切到 osm-de 看原始 WGS84 位置。
 */
export const DEFAULT_PROVIDER_ID = 'amap-road';

export function providerById(id: string | null | undefined): Provider | undefined {
  if (!id) return undefined;
  return PROVIDERS.find((p) => p.id === id);
}

/** 解析 ?provider= 参数，非法值回退到默认（并把回退原因交给 UI 显示） */
export function resolveProvider(id: string | null): { provider: Provider; fellBack: boolean } {
  const hit = providerById(id);
  if (hit) return { provider: hit, fellBack: false };
  const def = providerById(DEFAULT_PROVIDER_ID) ?? PROVIDERS[0];
  if (!def) throw new Error(tr('full.full-studio.providers.providersYamlContainsNoProvider'));
  return { provider: def, fellBack: id !== null && id !== '' };
}
