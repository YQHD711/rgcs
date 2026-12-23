/**
 * missionDraft 单测（node --test，直接 import .ts）。
 *
 * 覆盖上传安全复核：未下载 / 传输中 / 参数越界 / 不可用四类拒绝、确认期间快照变化、
 * available 变 false；以及 badMissionParams 只算已写入项、草稿回填只在 key 变化时发生。
 */

import assert from 'node:assert/strict';
import test from 'node:test';

import {
  UPLOAD_CHANGED_REASON,
  badMissionParams,
  confirmUpload,
  draftFromItem,
  draftNumber,
  draftParamValues,
  reviewUpload,
  uploadSnapshot,
  validateParamDrafts
} from '../src/studio/missionDraft.ts';
import { canUpload, missionState, resetMissionFeedForTest, setMissionAvailable } from '../src/studio/missionFeed.ts';

function makeItem(overrides = {}) {
  return {
    seq: 1,
    command: 16,
    frame: 6,
    lat: 31.23456789123,
    lon: 121.123456789,
    alt: 50.5,
    param1: 5,
    param2: 10,
    param3: 0,
    param4: 0,
    current: false,
    autocontinue: true,
    ...overrides
  };
}

/** 纯函数测试用状态（不碰 missionFeed 单例）。 */
function makeState(overrides = {}) {
  return {
    lastDownloadAt: 1700000000000,
    local: [makeItem()],
    remote: [makeItem({ param1: 4 })],
    available: true,
    ...overrides
  };
}

/** 把 missionFeed 单例复位成「可上传」的基线，再按用例改字段。 */
function readyMission(local = [makeItem()]) {
  resetMissionFeedForTest();
  setMissionAvailable(true);
  missionState.local = local.map((it) => ({ ...it }));
  missionState.remote = [];
  missionState.downloadedOnce = true;
  missionState.stage = 'idle';
  missionState.dir = '';
  missionState.lastDownloadAt = 1700000000000;
}

test('badMissionParams：空任务/合法任务 → []；越界项带 seq、动作名、参数名、原因', () => {
  assert.deepEqual(badMissionParams([]), []);
  assert.deepEqual(badMissionParams([makeItem()]), []);
  assert.deepEqual(badMissionParams([makeItem({ command: 20, param1: -999 })]), [], '无标签的动作不校验');

  const out = badMissionParams([
    makeItem({ seq: 1, param1: -1, param2: -2 }),
    makeItem({ seq: 2, command: 183, param1: 17, param2: 1500 }),
    makeItem({ seq: 3, command: 16, param1: NaN })
  ]);
  assert.deepEqual(out, [
    '#1 航点 · 停留 (s)：不能为负',
    '#1 航点 · 接受半径 (m)：不能为负',
    '#2 设舵机 · 通道号 (1 基)：舵机通道 1 到 16',
    '#3 航点 · 停留 (s)：请输入有效数字'
  ]);
});

test('badMissionParams 只算已写入项，不看尚未应用的草稿', () => {
  // 草稿里是越界值，但已写入的航点合法 → 上传检查不应报越界。
  assert.deepEqual(validateParamDrafts(16, ['-1', '10', '', '']), ['不能为负', '', '', '']);
  assert.deepEqual(draftParamValues(['-1', '10', '', '']), [-1, 10, 0, 0]);
  assert.deepEqual(badMissionParams([makeItem({ param1: 5, param2: 10 })]), []);
  // 把越界值真正写入后才会进入 badMissionParams。
  assert.deepEqual(badMissionParams([makeItem({ param1: -1, param2: 10 })]), ['#1 航点 · 停留 (s)：不能为负']);
});

test('uploadSnapshot：只由 lastDownloadAt/local/remote 决定', () => {
  const state = makeState();
  assert.equal(uploadSnapshot(state), JSON.stringify([state.lastDownloadAt, state.local, state.remote]));

  // 与快照无关的字段变化不影响快照（即不打断确认框）。
  assert.equal(uploadSnapshot({ ...state, available: false }), uploadSnapshot(state));
  assert.equal(uploadSnapshot({ ...state, selected: 9, touched: true }), uploadSnapshot(state));

  // 三者任一变化 → 快照变化。
  assert.notEqual(uploadSnapshot({ ...state, lastDownloadAt: state.lastDownloadAt + 1 }), uploadSnapshot(state));
  assert.notEqual(uploadSnapshot({ ...state, local: [makeItem({ alt: 60 })] }), uploadSnapshot(state));
  assert.notEqual(uploadSnapshot({ ...state, remote: [makeItem({ alt: 60 })] }), uploadSnapshot(state));
});

test('reviewUpload：gate 优先于参数越界；通过时返回当前快照', () => {
  const state = makeState();
  const gateFail = { ok: false, reason: '上传前必须先下载一次飞控上的任务（避免覆盖别人的编辑）' };
  assert.deepEqual(reviewUpload(state, gateFail, ['#1 越界']), {
    ok: false,
    has: 'gate',
    reason: gateFail.reason
  });

  const r = reviewUpload(state, { ok: true, reason: '' }, ['#1 航点 · 停留 (s)：不能为负', '#2 其他']);
  assert.deepEqual(r, {
    ok: false,
    has: 'params',
    reason: '有 2 处参数越界，先改好再上传：#1 航点 · 停留 (s)：不能为负'
  });

  const ok = reviewUpload(state, { ok: true, reason: '' }, []);
  assert.deepEqual(ok, { ok: true, snapshot: uploadSnapshot(state) });
});

test('confirmUpload：快照未变、参数合法、available=true 才放行', () => {
  const state = makeState();
  const snapshot = uploadSnapshot(state);
  assert.deepEqual(confirmUpload(snapshot, state, []), { ok: true });

  // 确认期间本地草稿变了（含 lastDownloadAt / remote 变化同样走快照）。
  assert.deepEqual(confirmUpload(snapshot, { ...state, local: [makeItem({ alt: 99 })] }, []), {
    ok: false,
    reason: UPLOAD_CHANGED_REASON
  });
  assert.deepEqual(confirmUpload(snapshot, { ...state, remote: [makeItem({ alt: 99 })] }, []), {
    ok: false,
    reason: UPLOAD_CHANGED_REASON
  });
  assert.deepEqual(confirmUpload(snapshot, { ...state, lastDownloadAt: 1 }, []), {
    ok: false,
    reason: UPLOAD_CHANGED_REASON
  });

  // 确认期间参数越界 / 连接不可用。
  assert.deepEqual(confirmUpload(snapshot, state, ['#1 越界']), { ok: false, reason: UPLOAD_CHANGED_REASON });
  assert.deepEqual(confirmUpload(snapshot, { ...state, available: false }, []), {
    ok: false,
    reason: UPLOAD_CHANGED_REASON
  });
});

test('四类拒绝（接 missionFeed.canUpload）：未下载 / 传输中 / 参数越界 / 不可用', () => {
  // 1) 未下载：canUpload 拒绝，reviewUpload 原样带出原因。
  resetMissionFeedForTest();
  setMissionAvailable(true);
  missionState.local = [makeItem()];
  missionState.downloadedOnce = false;
  missionState.stage = 'idle';
  let gate = canUpload();
  assert.equal(gate.ok, false);
  assert.equal(gate.reason, '上传前必须先下载一次飞控上的任务（避免覆盖别人的编辑）');
  assert.deepEqual(reviewUpload(missionState, gate, []), { ok: false, has: 'gate', reason: gate.reason });

  // 2) 传输中：即使已下载过也拒绝。
  readyMission();
  missionState.stage = 'running';
  gate = canUpload();
  assert.equal(gate.ok, false);
  assert.equal(gate.reason, '上一次任务传输还没结束（同一时刻只允许一个传输）');
  assert.deepEqual(reviewUpload(missionState, gate, []), { ok: false, has: 'gate', reason: gate.reason });

  // 3) 参数越界：canUpload 放行，但 reviewUpload 在参数闸拒绝。
  readyMission([makeItem({ param1: -1 })]);
  gate = canUpload();
  assert.equal(gate.ok, true);
  const bad = badMissionParams(missionState.local);
  assert.deepEqual(bad, ['#1 航点 · 停留 (s)：不能为负']);
  assert.deepEqual(reviewUpload(missionState, gate, bad), {
    ok: false,
    has: 'params',
    reason: '有 1 处参数越界，先改好再上传：#1 航点 · 停留 (s)：不能为负'
  });

  // 4) 不可用：点击时能拿到快照，但确认时 available=false → 拒绝。
  readyMission([makeItem()]);
  missionState.available = false;
  gate = canUpload();
  assert.equal(gate.ok, true);
  const review = reviewUpload(missionState, gate, []);
  assert.equal(review.ok, true);
  if (review.ok) {
    assert.deepEqual(confirmUpload(review.snapshot, missionState, []), {
      ok: false,
      reason: UPLOAD_CHANGED_REASON
    });
  }

  // 基线：恢复可用且无变化时放行。
  readyMission([makeItem()]);
  gate = canUpload();
  const okReview = reviewUpload(missionState, gate, badMissionParams(missionState.local));
  assert.equal(okReview.ok, true);
  if (okReview.ok) assert.deepEqual(confirmUpload(okReview.snapshot, missionState, []), { ok: true });
});

test('确认期间任务变化：草稿/远端/下载时刻任一变化 → 拒绝并保持固定文案', () => {
  readyMission([makeItem()]);
  const gate = canUpload();
  const review = reviewUpload(missionState, gate, []);
  assert.equal(review.ok, true);
  if (!review.ok) return;

  // 确认框打开期间，别的入口把草稿改了。
  missionState.local = [makeItem({ alt: 123 })];
  assert.deepEqual(confirmUpload(review.snapshot, missionState, []), {
    ok: false,
    reason: UPLOAD_CHANGED_REASON
  });
  assert.equal(missionState.error, '', 'confirmUpload 是纯函数，不写 missionState.error');

  // 重新复核后，确认期间连接变为不可用。
  const review2 = reviewUpload(missionState, canUpload(), []);
  assert.equal(review2.ok, true);
  if (review2.ok) {
    missionState.available = false;
    assert.deepEqual(confirmUpload(review2.snapshot, missionState, []), {
      ok: false,
      reason: UPLOAD_CHANGED_REASON
    });
  }
});

test('draftFromItem：仅当 seq:command 的 key 变化时回填，不覆盖正在编辑的草稿', () => {
  const item = makeItem();
  const first = draftFromItem(item, '');
  assert.deepEqual(first, {
    key: '1:16',
    alt: '50.5',
    lat: item.lat.toFixed(7),
    lon: item.lon.toFixed(7),
    params: ['5', '10', '0', '0']
  });
  assert.equal(first.lat, '31.2345679');
  assert.equal(first.lon, '121.1234568');

  // 同 key 下存储值被轮询更新（例如用户已改输入框）→ 不回填，返回 null。
  assert.equal(draftFromItem({ ...item, param1: 99, alt: 88 }, '1:16'), null);
  // key 变（同一航点切了动作）→ 回填新草稿。
  const changed = draftFromItem({ ...item, command: 20, param1: 1, param2: 2, param3: 3, param4: 4 }, '1:16');
  assert.deepEqual(changed, {
    key: '1:20',
    alt: '50.5',
    lat: item.lat.toFixed(7),
    lon: item.lon.toFixed(7),
    params: ['1', '2', '3', '4']
  });
  assert.equal(draftFromItem({ ...item, command: 20 }, '1:16')?.key, '1:20');
  // key 变（切了 seq）→ 回填。
  assert.equal(draftFromItem({ ...item, seq: 2 }, '1:16')?.key, '2:16');
  // 没有选中项 → 不回填，也不清空调用方状态。
  assert.equal(draftFromItem(null, '1:16'), null);
  assert.equal(draftFromItem(null, ''), null);
});

test('draftNumber / validateParamDrafts / draftParamValues：空串=0、越界与非法输入', () => {
  assert.equal(draftNumber(''), 0);
  assert.equal(draftNumber('   '), 0);
  assert.equal(draftNumber('3'), 3);
  assert.equal(draftNumber(' -2.5 '), -2.5);
  assert.ok(Number.isNaN(draftNumber('abc')));
  assert.equal(draftNumber('Infinity'), Infinity);

  assert.deepEqual(validateParamDrafts(16, ['', '', '', '']), ['', '', '', '']);
  assert.deepEqual(validateParamDrafts(16, ['5', '10', '', '']), ['', '', '', '']);
  assert.deepEqual(validateParamDrafts(16, ['-1', 'abc', '', '0']), ['不能为负', '请输入有效数字', '', '']);
  assert.deepEqual(validateParamDrafts(183, ['17', '799', '', '']), [
    '舵机通道 1 到 16',
    'PWM 范围 800 到 2200 µs',
    '',
    ''
  ]);
  // 无标签的动作（20 = 返航）不校验任何位。
  assert.deepEqual(validateParamDrafts(20, ['abc', '-1', '', '']), ['', '', '', '']);

  assert.deepEqual(draftParamValues(['', ' 2 ', 'abc', '1e2']), [0, 2, 0, 100]);
  assert.deepEqual(draftParamValues(['-1', '1500', '', '']), [-1, 1500, 0, 0]);
});
