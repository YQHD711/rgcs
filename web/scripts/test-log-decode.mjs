/**
 * 日志通道 v2（proto/log.md）的数据层单测（node --test，直接吃 .ts）。
 *
 * 为什么单独一个文件：test-decode.mjs 管的是**二进制**遥测帧，这一份管的是
 * 日志通道的三个新控制帧。盯的都是「契约允许、实现容易错」的分支：
 *
 *   1. 字段名必须与 proto/log.md 逐字一致（后端是 serde 强类型帧，
 *      写错一个名字的运行期表现是 undefined，界面显示 0 / 空，不报错）；
 *   2. 缺字段不许抛：日志文件可能来自任何地方，服务端版本也可能比前端旧，
 *      坏帧降级成空数组/空串/0，绝不能让面板白屏；
 *   3. 数组里的坏元素（null、字符串、数字）要跳过，不是整体丢弃；
 *   4. 编码器产出的必须是合法 JSON 且 type 正确——用字符串拼 JSON 是最容易
 *      在手滑时产出 "{type: log.analysis}" 的地方。
 */

import test from 'node:test';
import assert from 'node:assert/strict';

import {
  parseControlFrame,
  encodeLogAnalysis,
  encodeLogClose,
  encodeLogRemoteCancel,
  encodeLogRemoteDownload,
  encodeLogRemoteList
} from '../src/lib/decode.ts';

// 状态机也要测：decode 对了但状态没更新（或更新了没清），界面照样骗人。
// logFeed.ts 导出的是模块级单例，所以下面几个用例刻意**顺序执行**——
// node:test 同文件内的顶层 test 是串行的，正好当作一条会话的连续动作。
import {
  cancelRemoteDownload,
  ingestLogFrame,
  logState,
  openFile,
  requestAnalysis,
  requestParams,
  requestRemoteDownload,
  requestRemoteErase,
  requestRemoteList,
  setLogTransport
} from '../src/studio/logFeed.ts';

/** 把对象编成 JSON 再走真正的解析入口（不直接构造帧对象，测的就是那一段） */
function parse(obj) {
  return parseControlFrame(JSON.stringify(obj));
}

// ---------------------------------------------------------------------------
// log.opened：v2 补的四个字段
// ---------------------------------------------------------------------------

test('log.opened：kind / autopilot / params / duration_s 按契约落下', () => {
  const f = parse({
    type: 'log.opened',
    path: 'sample.ulg',
    kind: 'ulog',
    autopilot: 'PX4',
    records: 200312,
    formats: 0,
    kinds: 0,
    params: 1420,
    duration_s: 123.4,
    parse_ms: 41,
    messages: [],
    truncated_tail: false
  });
  assert.ok(f !== null);
  assert.equal(f.type, 'log.opened');
  assert.equal(f.kind, 'ulog');
  assert.equal(f.autopilot, 'PX4');
  assert.equal(f.params, 1420);
  assert.equal(f.duration_s, 123.4);
  // 老字段不能被顺手改坏
  assert.equal(f.records, 200312);
  assert.equal(f.parse_ms, 41);
});

test('log.opened：kind 不在三种之内时降级成 dataflash（界面永远拿得到能查表的值）', () => {
  const f = parse({ type: 'log.opened', path: 'x.bin' });
  assert.ok(f !== null);
  assert.equal(f.kind, 'dataflash');
  assert.equal(f.autopilot, 'unknown', '缺 autopilot 时不许猜成 ArduPilot');
  assert.equal(f.params, 0);
  assert.equal(f.duration_s, 0);
});

// ---------------------------------------------------------------------------
// log.analysis.data
// ---------------------------------------------------------------------------

test('log.analysis.data：概要与数组按契约落下', () => {
  const f = parse({
    type: 'log.analysis.data',
    kind: 'dataflash',
    autopilot: 'ArduPilot',
    firmware: '4.5.1 (CubeOrange)',
    duration_s: 634.2,
    records: 93772,
    messages: 65,
    params: 812,
    flight: {
      airborne_s: 301.5,
      max_alt_m: 120.5,
      max_speed_ms: 18.2,
      distance_m: 1203.4,
      modes: [
        { t_s: 0, name: 'MANUAL' },
        { t_s: 12.3, time_us: 72_300_155, name: 'AUTO_MISSION' }
      ]
    },
    events: [
      { t_s: 3, level: 'warn', text: 'EKF variance' },
      { t_s: 9.5, time_us: 69_500_185, level: 'error', text: 'Battery failsafe' }
    ],
    checks: [{ level: 'warn', name: 'GPS', detail: '全程未取得 3D 定位' }],
    notes: ['时间轴是飞控开机时间']
  });

  assert.ok(f !== null);
  assert.equal(f.type, 'log.analysis.data');
  assert.equal(f.kind, 'dataflash');
  assert.equal(f.autopilot, 'ArduPilot');
  assert.equal(f.firmware, '4.5.1 (CubeOrange)');
  assert.equal(f.duration_s, 634.2);
  assert.equal(f.records, 93772);
  assert.equal(f.messages, 65);
  assert.equal(f.params, 812);

  assert.equal(f.flight.airborne_s, 301.5);
  assert.equal(f.flight.max_alt_m, 120.5);
  assert.equal(f.flight.max_speed_ms, 18.2);
  assert.equal(f.flight.distance_m, 1203.4);

  assert.equal(f.flight.modes.length, 2);
  assert.deepEqual(f.flight.modes[0], { t_s: 0, name: 'MANUAL' });
  assert.deepEqual(f.flight.modes[1], { t_s: 12.3, time_us: 72_300_155, name: 'AUTO_MISSION' });

  assert.equal(f.events.length, 2);
  assert.deepEqual(f.events[0], { t_s: 3, level: 'warn', text: 'EKF variance' });
  assert.equal(f.events[1].level, 'error');
  assert.equal(f.events[1].time_us, 69_500_185);
  assert.equal(f.events[1].text, 'Battery failsafe');

  assert.equal(f.checks.length, 1);
  assert.deepEqual(f.checks[0], { level: 'warn', name: 'GPS', detail: '全程未取得 3D 定位' });

  assert.deepEqual(f.notes, ['时间轴是飞控开机时间']);
});

test('log.analysis.data：level 是原始 string，不被翻译成枚举', () => {
  // 后端以后加一档（比如 'fatal'）时，数据层必须原样带出来，
  // 而不是因为映射表没这一项变成空串或 'unknown'。
  const f = parse({
    type: 'log.analysis.data',
    events: [{ t_s: 1, level: 'fatal', text: 'x' }],
    checks: [{ level: 'fatal', name: 'Y', detail: 'z' }]
  });
  assert.ok(f !== null);
  assert.equal(f.events[0].level, 'fatal');
  assert.equal(f.checks[0].level, 'fatal');
});

test('log.analysis.data：缺字段不抛，给空数组 / 空串 / 0', () => {
  const f = parse({ type: 'log.analysis.data' });
  assert.ok(f !== null);
  assert.equal(f.type, 'log.analysis.data');
  assert.equal(f.kind, '');
  assert.equal(f.autopilot, '');
  assert.equal(f.firmware, '');
  assert.equal(f.duration_s, 0);
  assert.equal(f.records, 0);
  assert.equal(f.messages, 0);
  assert.equal(f.params, 0);

  // 概要在契约里「取不到就是 0」（不是 null），所以 flight 必须始终是对象
  assert.equal(typeof f.flight, 'object');
  assert.deepEqual(f.flight, { airborne_s: 0, max_alt_m: 0, max_speed_ms: 0, distance_m: 0, modes: [] });

  assert.deepEqual(f.events, []);
  assert.deepEqual(f.checks, []);
  assert.deepEqual(f.notes, []);
});

test('log.analysis.data：flight / 数组里的坏值逐项降级，不整块丢弃', () => {
  const f = parse({
    type: 'log.analysis.data',
    flight: null,
    events: [null, 'oops', 42, { t_s: 2, level: 'info', text: '好的那条' }],
    checks: [null, { name: 'IMU' }],
    notes: ['note', null, 7]
  });
  assert.ok(f !== null);
  assert.equal(f.flight.airborne_s, 0, 'flight 是 null 时给全 0 的对象');

  assert.equal(f.events.length, 1, '坏元素被跳过，好的那条留下');
  assert.deepEqual(f.events[0], { t_s: 2, level: 'info', text: '好的那条' });

  assert.equal(f.checks.length, 1);
  assert.deepEqual(f.checks[0], { level: '', name: 'IMU', detail: '' });

  assert.deepEqual(f.notes, ['note'], '非字符串的 note 被过滤');
});

test('log.analysis.data：modes 缺字段时补默认值', () => {
  const f = parse({ type: 'log.analysis.data', flight: { modes: [{ t_s: 5 }] } });
  assert.ok(f !== null);
  assert.deepEqual(f.flight.modes, [], '没有 name 的模式切换没有展示价值，丢掉');
});

// ---------------------------------------------------------------------------
// log.remote.entries
// ---------------------------------------------------------------------------

test('log.remote.entries：条目与 complete 按契约落下', () => {
  const f = parse({
    type: 'log.remote.entries',
    entries: [
      { id: 1, size: 1234567, time_utc: 1700000000, last: false },
      { id: 3, size: 65536, time_utc: 1700000900, last: true }
    ],
    complete: true
  });
  assert.ok(f !== null);
  assert.equal(f.type, 'log.remote.entries');
  assert.equal(f.entries.length, 2);
  assert.deepEqual(f.entries[0], { id: 1, size: 1234567, time_utc: 1700000000, last: false });
  assert.equal(f.entries[1].id, 3);
  assert.equal(f.entries[1].last, true);
  assert.equal(f.complete, true);
});

test('log.remote.entries：缺字段不抛，complete 缺省按「不完整」', () => {
  const f = parse({ type: 'log.remote.entries' });
  assert.ok(f !== null);
  assert.deepEqual(f.entries, []);
  // 契约：列表可能只收到一部分。缺字段时宁可说"不完整"，也不谎报完整。
  assert.equal(f.complete, false);

  const g = parse({ type: 'log.remote.entries', entries: [{ id: 2 }] });
  assert.ok(g !== null);
  assert.deepEqual(g.entries[0], { id: 2, size: 0, time_utc: 0, last: false });
});

// ---------------------------------------------------------------------------
// log.download.progress
// ---------------------------------------------------------------------------

test('log.download.progress：按契约落下', () => {
  const f = parse({
    type: 'log.download.progress',
    id: 3,
    received: 655360,
    total: 1234567,
    state: 'running',
    name: '',
    message: ''
  });
  assert.ok(f !== null);
  assert.equal(f.type, 'log.download.progress');
  assert.equal(f.id, 3);
  assert.equal(f.received, 655360);
  assert.equal(f.total, 1234567);
  assert.equal(f.state, 'running');
  assert.equal(f.name, '');
  assert.equal(f.message, '', 'running 时 message 为空是正常状态');
});

test('log.download.progress：done 带落盘文件名；缺字段不抛', () => {
  const done = parse({
    type: 'log.download.progress',
    id: 3,
    state: 'done',
    received: 1234567,
    total: 1234567,
    name: 'remote-20260102-101500-3.ulg'
  });
  assert.ok(done !== null);
  assert.equal(done.state, 'done');
  assert.equal(done.name, 'remote-20260102-101500-3.ulg');

  const empty = parse({ type: 'log.download.progress' });
  assert.ok(empty !== null);
  assert.equal(empty.id, -1, '-1 = 没有对应的下载 id');
  assert.equal(empty.received, 0);
  assert.equal(empty.total, 0);
  assert.equal(empty.state, '');
  assert.equal(empty.name, '');
  assert.equal(empty.message, '');
});

// ---------------------------------------------------------------------------
// 编码器
// ---------------------------------------------------------------------------

test('编码器：产物能被 JSON.parse，且 type 正确', () => {
  const cases = [
    [encodeLogAnalysis(), 'log.analysis'],
    [encodeLogRemoteList(), 'log.remote.list'],
    [encodeLogRemoteCancel(), 'log.remote.cancel'],
    [encodeLogClose(), 'log.close']
  ];
  for (const [text, type] of cases) {
    const obj = JSON.parse(text);
    assert.equal(obj.type, type);
  }

  const dl = JSON.parse(encodeLogRemoteDownload(3));
  assert.equal(dl.type, 'log.remote.download');
  assert.equal(dl.id, 3);

  // 数字不该被编成字符串：服务端读的是 u16
  assert.equal(typeof dl.id, 'number');
});

test('请求帧不会被误认成响应帧：log.analysis ≠ log.analysis.data', () => {
  // 请求帧（client → server）和响应帧（server → client）是两个方向：
  // 把 '{"type":"log.analysis"}' 当成响应解析出 analysis 数据，
  // 等于凭空造一份没有内容的分析结果。这里钉住那个方向边界。
  const f = parseControlFrame(encodeLogAnalysis());
  assert.ok(f !== null);
  assert.equal(f.type, 'log.analysis');
  assert.equal(f.unknownType, 'log.analysis');
});
// ---------------------------------------------------------------------------
// logFeed.ts 状态机
// ---------------------------------------------------------------------------

/** 装一个假链路，把前端要发的东西收进数组 */
function recordSent() {
  /** @type {string[]} */
  const sent = [];
  setLogTransport((text) => {
    sent.push(text);
    return true;
  });
  return sent;
}

test('下载 done → 自动发 log.list（产物直接落在日志目录，界面要立刻看到）', () => {
  const sent = recordSent();
  logState.download.state = '';

  ingestLogFrame({
    type: 'log.download.progress',
    id: 3,
    received: 65536,
    total: 65536,
    state: 'done',
    name: 'remote-20260102-101500-3.ulg',
    message: ''
  });

  assert.equal(sent.length, 1);
  assert.equal(JSON.parse(sent[0]).type, 'log.list');
  assert.equal(logState.download.state, 'done');
  assert.equal(logState.download.name, 'remote-20260102-101500-3.ulg');

  // 进度帧可能重复；每帧都刷新列表会把 WS 刷成噪音
  ingestLogFrame({
    type: 'log.download.progress',
    id: 3,
    received: 65536,
    total: 65536,
    state: 'done',
    name: 'remote-20260102-101500-3.ulg',
    message: ''
  });
  assert.equal(sent.length, 1, '重复的 done 不该再刷一次');
});

test('打开新日志：立刻清掉上一个日志的分析结果', () => {
  const sent = recordSent();

  // 先造一份「上一个日志」的分析结果
  ingestLogFrame({
    type: 'log.analysis.data',
    kind: 'dataflash',
    events: [{ t_s: 1, level: 'warn', text: '上一个日志的事件' }],
    checks: [{ level: 'warn', name: 'GPS', detail: 'x' }],
    notes: ['旧 note']
  });
  assert.ok(logState.analysis !== null);

  openFile('sample.bin');
  assert.equal(logState.analysis, null, '旧日志的事件不能留在新日志界面上');
  assert.equal(JSON.parse(sent[sent.length - 1]).type, 'log.open');
});

test('log.opened 把格式摘要写进状态；analysis 仍然为空', () => {
  const sent = recordSent();
  ingestLogFrame({
    type: 'log.opened',
    path: 'sample.ulg',
    kind: 'ulog',
    autopilot: 'PX4',
    records: 200312,
    params: 1420,
    duration_s: 123.4,
    messages: []
  });
  assert.equal(logState.kind, 'ulog');
  assert.equal(logState.autopilot, 'PX4');
  assert.equal(logState.durationS, 123.4);
  assert.equal(logState.paramCount, 1420);
  assert.equal(logState.analysis, null);
  assert.equal(logState.loading, false);
  // messages 为空 → 没有可请求的曲线，不该凭空发 log.series；
  // 但**航迹与参数变化历史都要发**：地图跟着日志走，参数页签要整条时间线
  assert.equal(sent.length, 2, '打开日志后应当发 log.track 与 log.params');
  assert.equal(JSON.parse(sent[0]).type, 'log.track');
  assert.equal(JSON.parse(sent[1]).type, 'log.params');
});

test('log.remote.entries 落到 remote 并结束 loading', () => {
  recordSent();
  logState.remote.loading = true;
  ingestLogFrame({
    type: 'log.remote.entries',
    entries: [{ id: 7, size: 1024, time_utc: 0, last: true }],
    complete: false
  });
  assert.equal(logState.remote.loading, false);
  assert.equal(logState.remote.entries.length, 1);
  assert.equal(logState.remote.entries[0].id, 7);
  assert.equal(logState.remote.complete, false, '超时截断的列表不许报成完整');
});

test('没有链路时：请求只记 error，不抛', () => {
  setLogTransport(null);
  logState.error = '';
  assert.doesNotThrow(() => {
    requestAnalysis();
    requestRemoteList();
    requestRemoteDownload(1);
    cancelRemoteDownload();
  });
  assert.equal(logState.error, '没有可用的连接');
  assert.equal(logState.remote.loading, false, '发不出去就别让界面一直转圈');
  assert.equal(logState.download.state, 'error', '离线请求不能一直显示准备中');
  assert.equal(logState.download.message, '没有可用的连接');
  assert.equal(logState.download.id, 1);
});

test('删除机载日志：只有 ok=true 才移除条目，失败保留并记原因', () => {
  const sent = recordSent();
  ingestLogFrame({
    type: 'log.remote.entries',
    entries: [{ id: 5, size: 4096, time_utc: 0, last: true }],
    complete: true
  });
  requestRemoteErase(5);
  const req = JSON.parse(sent[sent.length - 1]);
  assert.equal(req.type, 'log.remote.erase');
  assert.equal(req.id, 5);
  assert.equal(logState.remote.erasing, 5, '确认后到答复前要显示「正在删」');

  // 失败：飞控没删掉，条目必须还在
  ingestLogFrame(
    parseControlFrame(
      JSON.stringify({
        type: 'log.remote.erased',
        id: 5,
        path: '/APM/LOGS/00000005.BIN',
        ok: false,
        message: '飞控说文件不存在'
      })
    )
  );
  assert.equal(logState.remote.erasing, -1);
  assert.equal(
    logState.remote.entries.some((e) => e.id === 5),
    true,
    '删除失败不能把条目从列表里抹掉'
  );
  assert.match(logState.remote.error, /文件不存在/);

  // 再删一次并成功：条目才移除
  requestRemoteErase(5);
  ingestLogFrame(
    parseControlFrame(
      JSON.stringify({
        type: 'log.remote.erased',
        id: 5,
        path: '/APM/LOGS/00000005.BIN',
        ok: true,
        message: ''
      })
    )
  );
  assert.equal(
    logState.remote.entries.some((e) => e.id === 5),
    false
  );
  assert.equal(logState.remote.erased, 5);
  assert.equal(logState.remote.error, '');
});

test('log.params 请求与答复：坏点跳过，缺 total 用条数兜底', () => {
  const sent = recordSent();
  requestParams();
  assert.equal(JSON.parse(sent[sent.length - 1]).type, 'log.params');
  assert.equal(logState.params.loading, true);

  const f = parseControlFrame(
    JSON.stringify({
      type: 'log.params.data',
      params: [
        {
          name: 'ATC_RAT_RLL_P',
          changed: true,
          points: [
            [0, 0.135],
            ['x', 1],
            [12.5, 0.2]
          ]
        },
        null,
        { name: 'STATIC', changed: false, points: 'bad' }
      ],
      note: '仅初始快照'
    })
  );
  assert.equal(f.type, 'log.params.data');
  assert.equal(ingestLogFrame(f), true);
  assert.equal(logState.params.loading, false);
  assert.equal(logState.params.total, 2, '缺 total 时退回参数条数');
  assert.equal(logState.params.changed, 1, '缺 changed 时按条目统计');
  assert.equal(logState.params.note, '仅初始快照');
  assert.deepEqual(logState.params.list[0].points, [
    [0, 0.135],
    [12.5, 0.2]
  ]);
  assert.deepEqual(logState.params.list[1].points, []);
});

test('log.params.data：p[0]/p[1] 只接受真正的数字，null/空串/数组/布尔不进 points', () => {
  const bads = [null, '', [], false, true];
  const rawPoints = [];
  for (const bad of bads) {
    rawPoints.push([bad, 1]);
    rawPoints.push([1, bad]);
  }
  rawPoints.push([0, 0], [-12.5, 0.25], [3.5, -32768]);

  const f = parse({
    type: 'log.params.data',
    params: [{ name: 'MIXED', changed: true, points: rawPoints }]
  });
  assert.ok(f !== null);
  const mixed = f.params.find((p) => p.name === 'MIXED');
  assert.ok(mixed !== undefined);
  assert.deepEqual(
    mixed.points,
    [
      [0, 0],
      [-12.5, 0.25],
      [3.5, -32768]
    ],
    '坏元素逐点跳过，合法数字（含 0 与负数）仍保留'
  );
});

test('健康检查保留来源和原始定位时间，忽略异常时间', () => {
  const result = parse({
    type: 'log.analysis.data',
    checks: [
      { id: 'battery', time_us: 123456, level: 'info', name: '电池', detail: 'BAT.Volt' },
      { id: 'gps', time_us: -1, level: 'missing', name: 'GPS', detail: '' }
    ]
  });
  assert.equal(result.checks[0].id, 'battery');
  assert.equal(result.checks[0].time_us, 123456);
  assert.equal(result.checks[1].time_us, undefined);
});
