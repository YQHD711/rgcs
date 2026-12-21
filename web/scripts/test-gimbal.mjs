/**
 * 云台姿态回读（gimbalAttitude）单测：四元数→欧拉角与 raw 帧提取。
 */
import test from 'node:test';
import assert from 'node:assert/strict';

import { gimbalEulerFromFrame, quatToEuler } from '../src/studio/gimbalAttitude.ts';

function frame(msg, fields) {
  return { type: 'raw', msg, sysid: 1, compid: 1, seq: 0, t: 0, fields };
}

test('单位四元数 → 全 0 姿态', () => {
  const e = quatToEuler([1, 0, 0, 0]);
  assert.ok(e !== null);
  assert.ok(Math.abs(e.roll) < 1e-6);
  assert.ok(Math.abs(e.pitch) < 1e-6);
  assert.ok(Math.abs(e.yaw) < 1e-6);
});

test('绕 Z 轴 90° → yaw≈90，roll/pitch≈0', () => {
  const s = Math.sqrt(2) / 2;
  const e = quatToEuler([s, 0, 0, s]);
  assert.ok(e !== null);
  assert.ok(Math.abs(e.yaw - 90) < 1e-3, `yaw=${e.yaw}`);
  assert.ok(Math.abs(e.roll) < 1e-6);
  assert.ok(Math.abs(e.pitch) < 1e-6);
});

test('绕 Y 轴 30° → pitch≈30', () => {
  const h = Math.sin(15 * (Math.PI / 180));
  const c = Math.cos(15 * (Math.PI / 180));
  const e = quatToEuler([c, 0, h, 0]);
  assert.ok(e !== null);
  assert.ok(Math.abs(e.pitch - 30) < 1e-3, `pitch=${e.pitch}`);
});

test('非法四元数（长度不足/NaN）→ null', () => {
  assert.equal(quatToEuler([1, 0, 0]), null);
  assert.equal(quatToEuler([1, 0, 0, NaN]), null);
});

test('raw 帧提取：仅姿态帧且 q 为数组时给值，其余 null', () => {
  assert.equal(gimbalEulerFromFrame(frame('ATTITUDE', { q: [1, 0, 0, 0] })), null);
  assert.equal(gimbalEulerFromFrame(frame('GIMBAL_DEVICE_ATTITUDE_STATUS', {})), null);
  const e = gimbalEulerFromFrame(
    frame('GIMBAL_DEVICE_ATTITUDE_STATUS', { q: [Math.sqrt(2) / 2, 0, 0, Math.sqrt(2) / 2] })
  );
  assert.ok(e !== null);
  assert.ok(Math.abs(e.yaw - 90) < 1e-3);
});
