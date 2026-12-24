/**
 * 全局界面 i18n 门禁（P1 / D-028）。
 *
 * 四类断言：
 *   1. en（源语言）与 zh-CN 的 key 集合完全一致、值非空；
 *   2. 每条文案的 {name} 占位符集合两种语言一致（少了 {s} 会显示成字面量）；
 *   3. 代码里 t('key') / translate(locale, 'key') 引用的 key 在 en.json 中存在；
 *   4. 硬编码中文只许降不许升：扫描 web/src（排除翻译词典/测试）与 Rust/桌面生产代码，
 *      去掉注释后统计 CJK 字符数，与 scripts/ui-i18n-baseline.json 的按文件 baseline 比较。
 *      `--update-baseline` 重写 baseline（PR 里应只看到下降；reviewer 盯住任何上升）。
 *
 * 跑法：node scripts/check-ui-i18n.mjs [--update-baseline]
 */
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const updateBaseline = process.argv.includes("--update-baseline");
const errors = [];

const readJson = (p) => JSON.parse(readFileSync(join(root, p), "utf8"));
const en = readJson("web/src/locales/en.json");
const zh = readJson("web/src/locales/zh-CN.json");

// ---------- 1) key 集合 / 非空 / 占位符 ----------
const enKeys = Object.keys(en);
const zhKeys = Object.keys(zh);
for (const k of enKeys) if (!(k in zh)) errors.push(`zh-CN 缺 key: ${k}`);
for (const k of zhKeys)
  if (!(k in en)) errors.push(`en 多出 key（zh-CN 没有）: ${k}`);
const placeholders = (s) =>
  [...String(s).matchAll(/\{(\w+)\}/g)]
    .map((m) => m[1])
    .sort()
    .join(",");
for (const k of enKeys) {
  if (typeof en[k] !== "string" || en[k].trim() === "")
    errors.push(`en 空值: ${k}`);
  if (typeof zh[k] !== "string" || zh[k].trim() === "")
    errors.push(`zh-CN 空值: ${k}`);
  if (placeholders(en[k]) !== placeholders(zh[k])) {
    errors.push(
      `占位符不一致 ${k}: en=[${placeholders(en[k])}] zh-CN=[${placeholders(zh[k])}]`,
    );
  }
}
// en 源语言里不应残留中文（语言自称「中文」是唯一例外）。
const CJK_RE = /[\u3400-\u9fff]/;
const EN_CJK_ALLOW = new Set(["shell.lang.zh"]);
for (const k of enKeys) {
  if (CJK_RE.test(en[k]) && !EN_CJK_ALLOW.has(k))
    errors.push(`en 源文案含中文: ${k} = ${JSON.stringify(en[k])}`);
}

// ---------- 2) t()/translate() 的 key 必须存在 ----------
function walk(dir, exts) {
  const out = [];
  if (!existsSync(dir)) return out;
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    if (e.name === "node_modules" || e.name.startsWith(".")) continue;
    const p = join(dir, e.name);
    if (e.isDirectory()) out.push(...walk(p, exts));
    else if (exts.some((x) => e.name.endsWith(x))) out.push(p);
  }
  return out;
}
const srcFiles = walk(join(root, "web/src"), [".ts", ".svelte"]);
const used = new Set();
for (const f of srcFiles) {
  const text = readFileSync(f, "utf8");
  for (const m of text.matchAll(/\bt\(\s*['"]([A-Za-z0-9_.-]+)['"]/g))
    used.add(m[1]);
  for (const m of text.matchAll(
    /\btranslate\(\s*[^,]+,\s*['"]([A-Za-z0-9_.-]+)['"]/g,
  ))
    used.add(m[1]);
}
for (const k of used)
  if (!(k in en)) errors.push(`代码引用了不存在的 key: ${k}`);

// ---------- 3) 硬编码中文 baseline ----------
const stripComments = (text, kind) => {
  let s = text;
  if (kind === "svelte") {
    s = s.replace(/<!--[\s\S]*?-->/g, "");
    s = s.replace(/<style[^>]*>[\s\S]*?<\/style>/gi, "");
  }
  s = s.replace(/\/\*[\s\S]*?\*\//g, "");
  return s
    .split("\n")
    .map((l) => l.replace(/\/\/.*$/, ""))
    .join("\n");
};
const cjkCount = (s) => (s.match(/[\u3400-\u9fff]/g) || []).length;
const rel = (p) => relative(root, p).replace(/\\/g, "/");
const webFiles = srcFiles.filter((f) => {
  const r = rel(f);
  if (r.startsWith("web/src/lib/i18n/")) return false; // 参数/字段翻译词典（数据资产，不是界面硬编码）
  if (r === "web/src/lib/paramNames.ts") return false; // 参数名中文词典（data/i18n 的派生数据）
  if (r.endsWith(".test.ts")) return false;
  return true;
});
const rustFiles = [
  ...walk(join(root, "crates"), [".rs"]),
  ...walk(join(root, "desktop/src"), [".rs"]),
];
const measure = (files) => {
  const counts = {};
  for (const f of files) {
    const kind = f.endsWith(".svelte")
      ? "svelte"
      : f.endsWith(".rs")
        ? "rs"
        : "ts";
    const n = cjkCount(stripComments(readFileSync(f, "utf8"), kind));
    if (n > 0) counts[rel(f)] = n;
  }
  return counts;
};
const actual = { web: measure(webFiles), rust: measure(rustFiles) };
const baselinePath = join(root, "scripts/ui-i18n-baseline.json");
if (updateBaseline) {
  const doc = {
    note: "由 node scripts/check-ui-i18n.mjs --update-baseline 生成：去掉注释后的 CJK 字符数，按文件。只许降不许升。",
    web: Object.fromEntries(
      Object.entries(actual.web).sort(([a], [b]) => a.localeCompare(b)),
    ),
    rust: Object.fromEntries(
      Object.entries(actual.rust).sort(([a], [b]) => a.localeCompare(b)),
    ),
  };
  writeFileSync(baselinePath, JSON.stringify(doc, null, 2) + "\n", "utf8");
  console.log(
    `baseline 已更新：web ${Object.keys(doc.web).length} 文件 / ${Object.values(doc.web).reduce((a, b) => a + b, 0)} 字；rust ${Object.keys(doc.rust).length} 文件 / ${Object.values(doc.rust).reduce((a, b) => a + b, 0)} 字`,
  );
  process.exit(errors.length ? 1 : 0);
}
const baseline = readJson("scripts/ui-i18n-baseline.json");
let rises = 0;
let drops = 0;
for (const area of ["web", "rust"]) {
  const base = baseline[area] ?? {};
  const cur = actual[area];
  const names = new Set([...Object.keys(base), ...Object.keys(cur)]);
  for (const f of names) {
    const b = base[f] ?? 0;
    const c = cur[f] ?? 0;
    if (c > b) {
      rises++;
      errors.push(
        `硬编码中文上升 ${f}: baseline ${b} → 现在 ${c}（只许降；请用 t('key') 或修 baseline 以外的方式）`,
      );
    } else if (c < b) drops++;
  }
}
const sum = (o) => Object.values(o).reduce((a, b) => a + b, 0);

if (errors.length) {
  console.error(`[fail] UI i18n 门禁失败（${errors.length} 项）`);
  for (const e of errors.slice(0, 40)) console.error("  - " + e);
  if (errors.length > 40) console.error(`  … 还有 ${errors.length - 40} 项`);
  process.exit(1);
}
console.log(
  `[ok] 词典 ${enKeys.length} 个 key（en/zh-CN 一致，占位符一致）；t() 引用 ${used.size} 个 key 全部存在；` +
    `硬编码中文：web ${sum(actual.web)} 字 / rust ${sum(actual.rust)} 字（↓ ${drops} 个文件下降，0 上升）`,
);
