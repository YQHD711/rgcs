<script lang="ts">
  /**
   * 起飞前检查（对应 MP 的 PreFlight Check / QGC 的 Pre-Flight Checklist）。
   *
   * **两类判断，缺一不可**：
   *
   *   1. 本地启发式：从遥测/参数读 GPS fix、电池、EKF、校准、遥控……
   *      优点是能给出"差多少"（GPS 5 颗，需要 6 颗），
   *      缺点是**我们猜的规则可能和固件不一致**。
   *
   *   2. 飞控自己说的话：STATUSTEXT 里的 `PreArm: xxx` / `Arm: xxx`。
   *      优点是**权威**——飞控拒绝解锁时说的就是这个原因；
   *      缺点是没有结构化数据，只能整条显示。
   *
   * 所以两张都显示，本地启发式用来提前发现，飞控消息用来核对真相。
   */
  import { onMount } from 'svelte';
  import { acquireParams, getParamValue, paramsState } from '../paramsFeed';
  import { get, hasSeen } from '../../state/telemetry';
  import { messages, onMessages } from '../messagesFeed';
  import { isPx4Now } from '../autopilotStore.svelte';
  import Note from '../Note.svelte';
  import { PX4_CAL, PX4_PREFLIGHT } from '../../lib/paramNames';
  import { t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';

  const REFRESH_MS = 400;

  /** 当前是不是 PX4：**检查项的参数名完全不同**，判据也就不同 */
  const px4 = $derived(isPx4Now());

  type Level = 'pass' | 'warn' | 'fail' | 'unknown';

  interface UiText {
    key: MessageKey;
    params?: Record<string, string | number>;
  }

  interface Check {
    key: string;
    title: UiText;
    level: Level;
    detail: UiText;
    /** 不通过时怎么修 */
    fix: UiText;
  }

  let checks = $state<Check[]>([]);
  /** 飞控最近说的 PreArm/Arm 相关消息（最新的在前，最多 5 条） */
  let fcMessages = $state<{ text: string; sev: number }[]>([]);
  let tick = $state(0);

  function p(name: string): number | null {
    return getParamValue(name) ?? null;
  }

  function text(x: UiText): string {
    return t(x.key, x.params);
  }

  function build(): void {
    const v = get();
    const out: Check[] = [];

    // 1) 链路
    const hb = hasSeen(40) ? v[40]! : -1;
    out.push({
      key: 'link',
      title: { key: 'full.full-rest-a.preflight.title.link' },
      level: hb < 0 ? 'unknown' : hb < 2 ? 'pass' : 'fail',
      detail:
        hb < 0
          ? { key: 'full.full-rest-a.preflight.link.detailNone' }
          : hb < 2
            ? { key: 'full.full-rest-a.preflight.link.detailAgo', params: { s: hb.toFixed(1) } }
            : { key: 'full.full-rest-a.preflight.link.detailStale', params: { s: hb.toFixed(0) } },
      fix: { key: 'full.full-rest-a.preflight.link.fix' }
    });

    // 2) GPS
    const fix = hasSeen(27) ? v[27]! : -1;
    const sats = hasSeen(28) ? v[28]! : -1;
    const eph = hasSeen(29) ? v[29]! : -1;
    const gpsOk = fix >= 3 && sats >= 6;
    out.push({
      key: 'gps',
      title: { key: 'full.full-rest-a.preflight.title.gps' },
      level: fix < 0 ? 'unknown' : gpsOk ? 'pass' : 'fail',
      detail:
        fix < 0
          ? { key: 'full.full-rest-a.preflight.gps.detailNone' }
          : eph >= 0
            ? {
                key: 'full.full-rest-a.preflight.gps.detailAcc',
                params: { fix: fix.toFixed(0), sats: sats.toFixed(0), eph: eph.toFixed(1) }
              }
            : { key: 'full.full-rest-a.preflight.gps.detail', params: { fix: fix.toFixed(0), sats: sats.toFixed(0) } },
      fix: { key: 'full.full-rest-a.preflight.gps.fix' }
    });

    // 3) 电池
    //
    // 两边的**门限参数完全不同**：
    //   ArduPilot：BATT_ARM_VOLT 是整包电压门限
    //   PX4      ：BAT1_V_EMPTY / BAT1_V_CHARGED 是**每节**电压，要乘 BAT1_N_CELLS 才是整包
    // 这不是「名字不一样」，而是量纲不一样 —— 直接把 V_EMPTY 当整包门限会得出
    // 「3.5V 就该报警」这种错误结论。
    const bat = hasSeen(21) ? v[21]! : -1;
    const batSource = px4 ? p(PX4_PREFLIGHT.batSource.name) : null;
    const armVolt = px4 ? null : p('BATT_ARM_VOLT');
    let min = 0;
    let minFrom = '';
    if (px4) {
      const cells = p(PX4_PREFLIGHT.nCells.name);
      const vEmpty = p(PX4_PREFLIGHT.vEmpty.name);
      if (cells !== null && cells > 0 && vEmpty !== null && vEmpty > 0) {
        min = cells * vEmpty;
        minFrom = t('full.full-rest-a.preflight.battery.minFormula', { cells: cells.toFixed(0), v: vEmpty.toFixed(2) });
      }
    } else if (armVolt !== null && armVolt > 0) {
      min = armVolt;
      minFrom = 'BATT_ARM_VOLT';
    }
    if (bat > 0) {
      out.push({
        key: 'batt',
        title: { key: 'full.full-rest-a.preflight.title.battery' },
        level: bat < min ? 'fail' : bat < min * 1.1 ? 'warn' : 'pass',
        detail:
          min > 0
            ? {
                key: 'full.full-rest-a.preflight.battery.detailWithMin',
                params: { v: bat.toFixed(2), min: min.toFixed(1), from: minFrom }
              }
            : { key: 'full.full-rest-a.preflight.battery.detail', params: { v: bat.toFixed(2) } },
        fix:
          min > 0
            ? {
                key: 'full.full-rest-a.preflight.battery.fixHigh',
                params: { param: px4 ? 'BAT1_V_EMPTY' : 'BATT_ARM_VOLT' }
              }
            : { key: 'full.full-rest-a.preflight.battery.fixMonitoring' }
      });
    } else {
      out.push({
        key: 'batt',
        title: { key: 'full.full-rest-a.preflight.title.battery' },
        level: 'warn',
        detail: px4
          ? {
              key: 'full.full-rest-a.preflight.battery.detailNoPx4',
              params: { source: batSource ?? t('full.full-rest-a.preflight.unreadable') }
            }
          : { key: 'full.full-rest-a.preflight.battery.detailNoData' },
        fix: { key: 'full.full-rest-a.preflight.battery.fixNoData' }
      });
    }

    // 4) 加速度计校准
    //
    // 判据两边不同：
    //   ArduPilot：INS_ACCOFFS_* 全零 = 从未校准
    //   PX4      ：CAL_ACC0_ID = 0 = 没有识别到 / 未校准（PX4 用传感器 ID 记「校没校过」）
    if (px4) {
      const id = p(PX4_CAL.accelId.name);
      const xoff = p(PX4_CAL.accelXoff.name);
      out.push({
        key: 'accel',
        title: { key: 'full.full-rest-a.preflight.title.accel' },
        level: id === null ? 'unknown' : id === 0 ? 'fail' : 'pass',
        detail:
          id === null
            ? { key: 'full.full-rest-a.preflight.cantRead', params: { param: PX4_CAL.accelId.name } }
            : id === 0
              ? { key: 'full.full-rest-a.preflight.accel.detailZero', params: { param: PX4_CAL.accelId.name } }
              : { key: 'full.full-rest-a.preflight.accel.detailId', params: { id, xoff: xoff ?? '—' } },
        fix: { key: 'full.full-rest-a.preflight.accel.fixPx4' }
      });
    } else {
      const ax = p('INS_ACCOFFS_X');
      const ay = p('INS_ACCOFFS_Y');
      const az = p('INS_ACCOFFS_Z');
      const accZero = ax === 0 && ay === 0 && az === 0;
      out.push({
        key: 'accel',
        title: { key: 'full.full-rest-a.preflight.title.accel' },
        level: ax === null ? 'unknown' : accZero ? 'fail' : 'pass',
        detail:
          ax === null
            ? { key: 'full.full-rest-a.preflight.accel.detailCannotRead' }
            : accZero
              ? { key: 'full.full-rest-a.preflight.accel.detailAllZero' }
              : { key: 'full.full-rest-a.preflight.accel.detailCalibrated' },
        fix: { key: 'full.full-rest-a.preflight.accel.fixAp' }
      });
    }

    // 5) 罗盘
    //   ArduPilot：COMPASS_DEV_ID；PX4：CAL_MAG0_ID（同样是 0 = 未识别）
    const cidParam = px4 ? PX4_CAL.magId.name : 'COMPASS_DEV_ID';
    const cid = p(cidParam);
    out.push({
      key: 'compass',
      title: { key: 'full.full-rest-a.preflight.title.compass' },
      level: cid === null ? 'unknown' : cid === 0 ? 'fail' : 'pass',
      detail:
        cid === null
          ? { key: 'full.full-rest-a.preflight.cantRead', params: { param: cidParam } }
          : cid === 0
            ? { key: 'full.full-rest-a.preflight.compass.detailNone' }
            : { key: 'full.full-rest-a.preflight.compass.detailDetected' },
      fix: { key: 'full.full-rest-a.preflight.compass.fix' }
    });

    // 6) EKF
    // 48 = ekf_pos_horiz，存的是**创新检验比**（0 = 测量与 EKF 解完全一致，
    // 1 = 滤波器能接受的最大不一致，超过即拒绝该测量），不是方差。
    // 0 是合法值，所以「有没有数据」只能靠 hasSeen 判，不能靠 > 0。
    const ekfSeen = hasSeen(48);
    const ekfPos = ekfSeen ? v[48]! : -1;
    //
    // PX4 通常不发 EKF_STATUS_REPORT，所以这个字段大概率为空（状态 unknown）。
    // 这时不编一个「EKF 正常」，而是退化到**参数层判断**：EKF2_EN 有没有开、
    // 解锁前要求的卫星数是多少（EKF2_REQ_NSATS），并在 detail 里把话说清楚。
    const ekfOn = px4 ? p(PX4_PREFLIGHT.ekfEnable.name) : null;
    const ekfSats = px4 ? p(PX4_PREFLIGHT.reqNsats.name) : null;
    out.push({
      key: 'ekf',
      title: { key: 'full.full-rest-a.preflight.title.ekf' },
      level: ekfSeen
        ? ekfPos < 0.8
          ? 'pass'
          : ekfPos < 1
            ? 'warn'
            : 'fail'
        : px4
          ? ekfOn === null
            ? 'unknown'
            : ekfOn === 0
              ? 'fail'
              : 'pass'
          : 'unknown',
      detail: ekfSeen
        ? { key: 'full.full-rest-a.preflight.ekf.detailRatio', params: { ratio: ekfPos.toFixed(2) } }
        : px4
          ? {
              key: 'full.full-rest-a.preflight.ekf.detailNoPx4',
              params: { on: ekfOn ?? t('full.full-rest-a.preflight.unreadable'), sats: ekfSats ?? '—' }
            }
          : { key: 'full.full-rest-a.preflight.ekf.detailNoData' },
      fix: { key: 'full.full-rest-a.preflight.ekf.fix' }
    });

    // 7) 振动
    const vx = hasSeen(49) ? Math.abs(v[49]!) : 0;
    const vy = hasSeen(50) ? Math.abs(v[50]!) : 0;
    const vz = hasSeen(51) ? Math.abs(v[51]!) : 0;
    const peak = Math.max(vx, vy, vz);
    out.push({
      key: 'vibe',
      title: { key: 'full.full-rest-a.preflight.title.vibe' },
      level: !hasSeen(49) ? 'unknown' : peak > 30 ? 'fail' : peak > 15 ? 'warn' : 'pass',
      detail: hasSeen(49)
        ? { key: 'full.full-rest-a.preflight.vibe.detailPeak', params: { peak: peak.toFixed(1) } }
        : { key: 'full.full-rest-a.preflight.vibe.detailNone' },
      fix: { key: 'full.full-rest-a.preflight.vibe.fix' }
    });

    // 8) 遥控
    const rssi = hasSeen(52) ? v[52]! : -1;
    // PX4 的映射参数是 RC_MAP_*（ArduPilot 是 RCMAP_*）。值为 0 表示没映射 ——
    // 这是「校准过但没映射」「根本没校准」的可见证据，所以顺手一起报。
    const rcMap = [PX4_PREFLIGHT.rcRoll, PX4_PREFLIGHT.rcPitch, PX4_PREFLIGHT.rcThrottle, PX4_PREFLIGHT.rcYaw];
    const rcUnmapped = px4 ? rcMap.filter((m) => p(m.name) === 0).map((m) => m.name) : [];
    const unmapped =
      rcUnmapped.length > 0 ? t('full.full-rest-a.preflight.rc.unmapped', { list: rcUnmapped.join(', ') }) : '';
    out.push({
      key: 'rc',
      title: { key: 'full.full-rest-a.preflight.title.rc' },
      level: rssi < 0 ? 'unknown' : rssi > 0 ? 'pass' : 'fail',
      detail:
        rssi < 0
          ? { key: 'full.full-rest-a.preflight.rc.detailNone', params: { unmapped } }
          : { key: 'full.full-rest-a.preflight.rc.detail', params: { rssi: rssi.toFixed(0), unmapped } },
      fix: { key: 'full.full-rest-a.preflight.rc.fix' }
    });

    // 9) 参数表完整性
    out.push({
      key: 'params',
      title: { key: 'full.full-rest-a.preflight.title.params' },
      level: paramsState.stage === 'done' ? 'pass' : paramsState.stage === 'idle' ? 'unknown' : 'warn',
      detail:
        paramsState.stage === 'done'
          ? { key: 'full.full-rest-a.preflight.params.detailDone', params: { n: paramsState.received } }
          : paramsState.stage === 'idle'
            ? { key: 'full.full-rest-a.preflight.params.detailIdle' }
            : {
                key: 'full.full-rest-a.preflight.params.detailLoading',
                params: { received: paramsState.received, total: paramsState.total || '?' }
              },
      fix: { key: 'full.full-rest-a.preflight.params.fix' }
    });

    checks = out;

    // 飞控自己说的 PreArm/Arm 消息
    const all = messages();
    const picked: { text: string; sev: number }[] = [];
    for (let i = all.length - 1; i >= 0 && picked.length < 5; i--) {
      const m = all[i]!;
      if (/^(PreArm|Arm)[:：]/.test(m.text) || m.text.includes('PreArm')) {
        picked.push({ text: m.text, sev: m.severity });
      }
    }
    fcMessages = picked;
  }

  onMount(() => {
    const release = acquireParams();
    const timer = window.setInterval(build, REFRESH_MS);
    const off = onMessages(() => {
      tick++;
      build();
    });
    build();
    return () => {
      window.clearInterval(timer);
      off();
      release();
    };
  });

  const counts = $derived.by(() => {
    const t = tick;
    void t;
    let pass = 0,
      warn = 0,
      fail = 0,
      unk = 0;
    for (const c of checks) {
      if (c.level === 'pass') pass++;
      else if (c.level === 'warn') warn++;
      else if (c.level === 'fail') fail++;
      else unk++;
    }
    return { pass, warn, fail, unk };
  });

  function icon(l: Level): string {
    return l === 'pass' ? '✓' : l === 'fail' ? '✗' : l === 'warn' ? '!' : '?';
  }
</script>

<div class="pf">
  <div class="hdr">
    <b>{t('full.full-rest-a.preflight.hdr.title')}</b>
    {#if counts.fail > 0}
      <span class="bad">{t('full.full-rest-a.preflight.hdr.failCount', { n: counts.fail })}</span>
    {:else if counts.unk === checks.length}
      <span class="dim">{t('full.full-rest-a.preflight.hdr.waiting')}</span>
    {:else}
      <span class="ok">{t('full.full-rest-a.preflight.hdr.ok')}</span>
    {/if}
    <span class="grow"></span>
    <span class="dim">
      {t('full.full-rest-a.preflight.hdr.counts', {
        pass: counts.pass,
        warn: counts.warn,
        fail: counts.fail
      })}
    </span>
  </div>

  {#if px4}
    <!--
        这些检查项在这一侧照做，只是**参数名与判据不同**。
        说明写出来是为了让人知道每行读的是哪个参数，而不是对比两套固件。
      -->
    <Note title={t('full.full-rest-a.preflight.note.title')} tone="info">
      {t('full.full-rest-a.preflight.note.body1')}<code>BAT1_V_EMPTY</code> × <code>BAT1_N_CELLS</code>{t(
        'full.full-rest-a.preflight.note.body2'
      )}<code>CAL_ACC0_ID</code>
      / <code>CAL_MAG0_ID</code>{t('full.full-rest-a.preflight.note.body3')}<code>EKF2_EN</code>{t(
        'full.full-rest-a.preflight.note.body4'
      )}<code>EKF2_REQ_NSATS</code>{t('full.full-rest-a.preflight.note.body5')}<code>RC_MAP_*</code>{t(
        'full.full-rest-a.preflight.note.body6'
      )}
      <strong>{t('full.full-rest-a.preflight.note.strong')}</strong>{t('full.full-rest-a.preflight.note.strongTail')}
    </Note>
  {/if}

  {#if fcMessages.length > 0}
    <div class="fcbox">
      <div class="fctitle">{t('full.full-rest-a.preflight.fc.title')}</div>
      {#each fcMessages as m, i (i)}
        <div class="fcmsg" class:crit={m.sev <= 3}>• {m.text}</div>
      {/each}
      <div class="fchint">{t('full.full-rest-a.preflight.fc.hint')}</div>
    </div>
  {/if}

  {#each checks as c (c.key)}
    <div class="item" class:ok={c.level === 'pass'} class:bad={c.level === 'fail'} class:warn={c.level === 'warn'}>
      <div class="ih">
        <span class="ic">{icon(c.level)}</span>
        <span class="tt">{text(c.title)}</span>
        <span class="dt">{text(c.detail)}</span>
      </div>
      {#if c.level === 'fail' || c.level === 'warn'}
        <div class="fix">→ {text(c.fix)}</div>
      {/if}
    </div>
  {/each}
</div>

<style>
  .pf {
    height: 100%;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .hdr {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .ok {
    color: #35d07f;
    font-size: 11px;
  }
  .bad {
    color: #ff6b6b;
    font-size: 11px;
    font-weight: 600;
  }
  .grow {
    flex: 1;
  }
  .fcbox {
    background: #1a1410;
    border: 1px solid #3a2a12;
    border-radius: 4px;
    padding: 6px 8px;
  }
  .fctitle {
    font-size: 11px;
    color: #d9a441;
    margin-bottom: 3px;
  }
  .fcmsg {
    font-size: 11px;
    color: #c9d7e2;
    line-height: 1.6;
    font-family: ui-monospace, monospace;
  }
  .fcmsg.crit {
    color: #ff8c8c;
  }
  .fchint {
    font-size: 11px;
    color: #5d7486;
    margin-top: 3px;
  }
  .item {
    background: #0b131a;
    border: 1px solid #16222d;
    border-left: 3px solid #2a3a48;
    border-radius: 3px;
    padding: 4px 8px;
  }
  .item.ok {
    border-left-color: #35d07f;
  }
  .item.bad {
    border-left-color: #ff6b6b;
  }
  .item.warn {
    border-left-color: #d9a441;
  }
  .ih {
    display: flex;
    align-items: baseline;
    gap: 6px;
    flex-wrap: wrap;
  }
  .ic {
    width: 1em;
    text-align: center;
    font-weight: bold;
  }
  .item.ok .ic {
    color: #35d07f;
  }
  .item.bad .ic {
    color: #ff6b6b;
  }
  .item.warn .ic {
    color: #d9a441;
  }
  .tt {
    color: #c9d7e2;
    min-width: 5rem;
  }
  .dt {
    font-size: 11px;
    color: #8aa4bb;
    font-family: ui-monospace, monospace;
  }
  .fix {
    font-size: 11px;
    color: #d9a441;
    margin-top: 2px;
    line-height: 1.5;
  }
</style>
