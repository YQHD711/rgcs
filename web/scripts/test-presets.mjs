/**
 * 预设布局的密度回归（跑法：pnpm test / node --test scripts/test-presets.mjs）。
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { createServer } from 'vite';

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, '..');

/**
 * 为什么要过一遍 Vite：presets.ts 里的 import 不带扩展名（'./layout'），
 * 这是 Vite/TS 的写法，Node 的 ESM 解析器不认。用 Vite 的 SSR 加载器
 * 才能原样吃下源码，而不是为了测试去改生产代码的 import 风格。
 */
const vite = await createServer({ root, logLevel: 'error', server: { middlewareMode: true }, appType: 'custom' });
const { PRESETS, PRESET_GROUPS, presetById, presetsInGroup } = await vite.ssrLoadModule('/src/studio/presets.ts');

/**
 * 断言按**手机横屏的实际可用区**算，不再按 1920×1040 桌面算。
 *
 * 手机是横屏用的（Android 壳锁 sensorLandscape）。896×414 的横屏视口：
 * 顶栏 40、工作区四边留白 8、最多 3 条 6 px 的分隔条 ——
 * 面板能用的区域约 884×356。预设的唯一形态是「一屏网格」，所以只需要这两个数。
 */
const VIEW_W = 884;
const VIEW_H = 356;
/** 一块面板的下限：标题栏 26 + 两行正文 + 留白；宽度够放四个汉字标题。 */
const MIN_CELL_W = 240;
const MIN_CELL_H = 140;

const results = [];
function check(name, fn) {
  try {
    fn();
    results.push(['PASS', name]);
  } catch (err) {
    results.push(['FAIL', name, err && err.message ? err.message : String(err)]);
  }
}

function flatten(node, w, h, path = '') {
  if (node.kind === 'panel') return [{ type: node.type, w, h, path: path + '/' + node.type, config: node.config }];
  const out = [];
  let sum = 0;
  for (const s of node.sizes) sum += s;
  const total = sum > 0 ? sum : node.children.length;
  node.children.forEach((child, i) => {
    const share = (node.sizes[i] ?? 0) / total;
    const cw = node.direction === 'row' ? w * share : w;
    const ch = node.direction === 'column' ? h * share : h;
    out.push(...flatten(child, cw, ch, path + '/' + (node.direction === 'row' ? 'R' : 'C') + i));
  });
  return out;
}

check('预设 id / 名称 / 分组都合法且唯一', () => {
  const ids = new Set();
  const names = new Set();
  for (const p of PRESETS) {
    assert.ok(p.id !== '', '预设 id 不能为空');
    assert.ok(!ids.has(p.id), '重复的预设 id：' + p.id);
    ids.add(p.id);
    assert.ok(!names.has(p.name), '重复的预设名（下拉按 name 反查 id）：' + p.name);
    names.add(p.name);
    assert.ok(PRESET_GROUPS.includes(p.group), p.id + ' 的分组不在 PRESET_GROUPS 里：' + p.group);
    assert.ok(p.summary.length > 0, p.id + ' 缺 summary');
  }
});

check('presetById / presetsInGroup 与声明一致', () => {
  const total = PRESET_GROUPS.reduce((n, g) => n + presetsInGroup(g).length, 0);
  assert.equal(total, PRESETS.length, '有预设没落进任何分组');
  for (const p of PRESETS) assert.equal(presetById(p.id), p);
});

for (const preset of PRESETS) {
  check(preset.name + '：2–6 块面板', () => {
    const doc = preset.build();
    assert.equal(doc.name, preset.name, 'doc.name 必须等于预设名，否则下拉认不出来');
    const panels = flatten(doc.root, VIEW_W, VIEW_H);
    // 下限 2 而不是 3：IMU 校准这类页面只有两张"照着摆"的大图，
    // 硬凑第三块只会把图压小。上限才是这条规则要守的东西。
    assert.ok(panels.length >= 2, '面板太少：' + panels.length);
    assert.ok(panels.length <= 6, '面板太多：' + panels.length + ' — ' + panels.map((p) => p.type).join(', '));
  });

  check(preset.name + '：一屏网格（最多 2 层 split、每行最多 3 列）', () => {
    const walk = (node, depth, path) => {
      if (node.kind === 'panel') return;
      assert.ok(node.children.length >= 2, '单孩子 split 会多出一条分隔条：' + path);
      assert.ok(node.children.length <= 3, '一个 split 分 ' + node.children.length + ' 格太碎：' + path);
      assert.equal(node.sizes.length, node.children.length, 'sizes 与 children 数量不一致：' + path);
      assert.ok(depth <= 2, '一屏网格最多 2 层（行 → 列）：' + path);
      if (depth === 1) {
        assert.equal(node.direction, 'row', '第一层（行容器）下面应该直接排面板：' + path);
      }
      for (const c of node.children) walk(c, depth + 1, path + '/' + c.id);
    };
    walk(preset.build().root, 0, preset.id);
  });

  check(preset.name + '：一屏塞得下，每块 ≥ ' + MIN_CELL_W + '×' + MIN_CELL_H + ' px', () => {
    for (const p of flatten(preset.build().root, VIEW_W, VIEW_H)) {
      assert.ok(
        p.w >= MIN_CELL_W && p.h >= MIN_CELL_H,
        p.type +
          ' 在 ' +
          VIEW_W +
          '×' +
          VIEW_H +
          ' 的一屏里只有 ' +
          Math.round(p.w) +
          '×' +
          Math.round(p.h) +
          '（路径 ' +
          p.path +
          '）'
      );
    }
  });

  check(preset.name + '：每一层的份额都归一化', () => {
    const walk = (node) => {
      if (node.kind === 'panel') return;
      const sum = node.sizes.reduce((a, b) => a + b, 0);
      assert.ok(Math.abs(sum - 1) < 1e-6, 'sizes 之和是 ' + sum + '，应为 1');
      node.children.forEach(walk);
    };
    walk(preset.build().root);
  });

  check(preset.name + '：格子一律等分（同一行/列的份额相同）', () => {
    const walk = (node) => {
      if (node.kind === 'panel') return;
      const first = node.sizes[0];
      for (const s of node.sizes) {
        assert.ok(
          Math.abs(s - first) < 1e-9,
          '一屏网格应当等分，实际份额是 ' + node.sizes.map((x) => x.toFixed(3)).join(' / ')
        );
      }
      node.children.forEach(walk);
    };
    walk(preset.build().root);
  });
}

check('PX4 日志回顾预设：日志面板默认 PX4 日志来源 + PX4 飞行回顾，与 plot 同屏', () => {
  const p = presetById('px4-log');
  assert.ok(p, '缺少 px4-log 预设');
  assert.equal(p.name, 'PX4 日志回顾');
  assert.equal(p.group, '规划与数据');
  const doc = p.build();
  assert.equal(doc.name, 'PX4 日志回顾');
  const flat = flatten(doc.root, VIEW_W, VIEW_H);
  assert.equal(flat.length, 2, '应为 log + plot 两块');
  const log = flat.find((x) => x.type === 'log');
  const plot = flat.find((x) => x.type === 'plot');
  assert.ok(log && plot, '应有 log 与 plot');
  assert.equal(log.config.firmware, 'px4');
  assert.equal(log.config.analysisTool, 'px4_review');
  // 「日志分析」预设默认 ArduPilot 日志列表；PX4 回顾默认 PX4 列表
  const ap = presetById('log');
  assert.ok(ap);
  const apLog = flatten(ap.build().root, VIEW_W, VIEW_H).find((x) => x.type === 'log');
  assert.ok(apLog);
  assert.equal(apLog.config.firmware, 'ap');
});

check('每个注册面板都至少有一个预设收留', () => {
  const registrySrc = readFileSync(resolve(here, '../src/studio/registry.ts'), 'utf8');
  const pattern = /^\s{4}type: '([a-z0-9-]+)',/gm;
  const registered = new Set([...registrySrc.matchAll(pattern)].map((m) => m[1]));
  assert.ok(registered.size > 30, '注册表解析异常，只拿到 ' + registered.size + ' 个面板');

  const used = new Set();
  for (const preset of PRESETS) {
    for (const p of flatten(preset.build().root, VIEW_W, VIEW_H)) used.add(p.type);
  }

  // 旧自定义布局仍可用这两个独立面板，预设通过执行器分组访问它们。
  if (used.has('actuators')) {
    const source = readFileSync(resolve(here, '../src/studio/panels/ActuatorsPanel.svelte'), 'utf8');
    for (const [, type] of source.matchAll(/isPanelEnabled\('(def-[a-z-]+)'\)/g)) used.add(type);
  }
  const homeless = [...registered].filter((t) => !used.has(t));
  assert.deepEqual(homeless, [], '这些面板没有任何预设使用：' + homeless.join(', '));

  const unknown = [...used].filter((t) => !registered.has(t));
  assert.deepEqual(unknown, [], '预设里用了未注册的面板类型：' + unknown.join(', '));
});

check('围栏字段匹配 ArduPilot 位定义', () => {
  const fence = JSON.parse(readFileSync(resolve(root, 'src/studio/panels/defs/fence.json'), 'utf8'));
  const fields = fence.groups.flatMap((g) => g.items);
  const field = (id) => fields.find((item) => item.param === id);
  assert.deepEqual(field('FENCE_TYPE').bits.map((b) => b.text), ['最大高度', '圆形水平围栏', '多边形及圆形区域', '最小高度']);
  for (const [id, bit] of [['FENCE_RADIUS', 1], ['FENCE_ALT_MAX', 0], ['FENCE_ALT_MIN', 3]]) {
    assert.equal(field(id).requires[0].bit, bit);
  }
});

const { PointHistory } = await vite.ssrLoadModule('/src/studio/planning.ts');
check('地图点集编辑可以撤销、重做，分叉或同步后丢弃旧记录', () => {
  const history = new PointHistory();
  const points = [{ lat: 47, lon: 8 }];
  history.save(points);
  points[0] = { lat: 48, lon: 9 };
  const restored = history.step(points, false);
  assert.equal(restored[0].lat, 47);
  assert.deepEqual(history.step(restored, true), points);
  history.step(points, false);
  history.save([]);
  assert.equal(history.step([], true), undefined);
  history.clear();
  assert.equal(history.step([], false), undefined);
});

check('舵机和继电器由执行器内嵌，不再单设布局', () => {
  assert.equal(presetById('servo-relay'), undefined);
  const panels = flatten(presetById('hardware').build().root, VIEW_W, VIEW_H);
  assert.ok(panels.some(p => p.type === 'actuators'));
  assert.ok(!panels.some(p => p.type === 'def-servo' || p.type === 'def-relay'));
});

check('执行器和遥控各保留一个入口', () => {
  const doc = presetById('hardware').build();
  const types = JSON.stringify(doc.root);
  assert.equal(types.match(/"actuators"/g)?.length, 1);
  assert.ok(!types.includes('"def-motor"'));
  assert.equal(types.match(/"rc"/g)?.length, 1);
  assert.ok(!types.includes('"def-rc-input"'));
});

const failed = results.filter((r) => r[0] === 'FAIL');
for (const [status, name, msg] of results) {
  console.log(status + '  ' + name + (msg === undefined ? '' : '\n      ' + msg));
}
console.log('');
console.log(results.length - failed.length + '/' + results.length + ' 通过');
await vite.close();
process.exit(failed.length === 0 ? 0 : 1);
