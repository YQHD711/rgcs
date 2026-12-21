/**
 * 视频 HUD 叠加纯逻辑单测。Node 22 原生剥离 TS 类型，直接 import .ts。
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { buildOverlayLines, ALL_OVERLAY_FIELDS } from '../src/studio/videoOverlay.ts';

function reader(values, seenIds = new Set(Object.keys(values).map(Number)), modeText = '') {
  return {
    value: (id) => values[id] ?? NaN,
    hasSeen: (id) => seenIds.has(id),
    modeText: () => modeText
  };
}

test('ALL_OVERLAY_FIELDS 含 10 个字段且无重复', () => {
  assert.equal(ALL_OVERLAY_FIELDS.length, 10);
  assert.equal(new Set(ALL_OVERLAY_FIELDS).size, 10);
});

test('无数据字段显示 -- 而不是 0', () => {
  const lines = buildOverlayLines(reader({}), ['alt', 'speed', 'gps', 'battery']);
  assert.deepEqual(
    lines.map((l) => l.value),
    ['--', '--', '--', '--']
  );
  assert.deepEqual(
    lines.map((l) => l.label),
    ['高度', '地速', '电量', 'GPS']
  );
});

test('高度/速度/航向按字段 id 取值并格式化', () => {
  const r = reader({ 10: 123.45, 15: 12.34, 16: 15.6, 18: -2.35, 19: 275.8, 17: 64 });
  const lines = buildOverlayLines(r, ['alt', 'speed', 'airspeed', 'vz', 'heading', 'throttle']);
  const byLabel = Object.fromEntries(lines.map((l) => [l.label, l.value]));
  assert.equal(byLabel['高度'], '123.5 m');
  assert.equal(byLabel['地速'], '12.3 m/s');
  assert.equal(byLabel['空速'], '15.6 m/s');
  assert.equal(byLabel['升降'], '-2.4 m/s');
  assert.equal(byLabel['航向'], '276°');
  assert.equal(byLabel['油门'], '64%');
});

test('姿态用弧度转角度，缺 yaw 时不显示 Y 段', () => {
  const R2D = 180 / Math.PI;
  const r = reader({ 1: 5 / R2D, 2: -3 / R2D, 3: 90 / R2D });
  const lines = buildOverlayLines(r, ['attitude']);
  assert.equal(lines[0].value, 'R5° P-3° Y90°');
  const r2 = reader({ 1: 0.1, 2: 0.2 });
  assert.equal(buildOverlayLines(r2, ['attitude'])[0].value, 'R6° P11°');
});

test('模式：解锁/上锁 + 文本', () => {
  const r = reader({ 36: 1 }, undefined, 'STABILIZE');
  const lines = buildOverlayLines(r, ['mode']);
  assert.equal(lines[0].value, '解锁 · STABILIZE');
  assert.equal(buildOverlayLines(reader({ 36: 0 }), ['mode'])[0].value, '上锁');
  assert.equal(buildOverlayLines(reader({}), ['mode'])[0].value, '--');
});

test('低电量阈值与电压告警', () => {
  const low = buildOverlayLines(reader({ 23: 15, 21: 10500 }), ['battery'])[0];
  assert.equal(low.warn, true);
  assert.equal(low.value, '15% · 10.5V');
  const ok = buildOverlayLines(reader({ 23: 80, 21: 16000 }), ['battery'])[0];
  assert.equal(ok.warn, false);
  const lowVolt = buildOverlayLines(reader({ 23: -1, 21: 9500 }), ['battery'])[0];
  assert.equal(lowVolt.warn, true);
  assert.equal(lowVolt.value, '9.5V');
});

test('GPS fix<2 告警，fix>=2 正常', () => {
  const bad = buildOverlayLines(reader({ 27: 1, 28: 6 }), ['gps'])[0];
  assert.equal(bad.warn, true);
  assert.equal(bad.value, 'fix 1 · 6星');
  const good = buildOverlayLines(reader({ 27: 3, 28: 12 }), ['gps'])[0];
  assert.equal(good.warn, false);
});

test('字段顺序按 ALL_OVERLAY_FIELDS 归一化，与选择顺序无关', () => {
  const r = reader({ 10: 5, 15: 6, 27: 3, 36: 1 });
  const a = buildOverlayLines(r, ['gps', 'alt', 'mode', 'speed']);
  const b = buildOverlayLines(r, ['speed', 'mode', 'gps', 'alt']);
  assert.deepEqual(
    a.map((l) => l.label),
    b.map((l) => l.label)
  );
  assert.deepEqual(
    a.map((l) => l.label),
    ['模式', '高度', '地速', 'GPS']
  );
});

test('NaN 值即使 hasSeen=true 也显示 --', () => {
  const lines = buildOverlayLines(reader({ 10: NaN }, new Set([10])), ['alt']);
  assert.equal(lines[0].value, '--');
});
