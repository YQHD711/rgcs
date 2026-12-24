import test from 'node:test';
import assert from 'node:assert/strict';
import { framesPerSecond, kbPerSecond, trafficTooltip } from '../src/lib/linkTraffic.ts';

test('KB/s 用 1024 字节且保留一位小数', () => {
  assert.equal(kbPerSecond(3481), '3.4');
  assert.equal(kbPerSecond(1024), '1.0');
  assert.equal(kbPerSecond(0), '0.0');
  assert.equal(kbPerSecond(102), '0.1');
  assert.equal(kbPerSecond(17), '<0.1');
  assert.equal(kbPerSecond(1), '<0.1');
  assert.equal(kbPerSecond(null), '—');
  assert.equal(kbPerSecond(undefined), '—');
});

test('帧/s 取整、无数据显示 —', () => {
  assert.equal(framesPerSecond(48.4), '48');
  assert.equal(framesPerSecond(0), '0');
  assert.equal(framesPerSecond(null), '—');
});

test('悬停详情把旧页面指标收进去，并明确方向', () => {
  const tip = trafficTooltip(
    { rxBytesPerS: 3481, rxFramesPerS: 48, txBytesPerS: 102, txFramesPerS: 1 },
    { fps: 8, seq: 5241, drop: 1, seen: 53 }
  );
  assert.match(tip, /下行 飞控→地面：3\.4 KB\/s · 48 帧\/s/);
  assert.match(tip, /上行 地面→飞控：0\.1 KB\/s · 1 帧\/s/);
  assert.match(tip, /页面快照刷新：8 次\/秒 · 快照序号：5241/);
  assert.match(tip, /页面丢帧：1 · 已见字段：53/);
});

test('EN：trafficTooltip 走词典且数字口径不变', () => {
  const tip = trafficTooltip(
    { rxBytesPerS: 3481, rxFramesPerS: 48, txBytesPerS: 102, txFramesPerS: 1 },
    { fps: 8, seq: 5241, drop: 1, seen: 53 },
    'en'
  );
  assert.match(tip, /Down vehicle→GCS: 3\.4 KB\/s · 48 fr\/s/);
  assert.match(tip, /Up GCS→vehicle: 0\.1 KB\/s · 1 fr\/s/);
  assert.match(tip, /Page snapshot rate: 8\/s · snapshot seq: 5241/);
  assert.match(tip, /Page drops: 1 · fields seen: 53/);
  assert.ok(!/[\u3400-\u9fff]/.test(tip), 'EN tooltip 不应残留中文');
});
