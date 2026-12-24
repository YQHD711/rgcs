/**
 * MAVLink v2 消息签名（GAP 5.10）前端纯逻辑单测：
 *   1. hex 密钥校验/规范化（与后端 64 hex、拒绝全零的规则一致）；
 *   2. signing.status 帧解析（decode.ts 的 ControlFrame 守卫）；
 *   3. signingFeed 单例：ingest 映射、忽略密钥类额外字段、signing.get 请求；
 *   4. 状态摘要 signingBadge：未启用/等待/已签名/未签名/拒收/配置无效。
 */

import test from 'node:test';
import assert from 'node:assert/strict';

import { parseControlFrame } from '../src/lib/decode.ts';
import {
  buildSigningConfigPatch,
  ingestSigningFrame,
  isValidSigningKeyHex,
  normalizeSigningKeyInput,
  requestSigningGet,
  requestSigningVerify,
  resetSigningFeedForTest,
  setSigningAvailable,
  setSigningTransport,
  signingBadge,
  signingState,
  signingTimestampToUnixMs
} from '../src/studio/signingFeed.ts';

test.afterEach(() => {
  resetSigningFeedForTest();
  setSigningTransport(null);
  setSigningAvailable(false);
});

const KEY = 'ab'.repeat(32);
const FRAME = {
  type: 'signing.status',
  enabled: true,
  link_id: 7,
  allow_unsigned: false,
  key_set: true,
  rx_signed: 12,
  rx_unsigned: 3,
  rx_bad: 2,
  rx_rejected: 2,
  tx_signed: 5,
  state: 'signed'
};

test('isValidSigningKeyHex: 64 位十六进制、容忍首尾空白与大小写、拒绝全零', () => {
  assert.equal(isValidSigningKeyHex(KEY), true);
  assert.equal(isValidSigningKeyHex('  ' + 'AB'.repeat(32) + '\n'), true);
  assert.equal(isValidSigningKeyHex(''), false);
  assert.equal(isValidSigningKeyHex('ab'.repeat(31)), false);
  assert.equal(isValidSigningKeyHex('ab'.repeat(33)), false);
  assert.equal(isValidSigningKeyHex('zz'.repeat(32)), false);
  assert.equal(isValidSigningKeyHex('ab cd'.repeat(13)), false);
  assert.equal(isValidSigningKeyHex('00'.repeat(32)), false, '全零占位密钥必须拒绝');
  assert.equal(isValidSigningKeyHex('0x' + 'ab'.repeat(31)), false, '不接受 0x 前缀');
  assert.equal(normalizeSigningKeyInput('  ' + 'AB'.repeat(32) + ' '), KEY);
});

test('decode: signing.status 解析为 ControlFrame 并防御式归一化字段', () => {
  const got = parseControlFrame(JSON.stringify(FRAME));
  assert.deepEqual(got, {
    type: 'signing.status',
    enabled: true,
    link_id: 7,
    allow_unsigned: false,
    key_set: true,
    rx_signed: 12,
    rx_unsigned: 3,
    rx_bad: 2,
    rx_rejected: 2,
    tx_signed: 5,
    state: 'signed',
    error: ''
  });
  // 缺字段：全部降级为安全默认，不抛异常
  const bare = parseControlFrame(JSON.stringify({ type: 'signing.status' }));
  assert.equal(bare.type, 'signing.status');
  assert.equal(bare.enabled, false);
  assert.equal(bare.key_set, false);
  assert.equal(bare.link_id, 0);
  assert.equal(bare.state, 'disabled');
  assert.equal(bare.rx_bad, 0);
  // 非法类型/范围：布尔只认真 true；计数非负取整；link_id 夹在 0..255；未知 state 降级
  const dirty = parseControlFrame(
    JSON.stringify({
      type: 'signing.status',
      enabled: 'true',
      key_set: 1,
      link_id: 999,
      rx_signed: -5,
      rx_bad: 2.9,
      rx_rejected: 'many',
      state: 'pwned'
    })
  );
  assert.equal(dirty.enabled, false);
  assert.equal(dirty.key_set, false);
  assert.equal(dirty.link_id, 255);
  assert.equal(dirty.rx_signed, 0);
  assert.equal(dirty.rx_bad, 2);
  assert.equal(dirty.rx_rejected, 0);
  assert.equal(dirty.state, 'disabled');
  // 非法 JSON / 其它类型不受影响
  assert.equal(parseControlFrame('{bad json'), null);
  const other = parseControlFrame(JSON.stringify({ type: 'pong', t: 1 }));
  assert.equal(other.type, 'pong');
});

test('signingFeed: ingest 映射、不含密钥、请求 signing.get', () => {
  // 未连接控制通道时请求失败且不发送
  setSigningTransport(null);
  setSigningAvailable(false);
  assert.equal(requestSigningGet(), false);

  const sent = [];
  setSigningTransport((text) => {
    sent.push(text);
    return true;
  });
  setSigningAvailable(true);
  assert.equal(requestSigningGet(), true);
  assert.deepEqual(JSON.parse(sent[0]), { type: 'signing.get' });

  // 非签名帧不吃
  assert.equal(ingestSigningFrame({ type: 'hello', signing: FRAME }), false);
  assert.equal(signingState.received, false);

  // 即便服务端误带原始密钥字段，feed 也不会保存它
  assert.equal(ingestSigningFrame({ ...FRAME, mavlink_signing_key: KEY, key: KEY }), true);
  assert.equal(signingState.received, true);
  assert.equal(signingState.enabled, true);
  assert.equal(signingState.linkId, 7);
  assert.equal(signingState.allowUnsigned, false);
  assert.equal(signingState.keySet, true);
  assert.equal(signingState.rxSigned, 12);
  assert.equal(signingState.rxUnsigned, 3);
  assert.equal(signingState.rxBad, 2);
  assert.equal(signingState.rxRejected, 2);
  assert.equal(signingState.txSigned, 5);
  assert.equal(signingState.state, 'signed');
  assert.equal(JSON.stringify(signingState).includes(KEY), false, 'feed 状态里不得出现密钥');

  // 第二帧覆盖第一帧，错误信息可携带
  assert.equal(
    ingestSigningFrame({
      type: 'signing.status',
      enabled: true,
      state: 'rejected',
      error: '签名密钥无效'
    }),
    true
  );
  assert.equal(signingState.state, 'rejected');
  assert.equal(signingState.error, '签名密钥无效');
  assert.equal(signingState.rxSigned, 0);
  assert.equal(signingState.keySet, false);

  // 通道断开：请求失败
  setSigningAvailable(false);
  assert.equal(requestSigningGet(), false);
  setSigningTransport(null);
});

test('signingBadge: 未启用/等待/已签名/未签名/拒收/配置无效 的摘要与色调', () => {
  const base = {
    enabled: false,
    linkId: 0,
    allowUnsigned: false,
    keySet: false,
    rxSigned: 0,
    rxUnsigned: 0,
    rxBad: 0,
    rxRejected: 0,
    txSigned: 0,
    state: 'disabled',
    error: '',
    received: true,
    available: true
  };
  assert.equal(signingBadge({ ...base, received: false }).label, '签名状态未知（等待服务端）');
  assert.equal(signingBadge(base).label, '未启用');
  assert.equal(signingBadge(base).tone, 'muted');
  assert.equal(signingBadge({ ...base, keySet: true }).label, '未启用（已保存密钥）');

  const waiting = signingBadge({ ...base, enabled: true, state: 'waiting' });
  assert.equal(waiting.label, '已启用 · 等待飞控帧');
  assert.equal(waiting.tone, 'muted');

  const signed = signingBadge({ ...base, enabled: true, state: 'signed', rxSigned: 8 });
  assert.match(signed.label, /已启用 · 已收到签名帧 8 条/);
  assert.equal(signed.tone, 'ok');
  const signedBad = signingBadge({ ...base, enabled: true, state: 'signed', rxSigned: 8, rxBad: 2 });
  assert.match(signedBad.label, /校验失败 2 条/);
  assert.equal(signedBad.tone, 'warn');

  const unsigned = signingBadge({ ...base, enabled: true, state: 'unsigned', rxUnsigned: 4, allowUnsigned: true });
  assert.match(unsigned.label, /飞控未签名/);
  assert.match(unsigned.label, /已放行 4 条/);
  assert.equal(unsigned.tone, 'warn');

  const rejected = signingBadge({ ...base, enabled: true, state: 'rejected', rxBad: 3, rxRejected: 5 });
  assert.match(rejected.label, /帧被拒收 5 条/);
  assert.match(rejected.label, /坏签名\/重放 3/);
  assert.match(rejected.label, /未签名被拒 2/);
  assert.equal(rejected.tone, 'bad');

  const broken = signingBadge({ ...base, enabled: true, state: 'rejected', error: '签名密钥无效' });
  assert.match(broken.label, /签名配置无效/);
  assert.equal(broken.tone, 'bad');
});

test('EN：signingBadge 各状态的徽标走词典，默认 zh-CN 不变', () => {
  const base = {
    enabled: false,
    linkId: 0,
    allowUnsigned: false,
    keySet: false,
    rxSigned: 0,
    rxUnsigned: 0,
    rxBad: 0,
    rxRejected: 0,
    txSigned: 0,
    state: 'disabled',
    error: '',
    received: true,
    available: true
  };
  assert.equal(signingBadge({ ...base, received: false }, 'en').label, 'Signing status unknown (waiting for server)');
  assert.equal(signingBadge(base, 'en').label, 'Disabled');
  assert.equal(signingBadge({ ...base, keySet: true }, 'en').label, 'Disabled (key saved)');
  assert.equal(
    signingBadge({ ...base, enabled: true, state: 'waiting' }, 'en').label,
    'Enabled · waiting for vehicle frames'
  );
  assert.equal(
    signingBadge({ ...base, enabled: true, state: 'signed', rxSigned: 8 }, 'en').label,
    'Enabled · signed frames received: 8'
  );
  assert.match(
    signingBadge({ ...base, enabled: true, state: 'signed', rxSigned: 8, rxBad: 2 }, 'en').label,
    /verification failed: 2/
  );
  assert.equal(
    signingBadge({ ...base, enabled: true, state: 'unsigned', rxUnsigned: 4, allowUnsigned: true }, 'en').label,
    'Enabled · vehicle frames unsigned (4 allowed)'
  );
  const rej = signingBadge({ ...base, enabled: true, state: 'rejected', rxBad: 3, rxRejected: 5 }, 'en');
  assert.equal(rej.label, 'Enabled · frames rejected: 5 (bad signature/replay: 3, unsigned rejected: 2)');
  assert.equal(rej.tone, 'bad');
  const broken = signingBadge({ ...base, enabled: true, state: 'rejected', error: 'bad key' }, 'en');
  assert.equal(broken.label, 'Invalid signing configuration: bad key');
  assert.equal(signingBadge(base).label, '未启用');
  for (const s of [
    signingBadge({ ...base, received: false }, 'en'),
    signingBadge({ ...base, keySet: true }, 'en'),
    signingBadge({ ...base, enabled: true, state: 'signed', rxSigned: 1, rxBad: 1 }, 'en'),
    signingBadge({ ...base, enabled: true, state: 'rejected', rxBad: 1, rxRejected: 2 }, 'en')
  ]) {
    assert.ok(!/[\u3400-\u9fff]/.test(s.label), 'EN 徽标含中文: ' + s.label);
  }
});
test('requestSigningVerify: 只发 frame_hex/key_hex/req_id，按 req_id 关联结果且不保留密钥', async () => {
  const sent = [];
  setSigningTransport((text) => {
    sent.push(JSON.parse(text));
    return true;
  });
  setSigningAvailable(true);
  const FRAME = 'fd010203';
  const p = requestSigningVerify('  ' + FRAME + '  ', '  ' + KEY + '  ');
  assert.equal(sent.length, 1);
  assert.equal(sent[0].type, 'signing.verify');
  assert.equal(sent[0].frame_hex, '  ' + FRAME + '  ');
  assert.equal(sent[0].key_hex, KEY, '密钥 trim + 小写，与设置口径一致');
  assert.equal(typeof sent[0].req_id, 'number');
  assert.deepEqual(Object.keys(sent[0]).sort(), ['frame_hex', 'key_hex', 'req_id', 'type']);

  // 同一时刻只允许一个验签请求
  await assert.rejects(requestSigningVerify(FRAME, KEY), /上一次签名验证还没结束/);

  let settled = false;
  p.then(() => {
    settled = true;
  });
  // 别的 req_id 结果不能结算当前请求
  ingestSigningFrame({
    type: 'signing.verify.result',
    req_id: sent[0].req_id + 1,
    signed: true,
    valid: true
  });
  await Promise.resolve();
  assert.equal(settled, false);

  const result = {
    type: 'signing.verify.result',
    req_id: sent[0].req_id,
    signed: true,
    valid: true,
    sysid: 1,
    compid: 1,
    msgid: 30,
    sequence: 7,
    payload_len: 28,
    incompat_flags: 1,
    compat_flags: 0,
    link_id: 7,
    timestamp: 123456789,
    signature: '227607e5e2c6',
    computed_signature: '227607e5e2c6',
    key_hex: KEY // 即便服务端误带密钥，也绝不进入前端结果
  };
  assert.equal(ingestSigningFrame(result), true);
  const got = await p;
  assert.deepEqual(got, {
    signed: true,
    valid: true,
    sysid: 1,
    compid: 1,
    msgid: 30,
    sequence: 7,
    payloadLen: 28,
    incompatFlags: 1,
    compatFlags: 0,
    linkId: 7,
    timestamp: 123456789,
    signature: '227607e5e2c6',
    computedSignature: '227607e5e2c6'
  });
  assert.equal(JSON.stringify(got).includes(KEY), false, '验签结果不得包含密钥');
  assert.equal('key_hex' in got, false);
});

test('requestSigningVerify: 未签名/无效结果的防御归一化与 signing.error 拒绝', async () => {
  const sent = [];
  setSigningTransport((text) => {
    sent.push(JSON.parse(text));
    return true;
  });
  setSigningAvailable(true);

  const p1 = requestSigningVerify('fd00', KEY);
  ingestSigningFrame({
    type: 'signing.verify.result',
    req_id: sent[0].req_id,
    signed: false,
    valid: true, // 未签名帧即使误报 valid 也必须归一为 false
    msgid: 0,
    sysid: 1,
    extra: 'ignored'
  });
  const unsigned = await p1;
  assert.equal(unsigned.signed, false);
  assert.equal(unsigned.valid, false);
  assert.equal(unsigned.linkId, 0);
  assert.equal(unsigned.signature, '');

  const p2 = requestSigningVerify('fd00', KEY);
  ingestSigningFrame({
    type: 'signing.error',
    req_id: sent[1].req_id,
    code: 'bad_request',
    message: '帧被截断'
  });
  await assert.rejects(p2, /帧被截断/);
  assert.equal(ingestSigningFrame({ type: 'signing.error', req_id: 999, message: '过期' }), true);

  // 客户端先行校验：空帧 / 坏密钥 / 未连接，不发请求
  const before = sent.length;
  await assert.rejects(requestSigningVerify('   ', KEY), /请先粘贴/);
  await assert.rejects(requestSigningVerify('fd00', '00'.repeat(32)), /64 位十六进制/);
  assert.equal(sent.length, before);
  setSigningAvailable(false);
  await assert.rejects(requestSigningVerify('fd00', KEY), /控制通道未连接/);
  setSigningTransport(null);
  setSigningAvailable(true);
  await assert.rejects(requestSigningVerify('fd00', KEY), /控制通道未连接/);
});

test('requestSigningVerify: 超时清 pending，迟到结果被丢弃', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const sent = [];
  setSigningTransport((text) => {
    sent.push(JSON.parse(text));
    return true;
  });
  setSigningAvailable(true);
  const p = requestSigningVerify('fd00', KEY);
  const rejected = assert.rejects(p, /签名验证超时/);
  t.mock.timers.tick(8000);
  await rejected;
  // 超时后同 req_id 的迟到帧不能抛异常，也不能重新结算
  assert.equal(
    ingestSigningFrame({ type: 'signing.verify.result', req_id: sent[0].req_id, signed: true, valid: true }),
    true
  );
  // pending 已清，可以发下一次
  const p2 = requestSigningVerify('fd00', KEY);
  ingestSigningFrame({ type: 'signing.verify.result', req_id: sent[1].req_id, signed: true, valid: true });
  assert.equal((await p2).valid, true);
});

test('signingTimestampToUnixMs: 2015 基线与 10µs 刻度换算，异常值返回 null', () => {
  assert.equal(signingTimestampToUnixMs(100), 1420070400001, '100 ticks = 1 ms');
  assert.equal(signingTimestampToUnixMs(123456789), 1420070400000 + 1234567.89);
  for (const bad of [0, -1, NaN, Infinity, -Infinity]) {
    assert.equal(signingTimestampToUnixMs(bad), null, String(bad));
  }
});

test('buildSigningConfigPatch: 密钥留空保持、新密钥规范化、清除与表单校验', () => {
  const base = { enabled: true, allowUnsigned: false, linkId: 7, keySet: true };
  // 留空 = 保持已保存密钥：不发 key / key_clear，只提交开关与 Link ID
  assert.deepEqual(buildSigningConfigPatch(base, '   ', false), {
    ok: true,
    patch: { mavlink_signing_enabled: true, mavlink_signing_allow_unsigned: false, mavlink_signing_link_id: 7 }
  });
  // 新密钥：trim + 小写并随补丁提交
  assert.deepEqual(
    buildSigningConfigPatch({ ...base, enabled: false, allowUnsigned: true }, '  ' + KEY.toUpperCase() + '  ', false),
    {
      ok: true,
      patch: {
        mavlink_signing_enabled: false,
        mavlink_signing_allow_unsigned: true,
        mavlink_signing_link_id: 7,
        mavlink_signing_key: KEY
      }
    }
  );
  // 清除已保存密钥（关闭启用时允许）
  assert.deepEqual(buildSigningConfigPatch({ ...base, enabled: false }, '', true), {
    ok: true,
    patch: {
      mavlink_signing_enabled: false,
      mavlink_signing_allow_unsigned: false,
      mavlink_signing_link_id: 7,
      mavlink_signing_key_clear: true
    }
  });
  // 清除 + 新密钥同时提交 / 坏密钥 / 启用但无密钥 / 清除唯一密钥仍启用 / Link ID 越界
  assert.equal(buildSigningConfigPatch(base, KEY, true).ok, false);
  assert.equal(buildSigningConfigPatch(base, KEY, true).error, '清除已保存的密钥时不要同时填写新密钥');
  assert.equal(buildSigningConfigPatch({ ...base, keySet: false }, 'zz', false).ok, false);
  const noKey = buildSigningConfigPatch({ ...base, keySet: false }, '', false);
  assert.equal(noKey.ok, false);
  assert.match(noKey.error, /启用签名前需先设置/);
  const clearingOnlyKey = buildSigningConfigPatch(base, '', true);
  assert.equal(clearingOnlyKey.ok, false);
  assert.match(clearingOnlyKey.error, /启用签名前需先设置/);
  // 未启用且没有密钥时可以保存（可以先准备好开关以外的其它字段，之后再加密钥）
  assert.equal(
    buildSigningConfigPatch({ enabled: false, allowUnsigned: false, linkId: 0, keySet: false }, '', false).ok,
    true
  );
  for (const bad of [-1, 256, 1.5, NaN, Infinity, null]) {
    const r = buildSigningConfigPatch({ ...base, linkId: bad }, '', false);
    assert.equal(r.ok, false, 'Link ID 非法应拒绝：' + String(bad));
    assert.equal(r.error, 'Link ID 必须是 0–255 的整数');
  }
});
