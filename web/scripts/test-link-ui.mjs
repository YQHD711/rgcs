/**
 * 连接管理纯逻辑与 link.status 新字段解析的单测。
 *
 * 直接吃 .ts（Node 22.6+ 原生剥离类型）：linkUi.ts 的文案函数不依赖 Svelte，
 * decode.ts 的 parseControlFrame 是纯函数，两边都能在 node:test 里直接验。
 * 重点是旧后端缺字段 / 坏数组 / 坏 source 时的安全默认——这些分支界面最容易读成 undefined。
 */
import test from 'node:test';
import assert from 'node:assert/strict';

import {
  formatRetryCountdown,
  linkActionKind,
  linkActionLabel,
  linkCommandErrorText,
  linkErrorText,
  linkRetryHint,
  linkStatusText,
  parseRetryInput,
  probeProgressText
} from '../src/lib/linkUi.ts';
import { parseControlFrame } from '../src/lib/decode.ts';

/** 一帧完整的新后端 link.status（可按用例覆盖字段） */
function linkFrame(over = {}) {
  return JSON.stringify({
    type: 'link.status',
    phase: 'disconnected',
    endpoint: 'serial:COM14:115200',
    since_s: 5,
    hb_age_s: null,
    vehicle: false,
    error: '',
    source: 'manual',
    retry_attempt: 2,
    retry_in_s: 3.2,
    retry_interval_s: 3,
    probe_done: null,
    probe_total: null,
    last_ok: 'serial:COM14:115200',
    recent: ['serial:COM14:115200', 'tcp:127.0.0.1:5760'],
    candidates: ['tcp:127.0.0.1:5760'],
    ...over
  });
}

function parseLink(over = {}) {
  const f = parseControlFrame(linkFrame(over));
  assert.ok(f !== null && f.type === 'link.status', '应解析为 link.status');
  return f;
}

// ---------------------------------------------------------------------------
// 按钮文案
// ---------------------------------------------------------------------------

test('linkActionLabel：connected→断开；connecting/disconnected→停止；idle→null', () => {
  assert.equal(linkActionLabel('connected'), '断开');
  assert.equal(linkActionLabel('connecting'), '停止');
  assert.equal(linkActionLabel('disconnected'), '停止');
  assert.equal(linkActionLabel('idle'), null);
  assert.equal(linkActionLabel('bogus'), null);
});

// ---------------------------------------------------------------------------
// 重试间隔提示
// ---------------------------------------------------------------------------

test('linkRetryHint：0=只试一轮，正数=每 N 秒重试', () => {
  assert.match(linkRetryHint(0), /只试一轮/);
  assert.equal(linkRetryHint(3), '每 3 秒重试');
  assert.equal(linkRetryHint(0.5), '每 0.5 秒重试');
  assert.equal(linkRetryHint(2.5), '每 2.5 秒重试');
  assert.equal(linkRetryHint(120), '每 120 秒重试');
  // 异常输入不显示「每 0 秒」这种忽悠人的文案
  assert.match(linkRetryHint(-1), /只试一轮/);
  assert.match(linkRetryHint(Number.NaN), /只试一轮/);
});

// ---------------------------------------------------------------------------
// 探测进度
// ---------------------------------------------------------------------------

test('probeProgressText：3/9 组；缺一不可；越界截断', () => {
  assert.equal(probeProgressText(3, 9), '3/9 组');
  assert.equal(probeProgressText(0, 9), '0/9 组');
  assert.equal(probeProgressText(9, 9), '9/9 组');
  assert.equal(probeProgressText(12, 9), '9/9 组');
  assert.equal(probeProgressText(null, 9), '');
  assert.equal(probeProgressText(3, null), '');
  assert.equal(probeProgressText(null, null), '');
  assert.equal(probeProgressText(undefined, undefined), '');
  assert.equal(probeProgressText(0, 0), '');
  assert.equal(probeProgressText(1, -3), '');
  assert.equal(probeProgressText(Number.NaN, 9), '');
});

// ---------------------------------------------------------------------------
// 重试倒计时
// ---------------------------------------------------------------------------

test('formatRetryCountdown：次数 + 向上取整的秒数；null 省略对应片段', () => {
  assert.equal(formatRetryCountdown(3.2, 2), '第 2 次重试 · 4 秒后重连');
  assert.equal(formatRetryCountdown(0.2, 1), '第 1 次重试 · 1 秒后重连');
  assert.equal(formatRetryCountdown(0, 1), '第 1 次重试 · 0 秒后重连');
  assert.equal(formatRetryCountdown(null, 2), '第 2 次重试');
  assert.equal(formatRetryCountdown(5, 0), '5 秒后重连');
  assert.equal(formatRetryCountdown(null, 0), '');
  assert.equal(formatRetryCountdown(2.5, null), '3 秒后重连');
});

// ---------------------------------------------------------------------------
// 状态主文案
// ---------------------------------------------------------------------------

test('linkStatusText：connecting 非 auto 是「连接中」，auto 是「自动探测中」+ 进度', () => {
  assert.equal(linkStatusText({ phase: 'connecting', source: 'manual' }), '连接中');
  assert.equal(linkStatusText({ phase: 'connecting', source: '' }), '连接中');
  assert.equal(linkStatusText({ phase: 'connecting', source: 'auto' }), '自动探测中');
  assert.equal(
    linkStatusText({ phase: 'connecting', source: 'auto', probeDone: 3, probeTotal: 9 }),
    '自动探测中 · 3/9 组'
  );
  // 缺 probe_total 时只显示「自动探测中」，不能拼出 3/undefined 组
  assert.equal(linkStatusText({ phase: 'connecting', source: 'auto', probeDone: 3, probeTotal: null }), '自动探测中');
});

test('linkStatusText：disconnected 必须说出重试次数/倒计时，不只写「重连中」', () => {
  const full = linkStatusText({
    phase: 'disconnected',
    source: 'manual',
    retryAttempt: 2,
    retryInS: 3.2,
    retryIntervalS: 3
  });
  assert.equal(full, '已断开 · 第 2 次重试 · 4 秒后重连');
  assert.ok(!full.includes('重连中'));
  // retry_in_s = null：省略倒计时，但仍说第几次重试
  assert.equal(linkStatusText({ phase: 'disconnected', retryAttempt: 1, retryInS: null }), '已断开 · 第 1 次重试');
  // attempt=0 时省略次数，只留倒计时
  assert.equal(linkStatusText({ phase: 'disconnected', retryAttempt: 0, retryInS: 0.2 }), '已断开 · 1 秒后重连');
  assert.equal(linkStatusText({ phase: 'disconnected', retryAttempt: 0, retryInS: null }), '已断开');
});

test('linkStatusText：connected / idle 分支', () => {
  assert.equal(linkStatusText({ phase: 'connected', vehicle: true, hbAgeS: 0.3 }), '飞控在线');
  assert.equal(linkStatusText({ phase: 'connected', vehicle: false, hbAgeS: null }), '已连接 · 等待心跳');
  assert.equal(linkStatusText({ phase: 'connected', vehicle: false, hbAgeS: 4.4 }), '已连接 · 失联 4s');
  assert.equal(linkStatusText({ phase: 'idle' }), '未连接');
  assert.equal(linkStatusText({ phase: 'whatever' }), '未连接');
});

test('linkStatusText 兼容直接传 link.status 帧的 snake_case 字段', () => {
  const f = parseLink({ retry_attempt: 3, retry_in_s: 1.1, source: 'auto' });
  assert.equal(linkStatusText(f), '已断开 · 第 3 次重试 · 2 秒后重连');
});

// ---------------------------------------------------------------------------
// 重试间隔输入解析
// ---------------------------------------------------------------------------

test('parseRetryInput：空→null（跟随启动参数）；0→0；0.5–120→number', () => {
  assert.equal(parseRetryInput(''), null);
  assert.equal(parseRetryInput('   '), null);
  assert.equal(parseRetryInput('0'), 0);
  assert.equal(parseRetryInput(' 0.0 '), 0);
  assert.equal(parseRetryInput('0.5'), 0.5);
  assert.equal(parseRetryInput('3'), 3);
  assert.equal(parseRetryInput(' 2.5 '), 2.5);
  assert.equal(parseRetryInput('120'), 120);
});

test('parseRetryInput：负数 / 0.25 / 超 120 / 非数字 → { error }', () => {
  for (const bad of ['-1', '-0.5', '0.25', '0.49', '120.01', '121', 'abc', '1e999', '3 秒', 'Infinity', 'NaN']) {
    const r = parseRetryInput(bad);
    assert.ok(r !== null && typeof r === 'object', bad + ' 应返回 error 对象');
    assert.match(r.error, /重试间隔/, bad + ' 的错误文案');
    assert.equal(r.errorKey, 'connection.retry.invalid', '应暴露词典 key（D-030：SettingsDock 存 key 随语言重渲染）');
  }
});

// ---------------------------------------------------------------------------
// decode.ts：link.status 新字段
// ---------------------------------------------------------------------------

test('link.status：统一连接管理新字段全部解析', () => {
  const f = parseLink();
  assert.equal(f.source, 'manual');
  assert.equal(f.retry_attempt, 2);
  assert.equal(f.retry_in_s, 3.2);
  assert.equal(f.retry_interval_s, 3);
  assert.equal(f.probe_done, null);
  assert.equal(f.probe_total, null);
  assert.equal(f.last_ok, 'serial:COM14:115200');
  assert.deepEqual(f.recent, ['serial:COM14:115200', 'tcp:127.0.0.1:5760']);
  assert.deepEqual(f.candidates, ['tcp:127.0.0.1:5760']);
  // 原有字段不能被新解析带跑
  assert.equal(f.phase, 'disconnected');
  assert.equal(f.endpoint, 'serial:COM14:115200');
  assert.equal(f.since_s, 5);
  assert.equal(f.hb_age_s, null);
  assert.equal(f.vehicle, false);
  assert.equal(f.error, '');
});

test('link.status：auto 探测进度 / 重试倒计时字段', () => {
  const f = parseLink({
    phase: 'connecting',
    source: 'auto',
    retry_attempt: 0,
    retry_in_s: null,
    retry_interval_s: 0,
    probe_done: 3,
    probe_total: 9,
    recent: [],
    candidates: ['tcp:127.0.0.1:5760', 'serial:COM14:115200']
  });
  assert.equal(f.source, 'auto');
  assert.equal(f.probe_done, 3);
  assert.equal(f.probe_total, 9);
  assert.equal(f.retry_attempt, 0);
  assert.equal(f.retry_in_s, null);
  assert.equal(f.retry_interval_s, 0);
  assert.deepEqual(f.candidates, ['tcp:127.0.0.1:5760', 'serial:COM14:115200']);
});

test('link.status：旧后端缺新字段 → 安全默认（不出现 undefined）', () => {
  const f = parseControlFrame(
    JSON.stringify({
      type: 'link.status',
      phase: 'connected',
      endpoint: 'tcp:127.0.0.1:5760',
      since_s: 1,
      hb_age_s: 0.2,
      vehicle: true,
      error: ''
    })
  );
  assert.ok(f !== null && f.type === 'link.status');
  assert.equal(f.source, '');
  assert.equal(f.retry_attempt, 0);
  assert.equal(f.retry_in_s, null);
  assert.equal(f.retry_interval_s, 0);
  assert.equal(f.probe_done, null);
  assert.equal(f.probe_total, null);
  assert.equal(f.last_ok, '');
  assert.deepEqual(f.recent, []);
  assert.deepEqual(f.candidates, []);
  // 缺字段时旧文案仍能正常算
  assert.equal(linkStatusText(f), '飞控在线');
});

test('link.status：坏 source / 坏数字 / 坏数组都降级成安全值', () => {
  const f = parseLink({
    source: 'satellite',
    retry_attempt: -3,
    retry_in_s: 'soon',
    retry_interval_s: '5',
    probe_done: '3',
    probe_total: -9,
    last_ok: 42,
    recent: 'not-an-array',
    candidates: { a: 1 }
  });
  assert.equal(f.source, '');
  assert.equal(f.retry_attempt, 0);
  assert.equal(f.retry_in_s, null);
  assert.equal(f.retry_interval_s, 0);
  assert.equal(f.probe_done, null);
  assert.equal(f.probe_total, null);
  assert.equal(f.last_ok, '');
  assert.deepEqual(f.recent, []);
  assert.deepEqual(f.candidates, []);
});

test('link.status：数组逐项校验字符串、丢空串，recent 最多 20 条，candidates 不截断', () => {
  const many = Array.from({ length: 25 }, (_, i) => 'tcp:10.0.0.' + i + ':5760');
  const f = parseLink({
    recent: [...many, 7, null, '', { x: 1 }],
    candidates: ['tcp:a:1', 3, '', null, 'serial:COM1:115200']
  });
  assert.equal(f.recent.length, 20);
  assert.equal(f.recent[0], many[0]);
  assert.equal(f.recent[19], many[19]);
  assert.deepEqual(f.candidates, ['tcp:a:1', 'serial:COM1:115200']);
});

// ---------------------------------------------------------------------------
// decode.ts：hello.link 同构解析
// ---------------------------------------------------------------------------

test('hello.link：走同一个解析（与 link.status 同构）', () => {
  const f = parseControlFrame(
    JSON.stringify({
      type: 'hello',
      proto: 1,
      server: 'gcsd/test',
      fields: [],
      link: {
        type: 'link.status',
        phase: 'disconnected',
        endpoint: 'serial:COM14:115200',
        since_s: 7,
        hb_age_s: null,
        vehicle: false,
        error: '超时',
        source: 'auto',
        retry_attempt: 1,
        retry_in_s: 2.1,
        retry_interval_s: 3,
        probe_done: 2,
        probe_total: 9,
        last_ok: 'serial:COM14:115200',
        recent: ['serial:COM14:115200'],
        candidates: ['serial:COM14:115200', 'tcp:127.0.0.1:5760']
      }
    })
  );
  assert.ok(f !== null && f.type === 'hello');
  assert.ok(f.link !== undefined, 'hello.link 应被解析');
  assert.equal(f.link.type, 'link.status');
  assert.equal(f.link.source, 'auto');
  assert.equal(f.link.retry_attempt, 1);
  assert.equal(f.link.retry_in_s, 2.1);
  assert.equal(f.link.retry_interval_s, 3);
  assert.equal(f.link.probe_done, 2);
  assert.equal(f.link.probe_total, 9);
  assert.equal(f.link.last_ok, 'serial:COM14:115200');
  assert.deepEqual(f.link.recent, ['serial:COM14:115200']);
  assert.deepEqual(f.link.candidates, ['serial:COM14:115200', 'tcp:127.0.0.1:5760']);
  assert.equal(linkStatusText(f.link), '已断开 · 第 1 次重试 · 3 秒后重连');
});

test('hello.link：旧后端不带 link / link 不是对象 → undefined（不崩）', () => {
  const noLink = parseControlFrame(JSON.stringify({ type: 'hello', proto: 1, server: 'old', fields: [] }));
  assert.ok(noLink !== null && noLink.type === 'hello');
  assert.equal(noLink.link, undefined);
  for (const bad of [null, 'link', 3, []]) {
    const f = parseControlFrame(JSON.stringify({ type: 'hello', proto: 1, server: 'old', fields: [], link: bad }));
    assert.ok(f !== null && f.type === 'hello');
    assert.equal(f.link, undefined, 'link=' + JSON.stringify(bad) + ' 应被忽略');
  }
});

test('hello.link：缺新字段时同样给安全默认', () => {
  const f = parseControlFrame(
    JSON.stringify({
      type: 'hello',
      proto: 1,
      server: 'old',
      fields: [],
      link: { type: 'link.status', phase: 'idle', endpoint: '', since_s: 0, hb_age_s: null, vehicle: false, error: '' }
    })
  );
  assert.ok(f !== null && f.type === 'hello' && f.link !== undefined);
  assert.equal(f.link.source, '');
  assert.equal(f.link.retry_attempt, 0);
  assert.equal(f.link.retry_in_s, null);
  assert.equal(f.link.retry_interval_s, 0);
  assert.equal(f.link.probe_done, null);
  assert.equal(f.link.probe_total, null);
  assert.equal(f.link.last_ok, '');
  assert.deepEqual(f.link.recent, []);
  assert.deepEqual(f.link.candidates, []);
});

// ---------------------------------------------------------------------------
// P1：英文 locale（默认 zh-CN 的旧断言上面已覆盖，这里锁 EN 输出）
// ---------------------------------------------------------------------------

test('linkActionKind：与语言无关的语义（App 用它选按钮 title，不按中文比较）', () => {
  assert.equal(linkActionKind('connected'), 'disconnect');
  assert.equal(linkActionKind('connecting'), 'stop');
  assert.equal(linkActionKind('disconnected'), 'stop');
  assert.equal(linkActionKind('idle'), null);
});

test('EN：linkActionLabel / linkRetryHint / probeProgressText / formatRetryCountdown', () => {
  assert.equal(linkActionLabel('connected', 'en'), 'Disconnect');
  assert.equal(linkActionLabel('connecting', 'en'), 'Stop');
  assert.equal(linkActionLabel('idle', 'en'), null);
  assert.equal(linkRetryHint(3, 'en'), 'Retry every 3 s');
  assert.equal(linkRetryHint(0.5, 'en'), 'Retry every 0.5 s');
  assert.equal(linkRetryHint(0, 'en'), 'One attempt only (no auto-retry)');
  assert.equal(probeProgressText(3, 9, 'en'), '3/9 groups');
  assert.equal(probeProgressText(null, 9, 'en'), '');
  assert.equal(formatRetryCountdown(3.2, 2, 'en'), 'Retry #2 · Reconnect in 4 s');
  assert.equal(formatRetryCountdown(null, 2, 'en'), 'Retry #2');
  assert.equal(formatRetryCountdown(0.2, 0, 'en'), 'Reconnect in 1 s');
  assert.equal(formatRetryCountdown(null, 0, 'en'), '');
});

test('EN：linkStatusText 全部分支', () => {
  assert.equal(linkStatusText({ phase: 'connected', vehicle: true }, 'en'), 'Vehicle online');
  assert.equal(
    linkStatusText({ phase: 'connected', vehicle: false, hbAgeS: null }, 'en'),
    'Connected · waiting for heartbeat'
  );
  assert.equal(
    linkStatusText({ phase: 'connected', vehicle: false, hbAgeS: 4.4 }, 'en'),
    'Connected · no heartbeat for 4s'
  );
  assert.equal(linkStatusText({ phase: 'connecting', source: 'manual' }, 'en'), 'Connecting');
  assert.equal(linkStatusText({ phase: 'connecting', source: 'auto' }, 'en'), 'Auto-probing');
  assert.equal(
    linkStatusText({ phase: 'connecting', source: 'auto', probeDone: 3, probeTotal: 9 }, 'en'),
    'Auto-probing · 3/9 groups'
  );
  assert.equal(
    linkStatusText({ phase: 'disconnected', retryAttempt: 2, retryInS: 3.2 }, 'en'),
    'Disconnected · Retry #2 · Reconnect in 4 s'
  );
  assert.equal(linkStatusText({ phase: 'disconnected', retryAttempt: 0, retryInS: null }, 'en'), 'Disconnected');
  assert.equal(linkStatusText({ phase: 'idle' }, 'en'), 'Not connected');
});

test('EN：parseRetryInput 的错误文案也走词典（仍然包含 Retry interval）', () => {
  for (const bad of ['-1', '0.25', '121', 'abc']) {
    const r = parseRetryInput(bad, 'en');
    assert.ok(r !== null && typeof r === 'object');
    assert.match(r.error, /Retry interval/);
  }
  assert.equal(parseRetryInput('3', 'en'), 3);
  assert.equal(parseRetryInput('', 'en'), null);
});

// ---------------------------------------------------------------------------
// P2：结构化连接错误（error_code + error_params；旧后端/未知码回退 error）
// ---------------------------------------------------------------------------

test('link.status 解析 error_code / error_params；旧后端缺省为空串/{}', () => {
  const f = parseLink({
    error: 'No service is listening on tcp:127.0.0.1:1 (connection refused).',
    error_code: 'link.tcp_refused',
    error_params: { endpoint: 'tcp:127.0.0.1:1', groups: 4 }
  });
  assert.equal(f.error_code, 'link.tcp_refused');
  assert.deepEqual(f.error_params, { endpoint: 'tcp:127.0.0.1:1', groups: 4 });
  const old = parseLink({ error: '旧后端中文错误' });
  assert.equal(old.error_code, '');
  assert.deepEqual(old.error_params, {});
  assert.equal(old.error, '旧后端中文错误');
});

test('linkErrorText：按词典渲染 zh-CN / en，参数插值；未知码与旧后端回退 error 原句', () => {
  const meta = { error: 'fallback', error_code: 'link.tcp_refused', error_params: { endpoint: 'tcp:127.0.0.1:5760' } };
  const zh = linkErrorText(meta, 'zh-CN');
  const en = linkErrorText(meta, 'en');
  assert.match(zh, /tcp:127\.0\.0\.1:5760 上没有服务在监听/);
  assert.match(en, /No service is listening on tcp:127\.0\.0\.1:5760/);
  assert.ok(!/[\u3400-\u9fff]/.test(en), 'EN 错误文案不应残留中文');
  assert.equal(linkErrorText({ error: 'legacy sentence' }, 'en'), 'legacy sentence');
  assert.equal(linkErrorText({ error: 'legacy', error_code: 'no.such.code' }, 'en'), 'legacy');
  assert.equal(
    linkErrorText({ error_code: 'link.serial_access_denied', error_params: { endpoint: 'serial:COM14:115200' } }, 'en'),
    'Cannot open serial:COM14:115200: the serial port may be in use by another program, or Windows denied access.'
  );
  assert.equal(linkErrorText({}, 'zh-CN'), '');
  // 默认 locale = zh-CN（旧调用不变）
  assert.match(linkErrorText(meta), /没有服务在监听/);
});

test('linkErrorText：autoprobe / interrupted / bt.scan_failed 等码都走词典', () => {
  const auto = linkErrorText({ error: 'x', error_code: 'link.autoprobe_failed', error_params: { groups: 12 } }, 'en');
  assert.match(auto, /Auto-connect found no vehicle: tried 12 candidate groups/);
  assert.ok(!/[\u3400-\u9fff]/.test(linkErrorText({ error: 'x', error_code: 'link.interrupted' }, 'en')));
  assert.match(linkErrorText({ error: 'x', error_code: 'link.interrupted' }, 'zh-CN'), /链路中断/);
  assert.match(
    linkErrorText({ error: 'x', error_code: 'bt.scan_failed', error_params: { detail: 'adapter off' } }, 'en'),
    /BLE scan failed: adapter off/
  );
});

test('linkCommandErrorText：link.error 既有 code → 词典；未知 code 返回空串（不显示裸 key）', () => {
  assert.match(linkCommandErrorText('bad_request', 'en'), /source must not be empty/);
  assert.match(linkCommandErrorText('busy', 'zh-CN'), /上一次链路操作还没处理完/);
  assert.match(linkCommandErrorText('not_switchable', 'en'), /cannot be switched/);
  assert.equal(linkCommandErrorText('bad_endpoint', 'en'), '');
  assert.equal(linkCommandErrorText('weird', 'en'), '');
});

test('D-030 /settings 错误码：linkErrorText 按 errors.settings.* 渲染 zh/en；未知码回退 error', () => {
  const meta = {
    error: 'log_retention_days is out of range: 9999 (expected 0..=3650)',
    error_code: 'settings.log_retention_out_of_range',
    error_params: { value: 9999 }
  };
  assert.match(linkErrorText(meta, 'en'), /log_retention_days is out of range: 9999/);
  assert.match(linkErrorText(meta, 'zh-CN'), /log_retention_days 越界：9999/);
  const boolErr = {
    error: 'x',
    error_code: 'settings.signing_bool_invalid',
    error_params: { field: 'mavlink_signing_enabled' }
  };
  assert.equal(linkErrorText(boolErr, 'en'), 'mavlink_signing_enabled must be a boolean value');
  // 旧后端没有 error_code，或词典未收录的新码 → 回退 error 原句，不显示裸 key。
  assert.equal(linkErrorText({ error: 'legacy error' }, 'en'), 'legacy error');
  assert.equal(
    linkErrorText({ error: 'fallback', error_code: 'settings.future_code', error_params: {} }, 'zh-CN'),
    'fallback'
  );
});
