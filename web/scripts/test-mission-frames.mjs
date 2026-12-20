/**
 * missionFeed.ts 的任务统计/变换/模板/导入导出帧单测（node --test，直接吃 .ts）。
 *
 * 为什么需要：统计与变换的计算在 Rust（mission crate 有单测），但**答复帧的解析与关联**
 * 在前端。这一层错了的症状是「服务端明明算出来了，界面一直显示 —」、「变换后所有航点错位一格」
 * 或者「旧请求的迟到答复把用户刚编辑的草稿覆盖掉」——都是静默错误，不会抛异常。
 *
 * 盯这些事：
 *   * stats.result 的 null 字段保持 null（不拿 0 冒充真值），且只认最新 req_id
 *   * transform / template / import 的结果只在 req_id 匹配且草稿未被改动时才写回
 *   * mission.error 带 req_id 时只拒绝对应请求，不牵连并发的其它请求
 *   * 未知帧类型返回 false（App 的 onControl 靠它决定要不要放行给下一个消费者）
 */

import test from 'node:test';
import assert from 'node:assert/strict';

import {
  clearLocal,
  ingestMissionFrame,
  missionState,
  moveWaypoint,
  onMissionResult,
  requestMissionExport,
  requestMissionImport,
  requestMissionStats,
  requestMissionTemplateApply,
  requestMissionTemplates,
  requestMissionTransform,
  resetMissionFeedForTest,
  setMissionTransport,
  stepRoute
} from '../src/studio/missionFeed.ts';
import { parseControlFrame } from '../src/lib/decode.ts';

function item(seq, lat, lon, command = 16) {
  return {
    seq,
    command,
    frame: 6,
    lat,
    lon,
    alt: 50,
    param1: 0,
    param2: 0,
    param3: 0,
    param4: 0,
    current: false,
    autocontinue: true
  };
}

/** 每个用例前显式重置 missionState 与模块内 pending/定时器，绝不依赖上一个用例的遗留状态 */
test.beforeEach(() => {
  resetMissionFeedForTest();
});
test.afterEach(() => {
  resetMissionFeedForTest();
});

/** 记录前端发出的帧；返回数组供断言 req_id 等字段 */
function useTransport() {
  const sent = [];
  setMissionTransport((text) => {
    sent.push(JSON.parse(text));
    return true;
  });
  return sent;
}

const STATS_OPTS = {
  cruise_mps: 15,
  climb_mps: 5,
  descend_mps: 5,
  capacity_mah: 5000,
  cruise_a: 0
};

test('stats.result：数字字段写入状态，null 保持 null', () => {
  const sent = useTransport();
  missionState.local = [item(1, 47.0, 8.0), item(2, 47.001, 8.0), item(3, 47.002, 8.0)];
  assert.equal(requestMissionStats(STATS_OPTS), true);
  assert.equal(sent[0].type, 'mission.stats');
  assert.equal(typeof sent[0].req_id, 'number', '每次请求必须带 req_id');
  const ok = ingestMissionFrame({
    type: 'mission.stats.result',
    req_id: sent[0].req_id,
    waypoints: 3,
    distance_m: 1234.5,
    max_home_m: null,
    climb_m: 120,
    descend_m: 120,
    time_s: 210.5,
    energy_mah: null,
    batteries: null,
    note: '缺电池容量或巡航电流，不估算耗电'
  });
  assert.equal(ok, true);
  assert.equal(missionState.stats.waypoints, 3);
  assert.equal(missionState.stats.distance_m, 1234.5);
  assert.equal(missionState.stats.max_home_m, null, '没 home 就是 null，不能变成 0');
  assert.equal(missionState.stats.energy_mah, null);
  assert.equal(missionState.stats.note.includes('缺电池'), true);
});

test('stats.result：非数字字段当成缺失，不污染状态', () => {
  const sent = useTransport();
  missionState.local = [item(1, 47.0, 8.0), item(2, 47.001, 8.0)];
  assert.equal(requestMissionStats(STATS_OPTS), true);
  ingestMissionFrame({
    type: 'mission.stats.result',
    req_id: sent[0].req_id,
    waypoints: 2,
    distance_m: 'oops',
    max_home_m: Number.NaN,
    climb_m: 10,
    descend_m: 0,
    time_s: null,
    energy_mah: null,
    batteries: null,
    note: ''
  });
  assert.equal(missionState.stats.distance_m, 0, '坏字段回落到 0，但绝不写字符串进去');
  assert.equal(missionState.stats.max_home_m, null);
  assert.equal(missionState.stats.time_s, null);
});

test('stats.result：旧请求的答复被忽略，只有最新 req_id 才写入', () => {
  const sent = useTransport();
  missionState.local = [item(1, 47.0, 8.0)];
  assert.equal(requestMissionStats(STATS_OPTS), true);
  const firstId = sent[0].req_id;
  assert.equal(requestMissionStats(STATS_OPTS), true);
  const secondId = sent[1].req_id;
  assert.notEqual(firstId, secondId, '每次请求的 req_id 必须唯一');
  assert.equal(typeof firstId === 'number' && firstId < secondId, true);
  ingestMissionFrame({
    type: 'mission.stats.result',
    req_id: firstId,
    waypoints: 1,
    distance_m: 111,
    climb_m: 0,
    descend_m: 0,
    note: '旧结果'
  });
  assert.equal(missionState.stats, null, '旧 req_id 的统计不能写入');
  ingestMissionFrame({
    type: 'mission.stats.result',
    req_id: secondId,
    waypoints: 1,
    distance_m: 222,
    climb_m: 0,
    descend_m: 0,
    note: '新结果'
  });
  assert.equal(missionState.stats.distance_m, 222);
  // 已消费的请求：再来一个同 req_id 的迟到帧也不写
  ingestMissionFrame({
    type: 'mission.stats.result',
    req_id: secondId,
    waypoints: 1,
    distance_m: 333,
    climb_m: 0,
    descend_m: 0,
    note: '重复迟到'
  });
  assert.equal(missionState.stats.distance_m, 222);
});

test('stats.result：没有 pending（如请求已超时）时直接忽略', () => {
  ingestMissionFrame({
    type: 'mission.stats.result',
    req_id: 12345,
    waypoints: 1,
    distance_m: 999,
    climb_m: 0,
    descend_m: 0,
    note: ''
  });
  assert.equal(missionState.stats, null);
});

test('transform.result：req_id 匹配且草稿未变时写回（seq 0 基还原成 1 基，touched=true）', () => {
  const sent = useTransport();
  missionState.local = [item(1, 47.0, 8.0), item(2, 47.001, 8.0)];
  missionState.touched = false;
  assert.equal(requestMissionTransform({ kind: 'translate', north_m: 10, east_m: 0 }), true);
  assert.equal(sent[0].type, 'mission.transform');
  assert.equal(typeof sent[0].req_id, 'number');
  const ok = ingestMissionFrame({
    type: 'mission.transform.result',
    req_id: sent[0].req_id,
    items: [item(0, 47.0, 8.0), item(1, 47.001, 8.0), item(2, 0, 0, 93)]
  });
  assert.equal(ok, true);
  assert.deepEqual(
    missionState.local.map((x) => x.seq),
    [1, 2, 3],
    '服务端 parse_items 重编成 0..N-1，本地草稿必须 1..N'
  );
  assert.equal(missionState.local[0].lat, 47.0);
  assert.equal(missionState.local[2].command, 93);
  assert.equal(missionState.touched, true, '变换成功写入后必须标记未上传改动');
});

test('transform.result：req_id 不匹配或没有 pending 时不写草稿', () => {
  const sent = useTransport();
  const original = [item(1, 47.0, 8.0)];
  missionState.local = original.map((x) => ({ ...x }));
  missionState.touched = false;
  // 没有 pending：孤立/迟到结果帧
  ingestMissionFrame({ type: 'mission.transform.result', req_id: 9999, items: [item(0, 10.0, 20.0)] });
  assert.deepEqual(missionState.local, original, '没有 pending 的结果帧绝不写 local');
  assert.equal(missionState.touched, false);

  assert.equal(requestMissionTransform({ kind: 'scale', factor: 2 }), true);
  const reqId = sent[0].req_id;
  // req_id 不匹配：旧请求/无关请求
  ingestMissionFrame({ type: 'mission.transform.result', req_id: reqId + 1, items: [item(0, 11.0, 21.0)] });
  assert.deepEqual(missionState.local, original, 'req_id 不匹配不能写 local');
  assert.equal(missionState.touched, false);
  // 匹配的才写
  ingestMissionFrame({ type: 'mission.transform.result', req_id: reqId, items: [item(0, 12.0, 22.0)] });
  assert.equal(missionState.local[0].lat, 12.0);
  assert.equal(missionState.touched, true);
});

test('transform.result：等待期间草稿被改动，匹配 req_id 的迟到结果也被丢弃', () => {
  const sent = useTransport();
  missionState.local = [item(1, 47.0, 8.0)];
  missionState.touched = false;
  assert.equal(requestMissionTransform({ kind: 'translate', north_m: 10 }), true);
  const reqId = sent[0].req_id;
  // 用户在等待期间移动了航点
  moveWaypoint(1, 48.0, 9.0);
  const edited = missionState.local.map((x) => ({ ...x }));
  ingestMissionFrame({ type: 'mission.transform.result', req_id: reqId, items: [item(0, 10.0, 10.0)] });
  assert.deepEqual(missionState.local, edited, '草稿已变更，结果必须丢弃，不能覆盖用户的新编辑');
  assert.equal(missionState.local[0].lat, 48.0);
  // 旧 pending 已失效：之后同一 req_id 再来也不能写
  ingestMissionFrame({ type: 'mission.transform.result', req_id: reqId, items: [item(0, 11.0, 11.0)] });
  assert.equal(missionState.local[0].lat, 48.0);
});

test('transform.result：通知订阅者，且退订后再不触发', () => {
  const sent = useTransport();
  missionState.local = [item(1, 47.0, 8.0)];
  let hits = 0;
  const off = onMissionResult(() => hits++);
  assert.equal(requestMissionTransform({ kind: 'translate', north_m: 1 }), true);
  ingestMissionFrame({ type: 'mission.transform.result', req_id: sent[0].req_id, items: [item(0, 47.0, 8.0)] });
  assert.equal(hits, 1);
  off();
  assert.equal(requestMissionTransform({ kind: 'translate', north_m: 1 }), true);
  ingestMissionFrame({ type: 'mission.transform.result', req_id: sent[1].req_id, items: [item(0, 47.0, 8.0)] });
  assert.equal(hits, 1, '退订后不该再收到通知（面板销毁后不能回调已卸载组件）');
});

test('未知帧返回 false，交给 onControl 的下一个消费者', () => {
  assert.equal(ingestMissionFrame({ type: 'totally.unrelated' }), false);
});

test('export：本地 1..N 发成 0..N-1，只有匹配 req_id 的结果才按 Promise 返回', async () => {
  const sent = useTransport();
  missionState.local = [item(1, 47.0, 8.0), item(2, 47.001, 8.001)];
  const p = requestMissionExport('kml');
  assert.equal(sent[0].type, 'mission.export');
  assert.equal(sent[0].format, 'kml');
  assert.equal(typeof sent[0].req_id, 'number');
  assert.deepEqual(
    sent[0].items.map((x) => x.seq),
    [0, 1],
    '服务端 parse_items 会重编，前端要先把 seq 降成 0 基'
  );
  // 错误 req_id 的导出结果不能 resolve 当前请求
  let settled = false;
  p.then(() => {
    settled = true;
  });
  ingestMissionFrame({ type: 'mission.export.result', req_id: sent[0].req_id + 1, format: 'kml', text: '<wrong/>' });
  await Promise.resolve();
  assert.equal(settled, false, 'req_id 不匹配的 export.result 必须忽略');
  ingestMissionFrame({ type: 'mission.export.result', req_id: sent[0].req_id, format: 'kml', text: '<kml/>' });
  assert.equal(await p, '<kml/>');
});

test('export：超时后清 pending，迟到的结果帧被丢弃', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const sent = useTransport();
  missionState.local = [item(1, 47.0, 8.0)];
  const p = requestMissionExport('json');
  const reqId = sent[0].req_id;
  const rejected = assert.rejects(p, /导出超时/);
  t.mock.timers.tick(8000);
  await rejected;
  // 超时之后的迟到帧：不抛异常、不重新 settle
  assert.equal(
    ingestMissionFrame({ type: 'mission.export.result', req_id: reqId, format: 'json', text: '{"late":true}' }),
    true
  );
  assert.equal(missionState.local.length, 1);
});

test('import：req_id 匹配且草稿未变时写入 local（seq 还原 1..N，touched=true）', async () => {
  const sent = useTransport();
  missionState.local = [item(1, 30.0, 120.0)];
  missionState.touched = false;
  const p = requestMissionImport('json', '{"format":"rgcs-mission"}');
  assert.equal(sent[0].type, 'mission.import');
  assert.equal(sent[0].format, 'json');
  assert.equal(typeof sent[0].req_id, 'number');
  missionState.touched = false; // 发送本身不应改草稿；这里明确验证结果到达前的状态
  let settled = false;
  p.then(() => {
    settled = true;
  });
  // req_id 不匹配：不写草稿、不 resolve
  ingestMissionFrame({
    type: 'mission.import.result',
    req_id: sent[0].req_id + 1,
    format: 'json',
    items: [item(0, 1.0, 2.0)],
    note: '错误请求'
  });
  await Promise.resolve();
  assert.equal(settled, false);
  assert.equal(missionState.local.length, 1);
  assert.equal(missionState.local[0].lat, 30.0);
  ingestMissionFrame({
    type: 'mission.import.result',
    req_id: sent[0].req_id,
    format: 'json',
    items: [item(0, 47.0, 8.0), item(1, 47.001, 8.001)],
    note: '已导入 2 个航点'
  });
  const r = await p;
  assert.equal(r.items.length, 2);
  assert.equal(r.note, '已导入 2 个航点');
  assert.deepEqual(
    missionState.local.map((x) => x.seq),
    [1, 2],
    '本地草稿必须 1 基（seq=0 是 home 占位）'
  );
  assert.equal(missionState.local[0].lat, 47.0);
  assert.equal(missionState.touched, true, '导入成功写入 local 后必须标记未上传改动');
});

test('QGC 工程附件仅随 .plan 导出，撤销重做与航线同步', async () => {
  const sent = useTransport();
  const qgc = {
    plannedHomePosition: [47, 8, 488],
    geoFence: { version: 2, circles: [], polygons: [] },
    rallyPoints: { version: 2, points: [{ coordinate: [47, 8, 50], frame: 3 }] }
  };
  const imported = requestMissionImport('qgc_plan', '{"fileType":"Plan"}');
  ingestMissionFrame({
    type: 'mission.import.result',
    req_id: sent.at(-1).req_id,
    format: 'qgc_plan',
    items: [item(0, 47, 8)],
    qgc
  });
  await imported;
  for (const format of ['qgc_plan', 'mp_waypoints']) {
    const exported = requestMissionExport(format);
    const message = sent.at(-1);
    assert.deepEqual(message.qgc, format === 'qgc_plan' ? qgc : undefined);
    ingestMissionFrame({ type: 'mission.export.result', req_id: message.req_id, format, text: '{}' });
    await exported;
  }
  clearLocal();
  assert.equal(missionState.qgc, null);
  stepRoute(false);
  assert.deepEqual(missionState.qgc, qgc);
  stepRoute(true);
  assert.equal(missionState.qgc, null);
});

test('import：没有 pending 的结果帧绝不写 local', () => {
  missionState.local = [item(1, 30.0, 120.0)];
  ingestMissionFrame({
    type: 'mission.import.result',
    req_id: 777,
    format: 'json',
    items: [item(0, 1.0, 2.0)],
    note: '迟到'
  });
  assert.equal(missionState.local.length, 1);
  assert.equal(missionState.local[0].lat, 30.0);
});

test('import：等待期间草稿被改动，匹配 req_id 的结果被丢弃并 reject', async () => {
  const sent = useTransport();
  missionState.local = [item(1, 30.0, 120.0)];
  const p = requestMissionImport('json', '{}');
  const reqId = sent[0].req_id;
  moveWaypoint(1, 31.0, 121.0);
  const rejected = assert.rejects(p, /草稿已变更，结果已丢弃/);
  ingestMissionFrame({
    type: 'mission.import.result',
    req_id: reqId,
    format: 'json',
    items: [item(0, 1.0, 2.0)],
    note: '迟到'
  });
  await rejected;
  assert.equal(missionState.local.length, 1);
  assert.equal(missionState.local[0].lat, 31.0, '不能覆盖用户在等待期间的新编辑');
});

test('import：服务端错误（不带 req_id）会 reject，不会悬到超时且不把传输 stage 置 failed', async () => {
  useTransport();
  const p = requestMissionImport('json', '{}');
  const rejected = assert.rejects(p, /不是 RGCS 任务文件/);
  ingestMissionFrame({ type: 'mission.error', code: 'bad_request', message: '不是 RGCS 任务文件' });
  await rejected;
  assert.notEqual(missionState.stage, 'failed', '请求类错误不该影响上传/下载状态');
});

test('mission.error：带 req_id 只 reject 对应请求，并发的 export 与 template.apply 互不牵连', async () => {
  const sent = useTransport();
  missionState.local = [item(1, 47.0, 8.0)];
  const pExport = requestMissionExport('json');
  const pApply = requestMissionTemplateApply('copter_loop', 'copter', { lat: 47.0, lon: 8.0 }, { radius: 40 });
  assert.equal(sent[0].type, 'mission.export');
  assert.equal(sent[1].type, 'mission.template.apply');
  assert.notEqual(sent[0].req_id, sent[1].req_id);
  assert.equal(typeof sent[1].req_id, 'number');
  const exportRejected = assert.rejects(pExport, /导出失败/);
  let applyDone = false;
  pApply.then(() => {
    applyDone = true;
  });
  // 导出报错：只拒绝导出，模板生成仍在等
  ingestMissionFrame({ type: 'mission.error', req_id: sent[0].req_id, code: 'export_failed', message: '导出失败' });
  await exportRejected;
  await Promise.resolve();
  assert.equal(applyDone, false, '导出的错误不能误伤并发的模板生成请求');
  assert.notEqual(missionState.stage, 'failed');
  // 模板生成仍可在自己的 req_id 下成功完成
  ingestMissionFrame({
    type: 'mission.template.result',
    req_id: sent[1].req_id,
    id: 'copter_loop',
    items: [item(0, 47.0, 8.0)]
  });
  const applied = await pApply;
  assert.equal(applied.items.length, 1);
  assert.equal(missionState.touched, true);
});

test('mission.error：模板生成自己的 req_id 报错只拒绝它，并发的导出仍能成功', async () => {
  const sent = useTransport();
  missionState.local = [item(1, 47.0, 8.0)];
  const pExport = requestMissionExport('json');
  const pApply = requestMissionTemplateApply('copter_loop', 'copter', { lat: 47.0, lon: 8.0 }, { radius: 40 });
  const applyRejected = assert.rejects(pApply, /模板参数无效/);
  let exportText = null;
  pExport.then((v) => {
    exportText = v;
  });
  ingestMissionFrame({ type: 'mission.error', req_id: sent[1].req_id, code: 'bad_param', message: '模板参数无效' });
  await applyRejected;
  await Promise.resolve();
  assert.equal(exportText, null, '模板的错误不能误伤并发的导出请求');
  ingestMissionFrame({ type: 'mission.export.result', req_id: sent[0].req_id, format: 'json', text: '{"ok":true}' });
  assert.equal(await pExport, '{"ok":true}');
  assert.equal(missionState.touched, false, '模板失败不应写草稿');
});

test('mission.error：带 req_id 但无匹配时不拒绝任何 pending', async () => {
  const sent = useTransport();
  missionState.local = [item(1, 47.0, 8.0)];
  const pExport = requestMissionExport('json');
  const pApply = requestMissionTemplateApply('copter_loop', 'copter', { lat: 47.0, lon: 8.0 }, { radius: 40 });
  let exportDone = false;
  let applyDone = false;
  pExport.then(() => {
    exportDone = true;
  });
  pApply.then(() => {
    applyDone = true;
  });
  ingestMissionFrame({ type: 'mission.error', req_id: 987654321, code: 'stale', message: '过期的错误' });
  await Promise.resolve();
  assert.equal(exportDone, false);
  assert.equal(applyDone, false);
  // 两个 pending 仍能各自完成
  ingestMissionFrame({ type: 'mission.export.result', req_id: sent[0].req_id, format: 'json', text: '{}' });
  ingestMissionFrame({
    type: 'mission.template.result',
    req_id: sent[1].req_id,
    id: 'copter_loop',
    items: [item(0, 47.0, 8.0)]
  });
  assert.equal(await pExport, '{}');
  assert.equal((await pApply).items.length, 1);
});

test('mission.error：非请求类错误（无 req_id 且无 pending）维持旧行为 stage=failed', () => {
  ingestMissionFrame({ type: 'mission.error', code: 'upload_failed', message: '飞控拒绝' });
  assert.equal(missionState.error, '飞控拒绝');
  assert.equal(missionState.stage, 'failed');
});

test('parseControlFrame 透传 mission.*.result 并保留 req_id', () => {
  const types = [
    'mission.stats.result',
    'mission.transform.result',
    'mission.export.result',
    'mission.import.result',
    'mission.template.result'
  ];
  for (const type of types) {
    const f = parseControlFrame(JSON.stringify({ type, req_id: 17, items: [{ seq: 0 }], note: '' }));
    assert.equal(f.type, type, type + ' 必须原样透传，不能被降级成 unknown');
    assert.equal(f.req_id, 17, type + ' 的 req_id 必须保留');
  }
});

test('parseControlFrame 保留 mission.templates.result 与 mission.error 的 req_id', () => {
  const templates = parseControlFrame(
    JSON.stringify({ type: 'mission.templates.result', req_id: 'req-abc', vehicle: 'copter', templates: [] })
  );
  assert.equal(templates.type, 'mission.templates.result');
  assert.equal(templates.req_id, 'req-abc');
  assert.equal(templates.vehicle, 'copter');

  const errNum = parseControlFrame(JSON.stringify({ type: 'mission.error', req_id: 42, code: 'x', message: '出错' }));
  assert.equal(errNum.type, 'mission.error');
  assert.equal(errNum.req_id, 42);
  assert.equal(errNum.message, '出错');

  const errStr = parseControlFrame(JSON.stringify({ type: 'mission.error', req_id: 'r1', message: '出错2' }));
  assert.equal(errStr.req_id, 'r1');

  const legacy = parseControlFrame(JSON.stringify({ type: 'mission.error', code: 'x', message: '无关联号' }));
  assert.equal('req_id' in legacy, false, '没有 req_id 时不要凭空加字段');
});

test('mission.templates.result：裁剪模板目录、结束 loading，并只认匹配 req_id 的答复', () => {
  const sent = useTransport();
  assert.equal(requestMissionTemplates('copter'), true);
  assert.equal(missionState.templates.loading, true);
  assert.equal(sent[0].type, 'mission.templates');
  assert.equal(typeof sent[0].req_id, 'number');
  const reqId = sent[0].req_id;
  const bad = parseControlFrame(
    JSON.stringify({
      type: 'mission.templates.result',
      req_id: reqId + 1,
      vehicle: 'copter',
      templates: [{ id: 'wrong', name: '不应生效', summary: '', vehicles: ['copter'], params: [] }]
    })
  );
  assert.equal(ingestMissionFrame(bad), true);
  assert.equal(missionState.templates.loading, true, 'req_id 不匹配的目录结果要被忽略，loading 保持');
  assert.equal(missionState.templates.list.length, 0);
  const f = parseControlFrame(
    JSON.stringify({
      type: 'mission.templates.result',
      req_id: reqId,
      vehicle: 'copter',
      templates: [
        {
          id: 'copter_loop',
          name: '环绕巡检',
          summary: '绕一点画圆',
          vehicles: ['copter'],
          params: [{ key: 'radius', label: '半径', unit: 'm', default: 50, min: 5, max: 500, integer: false }]
        },
        { id: '', name: '坏条目应被跳过' }
      ]
    })
  );
  assert.equal(ingestMissionFrame(f), true);
  assert.equal(missionState.templates.loading, false);
  assert.equal(missionState.templates.vehicle, 'copter');
  assert.equal(missionState.templates.list.length, 1, '缺 id 的条目要跳过');
  assert.equal(missionState.templates.list[0].params[0].key, 'radius');
});

test('mission.templates.result：兼容旧服务端（无 req_id 时按当前请求的 vehicle 匹配）', () => {
  const sent = useTransport();
  assert.equal(requestMissionTemplates('plane'), true);
  // 旧服务端：不带 req_id，但机型对不上 -> 忽略
  ingestMissionFrame({
    type: 'mission.templates.result',
    vehicle: 'copter',
    templates: [{ id: 'copter_loop', name: '多旋翼', summary: '', vehicles: ['copter'], params: [] }]
  });
  assert.equal(missionState.templates.loading, true);
  assert.equal(missionState.templates.list.length, 0);
  // 机型匹配 -> 采纳
  ingestMissionFrame({
    type: 'mission.templates.result',
    vehicle: 'plane',
    templates: [{ id: 'plane_path', name: '航线', summary: '', vehicles: ['plane'], params: [] }]
  });
  assert.equal(missionState.templates.loading, false);
  assert.equal(missionState.templates.vehicle, 'plane');
  assert.equal(missionState.templates.list[0].id, 'plane_path');
  assert.equal(sent.length, 1);
});

test('mission.error：模板目录请求失败时收尾 loading 并写 templates.error，不影响 stage', () => {
  const sent = useTransport();
  missionState.stage = 'idle';
  assert.equal(requestMissionTemplates('rover'), true);
  assert.equal(missionState.templates.loading, true);
  ingestMissionFrame({
    type: 'mission.error',
    req_id: sent[0].req_id,
    code: 'template_failed',
    message: '读取模板目录失败'
  });
  assert.equal(missionState.templates.loading, false, 'loading 必须收尾，否则弹层永远停在读取中');
  assert.equal(missionState.templates.error, '读取模板目录失败');
  assert.notEqual(missionState.stage, 'failed');
  // 迟到的目录结果：pending 已清，不能再写
  ingestMissionFrame({
    type: 'mission.templates.result',
    req_id: sent[0].req_id,
    vehicle: 'rover',
    templates: [{ id: 'late', name: '迟到', summary: '', vehicles: ['rover'], params: [] }]
  });
  assert.equal(missionState.templates.list.length, 0);
});

test('mission.error：旧服务端不带 req_id 的模板错误也要收尾 templates.loading/error', () => {
  useTransport();
  assert.equal(requestMissionTemplates('sub'), true);
  ingestMissionFrame({ type: 'mission.error', code: 'template_failed', message: '目录不可用' });
  assert.equal(missionState.templates.loading, false);
  assert.equal(missionState.templates.error, '目录不可用');
});

test('template.apply：结果写回本地草稿（1 基 seq、touched=true）并 resolve items', async () => {
  const sent = useTransport();
  const p = requestMissionTemplateApply('copter_loop', 'copter', { lat: 47.0, lon: 8.0 }, { radius: 40 });
  assert.equal(sent[0].type, 'mission.template.apply');
  assert.equal(sent[0].id, 'copter_loop');
  assert.equal(typeof sent[0].req_id, 'number');
  assert.equal(missionState.local.length, 0, '每个用例重置后本地草稿应为空');
  assert.equal(missionState.touched, false, '发送请求本身不应把草稿标脏');
  let settled = false;
  p.then(() => {
    settled = true;
  });
  // 无 pending 的孤立结果帧（用另一个 req_id 模拟）：不写 local、不 resolve
  ingestMissionFrame({
    type: 'mission.template.result',
    req_id: sent[0].req_id + 1,
    id: 'copter_loop',
    items: [item(0, 1.0, 2.0)]
  });
  await Promise.resolve();
  assert.equal(settled, false);
  assert.equal(missionState.local.length, 0);
  // 模板 id 对不上：继续等待本次请求
  ingestMissionFrame({
    type: 'mission.template.result',
    req_id: sent[0].req_id,
    id: 'other_template',
    items: [item(0, 1.0, 2.0)]
  });
  await Promise.resolve();
  assert.equal(settled, false);
  assert.equal(missionState.local.length, 0);
  const f = parseControlFrame(
    JSON.stringify({
      type: 'mission.template.result',
      req_id: sent[0].req_id,
      id: 'copter_loop',
      items: [item(0, 47.0, 8.0, 22), item(1, 47.001, 8.0), item(2, 47.0, 8.001)]
    })
  );
  ingestMissionFrame(f);
  const r = await p;
  assert.equal(r.items.length, 3);
  assert.deepEqual(
    missionState.local.map((x) => x.seq),
    [1, 2, 3],
    '本地草稿必须 1 基（seq=0 是 home 占位）'
  );
  assert.equal(missionState.local[0].command, 22);
  assert.equal(missionState.touched, true, '模板生成成功写入 local 后必须标记未上传改动');
});

test('template.apply：没有 pending 的结果帧绝不写 local', () => {
  missionState.local = [item(1, 30.0, 120.0)];
  ingestMissionFrame({
    type: 'mission.template.result',
    req_id: 555,
    id: 'copter_loop',
    items: [item(0, 1.0, 2.0)]
  });
  assert.equal(missionState.local.length, 1);
  assert.equal(missionState.local[0].lat, 30.0);
});

test('template.apply：等待期间草稿被改动，匹配 req_id 的结果被丢弃并 reject', async () => {
  const sent = useTransport();
  missionState.local = [item(1, 30.0, 120.0)];
  missionState.touched = false;
  const p = requestMissionTemplateApply('copter_loop', 'copter', { lat: 47.0, lon: 8.0 }, { radius: 40 });
  const reqId = sent[0].req_id;
  moveWaypoint(1, 32.0, 122.0);
  const rejected = assert.rejects(p, /草稿已变更，结果已丢弃/);
  ingestMissionFrame({
    type: 'mission.template.result',
    req_id: reqId,
    id: 'copter_loop',
    items: [item(0, 1.0, 2.0)]
  });
  await rejected;
  assert.equal(missionState.local.length, 1);
  assert.equal(missionState.local[0].lat, 32.0);
});

test('超时后迟到的 template.result 被丢弃，不写草稿也不 resolve', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const sent = useTransport();
  const p = requestMissionTemplateApply('copter_loop', 'copter', { lat: 47.0, lon: 8.0 }, { radius: 40 });
  const reqId = sent[0].req_id;
  const rejected = assert.rejects(p, /生成超时/);
  t.mock.timers.tick(8000);
  await rejected;
  ingestMissionFrame({
    type: 'mission.template.result',
    req_id: reqId,
    id: 'copter_loop',
    items: [item(0, 47.0, 8.0)]
  });
  assert.equal(missionState.local.length, 0, '超时后的迟到结果不能写 local');
});

test('export：QGC .plan 与 MP .waypoints 保留格式、携带已知 home，错格式答复不 resolve', async () => {
  const sent = useTransport();
  missionState.local = [item(1, 47.0, 8.0), item(2, 47.001, 8.001)];
  const home = { lat: 47.39, lon: 8.54, alt: 488.0 };
  const p = requestMissionExport('qgc_plan', home);
  assert.equal(sent[0].type, 'mission.export');
  assert.equal(sent[0].format, 'qgc_plan');
  assert.deepEqual(sent[0].home, home, '已下载的飞控 home 要原样交给服务端');
  assert.deepEqual(
    sent[0].items.map((x) => x.seq),
    [0, 1]
  );
  let settled = false;
  p.then(() => {
    settled = true;
  });
  ingestMissionFrame({ type: 'mission.export.result', req_id: sent[0].req_id, format: 'json', text: '{}' });
  ingestMissionFrame({ type: 'mission.export.result', req_id: sent[0].req_id, format: 'bogus', text: '{}' });
  await Promise.resolve();
  assert.equal(settled, false, 'req_id 相同但格式不同的答复不能 resolve');
  ingestMissionFrame({
    type: 'mission.export.result',
    req_id: sent[0].req_id,
    format: 'qgc_plan',
    text: '{"fileType":"Plan"}'
  });
  assert.equal(await p, '{"fileType":"Plan"}');

  const p2 = requestMissionExport('mp_waypoints');
  assert.equal(sent[1].format, 'mp_waypoints');
  assert.equal('home' in sent[1], false, 'home 未知时不要凭空发一个占位对象，交给服务端提示/占位');
  ingestMissionFrame({
    type: 'mission.export.result',
    req_id: sent[1].req_id,
    format: 'mp_waypoints',
    text: 'QGC WPL 110\n'
  });
  assert.equal(await p2, 'QGC WPL 110\n');
});

test('import：QGC .plan / MP .waypoints 只接受同 req_id 且同格式的答复', async () => {
  const sent = useTransport();
  missionState.local = [item(1, 30.0, 120.0)];
  const p = requestMissionImport('qgc_plan', '{"fileType":"Plan"}');
  assert.equal(sent[0].type, 'mission.import');
  assert.equal(sent[0].format, 'qgc_plan');
  let settled = false;
  p.then(() => {
    settled = true;
  });
  ingestMissionFrame({
    type: 'mission.import.result',
    req_id: sent[0].req_id,
    format: 'json',
    items: [item(0, 1.0, 2.0)],
    note: '错格式'
  });
  ingestMissionFrame({
    type: 'mission.import.result',
    req_id: sent[0].req_id,
    format: 'bogus',
    items: [item(0, 1.0, 2.0)],
    note: '未知格式'
  });
  await Promise.resolve();
  assert.equal(settled, false, '格式不匹配不能落草稿/resolve');
  assert.equal(missionState.local.length, 1);
  assert.equal(missionState.local[0].lat, 30.0);
  ingestMissionFrame({
    type: 'mission.import.result',
    req_id: sent[0].req_id,
    format: 'qgc_plan',
    items: [item(0, 47.0, 8.0), item(1, 47.001, 8.001)],
    note: '从 QGC .plan 导入 2 个 SimpleItem'
  });
  const r = await p;
  assert.equal(r.items.length, 2);
  assert.equal(r.note, '从 QGC .plan 导入 2 个 SimpleItem');
  assert.deepEqual(
    missionState.local.map((x) => x.seq),
    [1, 2]
  );
  assert.equal(missionState.touched, true);

  const p2 = requestMissionImport('mp_waypoints', 'QGC WPL 110');
  ingestMissionFrame({
    type: 'mission.import.result',
    req_id: sent[1].req_id,
    format: 'mp_waypoints',
    items: [item(0, 48.0, 9.0)],
    note: '从 Mission Planner .waypoints 导入（home 行已跳过，不进入草稿）'
  });
  const r2 = await p2;
  assert.equal(r2.items.length, 1);
  assert.equal(r2.items[0].seq, 1);
  assert.match(r2.note, /home 行已跳过/);
});

test('重排保留跳转目标、选中项和连续编号，批量高度仅作用于普通航点', async () => {
  const { reorderWaypoint, setRouteAltitude } = await import('../src/studio/missionFeed.ts');
  const a = item(1, 47, 8);
  const b = item(2, 48, 9);
  const jump = { ...item(3, 0, 0, 177), param1: 1 };
  missionState.local = [a, b, jump];
  missionState.selected = 1;
  assert.equal(reorderWaypoint(0, 1), false);
  assert.equal(reorderWaypoint(1, 2), true);
  assert.deepEqual(
    missionState.local.map((x) => x.seq),
    [1, 2, 3]
  );
  assert.equal(missionState.selected, 2);
  assert.equal(jump.param1, 2);
  const old = jump.alt;
  assert.equal(setRouteAltitude(1, 3, Number.NaN), 0);
  assert.equal(setRouteAltitude(1, 3, 64), 2);
  assert.equal(a.alt, 64);
  assert.equal(b.alt, 64);
  assert.equal(jump.alt, old);
  resetMissionFeedForTest();
});

test('非连续多选只修改选中点，撤销、重做与新分支', async () => {
  const m = await import('../src/studio/missionFeed.ts');
  m.resetMissionFeedForTest();
  for (let i = 0; i < 3; i++) m.addWaypoint(10 + i, 110);
  const before = m.missionState.local.map((r) => r.alt);
  assert.equal(m.setRouteAltitude(1, 3, 123, new Set([1, 3])), 2);
  const heights = () => m.missionState.local.map((r) => r.alt);
  assert.deepEqual(heights(), [123, before[1], 123]);
  m.stepRoute(false);
  assert.deepEqual(heights(), before);
  m.stepRoute(true);
  assert.equal(heights()[2], 123);
  m.stepRoute(false);
  m.clearLocal();
  m.stepRoute(true);
  assert.equal(heights().length, 0);
});

test('多边形检查覆盖两端都在外部的穿越航段', async () => {
  const { fenceCrossings } = await import('../src/studio/missionFeed.ts');
  const poly = [
    [0, 0],
    [0, 1],
    [1, 1],
    [1, 0]
  ].map(([lat, lon]) => ({ lat, lon }));
  const line = (lat) => [-1, 2].map((lon, i) => ({ lat, lon, seq: i + 1 }));
  assert.deepEqual(fenceCrossings(line(0.5), poly), [2]);
  assert.deepEqual(fenceCrossings(line(2), poly), []);
});

test('插入航点保留 DO_JUMP 原目标，撤销恢复原序号', async () => {
  const m = await import('../src/studio/missionFeed.ts');
  m.resetMissionFeedForTest();
  const jump = { ...item(3, 0, 0, 177), param1: 2 };
  missionState.local = [item(1, 47, 8), item(2, 48, 9), jump];
  m.addWaypoint(47.5, 8.5, 1);
  assert.equal(jump.param1, 3);
  m.stepRoute(false);
  assert.equal(missionState.local[2].param1, 2);
  m.resetMissionFeedForTest();
});

test('航段中点继承同一高度基准与插值高度，拒绝动作及混合基准', async () => {
  const m = await import('../src/studio/missionFeed.ts');
  m.resetMissionFeedForTest();
  const a = { ...item(1, 47, 8), frame: 5, alt: 420 };
  const b = { ...item(2, 48, 9), frame: 6, alt: 480 };
  missionState.local = [a, b];
  assert.equal(m.insertMidpoint(1, 47.5, 8.5), false);
  b.frame = 5;
  b.command = 201;
  assert.equal(m.insertMidpoint(1, 47.5, 8.5), false);
  b.command = 16;
  assert.equal(m.insertMidpoint(1, NaN, 8.5), false);
  assert.equal(m.insertMidpoint(1, 47.5, 8.5), true);
  assert.equal(missionState.local[1].alt, 450);
  assert.equal(missionState.local[1].frame, 5);
  assert.equal(missionState.selected, 2);
  m.resetMissionFeedForTest();
});

test('上传预览包含动作、基准、高度、参数及自动继续，忽略线协议舍入误差', async () => {
  const { diffWithRemote } = await import('../src/studio/missionFeed.ts');
  const a = item(1, 47, 8);
  missionState.remote = [a];
  missionState.local = [{ ...a, lat: 47.000000001, alt: 50.0000001 }];
  assert.equal(diffWithRemote().same, true);
  for (const [key, value] of Object.entries({
    command: 82,
    frame: 5,
    alt: 50.02,
    param1: 2,
    param2: 5,
    param3: 6,
    param4: 90,
    autocontinue: false,
    lon: 8.0002
  })) {
    missionState.local = [{ ...a, [key]: value }];
    const diff = diffWithRemote();
    assert.equal(diff.same, false, key);
    assert.deepEqual(diff.changes[0].fields, [key]);
  }
  missionState.local = [a, item(2, 48, 9)];
  assert.equal(diffWithRemote().added, 1);
  missionState.local = [];
  assert.equal(diffWithRemote().removed, 1);
});

test('其他窗口上传成功广播不会触发重复下载，也不会覆盖本地编辑', async () => {
  const m = await import('../src/studio/missionFeed.ts');
  m.addWaypoint(47, 8);
  m.ingestMissionFrame({ type: 'mission.progress', dir: 'upload', stage: 'done' });
  m.ingestMissionFrame({ type: 'mission.items', items: [item(1, 48, 9)] });
  assert.equal(missionState.remote[0].lat, 48);
  assert.equal(missionState.local[0].lat, 47);
  assert.equal(missionState.touched, true);
});

test('上传的回读若不一致保留原草稿，若一致也不覆盖后续编辑', async () => {
  const m = await import('../src/studio/missionFeed.ts');
  for (const kind of ['mismatch', 'later', 'same']) {
    m.resetMissionFeedForTest();
    const sent = [];
    m.setMissionTransport((text) => {
      sent.push(JSON.parse(text).type);
      return true;
    });
    m.setMissionAvailable(true);
    missionState.downloadedOnce = true;
    m.addWaypoint(47, 8);
    assert.equal(m.submitUpload(), true);
    m.ingestMissionFrame({ type: 'mission.progress', dir: 'upload', stage: 'done' });
    await new Promise((resolve) => setTimeout(resolve, 190));
    assert.deepEqual(sent, ['mission.upload', 'mission.download']);
    if (kind === 'later') m.addWaypoint(47.2, 8.2);
    m.ingestMissionFrame({ type: 'mission.items', items: [item(1, kind === 'mismatch' ? 48 : 47, 8)] });
    assert.equal(missionState.local[0].lat, 47);
    assert.equal(missionState.local.length, kind === 'later' ? 2 : 1);
    assert.equal(missionState.touched, kind !== 'same');
    if (kind === 'mismatch') assert.match(missionState.error, /回读/);
  }
});

test('MAVLink 航点、盘旋、变速和相机参数按协议位号展示', async () => {
  const { paramLabels, CMD_NAMES, FRAME_NAMES } = await import('../src/studio/missionFeed.ts');
  assert.match(paramLabels(16)[2], /半径/);
  assert.match(paramLabels(16)[3], /航向/);
  for (const cmd of [17, 18, 19]) assert.match(paramLabels(cmd)[2], /半径/);
  assert.deepEqual(paramLabels(82).slice(1), ['', '', '']);
  assert.match(paramLabels(178)[0], /类型/);
  assert.match(paramLabels(178)[1], /m\/s/);
  assert.match(paramLabels(178)[2], /油门/);
  assert.match(CMD_NAMES[200], /视频/);
  assert.match(CMD_NAMES[206], /触发/);
  assert.match(paramLabels(206)[0], /距离/);
  assert.match(paramLabels(206)[2], /立即/);
  assert.doesNotMatch(FRAME_NAMES[2], /相对/);
});

test('任务参数校验允许小数触发距离、带符号半径及速度特殊值', async () => {
  const { checkParam, defaultParams } = await import('../src/studio/missionParams.ts');
  for (const [cmd, i, v] of [
    [16, 2, -250],
    [18, 0, 0.5],
    [19, 2, -50],
    [93, 0, -1],
    [112, 0, 0],
    [178, 0, 3],
    [178, 1, -2],
    [178, 2, -1],
    [206, 0, 12.5],
    [206, 1, -1],
    [206, 2, 1],
    [206, 3, 255]
  ]) {
    assert.equal(checkParam(cmd, i, v), '', [cmd, i, v].join('/'));
  }
  for (const [cmd, i, v] of [
    [16, 2, NaN],
    [16, 3, Infinity],
    [21, 1, 3],
    [93, 1, 24],
    [93, 2, 60],
    [178, 0, 5],
    [178, 1, -0.5],
    [178, 2, 101],
    [200, 1, 3],
    [206, 0, -1],
    [206, 2, 2],
    [206, 3, 256],
    [183, 1, 799]
  ]) {
    assert.notEqual(checkParam(cmd, i, v), '', [cmd, i, v].join('/'));
  }
  assert.deepEqual(defaultParams(178), [1, 5, -1, 0]);
});

test('粘贴样条航点保留高度参数，不复制 current，删除时校正跳转目标并保护被引用项', async () => {
  const m = await import('../src/studio/missionFeed.ts');
  const src = { ...item(1, 47, 8, 82), current: true, alt: 87, param1: 7, autocontinue: false };
  const jump = { ...item(3, 0, 0, 177), param1: 2 };
  missionState.local = [src, item(2, 47.1, 8.1), jump];
  assert.equal(m.pasteWaypoint(jump, 47, 8, 1), false);
  assert.equal(m.pasteWaypoint(src, 91, 8, 1), false);
  assert.equal(m.pasteWaypoint(src, 47.05, 8.05, 1), true);
  assert.equal(jump.param1, 3);
  assert.deepEqual(missionState.local[1], { ...src, seq: 2, lat: 47.05, lon: 8.05, current: false });
  assert.equal(m.removeWaypoint(3), false);
  assert.equal(missionState.local.length, 4);
  assert.equal(m.removeWaypoint(2), true);
  assert.equal(jump.param1, 2);
  assert.equal(missionState.selected, 0);
});

test('批量改速预览和执行范围一致，保留油门和其他类型，可一次撤销', async () => {
  const m = await import('../src/studio/missionFeed.ts');
  const speed = (seq, type) => ({ ...item(seq, 0, 0, 178), param1: type, param2: 6, param3: -1 });
  missionState.local = [speed(1, 1), speed(2, 1), item(3, 47, 8), speed(4, 0), speed(5, 1)];
  assert.deepEqual(m.speedTargets(2, 5, 1, 7.5), [2, 5]);
  for (const bad of [NaN, Infinity, -5, 0]) assert.equal(m.setRouteSpeed(2, 5, 1, bad), 0);
  assert.equal(m.setRouteSpeed(2, 5, 1, 7.5), 2);
  assert.equal(m.setRouteSpeed(2, 5, 1, 7.5), 0);
  assert.deepEqual(
    missionState.local.map((p) => p.param2),
    [6, 7.5, 0, 6, 7.5]
  );
  assert.equal(missionState.local[1].param3, -1);
  m.stepRoute(false);
  assert.deepEqual(
    missionState.local.map((p) => p.param2),
    [6, 6, 0, 6, 6]
  );
});
