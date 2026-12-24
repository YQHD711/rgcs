<script lang="ts">
  /**
   * 状态总览：一屏看完"这架飞机现在能不能飞"。
   *
   * 对应 MP 的 Flight Data 页顶部那排状态栏，但做得更密——MP 是分散在多个角落，
   * 这里按**健康度**分组，每项带阈值判定，超限就变红/变黄。
   *
   * 阈值来源（写在这里，免得以后有人问"为什么 6 颗星"）：
   *   GPS 星数      < 6      ArduPilot 默认 GPS_HDOP_GOOD 与 EKF 的最低要求
   *   电池单节      < 3.5 V  3S/4S 通用的低压告警线（电芯数**按实测电压推断**，见 cellsSeen）
   *   EKF 检验比    > 1      创新检验比：0 = 测量与 EKF 解完全一致，1 = 滤波器拒绝该测量的阈值
   *   振动          > 30 m/s² ArduPilot 官方"需要做减振"的阈值
   */
  import { onMount } from 'svelte';
  import { currentLocale, t } from '../../lib/i18n/lang.svelte';
  import { commit, get, hasSeen } from '../../state/telemetry';
  import {
    F_ARMED,
    F_BATT_CURRENT,
    F_BATT_REMAIN,
    F_BATT_VOLTAGE,
    F_CUSTOM_MODE,
    F_LINK_QUALITY,
    F_SYS_STATUS,
    AUTOPILOT_UNKNOWN,
    modeColor,
    modeName,
    readAutopilot,
    sysStatusName
  } from '../../lib/vehicleMode';
  import { FIELDS_BY_NAME } from '../../lib/fields';

  const REFRESH_MS = 200;

  /** 内部一律弧度（frames.md 铁律），只在这块面板显示时换角度 */
  const DEG = 180 / Math.PI;

  /**
   * 本次会话见过的**最高电池电压**，用来推断电芯数。
   *
   * 为什么不能写死 4S：接了 3S 飞机的人会看到「12.60 V 异常」—— 12.6/4 = 3.15 V/cell
   * 低于 3.4 的告警线，而 12.6 V 其实是 3S 的满电。写死 4S 等于给 3S/6S 的机器
   * 常驻一个红色告警。
   *
   * 为什么用「历史最高」而不是当前电压：电压会一路掉，按当前值推断会在深度放电时
   * 把 3S 估成 2S（10.5/4.2 = 2.5 → round 2），单节电压于是虚高、该报的不报了。
   * 满电那一刻最准，所以取最大值并**只增不减**。
   * 锂电池满电 4.2 V/cell 是通用约定（ArduPilot 的 MOT_BAT_VOLT_MAX 默认也按这个设）。
   */
  let maxVoltSeen = 0;

  function cellCount(volt: number | null): number {
    if (volt !== null && volt > maxVoltSeen) maxVoltSeen = volt;
    if (maxVoltSeen < 3) return 1;
    return Math.max(1, Math.min(12, Math.round(maxVoltSeen / 4.2)));
  }

  /**
   * 安全取字段 id。
   *
   * 原来写的是 `fid('x')`：只要后端少发一个字段名，
   * 这个 `!` 就在模块顶层抛 TypeError，**整个页面白屏** —— 而且报错位置离真正
   * 的原因（前后端字段表版本不一致）很远，极难定位。
   * 现在缺字段只让那一格显示「—」，其它照常。
   */
  const fid = (name: string): number => FIELDS_BY_NAME.get(name)?.id ?? -1;
  const F_HEARTBEAT_AGE = fid('heartbeat_age');
  const F_GPS_FIX = fid('gps_fix');
  const F_GPS_SATS = fid('gps_sats');
  const F_GPS_EPH = fid('gps_eph');
  const F_EKF_FLAGS = fid('ekf_flags');
  const F_EKF_VR = fid('ekf_vel_ratio');
  const F_EKF_PH = fid('ekf_pos_horiz');
  const F_VIBE_X = fid('vibe_x');
  const F_VIBE_Y = fid('vibe_y');
  const F_VIBE_Z = fid('vibe_z');
  const F_HOME_DIST = fid('home_dist');
  const F_WP_DIST = fid('wp_dist');
  const F_WP_INDEX = fid('wp_index');
  const F_TEMP = fid('temp');
  const F_LOAD = fid('load');
  const F_PRESS = fid('press_abs');
  const F_PRESS_ALT = fid('press_alt');
  const F_BATT_TEMP = fid('batt_temp');
  const F_CELL_MAX = fid('batt_cell_max');
  const F_CELL_MIN = fid('batt_cell_min');
  const F_MAH = fid('batt_mah');
  const F_SENS_HEALTH = fid('sens_health');
  const F_SENS_PRESENT = fid('sens_present');
  const F_DROP = fid('drop_rate');
  const F_ERR1 = fid('err1');
  const F_ERR2 = fid('err2');
  const F_ERR3 = fid('err3');
  const F_ERR4 = fid('err4');
  // ---- 73~78：PX4 上「有数据但以前没进快照」的那批 ----
  const F_LANDED = fid('landed_state');
  const F_EST_VERT_RATIO = fid('est_pos_vert_ratio');
  const F_EST_HACC = fid('est_pos_horiz_acc');
  const F_EST_VACC = fid('est_pos_vert_acc');
  const F_LOCAL_DIST = fid('local_dist');
  const F_LOCAL_UP = fid('local_up');
  const F_ATT_AGE = fid('attitude_age');
  // ---- 原本就有、但面板从没显示过的字段 ----
  const F_ROLL = fid('roll');
  const F_PITCH = fid('pitch');
  const F_YAW = fid('yaw');
  const F_YAWS = fid('yawspeed');
  const F_ALT_MSL = fid('alt_msl');
  const F_ALT_REL = fid('alt_rel');
  const F_VX = fid('vx');
  const F_VY = fid('vy');
  const F_VZ = fid('vz');
  const F_CLIMB = fid('climb');
  const F_GROUNDSPEED = fid('groundspeed');
  const F_AIRSPEED = fid('airspeed');
  const F_THROTTLE = fid('throttle');

  /** 一段文案：静态字符串，或调用时才按当前语言取词的函数（切换语言立即更新）。 */
  type Text = string | (() => string);
  function tx(v: Text): string {
    return typeof v === 'function' ? v() : v;
  }
  /** 列表分隔符（中文顿号 / 英文逗号） */
  function listSep(): string {
    return currentLocale() === 'en' ? ', ' : '、';
  }

  /** MAV_SYS_STATUS_SENSOR 位定义（只列常见的前 10 项，够判断「哪个传感器挂了」） */
  const SENSOR_BITS: { bit: number; name: Text }[] = [
    { bit: 1, name: () => t('full.full-big-b.status.sensor.gyro') },
    { bit: 2, name: () => t('full.full-big-b.status.sensor.accel') },
    { bit: 4, name: () => t('full.full-big-b.status.sensor.mag') },
    { bit: 8, name: () => t('full.full-big-b.status.sensor.absPressure') },
    { bit: 16, name: () => t('full.full-big-b.status.sensor.diffPressure') },
    { bit: 32, name: 'GPS' },
    { bit: 64, name: () => t('full.full-big-b.status.sensor.opticalFlow') },
    { bit: 128, name: () => t('full.full-big-b.status.sensor.visionPos') },
    { bit: 256, name: () => t('full.full-big-b.status.sensor.rangefinder') },
    { bit: 512, name: () => t('full.full-big-b.status.sensor.externalControl') }
  ];
  const F_RC_RSSI = fid('rc_rssi');

  type Level = 'ok' | 'warn' | 'bad' | 'unknown' | 'na';
  interface Cell {
    label: Text;
    value: Text;
    level: Level;
    hint: Text;
  }
  interface Block {
    title: Text;
    cells: Cell[];
  }

  let blocks = $state<Block[]>([]);

  function read(v: Float32Array, id: number): number | null {
    // id < 0 表示「后端字段表里没有这个名字」——直接当缺失，不要越界读
    if (id < 0) return null;
    return hasSeen(id) ? v[id]! : null;
  }

  function cell(label: Text, value: Text, level: Level, hint: Text): Cell {
    return { label, value, level, hint };
  }

  function fmt(n: number | null, digits = 1, unit = ''): string {
    if (n === null || !Number.isFinite(n)) return '—';
    return n.toFixed(digits) + unit;
  }

  /**
   * 飞控没配某个传感器时，字段会**收到 0 而不是收不到**——`hasSeen` 判不出来。
   * 例如 SITL 默认没有电池监测，battery_voltage 一直是 0，
   * 直接按阈值判会显示成「0.00 V 异常」，看起来像电池坏了。
   * 所以对"物理上不可能是有效值"的 0 做一次降级：显示 —，不参与健康度统计。
   */
  function zeroIsMissing(n: number | null): number | null {
    return n === null || n === 0 ? null : n;
  }

  function rebuild(): void {
    const v = get();

    // ---- 链路 ----
    const hb = read(v, F_HEARTBEAT_AGE);
    const lq = read(v, F_LINK_QUALITY);
    const attAge = read(v, F_ATT_AGE);
    const linkCells: Cell[] = [
      cell(
        () => t('full.full-big-b.status.link.heartbeat'),
        fmt(hb, 2, ' s'),
        hb === null ? 'unknown' : hb > 3 ? 'bad' : hb > 1.5 ? 'warn' : 'ok',
        () =>
          hb !== null && hb > 3
            ? t('full.full-big-b.status.link.heartbeatTimeout')
            : t('full.full-big-b.status.link.heartbeatHint')
      ),
      cell(
        () => t('full.full-big-b.status.link.quality'),
        fmt(lq, 0, '%'),
        lq === null ? 'unknown' : lq < 30 ? 'bad' : lq < 70 ? 'warn' : 'ok',
        () => t('full.full-big-b.status.link.qualityHint')
      ),
      cell(
        () => t('full.full-big-b.status.link.attitudeAge'),
        fmt(attAge, 2, ' s'),
        attAge === null ? 'unknown' : attAge > 0.5 ? 'bad' : attAge > 0.2 ? 'warn' : 'ok',
        () => t('full.full-big-b.status.link.attitudeAgeHint')
      )
    ];

    // ---- 电池 ----
    const volt = zeroIsMissing(read(v, F_BATT_VOLTAGE));
    const curr = zeroIsMissing(read(v, F_BATT_CURRENT));
    const rem = zeroIsMissing(read(v, F_BATT_REMAIN));
    const cellMax = zeroIsMissing(read(v, F_CELL_MAX));
    const cellMin = zeroIsMissing(read(v, F_CELL_MIN));
    const battTemp = zeroIsMissing(read(v, F_BATT_TEMP));
    const mah = read(v, F_MAH);
    const cellsN = cellCount(volt);
    const perCell = volt === null ? null : volt / cellsN;
    // 「一项都没有」和「有值但很小」必须分开：PX4 没配电池监测时，BATTERY_STATUS 的
    // 电压/电流/剩余全是哨兵（u16::MAX / -1），SYS_STATUS 的电压是 0xFFFF。
    // 七个格全显示「—」会让人怀疑自己看错了，所以整组折叠成一句**说明原因**的话。
    const battKnown = [volt, curr, rem, cellMax, cellMin, battTemp].filter((x) => x !== null).length;
    const battCells: Cell[] =
      battKnown === 0
        ? [
            cell(
              () => t('full.full-big-b.status.battery.monitor'),
              () => t('full.full-big-b.status.battery.notConfigured'),
              'na',
              () => t('full.full-big-b.status.battery.monitorNoneHint')
            )
          ]
        : [
            cell(
              () => t('full.full-big-b.status.battery.voltage'),
              fmt(volt, 2, ' V'),
              perCell === null ? 'unknown' : perCell < 3.4 ? 'bad' : perCell < 3.6 ? 'warn' : 'ok',
              () =>
                volt === null
                  ? t('full.full-big-b.status.battery.noVoltage')
                  : t('full.full-big-b.status.battery.perCellHint', {
                      v: perCell!.toFixed(2),
                      n: cellsN
                    })
            ),
            cell(
              () => t('full.full-big-b.status.battery.current'),
              fmt(curr, 1, ' A'),
              'ok',
              () => t('full.full-big-b.status.battery.currentHint')
            ),
            cell(
              () => t('full.full-big-b.status.battery.temperature'),
              fmt(battTemp, 1, ' °C'),
              'ok',
              () => t('full.full-big-b.status.battery.temperatureHint')
            ),
            cell(
              () => t('full.full-big-b.status.battery.cellMax'),
              fmt(cellMax, 3, ' V'),
              'ok',
              () => t('full.full-big-b.status.battery.cellMaxHint')
            ),
            cell(
              () => t('full.full-big-b.status.battery.cellMin'),
              fmt(cellMin, 3, ' V'),
              cellMin === null ? 'unknown' : cellMin < 3.4 ? 'bad' : cellMin < 3.6 ? 'warn' : 'ok',
              () => t('full.full-big-b.status.battery.cellMinHint')
            ),
            cell(
              () => t('full.full-big-b.status.battery.consumed'),
              fmt(mah, 0, ' mAh'),
              'ok',
              () => t('full.full-big-b.status.battery.consumedHint')
            ),
            cell(
              () => t('full.full-big-b.status.battery.remaining'),
              fmt(rem, 0, '%'),
              rem === null ? 'unknown' : rem < 15 ? 'bad' : rem < 30 ? 'warn' : 'ok',
              () => t('full.full-big-b.status.battery.remainingHint')
            )
          ];

    // ---- GPS ----
    const fix = read(v, F_GPS_FIX);
    const sats = read(v, F_GPS_SATS);
    const eph = read(v, F_GPS_EPH);
    const FIX_NAMES = ['no gps', 'no fix', '2D', '3D', 'DGPS', 'RTK float', 'RTK fixed', 'static'];
    /** 一条 GPS_RAW_INT 都没收到（不是「收到但没定位」——那种 fix=0/1，是有值的） */
    const gpsAbsent = fix === null && sats === null && eph === null;
    const gpsCells: Cell[] = gpsAbsent
      ? [
          cell(
            () => t('full.full-big-b.status.gps.receiver'),
            () => t('full.full-big-b.status.common.notReported'),
            'na',
            () => t('full.full-big-b.status.gps.receiverNoneHint')
          )
        ]
      : [
          cell(
            () => t('full.full-big-b.status.gps.fix'),
            fix === null ? '—' : (FIX_NAMES[Math.round(fix)] ?? 'fix ' + fix),
            fix === null ? 'unknown' : fix < 3 ? 'bad' : fix >= 4 ? 'ok' : 'warn',
            () => t('full.full-big-b.status.gps.fixHint')
          ),
          cell(
            () => t('full.full-big-b.status.gps.satellites'),
            fmt(sats, 0),
            sats === null ? 'unknown' : sats < 6 ? 'bad' : sats < 10 ? 'warn' : 'ok',
            () => t('full.full-big-b.status.gps.satellitesHint')
          ),
          cell(
            () => t('full.full-big-b.status.gps.horizAccuracy'),
            fmt(eph, 1, ' m'),
            eph === null ? 'unknown' : eph > 3 ? 'bad' : eph > 1.5 ? 'warn' : 'ok',
            () => t('full.full-big-b.status.gps.horizAccuracyHint')
          )
        ];

    // ---- 姿态 ----
    const roll = read(v, F_ROLL);
    const pitch = read(v, F_PITCH);
    const yaw = read(v, F_YAW);
    const yaws = read(v, F_YAWS);
    const yawDeg = yaw === null ? null : (((yaw * DEG) % 360) + 360) % 360;
    const attCells: Cell[] = [
      cell(
        () => t('full.full-big-b.status.attitude.roll'),
        fmt(roll === null ? null : roll * DEG, 1, '°'),
        roll === null ? 'unknown' : Math.abs(roll * DEG) > 50 ? 'bad' : Math.abs(roll * DEG) > 30 ? 'warn' : 'ok',
        () => t('full.full-big-b.status.attitude.rollHint')
      ),
      cell(
        () => t('full.full-big-b.status.attitude.pitch'),
        fmt(pitch === null ? null : pitch * DEG, 1, '°'),
        pitch === null ? 'unknown' : Math.abs(pitch * DEG) > 50 ? 'bad' : Math.abs(pitch * DEG) > 30 ? 'warn' : 'ok',
        () => t('full.full-big-b.status.attitude.pitchHint')
      ),
      cell(
        () => t('full.full-big-b.status.attitude.heading'),
        fmt(yawDeg, 0, '°'),
        'ok',
        () => t('full.full-big-b.status.attitude.headingHint')
      ),
      cell(
        () => t('full.full-big-b.status.attitude.yawRate'),
        fmt(yaws === null ? null : yaws * DEG, 1, ' °/s'),
        'ok',
        () => t('full.full-big-b.status.attitude.yawRateHint')
      )
    ];

    // ---- 高度 / 速度 ----
    const altRel = read(v, F_ALT_REL);
    const altMsl = read(v, F_ALT_MSL);
    const vz = read(v, F_VZ);
    const vx = read(v, F_VX);
    const vy = read(v, F_VY);
    const vxH = vx === null && vy === null ? null : Math.hypot(vx ?? 0, vy ?? 0);
    // VFR_HUD.climb 是飞控自己算的爬升率；没有就用 -vz（NED 的 z 向下为正）
    const climb = read(v, F_CLIMB) ?? (vz === null ? null : -vz);
    const gs = read(v, F_GROUNDSPEED);
    const airspd = read(v, F_AIRSPEED);
    const thr = read(v, F_THROTTLE);
    const flightCells: Cell[] = [
      cell(
        () => t('full.full-big-b.status.flight.relAlt'),
        fmt(altRel, 1, ' m'),
        'ok',
        () => t('full.full-big-b.status.flight.relAltHint')
      ),
      cell(
        () => t('full.full-big-b.status.flight.amsl'),
        fmt(altMsl, 1, ' m'),
        'ok',
        () => t('full.full-big-b.status.flight.amslHint')
      ),
      cell(
        () => t('full.full-big-b.status.flight.climb'),
        fmt(climb, 2, ' m/s'),
        climb === null ? 'unknown' : Math.abs(climb) > 8 ? 'warn' : 'ok',
        () => t('full.full-big-b.status.flight.climbHint')
      ),
      cell(
        () => t('full.full-big-b.status.flight.groundspeed'),
        fmt(gs, 1, ' m/s'),
        'ok',
        () => t('full.full-big-b.status.flight.groundspeedHint')
      ),
      cell(
        () => t('full.full-big-b.status.flight.horizSpeed'),
        fmt(vxH === null ? null : vxH, 2, ' m/s'),
        'ok',
        () => t('full.full-big-b.status.flight.horizSpeedHint')
      ),
      airspd === null
        ? cell(
            () => t('full.full-big-b.status.flight.airspeed'),
            () => t('full.full-big-b.status.common.noSensor'),
            'na',
            () => t('full.full-big-b.status.flight.airspeedNoneHint')
          )
        : cell(() => t('full.full-big-b.status.flight.airspeed'), fmt(airspd, 1, ' m/s'), 'ok', 'VFR_HUD.airspeed'),
      cell(
        () => t('full.full-big-b.status.flight.throttle'),
        fmt(thr, 0, '%'),
        'ok',
        () => t('full.full-big-b.status.flight.throttleHint')
      )
    ];

    // ---- EKF ----
    // flags 是 MAV_EKF_STATUS_FLAG / ESTIMATOR_STATUS_FLAGS，位定义两边逐位相同。
    // PX4 不发 EKF_STATUS_REPORT，发 ESTIMATOR_STATUS —— 后端已把两者都映射到字段 58。
    const ekfFlags = read(v, F_EKF_FLAGS);
    /**
     * 单个收敛位。缺省的严重度分两档：
     *   姿态没有 = 解发散架，不能飞（bad）；其它没有 = 少一路外部观测（warn）。
     * 全部按 bad 判会让「无 GPS 的室内台架」满屏红色，那种红没有信息量。
     */
    const ekfItem = (bit: number, name: Text, why: Text, missing: Level = 'warn'): Cell => {
      if (ekfFlags === null) return cell(name, '—', 'unknown', why);
      const ok = (ekfFlags & bit) !== 0;
      return cell(
        name,
        () => (ok ? t('full.full-big-b.status.common.normal') : t('full.full-big-b.status.common.unavailable')),
        ok ? 'ok' : missing,
        why
      );
    };
    const constPos = ekfFlags === null ? null : (ekfFlags & 128) !== 0;
    const vr = read(v, F_EKF_VR);
    const ph = read(v, F_EKF_PH);
    const vrt = read(v, F_EST_VERT_RATIO);
    const hacc = read(v, F_EST_HACC);
    const vacc = read(v, F_EST_VACC);
    /**
     * 检验比单元格。
     *
     * `active` = 这一路估计量当前可用。**不可用时必须显示「—」而不是数字**：
     * PX4 在没有水平位置源时会把 pos_horiz_ratio 发成 0，一个绿色的 `0.00` 会读成
     * 「完美匹配」，而真相是「根本没有这个测量」。数据在，但此刻无意义 —— 那也不能画成正常。
     */
    const ratioCell = (label: Text, n: number | null, active: boolean, why: Text): Cell =>
      !active
        ? cell(label, '—', 'na', () => t('full.full-big-b.status.ekf.ratioInactiveHint'))
        : cell(label, fmt(n, 2), n === null ? 'unknown' : n > 1 ? 'bad' : n > 0.8 ? 'warn' : 'ok', why);
    const accCell = (label: Text, n: number | null, why: Text): Cell =>
      cell(label, fmt(n, 2, ' m'), n === null ? 'unknown' : n > 5 ? 'bad' : n > 2 ? 'warn' : 'ok', why);
    const ekfCells: Cell[] = [
      ekfItem(
        1,
        () => t('full.full-big-b.status.ekf.attitude'),
        () => t('full.full-big-b.status.ekf.attitudeWhy'),
        'bad'
      ),
      ekfItem(
        2,
        () => t('full.full-big-b.status.ekf.horizVel'),
        () => t('full.full-big-b.status.ekf.horizVelWhy')
      ),
      ekfItem(
        4,
        () => t('full.full-big-b.status.ekf.vertVel'),
        () => t('full.full-big-b.status.ekf.vertVelWhy')
      ),
      ekfItem(
        16,
        () => t('full.full-big-b.status.ekf.absHorizPos'),
        () => t('full.full-big-b.status.ekf.absHorizPosWhy')
      ),
      ekfItem(
        32,
        () => t('full.full-big-b.status.ekf.absVertPos'),
        () => t('full.full-big-b.status.ekf.absVertPosWhy')
      ),
      cell(
        () => t('full.full-big-b.status.ekf.constPos'),
        () =>
          constPos === null
            ? '—'
            : constPos
              ? t('full.full-big-b.status.common.yes')
              : t('full.full-big-b.status.common.no'),
        constPos === null ? 'unknown' : constPos ? 'warn' : 'ok',
        () => t('full.full-big-b.status.ekf.constPosHint')
      ),
      ratioCell(
        () => t('full.full-big-b.status.ekf.velRatio'),
        vr,
        ekfFlags !== null && (ekfFlags & (2 | 4)) !== 0,
        () => t('full.full-big-b.status.ekf.innovationHint')
      ),
      ratioCell(
        () => t('full.full-big-b.status.ekf.horizPosRatio'),
        ph,
        ekfFlags !== null && (ekfFlags & (8 | 16)) !== 0,
        () => t('full.full-big-b.status.ekf.horizPosRatioHint')
      ),
      ratioCell(
        () => t('full.full-big-b.status.ekf.vertPosRatio'),
        vrt,
        ekfFlags !== null && (ekfFlags & (32 | 64)) !== 0,
        () => t('full.full-big-b.status.ekf.vertPosRatioHint')
      ),
      accCell(
        () => t('full.full-big-b.status.gps.horizAccuracy'),
        hacc,
        () => t('full.full-big-b.status.ekf.horizAccHint')
      ),
      accCell(
        () => t('full.full-big-b.status.ekf.vertAccuracy'),
        vacc,
        () => t('full.full-big-b.status.ekf.vertAccHint')
      )
    ];

    // ---- 振动 ----
    const vbx = zeroIsMissing(read(v, F_VIBE_X));
    const vby = zeroIsMissing(read(v, F_VIBE_Y));
    const vbz = zeroIsMissing(read(v, F_VIBE_Z));
    const vmax = Math.max(vbx ?? 0, vby ?? 0, vbz ?? 0);
    const vibeCells: Cell[] = [
      cell('X', fmt(vbx, 1), vbx === null ? 'unknown' : vbx > 30 ? 'bad' : vbx > 20 ? 'warn' : 'ok', ''),
      cell('Y', fmt(vby, 1), vby === null ? 'unknown' : vby > 30 ? 'bad' : vby > 20 ? 'warn' : 'ok', ''),
      cell('Z', fmt(vbz, 1), vbz === null ? 'unknown' : vbz > 30 ? 'bad' : vbz > 20 ? 'warn' : 'ok', ''),
      cell(
        () => t('full.full-big-b.status.vibration.peak'),
        fmt(vmax, 1, ' m/s²'),
        vmax > 30 ? 'bad' : vmax > 20 ? 'warn' : 'ok',
        () => t('full.full-big-b.status.vibration.peakHint')
      )
    ];

    // ---- 导航 ----
    const hd = read(v, F_HOME_DIST);
    const wd = read(v, F_WP_DIST);
    const wi = read(v, F_WP_INDEX);
    const ld = read(v, F_LOCAL_DIST);
    const lu = read(v, F_LOCAL_UP);
    const landed = read(v, F_LANDED);
    const LANDED_NAMES: Text[] = [
      () => t('full.full-big-b.status.nav.landed.unknown'),
      () => t('full.full-big-b.status.nav.landed.ground'),
      () => t('full.full-big-b.status.nav.landed.air'),
      () => t('full.full-big-b.status.nav.landed.takeoff'),
      () => t('full.full-big-b.status.nav.landed.landing')
    ];
    const navCells: Cell[] = [
      cell(
        () => t('full.full-big-b.status.nav.landedState'),
        () =>
          landed === null
            ? t('full.full-big-b.status.common.notReported')
            : tx(LANDED_NAMES[Math.round(landed)] ?? String(Math.round(landed))),
        // 不判 unknown：ArduPilot 根本不发 EXTENDED_SYS_STATE，那不是故障。
        landed === null ? 'na' : 'ok',
        () => t('full.full-big-b.status.nav.landedStateHint')
      ),
      cell(
        () => t('full.full-big-b.status.nav.distFromStart'),
        fmt(ld, 1, ' m'),
        'ok',
        () => t('full.full-big-b.status.nav.distFromStartHint')
      ),
      cell(
        () => t('full.full-big-b.status.nav.heightAboveOrigin'),
        fmt(lu, 1, ' m'),
        'ok',
        () => t('full.full-big-b.status.nav.heightAboveOriginHint')
      ),
      hd === null
        ? cell(
            () => t('full.full-big-b.status.nav.distHome'),
            () => t('full.full-big-b.status.nav.noHome'),
            'na',
            () => t('full.full-big-b.status.nav.distHomeNoneHint')
          )
        : cell(
            () => t('full.full-big-b.status.nav.distHome'),
            fmt(hd, 0, ' m'),
            'ok',
            () => t('full.full-big-b.status.nav.distHomeHint')
          ),
      wd === null
        ? cell(
            () => t('full.full-big-b.status.nav.distWaypoint'),
            '—',
            'na',
            () => t('full.full-big-b.status.nav.distWaypointNoneHint')
          )
        : cell(
            () => t('full.full-big-b.status.nav.distWaypoint'),
            fmt(wd, 0, ' m'),
            'ok',
            () => t('full.full-big-b.status.nav.distWaypointHint')
          ),
      cell(
        () => t('full.full-big-b.status.nav.wpIndex'),
        wi === null ? '—' : String(Math.round(wi)),
        'ok',
        () => t('full.full-big-b.status.nav.wpIndexHint')
      )
    ];

    // ---- 环境 ----
    const temp = read(v, F_TEMP);
    const rssi = read(v, F_RC_RSSI);
    const press = zeroIsMissing(read(v, F_PRESS));
    const pressAlt = read(v, F_PRESS_ALT);
    const envCells: Cell[] = [
      cell(
        () => t('full.full-big-b.status.env.temperature'),
        fmt(temp, 0, ' °C'),
        'ok',
        () => t('full.full-big-b.status.env.temperatureHint')
      ),
      cell(
        () => t('full.full-big-b.status.env.pressure'),
        fmt(press, 1, ' hPa'),
        'ok',
        () => t('full.full-big-b.status.env.pressureHint')
      ),
      cell(
        () => t('full.full-big-b.status.env.pressureAlt'),
        fmt(pressAlt, 1, ' m'),
        'ok',
        () => t('full.full-big-b.status.env.pressureAltHint')
      ),
      rssi === null
        ? cell(
            () => t('full.full-big-b.status.env.rcRssi'),
            () => t('full.full-big-b.status.common.notReported'),
            'na',
            () => t('full.full-big-b.status.env.rcRssiNoneHint')
          )
        : cell(
            () => t('full.full-big-b.status.env.rcRssi'),
            fmt(rssi, 0, '%'),
            rssi < 30 ? 'warn' : 'ok',
            'RC_CHANNELS.rssi'
          )
    ];

    // ---- 飞控内部 ----
    const load = read(v, F_LOAD);
    const health = read(v, F_SENS_HEALTH);
    const present = read(v, F_SENS_PRESENT);
    const drop = read(v, F_DROP);
    const errSum = (read(v, F_ERR1) ?? 0) + (read(v, F_ERR2) ?? 0) + (read(v, F_ERR3) ?? 0) + (read(v, F_ERR4) ?? 0);
    // 哪些传感器报了不健康：present 里有、health 里没有的那些位
    /**
     * 逐项健康判断，但**先自检飞控有没有按标准语义填这三个位掩码**。
     *
     * PX4 实测：present = 0x400B（陀螺/加速度/气压/XY位置），
     * health = 0x03200E00（位 9/10/11/21/22/25）—— 两者**完全不相交**。
     * 按「present 有、health 没有 = 异常」去判，PX4 上会一路报「陀螺/加速度/气压异常」，
     * 而飞机其实一切正常。ArduPilot 是按标准填的，所以这个判断对它有效。
     *
     * 现在的规则：
     *   present ∩ health == 0 且 present != 0  → 认为该固件不提供逐项健康，只显示「未提供」；
     *   否则按标准语义列出异常项。
     */
    const healthUsable = health !== null && present !== null && present !== 0 && (health & present) !== 0;
    const unhealthy = !healthUsable
      ? []
      : SENSOR_BITS.filter((s) => (present & s.bit) !== 0 && (health & s.bit) === 0).map((s) => s.name);
    const sysCells: Cell[] = [
      cell(
        () => t('full.full-big-b.status.sys.cpuLoad'),
        fmt(load, 0, '%'),
        load === null ? 'unknown' : load > 90 ? 'bad' : load > 75 ? 'warn' : 'ok',
        () => t('full.full-big-b.status.sys.cpuLoadHint')
      ),
      cell(
        () => t('full.full-big-b.status.sys.sensors'),
        () =>
          health === null
            ? '—'
            : !healthUsable
              ? t('full.full-big-b.status.sys.perItemHealthUnavailable')
              : unhealthy.length === 0
                ? t('full.full-big-b.status.common.allNormal')
                : t('full.full-big-b.status.sys.sensorAbnormal', {
                    names: unhealthy.map(tx).join(listSep())
                  }),
        health === null ? 'unknown' : !healthUsable ? 'unknown' : unhealthy.length === 0 ? 'ok' : 'bad',
        () =>
          healthUsable
            ? t('full.full-big-b.status.sys.sensorsHint')
            : t('full.full-big-b.status.sys.sensorsUnusableHint')
      ),
      cell(
        () => t('full.full-big-b.status.sys.dropRate'),
        fmt(drop, 2, '%'),
        drop === null ? 'unknown' : drop > 10 ? 'bad' : drop > 3 ? 'warn' : 'ok',
        () => t('full.full-big-b.status.sys.dropRateHint')
      ),
      cell(
        () => t('full.full-big-b.status.sys.errorCount'),
        health === null ? '—' : String(Math.round(errSum)),
        errSum > 0 ? 'warn' : 'ok',
        () => t('full.full-big-b.status.sys.errorCountHint')
      )
    ];

    blocks = [
      { title: () => t('full.full-big-b.status.block.link'), cells: linkCells },
      { title: () => t('full.full-big-b.status.block.vehicle'), cells: sysCells },
      { title: () => t('full.full-big-b.status.block.attitude'), cells: attCells },
      { title: () => t('full.full-big-b.status.block.altSpeed'), cells: flightCells },
      { title: 'EKF', cells: ekfCells },
      { title: () => t('full.full-big-b.status.block.battery'), cells: battCells },
      { title: 'GPS', cells: gpsCells },
      { title: () => t('full.full-big-b.status.block.vibration'), cells: vibeCells },
      { title: () => t('full.full-big-b.status.block.navigation'), cells: navCells },
      { title: () => t('full.full-big-b.status.block.environment'), cells: envCells }
    ];
  }

  /** 顶部的总体判断：任一 bad 就红，有 warn 就黄 */
  const overall = $derived.by(() => {
    let bad = 0;
    let warn = 0;
    let unknown = 0;
    let na = 0;
    const unkLabels: string[] = [];
    const badLabels: string[] = [];
    const warnLabels: string[] = [];
    for (const b of blocks) {
      for (const c of b.cells) {
        if (c.level === 'bad') {
          bad++;
          badLabels.push(tx(b.title) + '·' + tx(c.label));
        } else if (c.level === 'warn') {
          warn++;
          warnLabels.push(tx(b.title) + '·' + tx(c.label));
        } else if (c.level === 'unknown') {
          unknown++;
          unkLabels.push(tx(b.title) + '·' + tx(c.label));
        } else if (c.level === 'na') na++;
      }
    }
    const sep = listSep();
    if (bad > 0)
      return { text: t('full.full-big-b.status.overall.bad', { n: bad }), cls: 'bad', detail: badLabels.join(sep) };
    if (warn > 0)
      return { text: t('full.full-big-b.status.overall.warn', { n: warn }), cls: 'warn', detail: warnLabels.join(sep) };
    // 「本机没有这个东西」（无 GPS、没配电池监测）不算问题，但也不能当作正常糊过去。
    // 分成两个数：真·没数据（该有却没有）与已知的能力缺失。
    if (unknown > 0) {
      return {
        text: t('full.full-big-b.status.overall.unknown', { n: unknown }),
        cls: 'unknown',
        detail: unkLabels.join(sep)
      };
    }
    if (na > 0) return { text: t('full.full-big-b.status.overall.na', { n: na }), cls: 'ok', detail: '' };
    return { text: t('full.full-big-b.status.common.allNormal'), cls: 'ok', detail: '' };
  });

  let armed = $state(false);
  let mode = $state(-1);
  let sys = $state(-1);
  let seen = $state(false);
  /** 当前固件（HEARTBEAT.autopilot）。-1 = 还没收到心跳；模式名/颜色都要按它选表 */
  let ap = $state(AUTOPILOT_UNKNOWN);

  onMount(() => {
    const timer = window.setInterval(() => {
      commit();
      rebuild();
      const v = get();
      seen = hasSeen(F_CUSTOM_MODE);
      ap = readAutopilot();
      if (seen) {
        armed = v[F_ARMED]! > 0.5;
        mode = Math.round(v[F_CUSTOM_MODE]!);
        sys = Math.round(v[F_SYS_STATUS]!);
      }
    }, REFRESH_MS);
    return () => window.clearInterval(timer);
  });
</script>

<div class="ov">
  <div class="top">
    <span class="mode" style:color={modeColor(ap, mode)}>{seen ? modeName(ap, mode) : '—'}</span>
    <span class="pill" class:on={armed}>
      {armed ? t('full.full-big-b.status.armed') : t('full.full-big-b.status.disarmed')}
    </span>
    {#if seen}<span class="dim">{sysStatusName(sys)}</span>{/if}
    <span class="grow"></span>
    <span class="overall {overall.cls}" title={overall.detail}>{overall.text}</span>
  </div>

  <div class="grid">
    {#each blocks as b, bi (bi)}
      <div class="blk">
        <div class="bt">{tx(b.title)}</div>
        {#each b.cells as c, ci (ci)}
          <div class="cell" title={tx(c.hint)}>
            <span class="lbl">{tx(c.label)}</span>
            <span class="val {c.level}">{tx(c.value)}</span>
          </div>
        {/each}
      </div>
    {/each}
  </div>
</div>

<style>
  .ov {
    height: 100%;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .top {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .mode {
    font-size: 18px;
    font-weight: 600;
  }
  .pill {
    padding: 1px 8px;
    border-radius: 3px;
    background: #1d2a36;
    color: #8aa4bb;
    font-size: 11px;
  }
  .pill.on {
    background: #3a1d1d;
    color: #ff9b9b;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .grow {
    flex: 1;
  }
  .overall {
    font-size: 11px;
    padding: 1px 8px;
    border-radius: 3px;
  }
  .overall.ok {
    background: #12301f;
    color: #8ee9b0;
  }
  .overall.warn {
    background: #2a2113;
    color: #ffc861;
  }
  .overall.bad {
    background: #3a1d1d;
    color: #ff9b9b;
  }
  .overall.unknown {
    background: #1d2a36;
    color: #8aa4bb;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(11rem, 1fr));
    gap: 6px;
    /* 默认 stretch 会把只有一行内容的「电池」「GPS」拉成和 EKF 一样高 ——
       一块几十像素的空白边框看着像「有内容没加载出来」。改成各自按内容高度。 */
    align-items: start;
  }
  .blk {
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 6px 8px;
  }
  .bt {
    font-size: 11px;
    color: #5d7486;
    margin-bottom: 4px;
  }
  .cell {
    display: flex;
    justify-content: space-between;
    gap: 6px;
    line-height: 1.6;
  }
  .lbl {
    color: #8aa4bb;
  }
  .val {
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
  }
  .val.ok {
    color: #35d07f;
  }
  .val.warn {
    color: #ffb020;
  }
  .val.bad {
    color: #ff6b6b;
  }
  .val.unknown {
    color: #5d7486;
  }
  /* 「本机没有这个通道」比「暂时没数据」更弱：不提示问题，只是不适用。
     与 unknown 同色但斜体，避免看起来像「正在等数据」。 */
  .val.na {
    color: #46586a;
    font-style: italic;
  }
  /* ---- 窄屏（横屏手机）----
     414 px 宽的面板里，11rem 的列只能排一列，每块之间 6 px 空隙 + 1.6 行高
     一屏就只剩三行。压到 8.5rem 两列、行高 1.35，能多看一半。 */
  @media (max-width: 1100px), (max-height: 700px) {
    .grid {
      grid-template-columns: repeat(auto-fill, minmax(8.5rem, 1fr));
      gap: 4px;
    }
    .blk {
      padding: 4px 6px;
    }
    .bt {
      font-size: 11px;
      margin-bottom: 2px;
    }
    .cell {
      line-height: 1.35;
    }
  }
</style>
