/**
 * 面板边界门禁（docs/ARCHITECTURE.md §4）。
 *
 * 规则：
 *   1. 面板目录（studio/panels 与遗留的 src/panels）下的 .svelte/.ts 不得 import 另一个面板组件；
 *      跨面板复用必须显式列进 allowedComposition（合法复合面板 / 共享 DSL 渲染器 / 遗留包装）。
 *   2. 判定「面板组件」不只看文件名后缀：从 registry.ts 解析注册面板集合（含 lazy import），
 *      因此 dsl/PanelEditor.svelte 这类不以 Panel.svelte 结尾的注册组件同样受约束；
 *      位于 src 内、以 Panel.svelte 结尾的组件也按面板处理（覆盖尚未注册的旧组件）。
 *   3. 扫描 import/export ... from、side-effect import (import './x')、动态 import('...')；
 *      只检查相对路径（tsconfig 没有 path alias）。
 */
import { readdirSync, readFileSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const srcDir = join(root, 'web/src');
const panelDirs = [join(srcDir, 'studio/panels'), join(srcDir, 'panels')];

/**
 * 有意保留的跨面板复用。键是 `源 -> 目标`（相对仓库根、正斜杠）；
 * 新增项必须有理由，不能只为了“让门禁变绿”。
 */
const allowedComposition = new Set([
  // 有意复合面板：父组件只负责在独立子面板之间切换。
  'web/src/studio/panels/CalibPanel.svelte->web/src/studio/panels/AccelCalibPanel.svelte',
  'web/src/studio/panels/CalibPanel.svelte->web/src/studio/panels/CompassCalibPanel.svelte',
  'web/src/studio/panels/FirmwarePanel.svelte->web/src/studio/panels/DfuPanel.svelte',
  // 配置区直接复用声明式渲染器：一份 defs/*.json 驱动，写入走 params.set。
  'web/src/studio/panels/CalibPanel.svelte->web/src/studio/panels/dsl/PanelEditor.svelte',
  'web/src/studio/panels/ActuatorsPanel.svelte->web/src/studio/panels/dsl/PanelEditor.svelte',
  'web/src/studio/panels/RcPanel.svelte->web/src/studio/panels/dsl/PanelEditor.svelte',
  // 遗留兼容包装：TablePanel 只是 TelemetryPanel 的壳（TelemetryPanel 在旧目录 src/panels）。
  'web/src/studio/panels/TablePanel.svelte->web/src/panels/TelemetryPanel.svelte'
]);

const toPosix = (p) => p.split(sep).join('/');
const relToRoot = (p) => toPosix(relative(root, p));

/** 从 registry.ts 解析注册面板组件（静态 import + lazy import），返回相对仓库根的路径。 */
function registeredPanelSet() {
  const registryPath = join(srcDir, 'studio/registry.ts');
  const registry = readFileSync(registryPath, 'utf8');
  const out = new Set();
  for (const m of registry.matchAll(/import\s+\w+\s+from\s+['"]\.\/panels\/([^'"]+\.svelte)['"]/g)) {
    out.add(relToRoot(join(srcDir, 'studio/panels', m[1])));
  }
  for (const m of registry.matchAll(/import\s*\(\s*['"]\.\/panels\/([^'"]+\.svelte)['"]\s*\)/g)) {
    out.add(relToRoot(join(srcDir, 'studio/panels', m[1])));
  }
  return out;
}

function walk(dir, out) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) walk(path, out);
    else if (/\.(svelte|ts)$/.test(entry.name)) out.push(path);
  }
}

/** 提取所有可能指向组件的相对导入；kind 仅用于报错时说明写法。 */
function importsOf(src) {
  const out = [];
  const add = (spec, kind) => out.push({ spec, kind });
  // import x from '...' / import type x from '...' / export { x } from '...' / export * from '...'
  for (const m of src.matchAll(/\bfrom\s+['"]([^'"]+)['"]/g)) add(m[1], 'static/export-from');
  // side-effect import：import './x.svelte'
  for (const m of src.matchAll(/\bimport\s+['"]([^'"]+)['"]/g)) add(m[1], 'side-effect import');
  // 动态 import('./x.svelte')
  for (const m of src.matchAll(/\bimport\s*\(\s*['"]([^'"]+)['"]\s*\)/g)) add(m[1], 'dynamic import');
  return out;
}

const registered = registeredPanelSet();
const files = [];
for (const dir of panelDirs) walk(dir, files);

const violations = new Set();
for (const file of files) {
  const src = readFileSync(file, 'utf8');
  for (const { spec, kind } of importsOf(src)) {
    if (!spec.startsWith('.')) continue;
    const target = resolve(dirname(file), spec.split(/[?#]/)[0]);
    if (target === file) continue;
    const targetRel = relToRoot(target);
    const insideSrc = target.startsWith(`${srcDir}${sep}`);
    const isPanelTarget = registered.has(targetRel) || (insideSrc && /Panel\.svelte$/.test(target));
    if (!isPanelTarget) continue;
    const fromRel = relToRoot(file);
    if (allowedComposition.has(`${fromRel}->${targetRel}`)) continue;
    violations.add(`${fromRel} imports ${targetRel} (${kind})`);
  }
}

if (violations.size) {
  console.error(
    `发现面板之间的直接依赖（请移到 studio feed/store 或共享组件；合法复用请显式加入 allowedComposition）：\n` +
      [...violations].join('\n')
  );
  process.exitCode = 1;
} else {
  console.log(
    `面板边界检查通过（${files.length} 个 Svelte/TS 文件；注册面板 ${registered.size} 个；显式豁免 ${allowedComposition.size} 条）`
  );
}
