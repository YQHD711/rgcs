/**
 * 天线跟踪器前端纯逻辑单测：状态帧解析 + 罗盘/距离/俯仰格式化。
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { trackerState, ingestTrackerFrame } from '../src/studio/trackerFeed.ts';
import { bearingName, bearingDeg, distanceText, angleText, elevationFraction } from '../src/studio/trackerView.ts';

function frame(data, type = 'tracker.state') {
  return { type, data };
}

test('ingestTrackerFrame：解析状态帧全部字段', () => {
  const ok = ingestTrackerFrame(
    frame({
      enabled: true,
      configured: true,
      lat: 30.5,
      lon: 110.2,
      alt: 50,
      available: true,
      azimuthDeg: 92.5,
      elevationDeg: 12.3,
      groundM: 1500,
      slantM: 1534,
      solvedAt: 1700000000,
      lastError: null
    })
  );
  assert.equal(ok, true);
  assert.equal(trackerState.enabled, true);
  assert.equal(trackerState.configured, true);
  assert.equal(trackerState.azimuthDeg, 92.5);
  assert.equal(trackerState.groundM, 1500);
  assert.equal(trackerState.solvedAt, 1700000000);
  assert.equal(trackerState.error, '');
});

test('ingestTrackerFrame：其它帧返回 false，error 帧设置错误', () => {
  assert.equal(ingestTrackerFrame({ type: 'video.state' }), false);
  assert.equal(ingestTrackerFrame({ type: 'tracker.error', message: '配置失败' }), true);
  assert.equal(trackerState.error, '配置失败');
});

test('ingestTrackerFrame：坏字段防御式处理', () => {
  ingestTrackerFrame(frame({ enabled: 'yes', azimuthDeg: 'x', lat: NaN, available: false }));
  assert.equal(trackerState.enabled, false, '非布尔按 false');
  assert.equal(trackerState.azimuthDeg, null, '非数字按 null');
  assert.equal(trackerState.lat, 0);
  assert.equal(trackerState.available, false);
  ingestTrackerFrame({ type: 'tracker.state', data: null });
  assert.equal(trackerState.available, false);
});

test('罗盘方位与角度归一化', () => {
  assert.equal(bearingName(0), '北');
  assert.equal(bearingName(90), '东');
  assert.equal(bearingName(180), '南');
  assert.equal(bearingName(270), '西');
  assert.equal(bearingName(360), '北');
  assert.equal(bearingName(-90), '西');
  assert.equal(bearingName(null), '--');
  assert.equal(bearingDeg(-90), 270);
  assert.equal(bearingDeg(450), 90);
  assert.equal(bearingDeg(null), 0);
});

test('距离格式化', () => {
  assert.equal(distanceText(500), '500 m');
  assert.equal(distanceText(1500), '1.5 km');
  assert.equal(distanceText(10000), '10.0 km');
  assert.equal(distanceText(null), '--');
  assert.equal(distanceText(-1), '--');
});

test('角度与俯仰比例', () => {
  assert.equal(angleText(12.34), '12.3°');
  assert.equal(angleText(null), '--');
  assert.equal(elevationFraction(-90), 0);
  assert.equal(elevationFraction(0), 0.5);
  assert.equal(elevationFraction(90), 1);
  assert.equal(elevationFraction(120), 1, '越界裁剪');
  assert.equal(elevationFraction(null), 0.5);
});
