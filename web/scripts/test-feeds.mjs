/**
 * 前端通道状态机单测（node --test，直接 import .ts）。
 *
 * 覆盖三块容易「界面看起来正常、实际状态已经错了」的路径：
 *   1. logFeed 的按保留天数清理：预览上下文、迟到/错配应答、部分失败；
 *   2. logFeed 在 log.error / 断线 / 重连时的一次性 loading/erasing 复位；
 *   3. rallyFeed / fenceFeed：发送失败不置 running，链路不可用时复位 running。
 *
 * 这三个模块导出的是模块级单例，所以下面的用例按文件内顺序串行执行。
 */

import test from 'node:test';
import assert from 'node:assert/strict';

import { pidName, pidPeer, pidMatches, pidValid, checkPidBatch, outerParams } from '../src/studio/pid.ts';
import { parseControlFrame } from '../src/lib/decode.ts';
import {
  ingestLogFrame,
  invalidateCleanPreview,
  logState,
  onLogLinkReady,
  openFile,
  requestClean,
  requestParams,
  requestRemoteErase,
  requestRemoteDownload,
  measureLog,
  cancelRemoteDownload,
  requestRemoteList,
  setLogTransport
} from '../src/studio/logFeed.ts';
import {
  ingestRallyFrame,
  matchesRally,
  rallyState,
  requestRallyClear,
  requestRallyGet,
  requestRallyUpload,
  setRallyAvailable,
  setRallyTransport
} from '../src/studio/rallyFeed.ts';
import {
  matchesFence,
  fencePolyState,
  ingestFenceFrame,
  requestFenceClear,
  requestFenceGet,
  requestFenceSet,
  setFenceAvailable,
  setFenceTransport
} from '../src/studio/fenceFeed.ts';
import {
  ingestMissionFrame,
  missionState,
  requestMissionFollowTerrain,
  setMissionTransport
} from '../src/studio/missionFeed.ts';

/** 装一个假链路：记录发出去的 JSON，返回值由 reply 决定 */
function wire(reply = true) {
  const sent = [];
  setLogTransport((text) => {
    sent.push(JSON.parse(text));
    return reply;
  });
  return sent;
}

/** 编成 JSON 再走真正的 parseControlFrame，模拟服务端来的控制帧 */
function frame(obj) {
  const f = parseControlFrame(JSON.stringify(obj));
  assert.ok(f !== null);
  return f;
}

function cleaned(obj) {
  return frame({
    type: 'log.cleaned',
    days: 30,
    dry_run: true,
    candidates: [],
    removed: [],
    failed: [],
    freed_bytes: 0,
    ...obj
  });
}

const candidate = (name, size = 100) => ({ name, size, mtime: 1700000000 });

// ---------------------------------------------------------------------------
// logFeed：按保留天数清理的预览上下文
// ---------------------------------------------------------------------------

test('log.clean：请求记录上下文，天数或模式对不上的应答不算本次结果', () => {
  const sent = wire(true);
  requestClean(30, true);
  assert.deepEqual(sent.at(-1), { type: 'log.clean', days: 30, dry_run: true });
  assert.equal(logState.clean.loading, true);
  assert.equal(logState.clean.requestedDays, 30);
  assert.equal(logState.clean.requestedDryRun, true);

  // 天数是旧的：标错、不采用候选，当前请求上下文保留
  ingestLogFrame(cleaned({ days: 7, dry_run: true, candidates: [candidate('old.bin')] }));
  assert.equal(logState.clean.requestedDays, 30, '错配应答不能消耗当前请求');
  assert.equal(logState.clean.loading, true);
  assert.equal(logState.clean.candidates.length, 0);
  assert.match(logState.clean.error, /不一致/);

  // 模式对不上（预览等到的却是真删除回包）：同样不采用
  ingestLogFrame(cleaned({ days: 30, dry_run: false, removed: ['a.bin'], freed_bytes: 100 }));
  assert.equal(logState.clean.requestedDays, 30);
  assert.equal(logState.clean.loading, true);
  assert.equal(logState.clean.removed, 0);
  assert.equal(logState.clean.freed, 0);
  assert.match(logState.clean.error, /不一致/);

  // 匹配的应答才落下，并清掉前面的错配标错
  ingestLogFrame(cleaned({ days: 30, dry_run: true, candidates: [candidate('a.bin')] }));
  assert.equal(logState.clean.loading, false);
  assert.equal(logState.clean.error, '');
  assert.equal(logState.clean.days, 30);
  assert.equal(logState.clean.dryRun, true);
  assert.equal(logState.clean.requestedDays, null);
  assert.deepEqual(
    logState.clean.candidates.map((c) => c.name),
    ['a.bin']
  );
  assert.equal(sent.filter((x) => x.type === 'log.list').length, 0, 'dry-run 不该刷新文件列表');
});

test('log.clean：修改天数即作废旧预览，迟到的旧应答不能再把候选塞回来', () => {
  wire(true);
  requestClean(30, true);
  invalidateCleanPreview();
  assert.equal(logState.clean.requestedDays, null);
  assert.equal(logState.clean.loading, false);
  assert.equal(logState.clean.days, 0, '作废后不再声称预览过任何天数');
  assert.equal(logState.clean.candidates.length, 0);

  // 旧请求（30 天）的应答迟到：没有等待中的匹配上下文，整条忽略
  ingestLogFrame(cleaned({ days: 30, dry_run: true, candidates: [candidate('stale.bin')] }));
  assert.equal(logState.clean.candidates.length, 0);
  assert.equal(logState.clean.days, 0);

  // 重新按 7 天预览；此时 30 天的旧应答又迟到，仍不能污染 7 天的预览
  requestClean(7, true);
  ingestLogFrame(cleaned({ days: 30, dry_run: true, candidates: [candidate('stale.bin')] }));
  assert.equal(logState.clean.requestedDays, 7);
  assert.equal(logState.clean.loading, true);
  assert.equal(logState.clean.candidates.length, 0);
  assert.match(logState.clean.error, /不一致/);

  ingestLogFrame(cleaned({ days: 7, dry_run: true, candidates: [candidate('new.bin')] }));
  assert.equal(logState.clean.loading, false);
  assert.equal(logState.clean.days, 7);
  assert.equal(logState.clean.error, '');
  assert.deepEqual(
    logState.clean.candidates.map((c) => c.name),
    ['new.bin']
  );
});

test('log.clean：真正删除使用请求里的已预览天数；部分失败保留 failed 明细并给出失败摘要', () => {
  const sent = wire(true);
  requestClean(7, true);
  ingestLogFrame(
    cleaned({
      days: 7,
      dry_run: true,
      candidates: [candidate('a.bin'), candidate('b.bin'), candidate('c.bin')]
    })
  );
  assert.equal(logState.clean.days, 7);

  requestClean(logState.clean.days, false);
  assert.deepEqual(sent.at(-1), { type: 'log.clean', days: 7, dry_run: false });
  assert.equal(logState.clean.loading, true);
  assert.equal(logState.clean.requestedDays, 7);
  assert.equal(logState.clean.requestedDryRun, false);
  assert.equal(logState.clean.dryRun, false);
  assert.equal(logState.clean.candidates.length, 0, '真实删除请求开始就清掉预览候选');

  ingestLogFrame(
    cleaned({
      days: 7,
      dry_run: false,
      removed: ['a.bin', 'b.bin'],
      failed: [{ name: 'c.bin', reason: '权限不足' }],
      freed_bytes: 2048
    })
  );
  assert.equal(logState.clean.loading, false);
  assert.equal(logState.clean.dryRun, false);
  assert.equal(logState.clean.removed, 2);
  assert.equal(logState.clean.freed, 2048);
  assert.deepEqual(logState.clean.failed, [{ name: 'c.bin', reason: '权限不足' }]);
  assert.equal(logState.clean.error, '删了 2 个，失败 1 个：c.bin（权限不足）');
  assert.equal(sent.at(-1).type, 'log.list', '真删完要刷新文件列表');
});

test('log.clean：全部成功时 error 为空，失败列表清空', () => {
  wire(true);
  requestClean(7, false);
  ingestLogFrame(
    cleaned({
      days: 7,
      dry_run: false,
      removed: ['a.bin'],
      failed: [],
      freed_bytes: 512
    })
  );
  assert.equal(logState.clean.removed, 1);
  assert.equal(logState.clean.freed, 512);
  assert.deepEqual(logState.clean.failed, []);
  assert.equal(logState.clean.error, '');
});

test('log.clean：发送失败清掉上下文并停 loading；非法天数不发送', () => {
  const sent = wire(false);
  requestClean(30, true);
  assert.equal(logState.clean.loading, false);
  assert.equal(logState.clean.requestedDays, null);
  assert.equal(logState.clean.error, '控制帧发送失败');

  const before = sent.length;
  requestClean(0, true);
  requestClean(30.5, true);
  requestClean(3651, true);
  requestClean(Number.NaN, false);
  assert.equal(sent.length, before, '非法天数不发 log.clean');
  assert.equal(logState.clean.loading, false);
  assert.match(logState.clean.error, /1–3650/);
});

// ---------------------------------------------------------------------------
// logFeed：错误与断线复位
// ---------------------------------------------------------------------------

function paramsData(params) {
  return frame({ type: 'log.params.data', params, total: params.length, changed: 0, note: '' });
}

test('log.error：参数记录读取失败时停掉 loading、写 note，并保留已加载列表', () => {
  wire(true);
  logState.params = {
    list: [{ name: 'OLD', changed: false, points: [[0, 1]] }],
    total: 1,
    changed: 0,
    note: '',
    loading: false
  };
  requestParams();
  assert.equal(logState.params.loading, true);
  assert.equal(logState.params.note, '');

  ingestLogFrame(frame({ type: 'log.error', code: 'timeout', message: '参数历史读取超时' }));
  assert.equal(logState.params.loading, false, '失败后不能永久停在「读取参数记录…」');
  assert.equal(logState.params.list.length, 1, '已加载的旧列表不能被错误清空');
  assert.equal(logState.params.list[0].name, 'OLD');
  assert.match(logState.params.note, /读取参数记录失败/);
  assert.match(logState.params.note, /参数历史读取超时/);
  assert.match(logState.error, /参数历史读取超时/);
});

test('log.error：空列表时 note 就是错误文案；发送失败同样停 loading', () => {
  wire(true);
  logState.params = { list: [], total: 0, changed: 0, note: '', loading: false };
  requestParams();
  ingestLogFrame(frame({ type: 'log.error', code: 'not_found', message: '没有参数记录' }));
  assert.equal(logState.params.loading, false);
  assert.equal(logState.params.list.length, 0);
  assert.match(logState.params.note, /not_found/);
  assert.match(logState.params.note, /没有参数记录/);

  wire(false);
  requestParams();
  assert.equal(logState.params.loading, false);
  assert.match(logState.params.note, /读取参数记录失败/);
  ingestLogFrame(paramsData([{ name: 'NEW', changed: false, points: [[0, 2]] }]));
  assert.equal(logState.params.note, '', '正常回包清掉上一次错误 note');
  assert.equal(logState.params.list[0].name, 'NEW');
});

test('断线 setLogTransport(null)：复位全部一次性状态、保留列表并写可读中断说明', () => {
  const sent = wire(true);
  // openFile 本身会清空旧参数历史，先发起它，再放一份「已加载的参数列表」
  openFile('inflight.bin');
  logState.remote.entries = [{ id: 1, size: 100, time_utc: 0, last: true }];
  logState.files = [{ name: 'keep.bin', size: 10, mtime: 1 }];
  logState.params = {
    list: [{ name: 'KEEP_PARAM', changed: false, points: [[0, 1]] }],
    total: 1,
    changed: 0,
    note: '',
    loading: false
  };
  requestParams();
  requestClean(30, true);
  requestRemoteList();
  requestRemoteErase(1);
  assert.equal(logState.loading, true);
  assert.equal(logState.params.loading, true);
  assert.equal(logState.clean.loading, true);
  assert.equal(logState.remote.loading, true);
  assert.equal(logState.remote.erasing, 1);
  assert.ok(sent.length >= 5);

  setLogTransport(null);
  assert.equal(logState.loading, false);
  assert.equal(logState.params.loading, false);
  assert.equal(logState.clean.loading, false);
  assert.equal(logState.clean.requestedDays, null);
  assert.equal(logState.remote.loading, false);
  assert.equal(logState.remote.erasing, -1, '删除按钮不能永久 disabled');
  assert.match(logState.error, /连接已断开/);
  assert.match(logState.params.note, /中断/);
  assert.match(logState.clean.error, /连接已断开/);
  assert.match(logState.remote.error, /连接已断开/);
  assert.equal(logState.params.list.length, 1, '断线保留已加载的参数列表');
  assert.equal(logState.params.list[0].name, 'KEEP_PARAM');
  assert.equal(logState.remote.entries.length, 1, '断线保留已加载的机载日志列表');
  assert.equal(logState.files.length, 1, '断线保留日志文件列表');

  // 断线后才到的旧应答/进度不再被当作有效结果
  ingestLogFrame(cleaned({ days: 30, dry_run: true, candidates: [candidate('ghost.bin')] }));
  assert.equal(logState.clean.candidates.length, 0);
  assert.equal(logState.params.loading, false);
});

test('重连：setLogTransport(fn) 与 onLogLinkReady 复位被中断的状态并补发 log.list', () => {
  let sent = wire(true);
  logState.files = [];
  logState.remote.entries = [{ id: 4, size: 64, time_utc: 0, last: true }];
  logState.params = { list: [], total: 0, changed: 0, note: '', loading: false };
  requestParams();
  requestClean(15, true);
  requestRemoteList();
  requestRemoteErase(4);
  assert.equal(logState.params.loading, true);
  assert.equal(logState.clean.loading, true);
  assert.equal(logState.remote.loading, true);
  assert.equal(logState.remote.erasing, 4);

  onLogLinkReady();
  assert.equal(logState.params.loading, false);
  assert.equal(logState.clean.loading, false);
  assert.equal(logState.clean.requestedDays, null);
  assert.equal(logState.remote.loading, false);
  assert.equal(logState.remote.erasing, -1);
  assert.match(logState.params.note, /连接已重建/);
  assert.match(logState.clean.error, /连接已重建/);
  assert.match(logState.remote.error, /连接已重建/);
  assert.equal(logState.remote.entries.length, 1);
  assert.ok(
    sent.some((x) => x.type === 'log.list'),
    '重连后补发列表请求'
  );
  assert.equal(logState.error, '', '补发 log.list 时清掉过期的断线提示');

  // 再建一次链路：setLogTransport(fn) 本身也要复位旧链路上在途的请求
  sent = wire(true);
  requestClean(20, true);
  requestRemoteList();
  assert.equal(logState.clean.loading, true);
  assert.equal(logState.remote.loading, true);
  sent = wire(true);
  assert.equal(logState.clean.loading, false);
  assert.equal(logState.clean.requestedDays, null);
  assert.match(logState.clean.error, /连接已重建/);
  assert.equal(logState.remote.loading, false);
  assert.match(logState.remote.error, /连接已重建/);
});

// ---------------------------------------------------------------------------
// rallyFeed：发送失败不置 running；链路不可用复位
// ---------------------------------------------------------------------------

const sampleRally = { lat: 30.1, lng: 120.2, alt: 80, break_alt: 40, land_dir: 9000, flags: 1 };

function resetRally(available = true) {
  rallyState.points = [];
  rallyState.dir = '';
  rallyState.stage = 'idle';
  rallyState.received = 0;
  rallyState.total = 0;
  rallyState.error = '';
  rallyState.available = available;
}

test('rallyFeed：transport 为 null / 返回 false 时不进入 running，保留原状态并写 error', () => {
  resetRally();
  setRallyTransport(null);
  for (const req of [requestRallyGet, () => requestRallyUpload([sampleRally]), requestRallyClear]) {
    assert.equal(req(), false);
    assert.equal(rallyState.stage, 'idle');
    assert.equal(rallyState.dir, '');
    assert.equal(rallyState.received, 0);
    assert.equal(rallyState.total, 0);
    assert.equal(rallyState.error, '连接不可用：命令未发送');
  }

  // 上一次操作已经 done：发送失败不能把它改回 running，也不能丢已有的进度计数
  resetRallyStageDone();
  setRallyTransport(() => false);
  assert.equal(requestRallyUpload([sampleRally]), false);
  assert.equal(rallyState.stage, 'done');
  assert.equal(rallyState.dir, 'download');
  assert.equal(rallyState.received, 3);
  assert.equal(rallyState.total, 3);
  assert.equal(rallyState.error, '连接不可用：命令未发送');

  // transport 抛异常同样保留原状态
  setRallyTransport(() => {
    throw new Error('socket closed');
  });
  assert.equal(requestRallyGet(), false);
  assert.equal(rallyState.stage, 'done');
  assert.equal(rallyState.error, '连接不可用：命令未发送');
});

/** 通过状态机本身造出「上一次下载已完成」的现场 */
function resetRallyStageDone() {
  rallyState.dir = '';
  rallyState.stage = 'idle';
  rallyState.received = 0;
  rallyState.total = 0;
  rallyState.error = '';
  ingestRallyFrame({ type: 'rally.progress', dir: 'download', stage: 'done', received: 3, total: 3 });
}

test('rallyFeed：transport 返回 true 才置 running；available=false 复位 running，不动 done', () => {
  resetRally();
  const sent = [];
  setRallyTransport((text) => {
    sent.push(JSON.parse(text));
    return true;
  });
  rallyState.error = '旧错误';
  assert.equal(requestRallyGet(), true);
  assert.equal(rallyState.stage, 'running');
  assert.equal(rallyState.dir, 'download');
  assert.equal(rallyState.received, 0);
  assert.equal(rallyState.total, 0);
  assert.equal(rallyState.error, '');
  assert.deepEqual(sent.at(-1), { type: 'rally.get' });

  // available=true 不影响正在进行的 running
  setRallyAvailable(true);
  assert.equal(rallyState.stage, 'running');

  // 下载进行中变回放/断线：复位到初始 idle，清 received/total
  ingestRallyFrame({ type: 'rally.progress', dir: 'download', stage: 'running', received: 2, total: 5 });
  assert.equal(rallyState.received, 2);
  assert.equal(rallyState.total, 5);
  setRallyAvailable(false);
  assert.equal(rallyState.available, false);
  assert.equal(rallyState.stage, 'idle');
  assert.equal(rallyState.dir, '');
  assert.equal(rallyState.received, 0);
  assert.equal(rallyState.total, 0);
  assert.equal(rallyState.error, '');

  // 上传请求成功才置 running/upload；随后的 done 即使 available=false 也不该被抹掉
  setRallyAvailable(true);
  assert.equal(requestRallyUpload([sampleRally]), true);
  assert.equal(rallyState.stage, 'running');
  assert.equal(rallyState.dir, 'upload');
  assert.equal(sent.at(-1).type, 'rally.upload');
  ingestRallyFrame({ type: 'rally.progress', dir: 'upload', stage: 'done', received: 1, total: 1 });
  setRallyAvailable(false);
  assert.equal(rallyState.stage, 'done');
  assert.equal(rallyState.dir, 'upload');
  assert.equal(rallyState.received, 1);
  assert.equal(rallyState.total, 1);
});

// ---------------------------------------------------------------------------
// fenceFeed：发送失败不置 running；链路不可用复位
// ---------------------------------------------------------------------------

const samplePoly = [
  { lat: 30.0, lon: 120.0 },
  { lat: 30.0, lon: 120.1 },
  { lat: 30.1, lon: 120.1 }
];

function resetFence(available = true) {
  fencePolyState.returnPoint = null;
  fencePolyState.vertices = [];
  fencePolyState.dir = '';
  fencePolyState.stage = 'idle';
  fencePolyState.received = 0;
  fencePolyState.total = 0;
  fencePolyState.error = '';
  fencePolyState.available = available;
}

test('fenceFeed：transport 为 null / 返回 false 时不进入 running，保留原状态并写 error', () => {
  resetFence();
  setFenceTransport(null);
  for (const req of [requestFenceGet, () => requestFenceSet(samplePoly), requestFenceClear]) {
    assert.equal(req(), false);
    assert.equal(fencePolyState.stage, 'idle');
    assert.equal(fencePolyState.dir, '');
    assert.equal(fencePolyState.received, 0);
    assert.equal(fencePolyState.total, 0);
    assert.equal(fencePolyState.error, '连接不可用：命令未发送');
  }

  resetFence();
  ingestFenceFrame({ type: 'fence.progress', dir: 'download', stage: 'done', received: 2, total: 2 });
  setFenceTransport(() => false);
  assert.equal(requestFenceSet(samplePoly), false);
  assert.equal(fencePolyState.stage, 'done');
  assert.equal(fencePolyState.dir, 'download');
  assert.equal(fencePolyState.received, 2);
  assert.equal(fencePolyState.total, 2);
  assert.equal(fencePolyState.error, '连接不可用：命令未发送');

  setFenceTransport(() => {
    throw new Error('socket closed');
  });
  assert.equal(requestFenceClear(), false);
  assert.equal(fencePolyState.stage, 'done');
  assert.equal(fencePolyState.dir, 'download');
  assert.equal(fencePolyState.error, '连接不可用：命令未发送');
});

test('fenceFeed：transport 返回 true 才置 running；available=false 复位 running，不动 done', () => {
  resetFence();
  const sent = [];
  setFenceTransport((text) => {
    sent.push(JSON.parse(text));
    return true;
  });
  fencePolyState.error = '旧错误';
  assert.equal(requestFenceSet(samplePoly), true);
  assert.equal(fencePolyState.stage, 'running');
  assert.equal(fencePolyState.dir, 'upload');
  assert.equal(fencePolyState.received, 0);
  assert.equal(fencePolyState.total, 0);
  assert.equal(fencePolyState.error, '');
  assert.equal(sent.at(-1).type, 'fence.polygon.set');
  assert.equal(sent.at(-1).vertices.length, 3);

  // available=true 不影响正在进行的 running
  setFenceAvailable(true);
  assert.equal(fencePolyState.stage, 'running');

  // 上传进行中断线/切回放：复位到初始 idle，清 received/total
  ingestFenceFrame({ type: 'fence.progress', dir: 'upload', stage: 'running', received: 1, total: 5 });
  assert.equal(fencePolyState.received, 1);
  assert.equal(fencePolyState.total, 5);
  setFenceAvailable(false);
  assert.equal(fencePolyState.available, false);
  assert.equal(fencePolyState.stage, 'idle');
  assert.equal(fencePolyState.dir, '');
  assert.equal(fencePolyState.received, 0);
  assert.equal(fencePolyState.total, 0);
  assert.equal(fencePolyState.error, '');

  // 读取请求成功才置 running/download；随后的 done 即使 available=false 也不该被抹掉
  setFenceAvailable(true);
  assert.equal(requestFenceGet(), true);
  assert.equal(fencePolyState.stage, 'running');
  assert.equal(fencePolyState.dir, 'download');
  assert.equal(sent.at(-1).type, 'fence.polygon.get');
  ingestFenceFrame({ type: 'fence.progress', dir: 'download', stage: 'done', received: 2, total: 2 });
  setFenceAvailable(false);
  assert.equal(fencePolyState.stage, 'done');
  assert.equal(fencePolyState.dir, 'download');
  assert.equal(fencePolyState.received, 2);
  assert.equal(fencePolyState.total, 2);
});

test('围栏与集结点核对使用协议精度并拒绝缺失点和属性不一致', () => {
  const a = { lat: 47.3977419, lon: 8.5455939 };
  assert.equal(matchesFence([a], [{ lat: Math.fround(a.lat), lon: Math.fround(a.lon) }]), true);
  assert.equal(matchesFence([a], []), false);
  const r = { lat: a.lat, lng: a.lon, alt: 30, break_alt: 22, land_dir: 90, flags: 1 };
  assert.equal(matchesRally([r], [{ ...r }]), true);
  assert.equal(matchesRally([r], [{ ...r, alt: 31 }]), false);
});

test('命令回执按命令号匹配，进行中保持等待，断开后不重发', async () => {
  const cmd = await import('../src/studio/commandFeed.ts');
  let sent = 0;
  cmd.setCommandTransport(() => {
    sent++;
    return true;
  });
  cmd.setCommandAvailable(true);
  cmd.sendCommand(511, {}, '测试');
  cmd.ingestCommandFrame({ type: 'command.ack', id: 1, command: 512, result: 0 });
  assert.ok(cmd.isBusy());
  cmd.ingestCommandFrame({ type: 'command.ack', id: 2, command: 511, result: 5 });
  assert.ok(cmd.isBusy());
  cmd.setCommandAvailable(false);
  assert.equal(cmd.isBusy(), false);
  assert.match(cmd.commandState.last.error, /断开/);
  cmd.setCommandAvailable(true);
  assert.equal(sent, 1);
  cmd.setCommandTransport(null);
});

test('PID 按飞控实参选择新版或旧版名称，零值有效', () => {
  const values = { PSC_VELXY_P: 1, PSC_NE_VEL_I: 0, PSC_VELXY_I: 1, LOIT_BRK_ACCEL: 50 };
  const get = (name) => values[name] ?? null;
  assert.equal(pidName('PSC_NE_VEL_P', get), 'PSC_VELXY_P');
  assert.equal(pidName('PSC_NE_VEL_I', get), 'PSC_NE_VEL_I');
  assert.equal(pidName('LOIT_BRK_ACC_M', get), 'LOIT_BRK_ACCEL');
  assert.equal(pidName('MC_ROLL_P', get), 'MC_ROLL_P');
});

test('PID 横滚俯仰双向配对，不联动偏航和限幅', () => {
  for (const [a, b] of [
    ['ATC_RAT_RLL_D', 'ATC_RAT_PIT_D'],
    ['ATC_ANG_RLL_P', 'ATC_ANG_PIT_P'],
    ['MC_ROLLRATE_K', 'MC_PITCHRATE_K'],
    ['MC_ROLL_P', 'MC_PITCH_P']
  ]) {
    assert.equal(pidPeer(a), b);
    assert.equal(pidPeer(b), a);
  }
  for (const name of ['MC_YAWRATE_P', 'MC_ROLLRATE_MAX', 'PSC_NE_VEL_P']) assert.equal(pidPeer(name), null);
});

test('PID 拒绝缺值、越界和无效数值，回读只容忍 float32 舍入', () => {
  for (const v of [null, NaN, Infinity, -1, 1.01]) assert.equal(pidValid(v, 0, 1), false);
  assert.ok(pidValid(0, 0, 1));
  assert.ok(pidMatches(0.135, Math.fround(0.135)));
  assert.ok(!pidMatches(0.135, 0.1351));
  assert.ok(!pidMatches(0, null));
});

import { readPwm, identifyAxis, calibrationValues } from '../src/studio/rcCalibration.ts';

test('RC 按有效通道和独立行程读取，过滤无信号与占位值', () => {
  const rows = readPwm(
    { chancount: 12, chan1_raw: 1500, chan2_raw: 65535, chan3_raw: 0, chan12_raw: 1300, chan13_raw: 1600 },
    (name) => ({ RC12_MIN: 1100, RC12_TRIM: 1500, RC12_MAX: 2100 })[name] ?? null
  );
  assert.deepEqual(
    rows.map((r) => r.index),
    [1, 12]
  );
  assert.equal(rows[1].pct, -0.5);
});

test('RC 拒绝多轴同时移动、方向未跨中点、重复通道及反向油门', () => {
  const mid = { 1: 1500, 2: 1500, 3: 1500, 4: 1500 };
  assert.throws(() => identifyAxis(mid, { ...mid, 1: 1900, 2: 1900 }, []));
  assert.throws(() => identifyAxis(mid, { ...mid, 1: 1900 }, [1]));
  assert.equal(identifyAxis(mid, { ...mid, 4: 1000 }, []), 4);
  assert.throws(() => identifyAxis(mid, { ...mid, 1: 1900 }, [1]));
  const axes = [1, 2, 3, 4].map((channel) => ({ channel, positive: 2000, negative: 1000, trim: 1500 }));
  assert.equal(calibrationValues(axes, false).RC2_REVERSED, 1);
  assert.equal(calibrationValues(axes, true).RC2_REV, 1);
  assert.equal(Object.keys(calibrationValues(axes, false)).filter((n) => n.endsWith('_MIN')).length, 4);
  axes[2].negative = 1900;
  assert.throws(() => calibrationValues(axes, false));
  axes[2].negative = 2000;
  axes[2].positive = 1000;
  assert.throws(() => calibrationValues(axes, false));
});

// ---------------------------------------------------------------------------
// missionFeed：地形跟随重算的一次性结果关联
// ---------------------------------------------------------------------------

function waypoint(seq, alt) {
  return {
    seq,
    command: 16,
    frame: 6,
    lat: 22 + seq * 0.001,
    lon: 113 + seq * 0.001,
    alt,
    param1: 0,
    param2: 0,
    param3: 0,
    param4: 0,
    current: seq === 1,
    autocontinue: true
  };
}

function wireMission(reply = true) {
  const sent = [];
  setMissionTransport((text) => {
    sent.push(JSON.parse(text));
    return reply;
  });
  return sent;
}

function terrainOpts() {
  return {
    samples: [
      { lat: 22.001, lon: 113.001, distance: 0, altitude: 100, waypoint: 1 },
      { lat: 22.002, lon: 113.002, distance: 150, altitude: 110, waypoint: 2 }
    ],
    ground: [100, 110],
    homeAlt: 10,
    agl: 30,
    margin: 5,
    mode: 'baked'
  };
}

test('mission.follow_terrain：匹配 req_id 的结果写回草稿并保留 1 基 seq', async () => {
  const sent = wireMission();
  missionState.local = [waypoint(1, 100), waypoint(2, 120)];
  missionState.touched = false;

  const promise = requestMissionFollowTerrain(terrainOpts());
  const req = sent.at(-1);
  assert.equal(req.type, 'mission.follow_terrain');
  assert.deepEqual(
    req.items.map((it) => it.seq),
    [0, 1]
  );
  assert.equal(req.home_alt, 10);
  assert.equal(req.agl, 30);
  assert.equal(req.margin, 5);
  assert.equal(req.mode, 'baked');

  ingestMissionFrame(
    frame({
      type: 'mission.follow_terrain.result',
      req_id: req.req_id,
      items: req.items.map((it, i) => ({ ...it, alt: it.alt + 10 + i })),
      changed: 2,
      missing: 0,
      note: 'done'
    })
  );
  const result = await promise;
  assert.deepEqual(
    result.items.map((it) => it.seq),
    [1, 2]
  );
  assert.deepEqual(
    missionState.local.map((it) => it.alt),
    [110, 131]
  );
  assert.equal(result.changed, 2);
  assert.equal(result.missing, 0);
  assert.equal(result.note, 'done');
  assert.equal(missionState.touched, true);
  setMissionTransport(null);
});

test('mission.follow_terrain：错配 req_id 与草稿变更的结果都不会覆盖当前草稿', async () => {
  const sent = wireMission();
  missionState.local = [waypoint(1, 50)];
  const promise = requestMissionFollowTerrain(terrainOpts());
  const req = sent.at(-1);

  ingestMissionFrame(
    frame({
      type: 'mission.follow_terrain.result',
      req_id: req.req_id + 100,
      items: [{ ...req.items[0], alt: 999 }],
      changed: 1,
      missing: 0,
      note: 'stale'
    })
  );
  assert.equal(missionState.local[0].alt, 50);

  missionState.local = [waypoint(1, 60)];
  ingestMissionFrame(
    frame({
      type: 'mission.follow_terrain.result',
      req_id: req.req_id,
      items: [{ ...req.items[0], alt: 888 }],
      changed: 1,
      missing: 0,
      note: 'late'
    })
  );
  await assert.rejects(promise, /草稿已变更/);
  assert.equal(missionState.local[0].alt, 60);
  setMissionTransport(null);
});

function progress(id, state) {
  ingestLogFrame(frame({ type: 'log.download.progress', id, state, received: 0, total: 10, name: '', message: '' }));
}

test('机载下载按选择顺序串行去重，忽略重复终态，失败保留未完成项', () => {
  const sent = wire();
  const ids = () => sent.filter((x) => x.type === 'log.remote.download').map((x) => x.id);
  requestRemoteDownload([3, 2, 3, 1]);
  requestRemoteDownload(9);
  assert.deepEqual(ids(), [3]);
  progress(3, 'done');
  progress(3, 'done');
  assert.deepEqual(ids(), [3, 2]);
  progress(2, 'error');
  assert.deepEqual(logState.downloadQueue, [2, 1]);
  requestRemoteDownload(logState.downloadQueue);
  progress(2, 'done');
  progress(1, 'done');
  assert.deepEqual(ids(), [3, 2, 2, 1]);
  assert.deepEqual(logState.downloadQueue, []);
});

test('取消、断开连接、发送失败和启动拒绝不会触发后续下载', () => {
  const sent = wire();
  requestRemoteDownload([1, 2]);
  cancelRemoteDownload();
  progress(1, 'done');
  assert.equal(sent.filter((x) => x.type === 'log.remote.download').length, 1);
  requestRemoteDownload([3, 4]);
  setLogTransport(null);
  assert.equal(logState.download.state, 'error');
  assert.deepEqual(logState.downloadQueue, []);
  wire(false);
  requestRemoteDownload(5);
  assert.equal(logState.download.state, 'error');
  wire();
  requestRemoteDownload([6, 7]);
  ingestLogFrame(frame({ type: 'log.error', code: 'not_found', message: '日志不存在' }));
  assert.equal(logState.download.state, 'error');
  assert.deepEqual(logState.downloadQueue, [6, 7]);
  setLogTransport(null);
});

test('双游标按时间排序，独立匹配请求并保留空字段', async () => {
  const sent = wire();
  const fields = [{ msg: 'BAT', field: 'Volt' }];
  const promise = measureLog('test.bin', 200, 100, fields);
  const req = sent.find((x) => x.type === 'log.measure');
  assert.deepEqual([req.t0, req.t1], [100, 200]);
  const response = { type: 'log.measure.data', req_id: req.req_id, rows: [{ ...fields[0], stats: null }] };
  ingestLogFrame(frame({ ...response, req_id: req.req_id + 1, rows: [] }));
  ingestLogFrame(frame(response));
  assert.deepEqual(await promise, response.rows);
  const pending = measureLog('test.bin', 100, 200, fields);
  setLogTransport(null);
  await assert.rejects(pending);
});

test('PID review blocks mismatched firmware, missing or stale gains, unsafe values and draft conflicts', () => {
  const values = { MC_ROLLRATE_P: 0.1, MC_ROLLRATE_K: 1 };
  const items = [
    { name: 'MC_ROLLRATE_P', before: 0.1, value: 0.105 },
    { name: 'MC_ROLLRATE_K', before: 1, value: 1 }
  ];
  const check = (px = true, drafts = {}) =>
    checkPidBatch(
      items,
      px,
      (k) => values[k] ?? null,
      () => ({ min: 0, max: 2 }),
      drafts
    );
  assert.equal(check(), '');
  assert.ok(check(false));
  assert.ok(check(true, { MC_ROLLRATE_P: {} }));
  values.MC_ROLLRATE_K = 0.9;
  assert.ok(check());
  delete values.MC_ROLLRATE_K;
  assert.ok(check());
  values.MC_ROLLRATE_K = 1;
  items[0].value = 3;
  assert.ok(check());
  items[0].value = NaN;
  assert.ok(check());
});

test('outer loop parameters share horizontal gains and separate NED vertical gains', () => {
  for (const px of [true, false]) {
    for (const layer of ['position', 'velocity']) {
      assert.deepEqual(outerParams(layer, 'north', px), outerParams(layer, 'east', px));
      assert.notDeepEqual(outerParams(layer, 'north', px), outerParams(layer, 'down', px));
    }
  }
  assert.deepEqual(outerParams('velocity', 'down', true), ['MPC_Z_VEL_P_ACC', 'MPC_Z_VEL_I_ACC', 'MPC_Z_VEL_D_ACC']);
  assert.deepEqual(outerParams('velocity', 'down', false), ['PSC_D_VEL_P', 'PSC_D_VEL_I']);
  assert.deepEqual(outerParams('position', 'east', false), ['PSC_NE_POS_P']);
  assert.deepEqual(outerParams('position', 'down', true), ['MPC_Z_P']);
  assert.deepEqual(outerParams('angle', 'pitch', false), ['ATC_ANG_PIT_P']);
  assert.deepEqual(outerParams('angle', 'yaw', true), ['MC_YAW_P']);
});

test('rollback requires unchanged readbacks for the entire batch', () => {
  const items = ['P', 'I'].map((key) => ({ name: 'ATC_RAT_RLL_' + key, before: 0.15, value: 0.1 }));
  const check = (i) =>
    checkPidBatch(
      items,
      false,
      (key) => (key.endsWith('_I') ? i : 0.15),
      () => ({ min: 0, max: 1 }),
      {}
    );
  assert.equal(check(0.15), '');
  assert.match(check(0.2), /ATC_RAT_RLL_I/);
});
