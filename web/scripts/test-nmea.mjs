/**
 * NMEA 输出 feed 的单测（proto/nmea.md）。
 * 覆盖：状态帧摄入（含防御式降级）、错误帧、配置/查询命令的 transport 转发与断连拒绝。
 */
import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  configureNmea,
  ingestNmeaFrame,
  nmeaState,
  requestNmeaGet,
  resetNmeaForTest,
  setNmeaAvailable,
  setNmeaTransport
} from '../src/studio/nmeaFeed.ts';

test('ingest nmea.state 写入完整状态', () => {
  resetNmeaForTest();
  const ok = ingestNmeaFrame({
    type: 'nmea.state',
    enabled: true,
    target: '127.0.0.1:14560',
    rateHz: 5,
    sentFrames: 42,
    lastSentAgeMs: 180,
    lastError: null
  });
  assert.equal(ok, true);
  assert.equal(nmeaState.enabled, true);
  assert.equal(nmeaState.target, '127.0.0.1:14560');
  assert.equal(nmeaState.rateHz, 5);
  assert.equal(nmeaState.sentFrames, 42);
  assert.equal(nmeaState.lastSentAgeMs, 180);
  assert.equal(nmeaState.lastError, null);
});

test('ingest 非本模块帧返回 false 且不改动状态', () => {
  resetNmeaForTest();
  ingestNmeaFrame({
    type: 'nmea.state',
    enabled: true,
    target: '192.168.1.9:14560',
    rateHz: 2,
    sentFrames: 1,
    lastSentAgeMs: null,
    lastError: null
  });
  const before = { ...nmeaState };
  assert.equal(ingestNmeaFrame({ type: 'video.state', state: 'idle' }), false);
  assert.deepEqual({ ...nmeaState }, before);
});

test('ingest 防御式降级：null 目标 / 越界频率 / 负数帧数', () => {
  resetNmeaForTest();
  ingestNmeaFrame({
    type: 'nmea.state',
    enabled: false,
    target: null,
    rateHz: 99,
    sentFrames: -5,
    lastSentAgeMs: Number.NaN,
    lastError: 'UDP 发送失败'
  });
  assert.equal(nmeaState.target, null);
  assert.equal(nmeaState.rateHz, 10);
  assert.equal(nmeaState.sentFrames, 0);
  assert.equal(nmeaState.lastSentAgeMs, null);
  assert.equal(nmeaState.lastError, 'UDP 发送失败');
  assert.equal(nmeaState.error, 'UDP 发送失败');
});

test('ingest nmea.error 写入提示，随后正常帧清除', () => {
  resetNmeaForTest();
  assert.equal(ingestNmeaFrame({ type: 'nmea.error', code: 'bad_request', message: '目标地址非法' }), true);
  assert.equal(nmeaState.error, '目标地址非法');
  ingestNmeaFrame({
    type: 'nmea.state',
    enabled: false,
    target: null,
    rateHz: 2,
    sentFrames: 0,
    lastSentAgeMs: null,
    lastError: null
  });
  assert.equal(nmeaState.error, '');
});

test('configure / get 经 transport 转发，断连时拒绝', () => {
  resetNmeaForTest();
  const sent = [];
  setNmeaTransport((text) => {
    sent.push(JSON.parse(text));
    return true;
  });
  setNmeaAvailable(true);

  assert.equal(configureNmea({ enabled: true, target: '127.0.0.1:14560', rateHz: 2 }), true);
  assert.deepEqual(sent[0], {
    type: 'nmea.configure',
    enabled: true,
    target: '127.0.0.1:14560',
    rateHz: 2
  });
  assert.equal(requestNmeaGet(), true);
  assert.deepEqual(sent[1], { type: 'nmea.get' });

  setNmeaTransport(null);
  assert.equal(configureNmea({ enabled: false }), false);
  assert.equal(nmeaState.error, '页面与服务端未连接');
});

test('configure 忽略 null target，不产生字段', () => {
  resetNmeaForTest();
  const sent = [];
  setNmeaTransport((text) => {
    sent.push(JSON.parse(text));
    return true;
  });
  configureNmea({ enabled: false, target: null, rateHz: 5 });
  assert.deepEqual(sent[0], { type: 'nmea.configure', enabled: false, rateHz: 5 });
});
