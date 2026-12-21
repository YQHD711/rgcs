/**
 * 音频通道单测：DV audio 帧解析 + G.711 解码（与 Rust media::g711 对齐）。
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { parseVideoPacket } from '../src/lib/videoProtocol.ts';
import { mulawDecode, alawDecode, decodeG711 } from '../src/studio/audioSink.ts';

function makeAudio(pcma, payload, { version = 1, flagsExtra = 0, timestamp = 1_000_000n } = {}) {
  const data = new Uint8Array(16 + payload.length);
  data[0] = 0x44;
  data[1] = 0x56;
  data[2] = version;
  data[3] = 3;
  data[4] = (pcma ? 1 : 0) | flagsExtra;
  new DataView(data.buffer).setBigUint64(8, timestamp, true);
  data.set(payload, 16);
  return data;
}

test('audio：解析 PCMU/PCMA 帧与时间戳', () => {
  const p = parseVideoPacket(makeAudio(false, [0xff, 0x00, 0x80]));
  assert.ok(p && p.kind === 'audio');
  assert.equal(p.pcma, false);
  assert.equal(p.timestampUs, 1_000_000);
  assert.deepEqual(Array.from(p.data), [0xff, 0x00, 0x80]);

  const a = parseVideoPacket(makeAudio(true, [0xd5, 0x55]));
  assert.ok(a && a.kind === 'audio');
  assert.equal(a.pcma, true);
});

test('audio：保留位/版本/空载荷/错误 kind 被拒绝', () => {
  assert.equal(parseVideoPacket(makeAudio(false, [1], { version: 2 })), null);
  assert.equal(parseVideoPacket(makeAudio(false, [1], { flagsExtra: 0x02 })), null);
  assert.equal(parseVideoPacket(makeAudio(false, [])), null);
});

test('G.711 静音解码接近 0', () => {
  assert.ok(Math.abs(mulawDecode(0xff)) < 0.01, 'μ-law 静音');
  assert.ok(Math.abs(alawDecode(0x56)) < 0.01, 'A-law 静音');
});

test('G.711 满量程与符号', () => {
  assert.ok(mulawDecode(0x00) > 0.9, 'μ-law 正满量程');
  assert.ok(mulawDecode(0x80) < -0.9, 'μ-law 负满量程');
  // A-law 满量程：0xAA ^ 0x55 = 0xFF（正最大），0x2A ^ 0x55 = 0x7F（负最大）
  assert.ok(alawDecode(0xaa) > 0.9, 'A-law 正满量程');
  assert.ok(alawDecode(0x2a) < -0.9, 'A-law 负满量程');
  for (let b = 0; b < 256; b++) {
    assert.ok(mulawDecode(b) >= -1.01 && mulawDecode(b) <= 1.01, `μ-law ${b} 越界`);
    assert.ok(alawDecode(b) >= -1.01 && alawDecode(b) <= 1.01, `A-law ${b} 越界`);
  }
});

test('decodeG711 批量输出与单字节一致', () => {
  const bytes = new Uint8Array([0xff, 0x00, 0x80, 0xd5, 0x56]);
  const mu = decodeG711(bytes, false);
  const al = decodeG711(bytes, true);
  assert.equal(mu.length, 5);
  for (let i = 0; i < bytes.length; i++) {
    assert.equal(mu[i], mulawDecode(bytes[i]));
    assert.equal(al[i], alawDecode(bytes[i]));
  }
});

test('G.711 解码与 Rust 标定值对齐', () => {
  // 这些数值由 crates/media/src/g711.rs 的测试标定（i16 / 32768）
  const muCases = [
    [0x00, 32124 / 32768],
    [0x80, -32124 / 32768],
    [0xff, 0]
  ];
  for (const [b, expected] of muCases) {
    assert.ok(Math.abs(mulawDecode(b) - expected) < 0.01, `μ-law ${b}: ${mulawDecode(b)} vs ${expected}`);
  }
});
