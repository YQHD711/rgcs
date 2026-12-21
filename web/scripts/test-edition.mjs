/**
 * 三档发行版前端裁剪回归（node --test，随 pnpm test 一起跑）。
 *
 * 纯函数部分用清单直接驱动三档；另外用独立 Node + Vite SSR 进程验证
 * VITE_EDITION 真正注入到运行期（核心 / 标准 / 未设置默认）后的导出结果。
 */
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer } from 'vite';

const here = dirname(fileURLToPath(import.meta.url));
const webRoot = resolve(here, '..');
const repoRoot = resolve(webRoot, '..');
const manifest = JSON.parse(readFileSync(resolve(repoRoot, 'editions.json'), 'utf8'));
const registrySrc = readFileSync(resolve(webRoot, 'src/studio/registry.ts'), 'utf8');

const vite = await createServer({
  root: webRoot,
  logLevel: 'error',
  server: { middlewareMode: true },
  appType: 'custom'
});
after(async () => {
  await vite.close();
});

const edition = await vite.ssrLoadModule('/src/studio/edition.ts');
const layoutOps = await vite.ssrLoadModule('/src/studio/layout.ts');
const presets = await vite.ssrLoadModule('/src/studio/presets.ts');
const { RAW_PRESETS, PRESETS, PRESET_GROUPS, buildPresets, filterPresetForEdition } = presets;
const { cumulativePanels, resolveEdition, panelEnabledIn, atLeast, cumulativeDomains } = edition;

/** 与既有 test-presets 相同的源码提取方式：registry.ts 里 4 空格缩进的 type 字段就是全部静态定义 */
const registeredTypes = [...registrySrc.matchAll(/^\s{4}type: '([a-z0-9-]+)',/gm)].map((m) => m[1]);
const registeredSet = new Set(registeredTypes);

function panelTypes(node, out = []) {
  if (node.kind === 'panel') {
    out.push(node.type);
    return out;
  }
  for (const child of node.children) panelTypes(child, out);
  return out;
}

/** 合法 LayoutDoc：单面板或每个 split 至少 2 个孩子、sizes 数量匹配且正数归一化 */
function assertValidDoc(doc, label, enabled) {
  assert.equal(doc.version, 1, label + ' version');
  assert.ok(typeof doc.name === 'string' && doc.name.length > 0, label + ' name');
  const walk = (node, path, depth) => {
    assert.ok(node !== null && typeof node === 'object', label + path + ' 节点缺失');
    assert.ok(depth <= 12, label + path + ' 过深');
    if (node.kind === 'panel') {
      assert.equal(typeof node.id, 'string', label + ' panel id');
      assert.ok(typeof node.type === 'string' && node.type.length > 0, label + ' panel type');
      assert.ok(enabled.has(node.type), label + ' 含禁用面板：' + node.type);
      assert.ok(node.config !== null && typeof node.config === 'object', label + ' config');
      return;
    }
    assert.equal(node.kind, 'split', label + ' 未知节点');
    assert.ok(node.direction === 'row' || node.direction === 'column', label + ' direction');
    assert.ok(Array.isArray(node.children) && node.children.length >= 2, label + ' split 孩子少于 2');
    assert.equal(node.sizes.length, node.children.length, label + ' sizes 与孩子数量不一致');
    let sum = 0;
    for (const s of node.sizes) {
      assert.ok(Number.isFinite(s) && s > 0, label + ' size 非正/非有限');
      sum += s;
    }
    assert.ok(Math.abs(sum - 1) < 1e-9, label + ' sizes 未归一化：' + sum);
    node.children.forEach((child, i) => walk(child, path + '/' + i, depth + 1));
  };
  walk(doc.root, '', 0);
}

test('清单默认 extended；未知/空/未设置 id 一律回退 default', () => {
  assert.equal(manifest.default, 'extended');
  assert.equal(resolveEdition(manifest, 'extended').id, 'extended');
  assert.equal(resolveEdition(manifest, 'core').id, 'core');
  assert.equal(resolveEdition(manifest, 'standard').id, 'standard');
  for (const bad of [undefined, null, '', '   ', 'unknown', 'EXTENDED']) {
    assert.equal(resolveEdition(manifest, bad).id, 'extended', '非法 id 应回退 extended：' + String(bad));
  }
  const fake = {
    default: 'b',
    editions: [
      { id: 'a', name: 'A', panels: [] },
      { id: 'b', name: 'B', panels: ['x'] }
    ]
  };
  assert.equal(resolveEdition(fake, 'nope').id, 'b');
  assert.equal(resolveEdition(fake, 'a').id, 'a');
});

test('三档累计面板数 12 / 43 / 52，rtk / gnss / signing 全系标配，core 排除指定高级面板', () => {
  const sizes = Object.fromEntries(manifest.editions.map((e) => [e.id, cumulativePanels(manifest, e.id).size]));
  assert.deepEqual(sizes, { core: 12, standard: 43, extended: 52 });
  for (const id of ['core', 'standard', 'extended']) {
    assert.ok(cumulativePanels(manifest, id).has('gnss'), id + ' 缺少 gnss');
  }
  for (const id of ['core', 'standard', 'extended']) {
    assert.ok(cumulativePanels(manifest, id).has('rtk'), id + ' 缺少 rtk');
    assert.ok(cumulativePanels(manifest, id).has('signing'), id + ' 缺少 signing');
  }
  const core = cumulativePanels(manifest, 'core');
  for (const type of ['firmware', 'log', 'files', 'osd', 'console', 'pid', 'def-servo', 'video']) {
    assert.ok(!core.has(type), 'core 不应包含 ' + type);
  }
  const standard = cumulativePanels(manifest, 'standard');
  for (const type of core) assert.ok(standard.has(type), 'standard 应继承 core 的 ' + type);
  assert.ok(standard.has('video'), 'standard 应包含 video');
  assert.ok(standard.has('osd'), 'standard 应包含 OSD 屏幕面板');
  assert.ok(standard.has('files'), 'standard 应包含文件管理面板');
  const extended = cumulativePanels(manifest, 'extended');
  for (const type of standard) assert.ok(extended.has(type), 'extended 应继承 standard 的 ' + type);
  // 未设置 / 非法 id：pure 函数回退 extended，拿到全量 52
  assert.equal(cumulativePanels(manifest, undefined).size, 52);
  assert.equal(cumulativePanels(manifest, 'bogus').size, 52);
});

test('注册表每个静态面板 type 在清单中恰好被分配一次（新增面板漏分档会失败）', () => {
  assert.equal(new Set(registeredTypes).size, registeredTypes.length, 'registry.ts 有重复的 type 定义');
  assert.equal(registeredTypes.length, 52, '注册表静态定义数量异常：' + registeredTypes.length);
  const seen = new Map();
  for (const e of manifest.editions) {
    for (const type of e.panels) {
      assert.ok(!seen.has(type), '面板 ' + type + ' 被重复分配：' + seen.get(type) + ' 与 ' + e.id);
      seen.set(type, e.id);
    }
  }
  for (const type of registeredTypes) assert.ok(seen.has(type), '已注册面板漏分档：' + type);
  for (const type of seen.keys()) assert.ok(registeredSet.has(type), '清单包含未注册面板：' + type);
  assert.equal(seen.size, registeredTypes.length);
});

test('isPanelEnabled / editionAtLeast 的边界（纯函数，三档）', () => {
  for (const type of registeredTypes) {
    assert.ok(panelEnabledIn(manifest, 'core', type) === cumulativePanels(manifest, 'core').has(type));
  }
  assert.equal(panelEnabledIn(manifest, 'core', 'rtk'), true);
  assert.equal(panelEnabledIn(manifest, 'core', 'firmware'), false);
  assert.equal(panelEnabledIn(manifest, 'core', 'pid'), false);
  assert.equal(panelEnabledIn(manifest, 'standard', 'firmware'), true);
  assert.equal(panelEnabledIn(manifest, 'standard', 'log'), true);
  assert.equal(panelEnabledIn(manifest, 'standard', 'pid'), false);
  assert.equal(panelEnabledIn(manifest, 'standard', 'console'), false);
  assert.equal(panelEnabledIn(manifest, 'standard', 'def-servo'), false);
  assert.equal(panelEnabledIn(manifest, 'extended', 'def-servo'), true);

  assert.equal(atLeast(manifest, 'core', 'standard'), false);
  assert.equal(atLeast(manifest, 'core', 'extended'), false);
  assert.equal(atLeast(manifest, 'standard', 'standard'), true);
  assert.equal(atLeast(manifest, 'standard', 'extended'), false);
  assert.equal(atLeast(manifest, 'extended', 'standard'), true);
  assert.equal(atLeast(manifest, 'extended', 'extended'), true);
  // 未设置/非法 id 按 default=extended 判断；未知阈值视为未达到
  assert.equal(atLeast(manifest, undefined, 'extended'), true);
  assert.equal(atLeast(manifest, 'bogus', 'standard'), true);
  assert.equal(atLeast(manifest, 'extended', 'unknown-tier'), false);

  assert.deepEqual([...cumulativeDomains(manifest, 'core')], []);
  assert.ok(!cumulativeDomains(manifest, 'standard').has('domain-ai'));
  assert.ok(cumulativeDomains(manifest, 'standard').has('domain-firmware'));
  assert.ok(cumulativeDomains(manifest, 'extended').has('domain-ai'));
  assert.ok(cumulativeDomains(manifest, 'extended').has('domain-recorder'));
});

test('默认（未设 VITE_EDITION）运行期发行版为 extended，全量启用', () => {
  if (process.env.VITE_EDITION === undefined) {
    assert.equal(edition.EDITION_ID, 'extended');
    assert.equal(edition.EDITION_NAME, '拓展版');
    assert.equal(edition.EDITION_ENGLISH, 'Extended');
    assert.equal(edition.enabledPanelTypes.size, 52);
    assert.equal(edition.isExtendedEdition, true);
    assert.equal(edition.isCoreEdition, false);
    assert.equal(edition.editionAtLeast('standard'), true);
    assert.equal(edition.editionAtLeast('extended'), true);
    for (const type of registeredTypes) assert.equal(edition.isPanelEnabled(type), true, type);
    assert.equal(edition.isDomainEnabled('domain-ai'), true);
  }
});

test('预设完整定义保留 20 套；extended 默认导出一套不少且行为不变', () => {
  assert.equal(RAW_PRESETS.length, 20);
  assert.equal(PRESETS.length, 20);
  assert.deepEqual(
    PRESETS.map((p) => p.id),
    RAW_PRESETS.map((p) => p.id)
  );
  for (let i = 0; i < RAW_PRESETS.length; i++) {
    const p = PRESETS[i];
    assert.equal(p.name, RAW_PRESETS[i].name);
    assert.equal(p.group, RAW_PRESETS[i].group);
    assert.equal(p.summary, RAW_PRESETS[i].summary);
    const doc = p.build();
    assertValidDoc(doc, 'extended/' + p.id, new Set(registeredTypes));
    // 旧行为 = raw → dropHudWhenMapPresent → toFitGrid；extended 默认导出的面板顺序应完全一致
    const legacyRoot = layoutOps.toFitGrid(presets.dropHudWhenMapPresent(RAW_PRESETS[i].build().root));
    assert.deepEqual(panelTypes(doc.root), panelTypes(legacyRoot), p.id + ' 全量行为应不变');
  }
});

for (const id of ['core', 'standard', 'extended']) {
  test('按清单裁剪预设：' + id + ' 无禁用面板、产物合法、至少有一套可用', () => {
    const enabled = cumulativePanels(manifest, id);
    const built = buildPresets(RAW_PRESETS, (type) => enabled.has(type));
    assert.ok(built.length > 0, id + ' 至少应有一套可用预设');
    if (id === 'extended') assert.equal(built.length, 20);
    // 顺序是原定义的子序列，元数据不变
    let cursor = -1;
    for (const p of built) {
      const idx = RAW_PRESETS.findIndex((r) => r.id === p.id);
      assert.ok(idx > cursor, id + ' 预设顺序被改变：' + p.id);
      cursor = idx;
      const raw = RAW_PRESETS[idx];
      assert.equal(p.name, raw.name);
      assert.equal(p.group, raw.group);
      assert.equal(p.summary, raw.summary);
      const doc = p.build();
      assert.equal(doc.name, p.name);
      assertValidDoc(doc, id + '/' + p.id, enabled);
      const types = panelTypes(doc.root);
      assert.ok(types.length >= 1, id + '/' + p.id + ' 不应为空布局');
      for (const type of types) assert.ok(enabled.has(type), id + '/' + p.id + ' 残留禁用面板 ' + type);
      // 再 build 一次仍是合法且独立的树
      assertValidDoc(p.build(), id + '/' + p.id + '（二次）', enabled);
    }
    // 仍有预设的分组保持 PRESET_GROUPS 的相对顺序，不出现空组
    const activeGroups = [...new Set(built.map((p) => p.group))];
    assert.deepEqual(
      activeGroups,
      PRESET_GROUPS.filter((g) => built.some((p) => p.group === g))
    );
    assert.deepEqual(
      built.map((p) => p.id),
      RAW_PRESETS.filter((p) => built.some((b) => b.id === p.id)).map((p) => p.id)
    );
  });
}

test('core 下至少 flight 可用；全禁用预设被剔除；剔除禁用节点后 split 折叠且 sizes 重新归一化', () => {
  const enabled = cumulativePanels(manifest, 'core');
  const built = buildPresets(RAW_PRESETS, (type) => enabled.has(type));
  assert.ok(built.some((p) => p.id === 'flight'));
  // core 没有 pid/spectrum/streamrates/joystick/console/def-servo/def-relay → 这些全禁用预设应消失
  for (const gone of ['imu', 'safety']) {
    assert.ok(!built.some((p) => p.id === gone), gone + ' 只含禁用面板，应被剔除');
  }
  const allOff = filterPresetForEdition(RAW_PRESETS[0], () => false);
  assert.equal(allOff, null);
  // 假清单：只启用 map，flight 的 split 去掉禁用兄弟后只剩单面板（split 应折叠）
  const fakeManifest = { default: 'tiny', editions: [{ id: 'tiny', name: 'Tiny', panels: ['map'] }] };
  const tiny = cumulativePanels(fakeManifest, 'tiny');
  const tinyPresets = buildPresets(RAW_PRESETS, (type) => tiny.has(type));
  assert.ok(tinyPresets.length > 0);
  for (const p of tinyPresets) {
    const doc = p.build();
    assertValidDoc(doc, 'tiny/' + p.id, tiny);
    assert.deepEqual(panelTypes(doc.root), ['map'], 'tiny/' + p.id);
    assert.equal(doc.root.kind, 'panel', '只含一个面板时 split 应折叠掉');
  }
});

test('registry 的静态组件 import 全部用于静态面板；非 core 面板只在分档动态表里', () => {
  const staticImports = [...registrySrc.matchAll(/^import\s+([A-Za-z0-9_$]+)\s+from\s+'\.\/panels\/([^']+)';$/gm)].map(
    (m) => ({
      name: m[1],
      file: m[2]
    })
  );
  const staticComponents = [...registrySrc.matchAll(/^\s+component:\s+([A-Za-z0-9_$]+)/gm)].map((m) => m[1]);
  assert.deepEqual(
    staticImports.map((i) => i.name).sort(),
    [...new Set(staticComponents)].sort(),
    'registry 的静态面板 import 必须与静态 component 一一对应（不能有漏网的非 core 静态 import）'
  );
  // 每个非 core 面板条目都必须有且只有一条 lazyPanel(() => import(...)) 的 loader 行。
  const dynamicLoaders = [
    ...registrySrc.matchAll(/^\s+'?([a-z0-9-]+)'?: lazyPanel\(\(\) => import\('\.\/panels\/[^']+'\)\),?$/gm)
  ].map((m) => m[1]);
  const coreSet = cumulativePanels(manifest, 'core');
  const nonCore = registeredTypes.filter((t) => !coreSet.has(t));
  assert.deepEqual(
    dynamicLoaders.slice().sort(),
    nonCore.slice().sort(),
    '分档 loader 表的键集合必须等于 editions.json 的非 core 面板集合'
  );
  assert.equal(new Set(dynamicLoaders).size, dynamicLoaders.length, '分档 loader 表有重复键');
  // core 面板保持静态 import，不得有动态 loader。
  for (const t of coreSet) assert.ok(!dynamicLoaders.includes(t), 'core 面板不应出现在懒加载表：' + t);
});

/** 独立进程里用真实 Vite SSR 加载，检验 VITE_EDITION 注入后的运行期导出与注册表/预设视图 */
function loadRuntime(editionId) {
  const probe = [
    "import { createServer } from 'vite';",
    'const vite = await createServer({ root: process.cwd(), logLevel: "error", server: { middlewareMode: true }, appType: "custom" });',
    'try {',
    '  const ed = await vite.ssrLoadModule("/src/studio/edition.ts");',
    '  const reg = await vite.ssrLoadModule("/src/studio/registry.ts");',
    '  const pr = await vite.ssrLoadModule("/src/studio/presets.ts");',
    '  const pm = await vite.ssrLoadModule("/src/studio/panelMigration.ts");',
    '  const badType = ["firmware", "pid", "def-servo"].find((t) => !ed.isPanelEnabled(t)) ?? "removed-panel-x";',
    '  const mkPanel = (id, type) => ({ kind: "panel", id, type, config: {} });',
    '  const typesOf = (root) => { const out = []; const walkTypes = (n) => { if (n.kind === "panel") out.push(n.type); else n.children.forEach(walkTypes); }; walkTypes(root); return out; };',
    '  const sizesOk = (n) => n.kind === "panel" ? true : n.children.length >= 2 && n.sizes.length === n.children.length && Math.abs(n.sizes.reduce((a, b) => a + b, 0) - 1) < 1e-9 && n.children.every(sizesOk);',
    '  if (reg.getPanel("actuators")) {',
    '    const old = mkPanel("old", "def-motor");',
    '    const single = pm.migrateLayout({ version: 1, name: "旧电机", root: old }).doc.root;',
    '    if (single.type !== "actuators" || single.config.section !== "params") throw Error("电机参数迁移失败");',
    '    const merged = pm.migrateLayout({ version: 1, name: "合并", root: { kind: "split", id: "pair", direction: "row", sizes: [0.5, 0.5], children: [old, mkPanel("keep", "actuators")] } });',
    '    if (merged.doc.root.id !== "keep" || pm.migrateLayout(merged.doc).changed) throw Error("执行器未去重");',
    '  }',
    '  if (reg.getPanel("rc")) {',
    '    const old = mkPanel("input", "def-rc-input");',
    '    const single = pm.migrateLayout({ version: 1, name: "遥控输入", root: old }).doc.root;',
    '    if (single.type !== "rc" || single.config.section !== "input") throw Error("遥控输入迁移失败");',
    '    const pair = { kind: "split", sizes: [0.5, 0.5], children: [old, mkPanel("keep", "rc")] };',
    '    if (pm.migrateLayout({ root: pair }).doc.root.id !== "keep") throw Error("遥控未去重");',
    '  }',
    '  const mixedMig = pm.migrateLayout({ version: 1, name: "跨档布局", root: { kind: "split", id: "r", direction: "row", sizes: [0.6, 0.3, 0.1], children: [mkPanel("a", "hud"), mkPanel("b", badType), mkPanel("c", "map")] } });',
    '  const badMig = pm.migrateLayout({ version: 1, name: "全禁用", root: { kind: "split", id: "s", direction: "row", sizes: [0.5, 0.5], children: [mkPanel("d", badType), mkPanel("e", badType)] } });',
    '  const mixedTypes = typesOf(mixedMig.doc.root);',
    '  const badTypes = typesOf(badMig.doc.root);',
    '  const migration = { badType, mixedChanged: mixedMig.changed, mixedTypes, mixedAllEnabled: mixedTypes.every((t) => ed.isPanelEnabled(t)), mixedSizesOk: sizesOk(mixedMig.doc.root), badChanged: badMig.changed, badTypes, badAllEnabled: badTypes.every((t) => ed.isPanelEnabled(t)) };',
    '  const wrong = [];',
    '  for (const p of pr.PRESETS) {',
    '    const walk = (n) => { if (n.kind === "panel") { if (!ed.isPanelEnabled(n.type)) wrong.push(n.id + "/" + p.id + ":" + n.type); } else n.children.forEach(walk); };',
    '    walk(p.build().root);',
    '  }',
    '  console.log("EDITION_RESULT=" + JSON.stringify({',
    '    id: ed.EDITION_ID, name: ed.EDITION_NAME, english: ed.EDITION_ENGLISH,',
    '    panels: reg.PANELS.length, panelTypes: reg.PANELS.map((p) => p.type), groups: reg.PANEL_GROUPS,',
    '    groupCounts: Object.fromEntries(reg.PANEL_GROUPS.map((g) => [g, reg.PANELS.filter((p) => p.group === g).length])),',
    '    allEnabled: reg.PANELS.every((p) => ed.isPanelEnabled(p.type)),',
    '    byTypeSize: reg.PANELS.filter((p) => reg.getPanel(p.type) === p).length,',
    '    panelKinds: reg.PANELS.map((p) => ({ t: p.type, c: !!p.component, l: !!p.loader })),',
    '    allKinds: reg.ALL_PANELS.map((p) => ({ t: p.type, c: !!p.component, l: !!p.loader, enabled: ed.isPanelEnabled(p.type) })),',
    '    presetIds: pr.PRESETS.map((p) => p.id), wrong,',
    '    atStandard: ed.editionAtLeast("standard"), atExtended: ed.editionAtLeast("extended"),',
    '    core: ed.isCoreEdition, standard: ed.isStandardEdition, extended: ed.isExtendedEdition,',
    '    ai: ed.isDomainEnabled("domain-ai"),',
    '    enabledSize: ed.enabledPanelTypes.size,',
    '    aliasPanel: reg.getPanel("panel")?.type ?? null,',
    '    aliasMotor: reg.getPanel("motortest")?.type ?? null,',
    '    migration,',
    '  }));',
    '} finally { await vite.close(); }'
  ].join('\n');
  const env = { ...process.env };
  if (editionId === undefined) delete env.VITE_EDITION;
  else env.VITE_EDITION = editionId;
  const r = spawnSync(process.execPath, ['--input-type=module', '-e', probe], {
    cwd: webRoot,
    env,
    encoding: 'utf8',
    timeout: 60000
  });
  assert.equal(r.status, 0, '探测进程失败（' + String(editionId) + '）：' + String(r.stderr || r.stdout));
  const line = String(r.stdout)
    .split(/\r?\n/)
    .find((l) => l.startsWith('EDITION_RESULT='));
  assert.ok(line, '探测进程没有输出结果：' + String(r.stdout) + String(r.stderr));
  return JSON.parse(line.slice('EDITION_RESULT='.length));
}

test('运行期 VITE_EDITION 三档：EDITION_ID / enabled 数量 / editionAtLeast / registry / 预设实际过滤', () => {
  const expectations = [
    { env: undefined, id: 'extended', size: 52, presets: 20, atStandard: true, atExtended: true, ai: true },
    { env: 'core', id: 'core', size: 12, presets: null, atStandard: false, atExtended: false, ai: false },
    { env: 'standard', id: 'standard', size: 43, presets: null, atStandard: true, atExtended: false, ai: false },
    { env: 'extended', id: 'extended', size: 52, presets: 20, atStandard: true, atExtended: true, ai: true },
    { env: 'invalid-edition', id: 'extended', size: 52, presets: 20, atStandard: true, atExtended: true, ai: true }
  ];
  const presetCounts = new Map();
  // 从 editions.json 推导每档增量：core 静态组件 / standard 新增 / extended 新增。
  const corePanelSet = cumulativePanels(manifest, 'core');
  const standardPanelSet = cumulativePanels(manifest, 'standard');
  const standardDelta = [...standardPanelSet].filter((t) => !corePanelSet.has(t));
  const extendedDelta = [...cumulativePanels(manifest, 'extended')].filter((t) => !standardPanelSet.has(t));
  const coreComponents = [...corePanelSet].sort();
  for (const exp of expectations) {
    const got = loadRuntime(exp.env);
    const label = 'VITE_EDITION=' + String(exp.env);
    assert.equal(got.id, exp.id, label);
    assert.equal(got.enabledSize, exp.size, label);
    assert.equal(got.panels, exp.size, label + ' registry PANELS 数量');
    assert.equal(got.allEnabled, true, label);
    assert.equal(got.byTypeSize, exp.size, label + ' getPanel 应命中过滤后的索引');
    // 组件拆分契约：core 面板同步静态；非 core 面板只有按档保留的 loader。
    // core 构建不得带任何 loader，standard 构建只有 standard 增量的 loader；
    // 未设置 / 非法 id 回退 extended 全量，因此同样保留两档增量的 loader。
    const expectedLoaders =
      exp.id === 'core' ? [] : exp.id === 'standard' ? standardDelta : [...standardDelta, ...extendedDelta];
    assert.deepEqual(
      got.panelKinds
        .filter((p) => p.c)
        .map((p) => p.t)
        .sort(),
      coreComponents,
      label + ' 静态 component 应恰为 core 面板'
    );
    assert.deepEqual(
      got.panelKinds
        .filter((p) => p.l)
        .map((p) => p.t)
        .sort(),
      [...expectedLoaders].sort(),
      label + ' 按需 loader 集合应与 editions.json 的增量分档一致'
    );
    assert.equal(
      got.panelKinds.every((p) => p.c !== p.l),
      true,
      label + ' 每个启用面板必须恰有 component / loader 之一'
    );
    assert.equal(
      got.allKinds.filter((p) => !p.enabled).every((p) => !p.c && !p.l),
      true,
      label + ' 未启用面板的定义里不应残留静态组件或 loader'
    );
    assert.deepEqual(got.wrong, [], label + ' 预设残留禁用面板');
    assert.ok(got.presetIds.length > 0, label + ' 至少一套可用预设');
    // core（12 项，含新增 gnss/signing）仍不含任何 def-* 声明式面板；其它档位才出现「声明式面板」分组
    assert.equal(got.groups.includes('声明式面板'), exp.id !== 'core', label + ' core 不应出现声明式面板分组');
    for (const g of got.groups) assert.ok(got.groupCounts[g] > 0, label + ' 空分组 ' + g);
    assert.equal(got.atStandard, exp.atStandard, label + ' editionAtLeast(standard)');
    assert.equal(got.atExtended, exp.atExtended, label + ' editionAtLeast(extended)');
    assert.equal(got.core, exp.id === 'core', label);
    assert.equal(got.standard, exp.id === 'standard', label);
    assert.equal(got.extended, exp.id === 'extended', label);
    assert.equal(got.ai, exp.ai, label + ' domain-ai');
    // 别名：panel→params 始终落到启用面板；motortest→actuators 只在 actuators 启用的档位可用
    assert.equal(got.aliasPanel, 'params', label + ' panel 别名应落到启用的 params');
    assert.equal(
      got.aliasMotor,
      exp.id === 'core' ? null : 'actuators',
      label + ' motortest 别名应按 actuators 是否启用决定'
    );
    // 跨档布局净化：禁用/未知面板被剔除，split 重新归一化；全禁用布局兜底成 PANELS[0]（hud）
    assert.equal(got.migration.mixedChanged, true, label + ' 混合布局应被净化');
    assert.deepEqual(got.migration.mixedTypes, ['hud', 'map'], label + ' 混合布局只留启用面板');
    assert.equal(got.migration.mixedAllEnabled, true, label);
    assert.equal(got.migration.mixedSizesOk, true, label + ' split sizes 应重新归一化');
    assert.equal(got.migration.badChanged, true, label + ' 全禁用布局应被兜底');
    assert.deepEqual(got.migration.badTypes, ['hud'], label + ' 全禁用布局兜底为 hud');
    assert.equal(got.migration.badAllEnabled, true, label);
    if (exp.id !== 'extended') assert.ok(!got.migration.badType.startsWith('removed'), label);
    if (exp.presets !== null) assert.equal(got.presetIds.length, exp.presets, label);
    presetCounts.set(exp.id, got.presetIds);
    // 运行期 PRESETS 与实际启用集合的纯函数构建结果一致
    const enabled = cumulativePanels(manifest, exp.id);
    const expectedIds = buildPresets(RAW_PRESETS, (type) => enabled.has(type)).map((p) => p.id);
    assert.deepEqual(got.presetIds, expectedIds, label + ' 预设列表应与清单派生结果一致');
  }
  // core 与 standard 的预设是 extended 全量的保留子序列
  const ext = presetCounts.get('extended');
  for (const tier of ['core', 'standard']) {
    const list = presetCounts.get(tier);
    let pos = -1;
    for (const id of list) {
      const idx = ext.indexOf(id);
      assert.ok(idx > pos, tier + ' 预设顺序异常：' + id);
      pos = idx;
    }
  }
});
