/** 日志按固件自动分类 / 隐藏列表的纯逻辑单测（2026-12-16）。 */
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  remoteLogList,
  buildCatalog,
  entriesForFirmware,
  firmwareLabel,
  firmwareOfKind,
  hiddenKeyOf,
  kindLabel,
  visibleEntries
} from '../src/studio/logCatalog.ts';

test('firmwareOfKind：按内容 kind 分类；扩展名不参与；tlog/mcap/unknown → other', () => {
  assert.equal(firmwareOfKind('dataflash'), 'ap');
  assert.equal(firmwareOfKind('ulog'), 'px4');
  assert.equal(firmwareOfKind('tlog'), 'other');
  assert.equal(firmwareOfKind('mcap'), 'other');
  assert.equal(firmwareOfKind(undefined), 'other');
  assert.equal(firmwareOfKind(''), 'other');
  assert.equal(firmwareLabel('ap'), 'ArduPilot 日志');
  assert.equal(firmwareLabel('px4'), 'PX4 日志');
  assert.equal(kindLabel('dataflash'), 'ArduPilot DataFlash');
  assert.equal(kindLabel('ulog'), 'PX4 ULog');
  assert.equal(kindLabel('tlog'), 'MAVLink tlog');
  assert.equal(kindLabel('mcap'), 'MCAP');
  assert.equal(kindLabel('unknown'), '未识别');
});

test('buildCatalog：两个目录合并；QGC mtime 毫秒→秒；kind 决定分类（改名不影响）', () => {
  const cat = buildCatalog(
    [
      { name: 'a.ulg', size: 100, mtime: 1700000000, kind: 'ulog' },
      { name: 'b.bin', size: 200, mtime: 1700000100, kind: 'dataflash' },
      { name: 'c.bin', size: 300, mtime: 1700000200, kind: 'ulog' }, // 扩展名撒谎：内容 ULog → PX4
      { name: 'd.tlog', size: 400, mtime: 1700000300, kind: 'tlog' },
      { name: 'e.bin', size: 500, mtime: 1700000400, kind: 'unknown' }
    ],
    [
      { name: 'q.ulg', size: 600, mtime: 1700000500123, kind: 'ulog' },
      { name: 'q.bin', size: 700, mtime: 1700000600456, kind: 'dataflash' },
      { name: 'q2.ulg', size: 800, mtime: 1700000700789, kind: 'dataflash' } // 扩展名撒谎：内容 DataFlash → AP
    ]
  );
  assert.equal(cat.length, 8);
  const px4 = entriesForFirmware(cat, 'px4');
  assert.deepEqual(px4.map((e) => e.name).sort(), ['a.ulg', 'c.bin', 'q.ulg']);
  const ap = entriesForFirmware(cat, 'ap');
  assert.deepEqual(ap.map((e) => e.name).sort(), ['b.bin', 'q.bin', 'q2.ulg']);
  const other = entriesForFirmware(cat, 'other');
  assert.deepEqual(other.map((e) => e.name).sort(), ['d.tlog', 'e.bin']);
  assert.equal(cat.find((e) => e.name === 'q.ulg')?.mtime, 1700000500.123);
  assert.equal(cat.find((e) => e.name === 'q.bin')?.mtime, 1700000600.456);
  assert.equal(cat.find((e) => e.name === 'a.ulg')?.mtime, 1700000000);
});

test('key 唯一：同名文件在 app 与 qgc 两个目录也能共存；隐藏键区分来源/大小/mtime', () => {
  const cat = buildCatalog(
    [{ name: 'same.ulg', size: 1, mtime: 100, kind: 'ulog' }],
    [{ name: 'same.ulg', size: 1, mtime: 100000, kind: 'ulog' }]
  );
  assert.notEqual(cat[0].key, cat[1].key);
  assert.notEqual(cat[0].hiddenKey, cat[1].hiddenKey);
  assert.equal(cat[0].key, 'app:same.ulg');
  assert.equal(cat[1].key, 'qgc:same.ulg');
  assert.equal(hiddenKeyOf('qgc', 'same.ulg', 1, 100), cat[1].hiddenKey);
  // 文件大小或修改时间变了 → hiddenKey 变了 → 之前隐藏的同名文件重新出现
  assert.notEqual(hiddenKeyOf('app', 'same.ulg', 1, 100), hiddenKeyOf('app', 'same.ulg', 2, 100));
  assert.notEqual(hiddenKeyOf('app', 'same.ulg', 1, 100), hiddenKeyOf('app', 'same.ulg', 1, 101));
});

test('visibleEntries：只隐藏 hiddenKey 命中的条目；其它保留原顺序', () => {
  const cat = buildCatalog(
    [
      { name: 'a.bin', size: 1, mtime: 10, kind: 'dataflash' },
      { name: 'b.ulg', size: 2, mtime: 20, kind: 'ulog' }
    ],
    [{ name: 'c.ulg', size: 3, mtime: 30000, kind: 'ulog' }]
  );
  const hidden = new Set([cat[0].hiddenKey, cat[2].hiddenKey]);
  const vis = visibleEntries(cat, hidden);
  assert.deepEqual(
    vis.map((e) => e.name),
    ['b.ulg']
  );
  // 隐藏一个旧版本（mtime/size 不同）不影响新文件
  const oldKey = hiddenKeyOf('app', 'a.bin', 1, 9);
  assert.deepEqual(
    visibleEntries(cat, new Set([oldKey])).map((e) => e.name),
    ['a.bin', 'b.ulg', 'c.ulg']
  );
});

test('机载日志排序不改变源列表，无对时排在最后，同时间按编号倒序', () => {
  const rows = [
    { id: 1, time_utc: 0, size: 80 },
    { id: 2, time_utc: 20, size: 5 },
    { id: 12, time_utc: 20, size: 10 },
    { id: 3, time_utc: 10, size: 30 }
  ];
  const ids = (sort, query = '') => remoteLogList(rows, sort, query).map((e) => e.id);
  assert.deepEqual(ids('newest'), [12, 2, 3, 1]);
  assert.deepEqual(ids('oldest'), [3, 12, 2, 1]);
  assert.deepEqual(ids('largest'), [1, 3, 12, 2]);
  assert.deepEqual(ids('original', ' #2 '), [2, 12]);
  assert.deepEqual(ids('original', '99'), []);
  assert.deepEqual(ids('original'), [1, 2, 12, 3]);
});

test('复盘时间轴对齐相对秒和原始微秒，保留定位精度并过滤无效时间', async () => {
  const { reviewTimeline } = await import('../src/studio/reviewTimeline.ts');
  const ap = reviewTimeline(
    [
      { t_s: 3, time_us: 13000123, text: 'GPS', level: 'warning' },
      { t_s: 1, text: '无原始时间', level: 'error' }
    ],
    [{ t_s: 2, time_us: 12000000, name: 'AUTO' }],
    0,
    6
  );
  const px = reviewTimeline(
    [{ t_s: 13, message: 'GPS', level: 'warn' }],
    [{ start_s: 12, name: 'AUTO' }],
    10,
    6,
    14000000
  );
  assert.deepEqual(
    ap.map((e) => e.seconds),
    [2, 3]
  );
  assert.equal(ap[1].timeUs, 13000123);
  assert.deepEqual(
    px.map((e) => e.seconds),
    [2, 3, 4]
  );
  assert.equal(px[1].timeUs, 13000000);
  assert.equal(px[2].level, 'error');
  assert.equal(ap[1].level, px[1].level);
  assert.deepEqual(reviewTimeline([], [], 10, 6, 8000000), []);
});
