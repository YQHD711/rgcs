/**
 * 布局树操作：查找 / 拆分 / 关闭 / 换类型 / 改比例，以及序列化（含 URL-safe base64）。
 *
 * 为什么用"就地改写 + 返回根"的混合风格：
 * 布局对象在 App 里是 $state 的，Svelte 5 会对它做深代理，就地改字段就能触发重渲染；
 * 但"删掉根节点 / 把父 split 折叠成子节点"这类操作会改变根引用，必须把新的根返回给调用方。
 * 所以规则是：**子结构就地改，根引用用返回值**。
 *
 * 这个文件刻意不 import registry：splitPanel 需要新面板的 defaultConfig，
 * 由调用方传进来，避免 layout ↔ registry ↔ panels 之间形成循环依赖。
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
import type { LayoutDoc, LayoutNode, PanelNode, SplitDirection, SplitNode } from './types';

let idCounter = 0;

/** 生成稳定 id。只用于前端布局树，不进协议、不落盘到别处，所以不需要 uuid 强度 */
export function newId(prefix = 'n'): string {
  idCounter++;
  return prefix + idCounter.toString(36) + Math.random().toString(36).slice(2, 6);
}

export function createPanel(type: string, config: Record<string, unknown> = {}): PanelNode {
  return { kind: 'panel', id: newId('p'), type, config: { ...config } };
}

export function createSplit(direction: SplitDirection, children: LayoutNode[], sizes?: number[]): SplitNode {
  return {
    kind: 'split',
    id: newId('s'),
    direction,
    sizes:
      sizes !== undefined && sizes.length === children.length ? [...sizes] : children.map(() => 1 / children.length),
    children
  };
}

/** 比例归一到和 = 1（导入别人写的布局时很可能不是） */
export function normalizeSizes(sizes: number[]): void {
  let sum = 0;
  for (const s of sizes) sum += Number.isFinite(s) && s > 0 ? s : 0;
  if (sum <= 0) {
    for (let i = 0; i < sizes.length; i++) sizes[i] = 1 / Math.max(1, sizes.length);
    return;
  }
  for (let i = 0; i < sizes.length; i++) {
    sizes[i] = (Number.isFinite(sizes[i]) && sizes[i] > 0 ? sizes[i] : 0) / sum;
  }
}

export function findNode(node: LayoutNode, id: string): LayoutNode | null {
  if (node.id === id) return node;
  if (node.kind === 'split') {
    for (const child of node.children) {
      const hit = findNode(child, id);
      if (hit !== null) return hit;
    }
  }
  return null;
}

export function findParent(root: LayoutNode, id: string): { parent: SplitNode; index: number } | null {
  if (root.kind !== 'split') return null;
  for (let i = 0; i < root.children.length; i++) {
    if (root.children[i].id === id) return { parent: root, index: i };
    const deeper = findParent(root.children[i], id);
    if (deeper !== null) return deeper;
  }
  return null;
}

/** 递归替换。id 命中就换成 next，否则返回原节点 */
export function replaceNode(node: LayoutNode, id: string, next: LayoutNode): LayoutNode {
  if (node.id === id) return next;
  if (node.kind === 'split') {
    for (let i = 0; i < node.children.length; i++) {
      node.children[i] = replaceNode(node.children[i], id, next);
    }
  }
  return node;
}

/**
 * 把只含一个孩子的 split 折叠成那个孩子。
 * 不加这一步，反复关面板会攒出一串只有一个孩子的 split，屏幕上全是分隔条。
 */
function collapse(node: LayoutNode): LayoutNode {
  if (node.kind === 'panel') return node;
  const kids: LayoutNode[] = [];
  for (const child of node.children) kids.push(collapse(child));
  node.children = kids;
  if (node.children.length === 1) return node.children[0];
  if (node.sizes.length !== node.children.length) {
    node.sizes = node.children.map(() => 1 / node.children.length);
  }
  normalizeSizes(node.sizes);
  return node;
}

/**
 * 关闭一个面板。
 * @returns 新的根；整棵树因此空掉时返回 null
 */
export function removePanel(root: LayoutNode, id: string): LayoutNode | null {
  if (root.id === id) return null;
  const found = findParent(root, id);
  if (found === null) return root;
  found.parent.children.splice(found.index, 1);
  found.parent.sizes.splice(found.index, 1);
  if (found.parent.children.length === 0) return null;
  if (found.parent.sizes.length !== found.parent.children.length) {
    found.parent.sizes = found.parent.children.map(() => 1 / found.parent.children.length);
  }
  normalizeSizes(found.parent.sizes);
  return collapse(root);
}

/**
 * 把一个面板拆成两个：原面板 + 新面板。
 * 方向 row = 左右，column = 上下。
 */
export function splitPanel(
  root: LayoutNode,
  id: string,
  direction: SplitDirection,
  newType: string,
  newConfig: Record<string, unknown> = {}
): LayoutNode {
  const target = findNode(root, id);
  if (target === null || target.kind !== 'panel') return root;
  const fresh = createPanel(newType, newConfig);
  const wrapper = createSplit(direction, [target, fresh], [0.5, 0.5]);
  return replaceNode(root, id, wrapper);
}

/**
 * 换面板类型：保留位置，config 换成新类型的默认值。
 *
 * **必须返回新对象，不能原地改。**
 *
 * 原来写的是 `findNode(root,id); target.type = type; return root;` ——
 * 看着没问题，但 `App.svelte` 里其他地方（split / close）都是
 * `layout.root = next` 整体替换。只有这一个函数是原地改，结果：
 * **下拉的 value 变了、面板内容不变**（用户看到的就是"切换失败"）。
 *
 * 改成结构共享的不可变更新后，`layout.root = changePanelType(...)` 拿到的是新引用，
 * Svelte 才会认为它变了。
 */
export function changePanelType(
  root: LayoutNode,
  id: string,
  type: string,
  config: Record<string, unknown>
): LayoutNode {
  if (root.kind === 'panel') {
    if (root.id !== id) return root;
    return { ...root, type, config: { ...config } };
  }
  let changed = false;
  const children = root.children.map((c) => {
    const next = changePanelType(c, id, type, config);
    if (next !== c) changed = true;
    return next;
  });
  // 没命中就返回原引用，避免无谓的重渲染
  return changed ? { ...root, children } : root;
}

/** 相邻两格的边界拖动。delta 是"占容器的比例"，会被夹到最小 0.12 */
export function resizeDivider(split: SplitNode, index: number, delta: number): void {
  const MIN = 0.12;
  const a = split.sizes[index] ?? 0;
  const b = split.sizes[index + 1] ?? 0;
  const total = a + b;
  if (total <= 0) return;
  const nextA = Math.min(total - MIN, Math.max(MIN, a + delta));
  split.sizes[index] = nextA;
  split.sizes[index + 1] = total - nextA;
}

// ---------------------------------------------------------------------------
// 序列化
// ---------------------------------------------------------------------------

/**
 * URL-safe base64。为什么不用 btoa(JSON)：布局名与面板标题带中文，
 * btoa 只吃 latin1，直接传会抛 InvalidCharacterError。
 */
export function encodeLayout(doc: LayoutDoc): string {
  const bytes = new TextEncoder().encode(JSON.stringify(doc));
  let bin = '';
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

export function decodeLayout(text: string): LayoutDoc | null {
  try {
    const b64 = text.replace(/-/g, '+').replace(/_/g, '/');
    const pad = b64.length % 4 === 0 ? '' : '='.repeat(4 - (b64.length % 4));
    const bin = atob(b64 + pad);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    const json = new TextDecoder().decode(bytes);
    return validateLayout(JSON.parse(json));
  } catch {
    return null;
  }
}

/**
 * 校验 + 规范化任意来源的布局（localStorage / 导入的文件 / URL 参数）。
 * 结构不对就返回 null，调用方回退到预设——绝不让半坏的布局进渲染层。
 */
export function validateLayout(raw: unknown): LayoutDoc | null {
  if (raw === null || typeof raw !== 'object') return null;
  const doc = raw as Record<string, unknown>;
  if (doc.version !== 1) return null;
  const root = normalizeNode(doc.root, 0);
  if (root === null) return null;
  return {
    version: 1,
    name:
      typeof doc.name === 'string' && doc.name !== '' ? doc.name.slice(0, 60) : tr('full.full-studio.layout.custom'),
    root
  };
}

function normalizeNode(raw: unknown, depth: number): LayoutNode | null {
  if (depth > 12) return null; // 防御递归炸弹
  if (raw === null || typeof raw !== 'object') return null;
  const node = raw as Record<string, unknown>;
  if (node.kind === 'panel') {
    if (typeof node.type !== 'string' || node.type === '') return null;
    const config =
      node.config !== null && typeof node.config === 'object' ? (node.config as Record<string, unknown>) : {};
    return {
      kind: 'panel',
      id: typeof node.id === 'string' && node.id !== '' ? node.id : newId('p'),
      type: node.type,
      config
    };
  }
  if (node.kind === 'split') {
    if (node.direction !== 'row' && node.direction !== 'column') return null;
    if (!Array.isArray(node.children) || node.children.length < 2) return null;
    const children: LayoutNode[] = [];
    for (const child of node.children) {
      const normalized = normalizeNode(child, depth + 1);
      if (normalized === null) return null;
      children.push(normalized);
    }
    const rawSizes = Array.isArray(node.sizes) ? (node.sizes as unknown[]) : [];
    const sizes: number[] = [];
    for (let i = 0; i < children.length; i++) {
      const v = rawSizes[i];
      sizes.push(typeof v === 'number' && Number.isFinite(v) && v > 0 ? v : Number.NaN);
    }
    if (sizes.some((s) => Number.isNaN(s))) {
      for (let i = 0; i < sizes.length; i++) sizes[i] = 1 / sizes.length;
    }
    normalizeSizes(sizes);
    return {
      kind: 'split',
      id: typeof node.id === 'string' && node.id !== '' ? node.id : newId('s'),
      direction: node.direction,
      sizes,
      children
    };
  }
  return null;
}

/** 某棵子树里是否还有这个面板 id（放大模式据此决定要不要渲染这一格） */
export function subtreeHasPanel(node: LayoutNode, id: string): boolean {
  if (node.kind === 'panel') return node.id === id;
  for (const child of node.children) if (subtreeHasPanel(child, id)) return true;
  return false;
}

/**
 * 一屏网格：预设的出口形态。
 *
 * **手机是横屏用的**（Android 壳锁 sensorLandscape，横屏 CSS 可用区约 890×400，
 * 高度只有 400 上下）。竖着堆一列的话，4 块面板每块连 100 px 都不到 ——
 * 那正是"一屏看全"和"看不看得清"打架的地方。横屏的宽度是富余的，
 * 所以把面板排成 **2–3 列 × 1–2 行**：
 *
 *   1 块 → 1×1      2 块 → 1 行 2 列     3 块 → 1 行 3 列
 *   4 块 → 2×2      5–6 块 → 2 行 3 列
 *
 * **一律等分**，不按面板类型加权。原因是加权会造出"地图 442 宽、参数表 294 宽"
 * 这种参差：横屏这一屏本来就是看板（每块都小），参差只会让每一块都不够用，
 * 而且第一眼找不到对齐线。要看细节有 ⤢ 放大，那块才是真正的"给足尺寸"。
 *
 * 深度优先顺序 = 从左到右、从上到下，所以预设里最先声明的面板落在左上角。
 */
export function toFitGrid(root: LayoutNode): LayoutNode {
  const panels: PanelNode[] = [];
  walkPanels(root, (p) => panels.push(p));
  if (panels.length === 0) return root;
  const n = panels.length;
  if (n === 1) return panels[0]!;
  const cols = n <= 3 ? n : n === 4 ? 2 : 3;
  const rows: PanelNode[][] = [];
  for (let i = 0; i < n; i += cols) rows.push(panels.slice(i, i + cols));
  const rowNodes = rows.map((r) => (r.length === 1 ? r[0]! : createSplit('row', r)));
  return rowNodes.length === 1 ? rowNodes[0]! : createSplit('column', rowNodes);
}

export function walkPanels(node: LayoutNode, visit: (p: PanelNode) => void): void {
  if (node.kind === 'panel') {
    visit(node);
    return;
  }
  for (const child of node.children) walkPanels(child, visit);
}

export function panelCount(node: LayoutNode): number {
  let n = 0;
  walkPanels(node, () => n++);
  return n;
}
