/**
 * 已保存布局的**面板类型迁移**。
 *
 * 为什么需要：布局存在 localStorage（以及分享链接）里，里面写的是面板 type。
 * 我们合并/删除面板之后，用户的存档里还留着旧 type —— 打开就是一块
 * 「未知面板类型」，数据在但用不了。
 *
 * 两道处理，缺一不可：
 *
 *   1. `registry.ts` 的 `PANEL_ALIASES` —— 兜底。任何来源（旧存档、别人给的
 *      分享链接、Android 上的旧安装）里出现旧 type 时，`getPanel()` 都能
 *      查到对应的新面板，**绝不会出现空白块**。
 *   2. 本文件的迁移 —— 把旧 type **换掉**。因为三个旧面板合并成同一个 `calib`，
 *      只靠别名会让一列里出现三块一模一样的面板。这里按顺序换成不同面板，
 *      并写回存档（只迁移一次）。
 *
 * 迁移是幂等的：跑第二次时已经没有旧 type，`changed` 为 false。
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
import type { LayoutDoc, LayoutNode } from './types';
import { getPanel, PANELS } from './registry';
import { newId, normalizeSizes } from './layout';

/**
 * 旧 type -> 候选新 type（按优先级）。
 *
 * 选这些候选的理由：传感器调校这一页本来就该有「EKF 状态」（校准有没有被接受要看它）
 * 与「消息速率」（校准过程中流断了要能看见）。
 */
const REPLACEMENTS: Record<string, string[]> = {
  'def-compass': ['calib', 'def-ekf', 'def-stream-rates'],
  'def-airspeed': ['def-ekf', 'def-stream-rates', 'calib'],
  'def-battery': ['def-stream-rates', 'def-failsafe', 'def-ekf'],
  // 声明式电机测试与 motortest 重复，已删除；旧存档换到专用的那个
  'def-motor-test': ['actuators'],
  // 通用「可选定义」面板删除：旧布局换成参数面板（能看能改所有参数）
  panel: ['params', 'def-ekf', 'table'],
  // 电机测试已并入执行器页面
  motortest: ['actuators'],
  'def-motor': ['actuators'],
  'def-rc-input': ['rc'],
  'rc-live': ['rc'],
  // 姿态控制（角度环增益）已并入「PID 调参」：外环与内环本来就要一起看，
  // 分两个面板只会让飞手来回切。
  //
  // **空数组 = 直接把这个面板从布局里摘掉**，不是换成 pid ——
  // 实测换成 pid 会让本来就开着 PID 面板的布局出现**两个一模一样的 PID 面板**。
  'def-attitude': []
};

const VALID = new Set(PANELS.map((p) => p.type));

/** 收集布局里已用的类型（跳过待迁移的旧类型），用于避免换出重复面板 */
function collect(node: LayoutNode, used: Set<string>): void {
  if (node.kind === 'panel') {
    if (REPLACEMENTS[node.type] === undefined) used.add(node.type);
    return;
  }
  for (const c of node.children) collect(c, used);
}

export function migrateLayout(doc: LayoutDoc): { doc: LayoutDoc; changed: boolean } {
  const used = new Set<string>();
  collect(doc.root, used);
  let changed = false;

  /**
   * 返回 `null` = 这个面板被**摘掉**（REPLACEMENTS 给空数组时）。
   *
   * 摘掉之后父 split 可能只剩一个孩子 —— 那就把这层 split 拆掉，
   * 让剩下的孩子直接顶上来（否则界面上会出现一条空荡荡的分隔条）。
   */
  const walk = (node: LayoutNode): LayoutNode | null => {
    if (node.kind === 'split') {
      const kept: LayoutNode[] = [];
      const keptSizes: number[] = [];
      node.children.forEach((child, i) => {
        const next = walk(child);
        if (next === null) return;
        kept.push(next);
        keptSizes.push(node.sizes[i] ?? 1 / node.children.length);
      });
      if (kept.length === 0) return null;
      if (kept.length === 1) return kept[0];
      if (kept.length === node.children.length) return { ...node, children: kept };
      // 比例重新归一化：少了一列之后剩下的要按原比例撑满
      const sum = keptSizes.reduce((a, b) => a + b, 0) || 1;
      return { ...node, children: kept, sizes: keptSizes.map((s) => s / sum) };
    }
    const candidates = REPLACEMENTS[node.type];
    if (candidates === undefined) return node;
    used.add(node.type);
    changed = true;
    if (candidates.length === 0) return null;
    if (candidates.length === 1 && used.has(candidates[0])) return null;
    const pick =
      candidates.find((c) => VALID.has(c) && !used.has(c)) ??
      candidates.find((c) => VALID.has(c)) ??
      // 理论上到不了这里（候选里都有合法类型）；真到了就退回第一个注册的面板，
      // 宁可显示别的东西，也不留一块「未知面板类型」。
      PANELS[0].type;
    used.add(pick);
    // config 也要清：旧面板的 config 是 { def: 'compass' }，对新面板没有意义
    const config =
      node.type === 'def-motor' ? { section: 'params' } : node.type === 'def-rc-input' ? { section: 'input' } : {};
    return { ...node, type: pick, config };
  };

  const root = walk(doc.root);
  const migrated = changed && root !== null ? { ...doc, root } : doc;
  // 旧类型迁移之后再做一次发行版可用性净化：禁用面板 / 未知类型不允许进入渲染层。
  const clean = sanitizeLayout(migrated);
  return { doc: clean.doc, changed: changed || clean.changed };
}

/**
 * 按当前发行版净化布局（纯函数式返回新 doc，changed 表示是否动过）：
 *   - getPanel(type) 查不到（禁用面板、未注册的旧类型）的 panel 节点剔除；
 *     别名链能落到启用面板的旧类型仍然可用（getPanel 内部走 resolveAlias）。
 *   - split 去掉空子节点；只剩一个孩子时折叠；多孩子按原份额重新归一化。
 *   - 整份布局都被裁空时替换成 PANELS[0] 的安全单面板（core/standard/extended 都是 hud），
 *     绝不留一个空 root 或白屏。
 */
export function sanitizeLayout(doc: LayoutDoc): { doc: LayoutDoc; changed: boolean } {
  let changed = false;
  const clean = (node: LayoutNode): LayoutNode | null => {
    if (node.kind === 'panel') {
      if (getPanel(node.type) !== undefined) return node;
      changed = true;
      return null;
    }
    const kept: LayoutNode[] = [];
    const sizes: number[] = [];
    node.children.forEach((child, i) => {
      const next = clean(child);
      if (next === null) return;
      kept.push(next);
      sizes.push(node.sizes[i] ?? 1 / node.children.length);
    });
    if (kept.length === 0) {
      changed = true;
      return null;
    }
    if (kept.length === node.children.length && kept.every((c, i) => c === node.children[i])) return node;
    changed = true;
    if (kept.length === 1) return kept[0]!;
    normalizeSizes(sizes);
    return { ...node, children: kept, sizes };
  };
  let root = clean(doc.root);
  if (root === null) {
    changed = true;
    const fallback = PANELS[0];
    if (fallback === undefined) throw new Error(tr('full.full-studio.panelMigration.noPanelsAreAvailableIn'));
    root = { kind: 'panel', id: newId('p'), type: fallback.type, config: { ...fallback.defaultConfig } };
  }
  return { doc: changed ? { ...doc, root } : doc, changed };
}
