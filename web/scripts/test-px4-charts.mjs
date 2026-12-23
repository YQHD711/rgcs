/**
 * PX4 飞行回顾曲线 builder 的单测（node --test，直接 import .ts）。
 *
 * 覆盖：18 个 key / builder 一一对应、label 非空且互异、null/空输入、全 null 序列丢弃、
 * 非有限值规则、EKF 顺序与未知 key 追加、x 与 t_s 等长一致、通道 label 回退。
 */

import assert from 'node:assert/strict';
import test from 'node:test';

import {
  CHART_KEYS,
  CHART_LABELS,
  SERIES_BUILDERS,
  buildAccelSeries,
  buildActuatorSeries,
  buildAltitudeSeries,
  buildAttitudeSeries,
  buildBattConsumedSeries,
  buildBattPowerSeries,
  buildBattRemainSeries,
  buildBattVoltSeries,
  buildCpuSeries,
  buildEkfSeries,
  buildGpsAccSeries,
  buildGpsFixSeries,
  buildGpsSatSeries,
  buildGyroSeries,
  buildRcChannelSeries,
  buildRcRssiSeries,
  buildVelocitySeries,
  buildVzSeries,
  hasFinite,
  isNum,
  xOf
} from '../src/studio/panels/analysis/px4Charts.ts';

const EXPECTED_KEYS = [
  'attitude',
  'altitude',
  'vz',
  'velocity',
  'battVolt',
  'battPower',
  'battRemain',
  'battConsumed',
  'actuators',
  'accel',
  'gyro',
  'ekf',
  'gpsSat',
  'gpsAcc',
  'gpsFix',
  'rcChannel',
  'rcRssi',
  'cpu'
];

/** 每个 key 读取的是哪一个 chart 块；用于构造空 t_s 输入。 */
const CHART_OF = {
  attitude: 'attitude',
  altitude: 'altitude',
  vz: 'altitude',
  velocity: 'velocity',
  battVolt: 'battery',
  battPower: 'battery',
  battRemain: 'battery',
  battConsumed: 'battery',
  actuators: 'actuators',
  accel: 'vibration',
  gyro: 'vibration',
  ekf: 'ekf',
  gpsSat: 'gps',
  gpsAcc: 'gps',
  gpsFix: 'gps',
  rcChannel: 'rc',
  rcRssi: 'rc',
  cpu: 'cpu'
};

/** 每个 key 在「全字段有限」夹具下应产生的曲线数（逐项锁定，防 builder 误改）。 */
const EXPECTED_COUNTS = {
  attitude: 6,
  altitude: 2,
  vz: 2,
  velocity: 4,
  battVolt: 2,
  battPower: 1,
  battRemain: 1,
  battConsumed: 1,
  actuators: 2,
  accel: 3,
  gyro: 3,
  ekf: 3,
  gpsSat: 1,
  gpsAcc: 2,
  gpsFix: 1,
  rcChannel: 2,
  rcRssi: 1,
  cpu: 2
};

const allNull = () => [null, null, null];
const allFinite = () => [1, 2, 3];

function makeCharts(fill) {
  return {
    attitude: {
      t_s: fill(),
      roll_deg: fill(),
      pitch_deg: fill(),
      yaw_deg: fill(),
      roll_sp_deg: fill(),
      pitch_sp_deg: fill(),
      yaw_sp_deg: fill()
    },
    altitude: { t_s: fill(), alt_m: fill(), alt_sp_m: fill(), vz_mps: fill(), vz_sp_mps: fill() },
    velocity: { t_s: fill(), speed_mps: fill(), speed_sp_mps: fill(), vx_mps: fill(), vy_mps: fill() },
    battery: {
      t_s: fill(),
      voltage_v: fill(),
      current_a: fill(),
      remaining_pct: fill(),
      consumed_mah: fill(),
      power_w: fill()
    },
    actuators: { t_s: fill(), labels: ['M1', 'M2'], channels: [fill(), fill()], unit: 'pct' },
    vibration: {
      t_s: fill(),
      accel_x_mps2: fill(),
      accel_y_mps2: fill(),
      accel_z_mps2: fill(),
      gyro_x_rads: fill(),
      gyro_y_rads: fill(),
      gyro_z_rads: fill()
    },
    ekf: { t_s: fill(), ratios: { pos: fill(), vel: fill(), custom: fill() }, over_one: null },
    gps: { t_s: fill(), sats: fill(), eph_m: fill(), epv_m: fill(), fix_type: fill() },
    rc: { t_s: fill(), labels: ['CH1', 'CH2'], channels: [fill(), fill()], rssi: fill() },
    cpu: { t_s: fill(), load_pct: fill(), ram_pct: fill() }
  };
}

test('18 个 key 与 builder/label 一一对应，且命名导出与 SERIES_BUILDERS 指向同一函数', () => {
  assert.deepEqual([...CHART_KEYS], EXPECTED_KEYS);
  assert.equal(new Set(CHART_KEYS).size, 18);
  assert.deepEqual(Object.keys(SERIES_BUILDERS).sort(), [...EXPECTED_KEYS].sort());
  assert.deepEqual(Object.keys(CHART_LABELS).sort(), [...EXPECTED_KEYS].sort());

  const named = {
    attitude: buildAttitudeSeries,
    altitude: buildAltitudeSeries,
    vz: buildVzSeries,
    velocity: buildVelocitySeries,
    battVolt: buildBattVoltSeries,
    battPower: buildBattPowerSeries,
    battRemain: buildBattRemainSeries,
    battConsumed: buildBattConsumedSeries,
    actuators: buildActuatorSeries,
    accel: buildAccelSeries,
    gyro: buildGyroSeries,
    ekf: buildEkfSeries,
    gpsSat: buildGpsSatSeries,
    gpsAcc: buildGpsAccSeries,
    gpsFix: buildGpsFixSeries,
    rcChannel: buildRcChannelSeries,
    rcRssi: buildRcRssiSeries,
    cpu: buildCpuSeries
  };
  for (const key of EXPECTED_KEYS) {
    assert.equal(typeof SERIES_BUILDERS[key], 'function', key + ' builder');
    assert.equal(SERIES_BUILDERS[key], named[key], key + ' 命名导出与映射一致');
    assert.equal(typeof CHART_LABELS[key], 'string', key + ' label');
    assert.ok(CHART_LABELS[key].trim().length > 0, key + ' label 非空');
  }
  assert.equal(new Set(Object.values(SERIES_BUILDERS)).size, 18, '18 个 builder 互不重复');
  assert.equal(new Set(Object.values(CHART_LABELS)).size, 18, '18 个 label 互不重复');
});

test('null / undefined / 空对象 / 空 t_s / 非数组 t_s 一律返回 []', () => {
  for (const key of EXPECTED_KEYS) {
    const build = SERIES_BUILDERS[key];
    const chart = CHART_OF[key];
    assert.deepEqual(build(null), [], key + ' null');
    assert.deepEqual(build(undefined), [], key + ' undefined');
    assert.deepEqual(build({}), [], key + ' 空对象');
    assert.deepEqual(build({ [chart]: { t_s: [] } }), [], key + ' 空 t_s');
    assert.deepEqual(build({ [chart]: { t_s: null } }), [], key + ' null t_s');
  }
});

test('isNum / xOf / hasFinite：非有限值规则', () => {
  assert.equal(isNum(0), true);
  assert.equal(isNum(-1.5), true);
  assert.equal(isNum(NaN), false);
  assert.equal(isNum(Infinity), false);
  assert.equal(isNum(-Infinity), false);
  assert.equal(isNum(null), false);
  assert.equal(isNum(undefined), false);
  assert.equal(isNum('1'), false);
  assert.equal(isNum(true), false);

  assert.deepEqual(xOf(null), []);
  assert.deepEqual(xOf(undefined), []);
  assert.deepEqual(xOf([]), []);
  assert.equal(hasFinite(0), false);
  assert.equal(hasFinite(null), false);
  assert.equal(hasFinite(undefined), false);
  assert.equal(hasFinite([]), false);
  assert.equal(hasFinite([null, undefined, NaN, Infinity, -Infinity]), false);
  assert.equal(hasFinite([null, 0]), true, '0 是有限值');
  assert.equal(hasFinite([-1]), true);

  const x = xOf([0, null, undefined, NaN, Infinity, -Infinity, 2]);
  assert.equal(x.length, 7);
  assert.equal(x[0], 0);
  assert.equal(x[6], 2);
  for (const i of [1, 2, 3, 4, 5]) assert.ok(Number.isNaN(x[i]), 'x[' + i + '] 应为 NaN');
});

test('全字段 null（t_s 非空）时 18 个 builder 都丢弃全部曲线', () => {
  const charts = makeCharts(allNull);
  for (const key of EXPECTED_KEYS) {
    assert.deepEqual(SERIES_BUILDERS[key](charts), [], key + ' 全 null 序列应全部丢弃');
  }
});

test('全字段有限：每个 builder 的曲线数、x 与 t_s 等长且 NaN 规则一致', () => {
  const charts = makeCharts(allFinite);
  // 把 t_s 改成带 null 的序列：x 应等长并把非有限值转成 NaN。
  const ts = [0, null, 2];
  charts.attitude.t_s = ts;
  charts.altitude.t_s = ts;
  charts.velocity.t_s = ts;
  charts.battery.t_s = ts;
  charts.actuators.t_s = ts;
  charts.vibration.t_s = ts;
  charts.ekf.t_s = ts;
  charts.gps.t_s = ts;
  charts.rc.t_s = ts;
  charts.cpu.t_s = ts;
  const expectedX = [0, NaN, 2];
  for (const key of EXPECTED_KEYS) {
    const out = SERIES_BUILDERS[key](charts);
    assert.equal(out.length, EXPECTED_COUNTS[key], key + ' 曲线数');
    for (const s of out) {
      assert.equal(s.x.length, ts.length, key + ' x 与 t_s 等长');
      assert.equal(s.y.length, ts.length, key + ' y 与 t_s 等长');
      assert.deepEqual(s.x, expectedX, key + ' x 映射');
      assert.equal(s.x, out[0].x, key + ' 同一 builder 的 x 复用同一数组');
    }
  }
});

test('全 null/非有限序列按字段丢弃：attitude / battery / gps / cpu', () => {
  const att = {
    t_s: [0, null, 2, 3],
    roll_deg: [10, null, Infinity, -5],
    pitch_deg: [null, NaN, null, null],
    yaw_deg: [1, 2, 3, 4],
    roll_sp_deg: null,
    pitch_sp_deg: [null, null, null, null],
    yaw_sp_deg: undefined
  };
  const attitude = buildAttitudeSeries({ attitude: att });
  assert.deepEqual(
    attitude.map((s) => s.name),
    ['滚转', '偏航']
  );
  assert.equal(attitude[0].y, att.roll_deg);
  assert.equal(attitude[0].color, '#4aa3ff');
  assert.equal(attitude[1].color, '#ffb020');
  assert.deepEqual(attitude[0].x, [0, NaN, 2, 3]);

  const battery = {
    t_s: [0, 1],
    voltage_v: [11.1, null],
    current_a: [null, null],
    remaining_pct: [null, NaN],
    consumed_mah: [null, Infinity],
    power_w: [null, null]
  };
  assert.deepEqual(
    buildBattVoltSeries({ battery }).map((s) => s.name),
    ['电压']
  );
  assert.deepEqual(buildBattPowerSeries({ battery }), []);
  assert.deepEqual(buildBattRemainSeries({ battery }), []);
  assert.deepEqual(buildBattConsumedSeries({ battery }), []);

  const gps = { t_s: [0, 1], sats: [null, NaN], eph_m: [1.2, null], epv_m: [null, Infinity], fix_type: [null, null] };
  assert.deepEqual(buildGpsSatSeries({ gps }), []);
  assert.deepEqual(
    buildGpsAccSeries({ gps }).map((s) => s.name),
    ['eph 水平']
  );
  assert.deepEqual(buildGpsFixSeries({ gps }), []);

  const cpu = { t_s: [0, 1], load_pct: [null, null], ram_pct: [null, 42] };
  assert.deepEqual(
    buildCpuSeries({ cpu }).map((s) => s.name),
    ['RAM 使用']
  );
});

test('通道 builder：全 null 通道丢弃；label 优先、缺失时按 M#/CH# 回退', () => {
  const actuators = {
    t_s: [0, 1],
    labels: [],
    channels: [
      [null, null],
      [2, 3],
      [null, Infinity],
      [4, null]
    ],
    unit: 'pct'
  };
  const act = buildActuatorSeries({ actuators });
  assert.deepEqual(
    act.map((s) => s.name),
    ['M2', 'M4']
  );
  assert.equal(act[0].y, actuators.channels[1]);

  const actLabeled = buildActuatorSeries({
    actuators: { t_s: [0], labels: ['FL', 'FR'], channels: [[1], [null]], unit: 'pct' }
  });
  assert.deepEqual(
    actLabeled.map((s) => s.name),
    ['FL']
  );

  const rc = {
    t_s: [0, 1],
    labels: ['CH1'],
    channels: [
      [null, Infinity],
      [5, 6]
    ],
    rssi: [null, null]
  };
  assert.deepEqual(
    buildRcChannelSeries({ rc }).map((s) => s.name),
    ['CH2']
  );
  assert.deepEqual(buildRcRssiSeries({ rc }), []);
  const rcLabeled = buildRcChannelSeries({
    rc: { t_s: [0], labels: ['AIL', 'ELE'], channels: [[1], [2]], rssi: [null] }
  });
  assert.deepEqual(
    rcLabeled.map((s) => s.name),
    ['AIL', 'ELE']
  );
});

test('EKF：已知识别键按 EKF_ORDER 排序，未知 key 按插入顺序追加，全 null 的项丢弃', () => {
  const ekf = {
    t_s: [0, 1],
    ratios: {
      zeta: [1, 2],
      beta: [3, 4],
      pos: [5, 6],
      alpha: [7, 8],
      hdg: [9, 10],
      mag: [null, null],
      note: [11, 12],
      vel: [13, 14]
    },
    over_one: null
  };
  const out = buildEkfSeries({ ekf });
  assert.deepEqual(
    out.map((s) => s.name),
    ['pos 位置', 'vel 速度', 'hdg 航向', 'beta 侧滑', 'zeta', 'alpha', 'note']
  );
  assert.ok(
    out.every((s) => s.color === undefined),
    'EKF 曲线保持原行为：不指定颜色'
  );

  const allKnown = {
    t_s: [0],
    ratios: { beta: [1], pos: [1], hagl: [1], hdg: [1], tas: [1], hgt: [1], mag: [1], vel: [1] },
    over_one: null
  };
  assert.deepEqual(
    buildEkfSeries({ ekf: allKnown }).map((s) => s.name),
    ['pos 位置', 'vel 速度', 'hgt 高度', 'hdg 航向', 'mag 磁力计', 'tas 空速', 'hagl 离地', 'beta 侧滑']
  );
});
