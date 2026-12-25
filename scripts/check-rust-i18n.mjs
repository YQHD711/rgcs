/**
 * Rust 后端 i18n（crates/i18n）的词典与引用门禁（D-032）。
 *
 * 1. crates/i18n/locales/en.json 与 zh-CN.json：key 集合一致、值非空、{name} 占位符一致、en 无中文字符；
 * 2. 扫描 crates 下所有 .rs（不含 crates/i18n 自身）中的 be.* 字面量 key，必须在词典里存在；
 * 3. 报告未被任何源码引用的词条（warning，不失败）。
 *
 * 跑法：node scripts/check-rust-i18n.mjs
 */
import { readFileSync, readdirSync, existsSync } from 'node:fs';
import { join } from 'node:path';

const root = process.cwd();
const enPath = join(root, 'crates/i18n/locales/en.json');
const zhPath = join(root, 'crates/i18n/locales/zh-CN.json');
const errors = [];
const warnings = [];
if (!existsSync(enPath) || !existsSync(zhPath)) {
  console.error('[fail] missing crates/i18n/locales en/zh-CN json');
  process.exit(1);
}
const read = (p) => { try { return JSON.parse(readFileSync(p, 'utf8')); } catch (e) { console.error('[fail] ' + p + ' invalid JSON: ' + e.message); process.exit(1); } };
const en = read(enPath), zh = read(zhPath);
const enKeys = Object.keys(en).sort(), zhKeys = Object.keys(zh).sort();
const holders = (s) => [...String(s).matchAll(/[{](\w+)[}]/g)].map((m) => m[1]).sort().join(',');
for (const k of enKeys) {
  if (!(k in zh)) errors.push('zh-CN missing key: ' + k);
  else if (holders(en[k]) !== holders(zh[k])) errors.push('placeholder mismatch: ' + k);
  if (typeof en[k] !== 'string' || en[k].trim() === '') errors.push('empty en value: ' + k);
  if (/[\u3400-\u9fff]/.test(en[k])) errors.push('en contains CJK: ' + k);
}
for (const k of zhKeys) if (!(k in en)) errors.push('en missing key: ' + k);
const walk = (dir, out = []) => {
  if (!existsSync(dir)) return out;
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    if (e.name === 'node_modules' || e.name === 'target' || e.name.startsWith('.')) continue;
    const p = join(dir, e.name);
    if (e.isDirectory()) walk(p, out);
    else if (e.name.endsWith('.rs')) out.push(p);
  }
  return out;
};
const i18nCrate = join(root, 'crates', 'i18n');
const files = walk(join(root, 'crates')).filter((f) => !f.startsWith(i18nCrate));
const used = new Set();
const reKey = new RegExp('"(be\\.[A-Za-z0-9_.-]+)"', 'g');
for (const f of files) {
  const text = readFileSync(f, 'utf8');
  for (const m of text.matchAll(reKey)) {
    const k = m[1];
    used.add(k);
    if (!(k in en)) errors.push('unknown key: ' + k + ' at ' + f.slice(root.length + 1));
  }
}
for (const k of enKeys) if (!used.has(k)) warnings.push('unreferenced: ' + k);
console.log('[rust-i18n] keys en ' + enKeys.length + ' / zh-CN ' + zhKeys.length + '; referenced ' + used.size);
if (warnings.length) {
  console.log('  warning ' + warnings.length + ' unreferenced keys');
  for (const w of warnings.slice(0, 12)) console.log('    - ' + w);
}
if (errors.length) {
  console.log('[fail] Rust i18n gate failed (' + errors.length + ')');
  for (const e of errors.slice(0, 40)) console.log('  - ' + e);
  process.exit(1);
}
console.log('[ok] Rust catalogs consistent; all referenced keys exist');
