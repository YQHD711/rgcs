import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'vite';

const vite = await createServer({ server: { middlewareMode: true }, logLevel: 'error', appType: 'custom' });
const backup = await vite.ssrLoadModule('/src/studio/paramBackup.ts');
const feed = await vite.ssrLoadModule('/src/studio/paramsFeed.ts');
await vite.close();

test('MP files accept BOM, whitespace, comments, CRLF and exponents', () => {
  const file = backup.parseBackup('\ufeff# MP\r\nA, 1.25e-3\r\nB -2 # comment');
  assert.equal(file.params.A, 0.00125);
  assert.equal(file.params.B, -2);
});
test('QGC component namespaces do not overwrite the autopilot', () => {
  const file = backup.parseBackup('# Vehicle-Id Component-Id Name Value Type\n4\t1\tA\t5\t2\n4\t100\tA\t8\t2');
  assert.equal(file.params.A, 5);
  assert.equal(file.skipped, 1);
});
test('reject malformed, mixed or ambiguous files', () => {
  for (const source of [
    'A,',
    'A,Infinity',
    'A,1\nA,2',
    'A,1\nB,',
    'A,1\n1 1 B 3 9',
    '1 1 A 1 9\n2 1 B 2 9',
    '1 1 A 1 0',
    '1 1 A 256 1',
    '{"params":{"A":null}}',
    '{"params":[]}'
  ]) {
    assert.equal(backup.parseBackup(source), null, source);
  }
});
test('MP, QGC and JSON round trip with the original MAVLink type', () => {
  feed.ingestValues({
    chunk: 0,
    chunks: 1,
    items: [
      { name: 'SYSID_THISMAV', value: 4, type: 2 },
      { name: 'A', value: Math.fround(0.135), type: 9 }
    ]
  });
  for (const format of ['mp', 'qgc', 'json']) {
    const text = backup.buildBackupText(format);
    if (format === 'qgc') assert.match(text, /4\t1\tA\t0.135\t9/);
    if (format === 'mp') assert.match(text, /A,0.135/);
    assert.equal(backup.diffBackup(backup.parseBackup(text)).same, 2);
  }
});

test('批量写入只接收本次请求的回执，数值不一致时停止', () => {
  const sent = [];
  feed.setParamsTransport((text) => {
    sent.push(JSON.parse(text));
    return true;
  });
  const diff = backup.diffBackup(backup.parseBackup('A,0.5\nSYSID_THISMAV,3'));
  backup.startImport(diff, 'diff.param');
  assert.equal(sent.length, 1);
  const ack = { name: 'A', value: 0.7, id: 33, status: 'done' };
  feed.ingestAck({ ...ack, status: 'queued' });
  feed.ingestAck({ ...ack, id: 32 });
  assert.equal(backup.backupState.phase, 'writing');
  feed.ingestAck(ack);
  assert.equal(backup.backupState.phase, 'done');
  assert.equal(backup.backupState.failed, 1);
  assert.equal(sent.length, 1);
  assert.equal(feed.isWriteBusy(), false);
});

test('断线和拒绝写入时不再发送下一项，也不会永久锁住队列', () => {
  for (const reason of ['offline', 'busy']) {
    const sent = [];
    feed.setParamsTransport((text) => {
      sent.push(text);
      return true;
    });
    const diff = backup.diffBackup(backup.parseBackup('A,0.6\nSYSID_THISMAV,3'));
    backup.startImport(diff, 'test.param');
    if (reason === 'offline') feed.cancelParameterWrites();
    else feed.noteParamsError('busy', '队列已满');
    assert.equal(backup.backupState.phase, 'done');
    assert.equal(feed.isWriteBusy(), false);
    assert.equal(sent.length, 1);
  }
});

test('旧版高度转换为米，文件包含新旧两名时只使用精确匹配', () => {
  feed.ingestValues({ chunk: 0, chunks: 1, items: [{ name: 'RTL_ALT_M', value: 10, type: 9 }] });
  const diff = (text) => backup.diffBackup(backup.parseBackup(text));
  assert.equal(diff('RTL_ALT,1500').toWrite[0].value, 15);
  assert.equal(diff('RTL_ALT,1500\nRTL_ALT_M,12').toWrite.length, 1);
  assert.equal(diff('RTL_ALT,1500\nRTL_ALT_M,12').toWrite[0].value, 12);
});

test('两份文件按原始名称对比，保留零值、增删及类型变化', () => {
  const a = backup.parseBackup('A,0\nB,1\nD,5');
  const b = backup.parseBackup('A,3\nC,0\nD,5');
  assert.deepEqual(
    backup.compareFiles(a, b).map((r) => r.name),
    ['A', 'B', 'C']
  );
  a.types = { D: 1 };
  b.types = { D: 9 };
  assert.equal(backup.compareFiles(a, b).length, 4);
});
