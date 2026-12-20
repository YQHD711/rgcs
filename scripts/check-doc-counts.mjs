/**
 * 文档里的数量必须与源码真值一致。
 *
 * ## 为什么需要它
 *
 * 面板数、声明式定义数、预设数在 README / SUMMARY / DEVELOPMENT / ACCEPTANCE /
 * PANEL_DSL 里各写了一遍，靠人工同步。已经漂移过四轮（24 / 32 / 35 / 39 / 40
 * 五个版本同时存在于仓库里，见 `docs/AUDIT-2026-12-13.md`）。
 *
 * 做法：从源码读**真值**（`registry.ts` 的 `PANELS`、`defs/*.json` 的文件数、
 * `presets.ts` 的预设条目），再对文档里固定句式的数字做断言。
 * 锚点消失（文档改版）也报错 —— 静默跳过等于门禁失效。
 *
 * 跑法：`node scripts/check-doc-counts.mjs`
 */

import { readdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const read = (p) => readFileSync(join(root, p), 'utf8');

const registrySrc = read('web/src/studio/registry.ts');
const presetsSrc = read('web/src/studio/presets.ts');

/** 真值：完整面板目录 `ALL_PANELS`（未按发行版过滤）数组里的 `type: 'xxx'` 条目数；文档计数描述的是全量能力，发行版过滤是运行期视图。 */
const panelsAt = registrySrc.indexOf('export const ALL_PANELS');
const panelsBlock = registrySrc.slice(panelsAt >= 0 ? panelsAt : registrySrc.indexOf('export const PANELS'));
const panelCount = [...panelsBlock.matchAll(/^\s{4}type: '([^']+)'/gm)].length;
/** 真值：其中 `def-*` 的注册项数。 */
const defRegistered = new Set(
  [...panelsBlock.matchAll(/^\s{4}type: '(def-[^']+)'/gm)].map((m) => m[1])
).size;
/** 真值：`defs/*.json` 文件数（有些定义已不再注册成独立面板）。 */
const defFiles = readdirSync(join(root, 'web/src/studio/panels/defs')).filter((f) =>
  f.endsWith('.json')
).length;
/** 真值：`presets.ts` 里 `id: 'xxx'` 的预设条目数。 */
const presetCount = [...presetsSrc.matchAll(/^\s{4}id: '([^']+)'/gm)].length;

const truth = { panelCount, defRegistered, defFiles, presetCount };
if (panelCount === 0 || presetCount === 0 || defFiles === 0) {
  console.error('[fail] 真值解析出 0 —— 正则与源码结构对不上了，先修脚本');
  process.exit(1);
}

/**
 * 断言表：{ 文件, 正则（第 1 个捕获组是文档里的数字）, 取哪个真值, 说明 }。
 *
 * 只钉**固定句式**。文档改版导致锚点消失时报错，而不是悄悄少查一项。
 */
const ASSERTS = [
  {
    file: 'README.md',
    re: /\*\*(\d+) 个面板\*\*（含/,
    want: 'panelCount',
    what: '面板总数'
  },
  {
    file: 'README.md',
    re: /含 (\d+) 个声明式项/,
    want: 'defRegistered',
    what: '已注册的声明式面板数'
  },
  {
    file: 'README.md',
    re: /(\d+) 套预设布局/,
    want: 'presetCount',
    what: '预设套数'
  },
  {
    file: 'README.md',
    re: /\*\*(\d+) 个声明式面板\*\*（一份 JSON 驱动/,
    want: 'defRegistered',
    what: '已注册的声明式面板数'
  },
  {
    file: 'docs/SUMMARY.md',
    re: /\| 面板 \| \*\*(\d+) 个\*\*（含/,
    want: 'panelCount',
    what: '面板总数'
  },
  {
    file: 'docs/SUMMARY.md',
    re: /含 (\d+) 个 DSL 独立面板/,
    want: 'defRegistered',
    what: '已注册的声明式面板数'
  },
  {
    file: 'docs/DEVELOPMENT.md',
    re: /\| `web\/src\/studio\/panels` \| (\d+) 个面板/,
    want: 'panelCount',
    what: '面板总数'
  },
  {
    file: 'docs/I18N.md',
    re: /—— (\d+) 个面板都从这里取元数据/,
    want: 'panelCount',
    what: '面板总数'
  },
  {
    file: 'docs/ACCEPTANCE.md',
    re: /\|\s*面板数\s*\|\s*\*\*(\d+)\*\*\s*\|/,
    want: 'panelCount',
    what: '与 MP 对比表里的面板数'
  },
  {
    file: 'docs/ACCEPTANCE.md',
    re: /\|\s*预设\/布局\s*\|\s*\*\*(\d+) 套\*\*/,
    want: 'presetCount',
    what: '与 MP 对比表里的预设套数'
  },
  {
    file: 'docs/ACCEPTANCE.md',
    re: /\|\s*面板 DSL 扩充\s*\|\s*\*\*(\d+) 份定义\*\*/,
    want: 'defFiles',
    what: 'defs/*.json 文件数'
  },
  {
    file: 'docs/PANEL_DSL.md',
    re: /现有 (\d+) 个面板定义在/,
    want: 'defFiles',
    what: 'defs/*.json 文件数'
  },
  {
    file: 'web/src/studio/presets.ts',
    re: /(\d+) 套预设按真实任务拆分/,
    want: 'presetCount',
    what: 'presets.ts 自述的套数'
  },
  {
    file: 'web/src/studio/presets.ts',
    re: /面板全集共 (\d+) 个/,
    want: 'panelCount',
    what: 'presets.ts 自述的面板数'
  }
];

const fail = [];
for (const a of ASSERTS) {
  const src = read(a.file);
  const m = a.re.exec(src);
  if (m === null) {
    fail.push(`${a.file}：找不到锚点 /${a.re.source}/ —— 文档改版了，先更新这张断言表`);
    continue;
  }
  const got = Number(m[1]);
  const want = truth[a.want];
  if (got !== want) {
    fail.push(`${a.file}：${a.what} 写的是 ${got}，源码真值是 ${want}`);
  }
}

if (fail.length > 0) {
  console.error(`文档计数检查失败（${fail.length} 条）：`);
  for (const f of fail) console.error(`  [fail] ${f}`);
  process.exit(1);
}

console.log(
  `[ok] 文档计数与源码一致：面板 ${panelCount}、声明式注册 ${defRegistered}、` +
    `defs 文件 ${defFiles}、预设 ${presetCount}（校验 ${ASSERTS.length} 处）`
);
