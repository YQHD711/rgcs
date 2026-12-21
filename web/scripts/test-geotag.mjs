/**
 * GeoTAG 单测（proto/../docs）：CRC32、PNG tEXt 注入/回读、sidecar、记录构造边界。
 * 用一个最小 1x1 PNG（合法 IHDR/IDAT/IEND）验证块插入不破坏原图结构。
 */
import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  crc32,
  F,
  injectGeotag,
  readPngText,
  recordFrom,
  sidecarJson,
  TAG_KEYS,
  toTextPairs
} from '../src/studio/geotag.ts';

/** 构造一个最小合法 PNG：签名 + IHDR(13) + 一个假 IDAT + IEND。CRC 用实现自身算。 */
function be32(n) {
  return new Uint8Array([(n >>> 24) & 0xff, (n >>> 16) & 0xff, (n >>> 8) & 0xff, n & 0xff]);
}
function chunk(type, data) {
  const t = new TextEncoder().encode(type);
  const input = new Uint8Array(t.length + data.length);
  input.set(t);
  input.set(data, t.length);
  const out = new Uint8Array(4 + t.length + data.length + 4);
  out.set(be32(data.length), 0);
  out.set(t, 4);
  out.set(data, 8);
  out.set(be32(crc32(input)), out.length - 4);
  return out;
}
function minimalPng() {
  const sig = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10]);
  const ihdrData = new Uint8Array(13);
  ihdrData.set(be32(1), 0); // width
  ihdrData.set(be32(1), 4); // height
  ihdrData[8] = 8; // bit depth
  ihdrData[9] = 2; // color type RGB
  const ihdr = chunk('IHDR', ihdrData);
  const idat = chunk('IDAT', new Uint8Array([0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01]));
  const iend = chunk('IEND', new Uint8Array());
  const out = new Uint8Array(sig.length + ihdr.length + idat.length + iend.length);
  let off = 0;
  for (const part of [sig, ihdr, idat, iend]) {
    out.set(part, off);
    off += part.length;
  }
  return out;
}

function source(fields, seen) {
  const v = new Float32Array(256);
  for (const [k, val] of Object.entries(fields)) v[Number(k)] = val;
  return {
    get: () => v,
    hasSeen: (id) => (seen ? seen.includes(id) : fields[id] !== undefined)
  };
}

function fullRecord(overrides = {}) {
  return {
    lat: 37.1234567,
    lon: -114.0987654,
    altMsl: 531.5,
    fixType: 3,
    sats: 12,
    utc: '2026-12-21T07:33:02.000Z',
    source: 'GPS_RAW_INT',
    ...overrides
  };
}

test('crc32 对已知串 "123456789" = 0xCBF43926', () => {
  assert.equal(crc32(new TextEncoder().encode('123456789')), 0xcbf43926);
});

test('injectGeotag 写入 tEXt 且回读一致，IHDR 仍是第一块', () => {
  const png = minimalPng();
  const rec = fullRecord();
  const tagged = injectGeotag(png, rec);
  assert.ok(tagged.length > png.length);
  const pairs = readPngText(tagged);
  assert.equal(pairs[TAG_KEYS.LAT], '37.1234567');
  assert.equal(pairs[TAG_KEYS.LON], '-114.0987654');
  assert.equal(pairs[TAG_KEYS.ALT], '531.50');
  assert.equal(pairs[TAG_KEYS.UTC], rec.utc);
  assert.equal(pairs[TAG_KEYS.FIX], '3');
  assert.equal(pairs[TAG_KEYS.SATS], '12');
  assert.equal(pairs[TAG_KEYS.SOURCE], 'GPS_RAW_INT');
  // IHDR 必须仍是签名后的第一块
  assert.equal(new TextDecoder().decode(tagged.subarray(12, 16)), 'IHDR');
  // 原图数据（IDAT/IEND）原样保留在尾部
  assert.equal(new TextDecoder().decode(tagged.subarray(tagged.length - 8, tagged.length - 4)), 'IEND');
});

test('injectGeotag 对非 PNG / 空记录原样返回', () => {
  const junk = new Uint8Array([1, 2, 3, 4]);
  assert.equal(injectGeotag(junk, fullRecord()), junk);
  const png = minimalPng();
  assert.equal(injectGeotag(png, null), png);
});

test('sidecarJson 含 format 标记与坐标', () => {
  const rec = fullRecord();
  const s = sidecarJson(rec);
  const parsed = JSON.parse(s);
  assert.equal(parsed.format, 'rgcs-geotag/1');
  assert.equal(parsed.lat, rec.lat);
  assert.equal(parsed.lon, rec.lon);
  assert.equal(parsed.utc, rec.utc);
  assert.ok(s.endsWith('\n'));
});

test('toTextPairs 顺序固定', () => {
  const keys = toTextPairs(fullRecord()).map(([k]) => k);
  assert.deepEqual(keys, [
    TAG_KEYS.LAT,
    TAG_KEYS.LON,
    TAG_KEYS.ALT,
    TAG_KEYS.UTC,
    TAG_KEYS.FIX,
    TAG_KEYS.SATS,
    TAG_KEYS.SOURCE
  ]);
});

test('recordFrom 优先 GPS_RAW_INT，回落 GLOBAL_POSITION_INT', () => {
  const now = new Date('2026-12-21T07:33:02.000Z');
  const r1 = recordFrom(
    source(
      {
        [F.LAT]: 30,
        [F.LON]: 110,
        [F.GPS_LAT]: 37.5,
        [F.GPS_LON]: -114.5,
        [F.GPS_ALT]: 500,
        [F.GPS_FIX]: 3,
        [F.GPS_SATS]: 9
      },
      [F.LAT, F.LON, F.GPS_LAT, F.GPS_LON, F.GPS_ALT, F.GPS_FIX, F.GPS_SATS]
    ),
    now
  );
  assert.equal(r1.lat, 37.5);
  assert.equal(r1.lon, -114.5);
  assert.equal(r1.altMsl, 500);
  assert.equal(r1.source, 'GPS_RAW_INT');

  const r2 = recordFrom(
    source({ [F.LAT]: 30, [F.LON]: 110, [F.ALT_MSL]: 88, [F.GPS_FIX]: 2 }, [F.LAT, F.LON, F.ALT_MSL, F.GPS_FIX]),
    now
  );
  assert.equal(r2.lat, 30);
  assert.equal(r2.source, 'GLOBAL_POSITION_INT');
  assert.equal(r2.altMsl, 88);
});

test('recordFrom 无定位 / 假 (0,0) / 越界坐标返回 null', () => {
  const now = new Date();
  assert.equal(recordFrom(source({}, []), now), null);
  assert.equal(recordFrom(source({ [F.LAT]: 0, [F.LON]: 0, [F.GPS_FIX]: 3 }, [F.LAT, F.LON, F.GPS_FIX]), now), null);
  assert.equal(recordFrom(source({ [F.LAT]: 30, [F.LON]: 110, [F.GPS_FIX]: 1 }, [F.LAT, F.LON, F.GPS_FIX]), now), null);
  assert.equal(recordFrom(source({ [F.LAT]: 91, [F.LON]: 110, [F.GPS_FIX]: 3 }, [F.LAT, F.LON, F.GPS_FIX]), now), null);
});
