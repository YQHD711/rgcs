/**
 * 交通态势（trafficFeed）单测：ADSB_VEHICLE / Remote ID 解析、去重、哨兵值、
 * 相对距离方位与 TTL。直接 import .ts，node --test 运行。
 */
import test from 'node:test';
import assert from 'node:assert/strict';

import {
  __testIngest,
  __testResetConsumers,
  relativeTo,
  resetTraffic,
  trafficTargets,
  TRAFFIC_TTL_MS
} from '../src/studio/trafficFeed.ts';

function adsb(over = {}) {
  return {
    ICAO_address: 0x4b1234,
    lat: 399000000,
    lon: 1163000000,
    altitude: 1200000, // mm = 1200 m
    heading: 9000, // cdeg = 90°
    hor_velocity: 5000, // cm/s = 50 m/s
    ver_velocity: -150, // cm/s = -1.5 m/s
    callsign: [67, 67, 65, 49, 50, 51, 0, 0, 0], // CCA123
    emitter_type: 1,
    ...over
  };
}

test('解析 ADSB_VEHICLE：degE7/mm/cdeg/cm-s 换算与呼号', () => {
  resetTraffic();
  assert.equal(__testIngest('ADSB_VEHICLE', adsb()), true);
  const list = trafficTargets();
  assert.equal(list.length, 1);
  const t = list[0];
  assert.equal(t.source, 'adsb');
  assert.ok(Math.abs(t.lat - 39.9) < 1e-6);
  assert.ok(Math.abs(t.lon - 116.3) < 1e-6);
  assert.equal(t.altMsl, 1200);
  assert.equal(t.heading, 90);
  assert.equal(t.speed, 50);
  assert.ok(Math.abs(t.vertSpeed + 1.5) < 1e-9);
  assert.equal(t.label, 'CCA123');
  assert.equal(t.kind, '轻型');
});

test('无效坐标（INT32_MAX）被丢弃，不画到 (0,0)', () => {
  resetTraffic();
  __testIngest('ADSB_VEHICLE', adsb({ lat: 2147483647 }));
  assert.equal(trafficTargets().length, 0);
  __testIngest('ADSB_VEHICLE', adsb({ lat: 0, lon: 0 }));
  assert.equal(trafficTargets().length, 0);
});

test('速度/航向哨兵值变成 null，不当成真实数值', () => {
  resetTraffic();
  __testIngest('ADSB_VEHICLE', adsb({ heading: 65535, hor_velocity: 65535, ver_velocity: -32768 }));
  const t = trafficTargets()[0];
  assert.equal(t.heading, null);
  assert.equal(t.speed, null);
  assert.equal(t.vertSpeed, null);
});

test('同一 ICAO 地址去重（后一帧覆盖），不同地址各自保留', () => {
  resetTraffic();
  __testIngest('ADSB_VEHICLE', adsb({ callsign: [65, 0, 0, 0, 0, 0, 0, 0, 0] }));
  __testIngest('ADSB_VEHICLE', adsb({ callsign: [66, 0, 0, 0, 0, 0, 0, 0, 0] }));
  assert.equal(trafficTargets().length, 1);
  assert.equal(trafficTargets()[0].label, 'B');
  __testIngest('ADSB_VEHICLE', adsb({ ICAO_address: 0x4b9999 }));
  assert.equal(trafficTargets().length, 2);
});

test('Remote ID：BASIC_ID 关联 UAS ID，LOCATION 解析高度/速度哨兵', () => {
  resetTraffic();
  const mac = [1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
  const uas = [88, 89, 90, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
  __testIngest('OPEN_DRONE_ID_BASIC_ID', { id_or_mac: mac, uas_id: uas, id_type: 1, ua_type: 2 });
  __testIngest('OPEN_DRONE_ID_LOCATION', {
    id_or_mac: mac,
    latitude: 400000000,
    longitude: 1164000000,
    direction: 36100, // unknown
    speed_horizontal: 25500, // unknown
    speed_vertical: 6300, // unknown
    altitude_geodetic: 300,
    height: 120,
    ua_type: 2
  });
  const list = trafficTargets();
  assert.equal(list.length, 1);
  const t = list[0];
  assert.equal(t.source, 'remoteid');
  assert.equal(t.label, 'XYZ');
  assert.equal(t.altMsl, 300);
  assert.equal(t.height, 120);
  assert.equal(t.heading, null);
  assert.equal(t.speed, null);
  assert.equal(t.vertSpeed, null);
  assert.equal(t.kind, '旋翼');
});

test('相对距离方位：正东目标约 90°，本机航向参与相对化', async () => {
  resetTraffic();
  // 用 GLOBAL_POSITION_INT 设本机位置（degE7）与航向（cdeg，朝北）
  __testIngest('GLOBAL_POSITION_INT', { lat: 399000000, lon: 1163000000, hdg: 0 });
  // 目标在正东约 0.01° 经度（约 950 m）
  __testIngest('ADSB_VEHICLE', adsb({ ICAO_address: 1, lat: 399000000, lon: 1163100000 }));
  const t = trafficTargets()[0];
  const rel = relativeTo(t);
  assert.ok(rel !== null);
  assert.ok(rel.distanceM > 800 && rel.distanceM < 1100, `距离 ${rel.distanceM}`);
  assert.ok(Math.abs(rel.bearingDeg - 90) < 2, `方位 ${rel.bearingDeg}`);
});

test('TTL：超过时限的目标被剔除', async () => {
  resetTraffic();
  __testIngest('ADSB_VEHICLE', adsb());
  assert.equal(trafficTargets().length, 1);
  // 直接把 lastSeen 拨旧（不用真的等 12 秒）
  const t = trafficTargets()[0];
  t.lastSeen = Date.now() - TRAFFIC_TTL_MS - 1000;
  assert.equal(trafficTargets().length, 0);
});

test('非交通消息不被消费', () => {
  resetTraffic();
  assert.equal(__testIngest('ATTITUDE', { roll: 0.1 }), false);
  assert.equal(trafficTargets().length, 0);
  __testResetConsumers();
});
