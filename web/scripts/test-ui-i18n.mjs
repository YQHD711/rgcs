/**
 * 全局界面 i18n（P1）的单测：词典完整性、{name} 插值、未知 key/占位符兜底、预设显示名解析。
 * 门禁脚本 scripts/check-ui-i18n.mjs 也会查同一批不变量（CI 里两边都跑）。
 */
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { catalogKeys, hasMessage, translate } from '../src/lib/i18n/translate.ts';
import { presetGroupLabel, presetName, presetSummary, shortcutGroupLabel } from '../src/lib/i18n/labels.ts';

const en = JSON.parse(readFileSync(new URL('../src/locales/en.json', import.meta.url), 'utf8'));
const zh = JSON.parse(readFileSync(new URL('../src/locales/zh-CN.json', import.meta.url), 'utf8'));
const holders = (s) =>
  [...s.matchAll(/\{(\w+)\}/g)]
    .map((m) => m[1])
    .sort()
    .join(',');

test('词典：en / zh-CN key 集合一致、非空、占位符一致；en 无中文残留（语言自称除外）', () => {
  const enKeys = Object.keys(en).sort();
  const zhKeys = Object.keys(zh).sort();
  assert.deepEqual(zhKeys, enKeys, '两个 locale 的 key 必须一一对应');
  assert.ok(enKeys.length >= 200, 'P1 词典至少 200 条（外壳 + 连接 + 预设显示）');
  for (const k of enKeys) {
    assert.ok(en[k].trim() !== '', 'en 空值: ' + k);
    assert.ok(zh[k].trim() !== '', 'zh-CN 空值: ' + k);
    assert.equal(holders(en[k]), holders(zh[k]), '占位符不一致: ' + k);
    if (k !== 'shell.lang.zh') assert.ok(!/[\u3400-\u9fff]/.test(en[k]), 'en 源文案含中文: ' + k);
  }
});

test('translate：按 locale 取文案并显式替换 {name}；未给 params 时占位符保持原样', () => {
  assert.equal(translate('en', 'connection.retry.in', { s: 3 }), 'Reconnect in 3 s');
  assert.equal(translate('zh-CN', 'connection.retry.in', { s: 3 }), '3 秒后重连');
  assert.equal(translate('en', 'connection.status.disconnectedWith', { tail: 'Retry #2' }), 'Disconnected · Retry #2');
  assert.ok(translate('en', 'shell.traffic.tip.rx').includes('{kb}'), '不传 params 不该吞掉占位符');
  assert.equal(translate('en', 'connection.auto.candidatesBefore', { n: 12 }), 'This round: 12 candidates: ');
  assert.equal(translate('zh-CN', 'connection.auto.candidatesBefore', { n: 12 }), '本轮候选 12 个：');
});

test('translate：未知 key 回退为 key 本身（不抛异常、不空白）；未提供的占位符原样保留', () => {
  assert.equal(translate('en', 'no.such.key'), 'no.such.key');
  assert.equal(translate('en', 'connection.retry.in', {}), 'Reconnect in {s} s');
  assert.equal(hasMessage('shell.link.open'), true);
  assert.equal(hasMessage('no.such.key'), false);
  assert.equal(catalogKeys().length, Object.keys(en).length);
});

test('预设显示名/分组/摘要：按 locale 取；未收录的 id 回退原值，不改存储 id', () => {
  assert.equal(presetName('flight', '飞行', 'en'), 'Flight');
  assert.equal(presetName('flight', '飞行', 'zh-CN'), '飞行');
  assert.equal(presetName('custom-xyz', '自定义布局', 'en'), '自定义布局');
  assert.equal(presetGroupLabel('飞行操作', '飞行操作', 'en'), 'Flight ops');
  assert.equal(presetGroupLabel('未知分组', '未知分组', 'en'), '未知分组');
  assert.equal(shortcutGroupLabel('favorites', 'en'), 'Favorites');
  assert.equal(shortcutGroupLabel('recent', 'zh-CN'), '最近使用');
  assert.ok(presetSummary('flight', '', 'en').startsWith('Flight:'));
  assert.ok(presetSummary('px4-log', '', 'zh-CN').startsWith('PX4'));
});

test('P3 设置域：/settings 后端错误码全部有 en/zh 词条，SettingsDock 的 settings.* 词条齐全', () => {
  const settingsRs = readFileSync(new URL('../../crates/server/src/settings.rs', import.meta.url), 'utf8');
  const libRs = readFileSync(new URL('../../crates/server/src/lib.rs', import.meta.url), 'utf8');
  const codes = [
    ...new Set(
      [
        ...(settingsRs + '\n' + libRs).matchAll(/"(settings\.(?:forbidden|invalid_json|bad_patch|[a-z]+_[a-z_]+))"/g)
      ].map((m) => m[1])
    )
  ];
  assert.ok(codes.length >= 18, '至少要扫到 18 个 settings.* 错误码，实际 ' + codes.length);
  assert.ok(codes.includes('settings.forbidden'), 'lib.rs 的 token 错误也应结构化');
  assert.ok(codes.includes('settings.signing_enabled_without_key'), '启用签名缺密钥错误也应有码');
  for (const c of codes) {
    // 前端 linkErrorText 用 errors.<error_code> 查词典（D-029/D-030）
    const key = 'errors.' + c;
    assert.ok(key in en, 'en 缺错误码词条: ' + key);
    assert.ok(key in zh, 'zh-CN 缺错误码词条: ' + key);
    assert.ok(!/[\u3400-\u9fff]/.test(en[key]), 'en 错误码词条含中文: ' + key);
  }
  for (const k of [
    'settings.title',
    'settings.signing.hint',
    'settings.auto.hint',
    'settings.msgSaved',
    'settings.errRetention'
  ]) {
    assert.ok(k in en && k in zh, 'SettingsDock 词条缺失: ' + k);
  }
});
