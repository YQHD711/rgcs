<script lang="ts">
  /**
   * 罗盘（磁力计）校准引导。
   *
   * **两套固件的流程根本不是一回事**，这个面板把差别摆在界面上而不是抹平：
   *
   * ## PX4 —— 六面引导（和加速度计同一套状态机）
   *
   *   发 `241 param2=1`，飞控回 `[cal] calibration started: 2 mag`，
   *   然后**逐个面**要你转：
   *
   *     [cal] down orientation detected                    这一面开始
   *     [cal] down side done, rotate to a different side   这一面好了
   *     [cal] back side already completed                  这面之前采过了
   *     [cal] progress <42>                                整体进度
   *     [cal] calibration done: mag                        结束（之后必须重启）
   *
   *   要摆哪几面由参数 `SENS_MAG_SIDES`（旧名 `CAL_MAG_SIDES`）的位掩码决定，
   *   默认六面全要。**照它显示**：画出飞控不等的面会让人去摆一个永远等不到 done 的姿势。
   *   每一面的动作是「在这个朝向下绕竖直轴转一圈」，不是加速度计那种「摆好别动」。
   *
   * ## ArduPilot —— 连续转圈 + 两条专用消息
   *
   *   发 `42424 DO_START_MAG_CAL`（**不是 241**）：param1=罗盘掩码，param3=1 保存。
   *   进度是 `MAG_CAL_PROGRESS`，结果是 `MAG_CAL_REPORT`（每个罗盘一条）。
   *   没有「面」的概念，所以这个面板在 APM 下不画六面格。
   *
   *   开始前 QGC 先发一条 `42426 DO_CANCEL_MAG_CAL` 清掉上一轮残留的
   *   MAG_CAL_REPORT —— 否则上一次失败的校准会持续播报，新校准一启动就被
   *   那条旧报告「瞬间判定为完成」。这里照做：先取消，等它收尾再发 START。
   *
   *   判成功看 `cal_status == 4`，**不是看进度到 100**：转得够但质量差的罗盘，
   *   飞控报的是 FAILED / BAD_ORIENTATION。
   */
  import { onMount } from 'svelte';
  import { commandState, isBusy } from '../commandFeed';
  import { calibrationBlock, calibrationCommand } from '../calibrationGuard';
  import { messages, onMessages } from '../messagesFeed';
  import { acquireParams, getParamValue } from '../paramsFeed';
  import { commit, get, hasSeen } from '../../state/telemetry';
  import { isPx4, readAutopilot } from '../../lib/vehicleMode';
  import { calibLink, resetCalibLink } from '../calibFeed';
  import {
    CAL_CMD,
    cancelParams,
    DO_CANCEL_MAG_CAL,
    DO_START_MAG_CAL,
    MAG_CAL_SUCCESS,
    magSidesFromMask,
    magCalStatusLabel,
    magSideHint,
    parseCalText,
    preflightParams,
    sideLabel,
    startMagCalParams,
    wrap180,
    type CalSide
  } from '../../lib/calibProtocol';
  import RebootButton from './RebootButton.svelte';
  import { currentLocale, t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey, MessageParams } from '../../lib/i18n/translate';

  const REFRESH_MS = 300;
  /** 轨迹最多保留的点数（60 ms 一点 ≈ 100 秒） */
  const TRAIL_CAP = 1600;
  const SAMPLE_MS = 60;
  /** 「这个方向覆盖过了」的倾角门限（度） */
  const TILT_DEG = 35;
  /** 只校第一个罗盘（多罗盘时改这里，或从参数里读 COMPASS_DEV_ID2/3） */
  const MAG_MASK = 1;
  /** 遥测字段：yaw(3) / yawspeed(6)，见 crates/telemetry/src/fields.rs */
  const F_YAW = 3;
  const F_YAWSPEED = 6;
  const RAD2DEG = 180 / Math.PI;
  /** 一面要转多少度才算采够（飞控自己的判据在内部，这里是给用户看的参考） */
  const TURN_FULL = 360;
  /** 低于这个角速度就认为没在转（度/秒）。手转一圈大约 30–120 °/s */
  const TURN_DEADBAND = 8;

  interface Sample {
    roll: number;
    pitch: number;
    t: number;
  }

  type SideState = 'idle' | 'in-progress' | 'completed';

  function emptySides(): Record<CalSide, SideState> {
    return { level: 'idle', nose: 'idle', left: 'idle', tail: 'idle', right: 'idle', flipped: 'idle' };
  }

  let { running = $bindable(false) }: { running?: boolean } = $props();
  const request = calibrationCommand();
  /** 存 key/参数（或原样错误）而不是译文：切换语言时模板可即时更新。 */
  type UiMsg = { key: MessageKey; params?: MessageParams } | { raw: string };
  interface CompassReport {
    compass: number;
    status: number;
    fitness: number;
  }
  function msgText(m: UiMsg | null): string {
    if (m === null) return '';
    return 'raw' in m ? m.raw : t(m.key, m.params);
  }
  /** 校准守卫的阻塞原因随 locale 重新渲染；这里只存是否阻塞。 */
  let blocked = $state(false);
  const blockText = $derived(blocked ? calibrationBlock(currentLocale()) : '');
  let cancelling = false;
  let firmware = 0;

  let lastFcText = $state('');
  let stage = $state<'idle' | 'rotating' | 'done' | 'failed'>('idle');
  /** 整体进度（PX4 的 [cal] progress 或 APM 各罗盘进度的平均） */
  let progress = $state<number | null>(null);
  let busy = $state(false);
  let note = $state<UiMsg | null>(null);
  let px4 = $state(false);
  /** 完成后必须重启——PX4 与 APM 都是这样，只是原因不同 */
  let rebootNeeded = $state(false);
  /**
   * 转动提示用的三个量。
   *
   * yaw 来自 ATTITUDE，是 **EKF 的输出**：罗盘还没校好时它会漂、会跳。
   * 所以这里的「已转 N°」只是给用户「我到底转没转」的即时反馈，
   * 不参与任何判定 —— 够不够由飞控说。界面上也这么写。
   */
  /** 度/秒，正 = 顺时针（NED 的 yaw 正向） */
  let yawRateDps = $state(0);
  /** 本面累计转过多少度（取绝对值累加，顺逆都算） */
  let turnDeg = $state(0);
  let lastYawRad: number | null = null;
  /**
   * 重复摆放已采集过的面时的提示（PX4 发 side already completed）。
   *
   * 为什么必须提示：飞控不会采纳这一面，用户却会以为自己在做校准，
   * 于是一直转、一直等 —— 直到放弃。这是最容易让人怀疑「功能坏了」的场景。
   */
  let dupSide = $state<CalSide | null>(null);

  /** PX4：本次飞控要摆的面（来自 SENS_MAG_SIDES 位掩码），以及每面的状态 */
  let sides = $state<CalSide[]>(['level', 'nose', 'left', 'tail', 'right', 'flipped']);
  let sideState = $state<Record<CalSide, SideState>>(emptySides());
  let curSide = $state<CalSide | null>(null);

  /** APM：每个罗盘的进度与结果 */
  let perCompass = $state<UiMsg[]>([]);
  let reports = $state<CompassReport[]>([]);
  /** APM：先发 42426 取消，等它收尾再发 42424 */
  let pendingStart = $state(false);

  let sampleCount = $state(0);
  let covered = $state(0);
  let octantOn = $state<boolean[]>([false, false, false, false, false, false, false, false]);
  let canvas: HTMLCanvasElement | undefined = $state();
  let raf = 0;

  /** 轨迹与卦限计数是非响应式裸数据（每 60 ms push 一次不该触发重渲染） */
  const trail: Sample[] = [];
  const octants = new Uint32Array(8);
  let lastSampleAt = 0;
  let totalSamples = 0;
  let seenVersion = 0;

  function octantIndex(roll: number, pitch: number): number {
    const tilt = Math.max(Math.abs(roll), Math.abs(pitch));
    let i = 0;
    if (roll < 0) i |= 1;
    if (pitch < 0) i |= 2;
    if (tilt > (TILT_DEG * Math.PI) / 180) i |= 4;
    return i;
  }

  function maybeSample(): void {
    if (!running || pendingStart) return;
    const now = performance.now();
    if (now - lastSampleAt < SAMPLE_MS) return;
    lastSampleAt = now;
    if (!hasSeen(1) || !hasSeen(2)) return;
    const v = get();
    const roll = v[1]!;
    const pitch = v[2]!;
    if (!Number.isFinite(roll) || !Number.isFinite(pitch)) return;
    trail.push({ roll, pitch, t: now });
    if (trail.length > TRAIL_CAP) trail.splice(0, trail.length - TRAIL_CAP);
    totalSamples++;
    octants[octantIndex(roll, pitch)]++;
    updateTurn(v);
  }

  /**
   * 转动反馈：角速度 + 本面累计转角。
   *
   * 累计用的是 yaw 的**逐帧差**而不是「当前 yaw 减起始 yaw」：
   * 罗盘没校好时 yaw 会整圈跳变（±180 回绕），直接相减会算出 −170° 这种
   * 假的大角度；逐帧差的绝对值累加对回绕不敏感，也更符合用户「转了多少圈」的直觉。
   */
  function updateTurn(v: Float32Array): void {
    if (!hasSeen(F_YAW)) return;
    const yawRad = v[F_YAW]!;
    if (!Number.isFinite(yawRad)) return;
    yawRateDps = hasSeen(F_YAWSPEED) ? (v[F_YAWSPEED] ?? 0) * RAD2DEG : 0;
    if (lastYawRad !== null) {
      turnDeg += Math.abs(wrap180((yawRad - lastYawRad) * RAD2DEG));
    }
    lastYawRad = yawRad;
  }

  /** 转向文案：正值是顺时针（从上方看），这是 NED 的 yaw 正向 */
  const turnDirection = $derived(
    yawRateDps > TURN_DEADBAND
      ? t('full.full-big-c.compass.turn.clockwise')
      : yawRateDps < -TURN_DEADBAND
        ? t('full.full-big-c.compass.turn.counterclockwise')
        : t('full.full-big-c.compass.turn.still')
  );

  /** PX4 的六面位掩码：SENS_MAG_SIDES 是新名字，CAL_MAG_SIDES 是旧名字 */
  function readMagSides(): CalSide[] {
    const v = getParamValue('SENS_MAG_SIDES') ?? getParamValue('CAL_MAG_SIDES');
    if (v === null) return magSidesFromMask(0);
    return magSidesFromMask(Math.round(v));
  }

  /**
   * PX4 的 [cal] 日志。
   *
   * **只认 mag**：同一个飞控可能同时在别处做加速度计校准，
   * 把 accel 的 side-done 当成罗盘的面完成会让六个格子凭空亮起来。
   */
  function handleCalEvent(text: string): void {
    const ev = parseCalText(text);
    switch (ev.kind) {
      case 'started':
        if (ev.calType !== 'mag') return;
        lastFcText = text;
        stage = 'rotating';
        progress = 0;
        sides = readMagSides();
        sideState = emptySides();
        curSide = null;
        rebootNeeded = false;
        return;
      case 'side-begin':
        if (stage !== 'rotating') return;
        lastFcText = text;
        // 换到新的一面：转角与「这面已经采过」的提示都归零
        if (curSide !== ev.side) {
          turnDeg = 0;
          lastYawRad = null;
          dupSide = null;
        }
        curSide = ev.side;
        sideState = { ...sideState, [ev.side]: 'in-progress' };
        return;
      case 'side-done':
        if (stage !== 'rotating') return;
        lastFcText = text;
        sideState = { ...sideState, [ev.side]: 'completed' };
        if (curSide === ev.side) curSide = null;
        return;
      case 'side-dup':
        if (stage !== 'rotating') return;
        lastFcText = text;
        sideState = { ...sideState, [ev.side]: 'completed' };
        // 飞控不会采纳这一面：明确告诉用户他摆重了，而不是让他继续转
        dupSide = ev.side;
        if (curSide === ev.side) {
          curSide = null;
          turnDeg = 0;
          lastYawRad = null;
        }
        return;
      case 'progress':
        if (stage !== 'rotating') return;
        progress = ev.percent;
        return;
      case 'done':
        if (ev.calType !== 'mag') return;
        lastFcText = text;
        stage = 'done';
        running = false;
        curSide = null;
        dupSide = null;
        progress = 100;
        rebootNeeded = true;
        return;
      case 'cancelled':
        lastFcText = text;
        stage = 'idle';
        running = false;
        curSide = null;
        return;
      case 'failed':
        lastFcText = text;
        stage = 'failed';
        running = false;
        curSide = null;
        return;
      default:
        return;
    }
  }

  /**
   * ArduPilot：读 MAG_CAL_PROGRESS / MAG_CAL_REPORT。
   *
   * 判成功看每个罗盘自己的 cal_status，并且**要求本次掩码里的罗盘都有报告**——
   * 只收到一半就判成功会漏掉没转到的那个罗盘。
   */
  function syncMag(): void {
    const pct = calibLink.magProgress;
    const lines: UiMsg[] = [];
    let sum = 0;
    let cnt = 0;
    const rs = calibLink.magReport;
    const repEntries: CompassReport[] = [];
    let allReported = true;
    let allOk = true;
    for (let i = 0; i < 3; i++) {
      const inMask = (MAG_MASK & (1 << i)) !== 0;
      if (!inMask) continue;
      const p = pct[i] ?? -1;
      const r = rs[i];
      const compass = i + 1;
      if (r !== null && r !== undefined) {
        const ok = Math.round(r.cal_status) === MAG_CAL_SUCCESS;
        if (!ok) allOk = false;
        repEntries.push({ compass, status: Math.round(r.cal_status), fitness: r.fitness });
        sum += 100;
        cnt++;
        lines.push({ key: 'full.full-big-c.compass.percomp.done', params: { compass } });
      } else {
        allReported = false;
        if (p >= 0) {
          sum += p;
          cnt++;
          lines.push({ key: 'full.full-big-c.compass.percomp.progress', params: { compass, pct: p } });
        } else {
          lines.push({ key: 'full.full-big-c.compass.percomp.waiting', params: { compass } });
        }
      }
    }
    perCompass = lines;
    reports = repEntries;
    if (cnt > 0) progress = Math.round(sum / cnt);
    if (allReported && running) {
      stage = allOk ? 'done' : 'failed';
      running = false;
      rebootNeeded = true;
    }
  }

  /** ArduPilot 的 STATUSTEXT 兜底（旧版本没有 MAG_CAL_* 的两条消息时只能靠它） */
  function handleApmText(text: string): void {
    const t = text.toLowerCase();
    lastFcText = text;
    if (t.includes('calibration successful') || t.includes('calibration done')) {
      if (stage === 'rotating') {
        stage = 'done';
        running = false;
        progress = 100;
        rebootNeeded = true;
      }
    } else if (t.includes('compass calibration failed') || t.includes('calibration failed')) {
      if (stage === 'rotating') {
        stage = 'failed';
        running = false;
      }
    }
  }

  function tick(): void {
    px4 = isPx4(readAutopilot());
    blocked = calibrationBlock(currentLocale()) !== '';
    busy = isBusy();
    const ack = request.poll();
    if (running && (!commandState.available || (firmware && firmware !== readAutopilot()))) {
      running = cancelling = false;
      stage = 'idle';
      note = { key: 'full.full-big-c.compass.note.connectionChanged' };
      pendingStart = false;
      return;
    }
    if (ack && cancelling) {
      cancelling = false;
      if (ack.error || ack.result !== 0)
        note = {
          key: 'full.full-big-c.compass.note.cancelUnconfirmed',
          params: { reason: ack.error || ack.result }
        };
      else {
        running = false;
        stage = 'idle';
        progress = 0;
        note = { key: 'full.full-big-c.compass.note.cancelAccepted' };
        curSide = null;
      }
    } else if (ack && pendingStart) {
      pendingStart = false;
      if (ack.error || ack.result !== 0 || blocked || !running || px4 || document.hidden) {
        stage = 'failed';
        running = false;
        note = {
          key: 'full.full-big-c.compass.note.startFailed',
          params: {
            reason:
              ack.error ||
              (blocked ? calibrationBlock(currentLocale()) : '') ||
              t('full.full-big-c.compass.note.startFailedFallback')
          }
        };
      } else {
        resetCalibLink();
        if (!request.send(DO_START_MAG_CAL, startMagCalParams(MAG_MASK), t('full.full-big-c.compass.cmdLabel.start'))) {
          running = false;
          stage = 'failed';
          note = { key: 'full.full-big-c.compass.note.startSendFailed' };
        } else {
          busy = true;
          note = { key: 'full.full-big-c.compass.note.waitingSample' };
        }
      }
    } else if (ack && running) {
      if (ack.error && /timeout|超时/i.test(ack.error)) note = { key: 'full.full-big-c.compass.note.ackTimeout' };
      else if (ack.error || ack.result !== 0) {
        note = ack.error ? { raw: ack.error } : { key: 'full.full-big-c.compass.note.notAccepted' };
        running = false;
        stage = 'failed';
      } else note = { key: 'full.full-big-c.compass.note.accepted' };
    }

    if (calibLink.version !== seenVersion) {
      seenVersion = calibLink.version;
      if (!px4 && !pendingStart && running) syncMag();
    }

    sampleCount = totalSamples;
    let n = 0;
    const on: boolean[] = [];
    for (let i = 0; i < 8; i++) {
      const hit = octants[i] > 0;
      on.push(hit);
      if (hit) n++;
    }
    covered = n;
    octantOn = on;
  }

  /** 开始校准：PX4 一条 241 param2=1；APM 先 42426 清残留再 42424 */
  function start(): void {
    if (running || isBusy() || calibrationBlock(currentLocale()) !== '' || px4 !== isPx4(readAutopilot())) return;
    firmware = readAutopilot();
    if (!window.confirm(t('full.full-big-c.compass.confirm.start'))) return;
    if (isBusy() || calibrationBlock(currentLocale()) !== '' || firmware !== readAutopilot()) return;
    cancelling = false;
    resetCalibLink();
    seenVersion = 0;
    trail.length = 0;
    octants.fill(0);
    lastSampleAt = 0;
    totalSamples = 0;

    progress = 0;
    perCompass = [];
    reports = [];
    sideState = emptySides();
    curSide = null;
    rebootNeeded = false;
    dupSide = null;
    turnDeg = 0;
    lastYawRad = null;
    yawRateDps = 0;
    note = null;
    lastFcText = '';
    stage = 'rotating';
    running = true;
    pendingStart = !px4;
    if (px4) sides = readMagSides();
    const sent = px4
      ? request.send(CAL_CMD, preflightParams('mag'), t('full.full-big-c.compass.cmdLabel.magCal'))
      : request.send(DO_CANCEL_MAG_CAL, {}, t('full.full-big-c.compass.cmdLabel.clearPrev'));
    if (!sent) {
      pendingStart = running = false;
      stage = 'failed';
      note = { key: 'full.full-big-c.compass.note.sendFailed' };
    } else busy = true;
  }

  function cancel(): void {
    if (!running || isBusy() || firmware !== readAutopilot()) return;
    pendingStart = false;
    cancelling = request.send(
      px4 ? CAL_CMD : DO_CANCEL_MAG_CAL,
      px4 ? cancelParams() : {},
      t('full.full-big-c.compass.cmdLabel.cancel')
    );
    if (!cancelling) note = { key: 'full.full-big-c.compass.note.cancelSendFailed' };
    else busy = true;
  }

  const RELEVANT =
    /\[cal\]|compass calibrat|mag calibrat|start compass|calibration failed|calibration successful|calibration done/i;

  onMount(() => {
    const release = acquireParams();
    const timer = window.setInterval(tick, REFRESH_MS);
    const off = onMessages(() => {
      if (!running || pendingStart) return;
      const all = messages();
      const m = all[all.length - 1];
      if (!m || !RELEVANT.test(m.text)) return;
      if (isPx4(readAutopilot())) handleCalEvent(m.text);
      else handleApmText(m.text);
    });
    tick();

    const draw = (): void => {
      raf = requestAnimationFrame(draw);
      const c = canvas;
      if (c === undefined) return;
      const ctx = c.getContext('2d');
      if (ctx === null) return;
      const dpr = Math.min(2, window.devicePixelRatio || 1);
      const rect = c.getBoundingClientRect();
      const w = Math.max(1, Math.round(rect.width));
      const h = Math.max(1, Math.round(rect.height));
      if (c.width !== Math.round(w * dpr) || c.height !== Math.round(h * dpr)) {
        c.width = Math.round(w * dpr);
        c.height = Math.round(h * dpr);
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      commit();
      maybeSample();
      drawHemisphere(ctx, w, h);
    };
    raf = requestAnimationFrame(draw);

    return () => {
      window.clearInterval(timer);
      off();
      cancelAnimationFrame(raf);
      release();
    };
  });

  /** 姿态投影到圆盘：圆心 = 水平，圆周 = 倾 90 度 */
  function project(roll: number, pitch: number): [number, number] {
    return [Math.cos(pitch) * Math.sin(roll), Math.sin(pitch)];
  }

  function drawHemisphere(ctx: CanvasRenderingContext2D, w: number, h: number): void {
    ctx.clearRect(0, 0, w, h);
    const cx = w / 2;
    const cy = h / 2;
    const R = Math.max(1, Math.min(w - 70, h - 34) / 2);
    const glow = ctx.createRadialGradient(cx, cy, 0, cx, cy, R);
    glow.addColorStop(0, '#173b50');
    glow.addColorStop(1, '#0b1a27');
    ctx.fillStyle = glow;
    ctx.beginPath();
    ctx.arc(cx, cy, R, 0, Math.PI * 2);
    ctx.fill();
    for (let i = 0; i < 72; i++) {
      const a = (i * Math.PI) / 36;
      const r = R - (i % 9 === 0 ? 9 : 4);
      ctx.strokeStyle = i % 9 === 0 ? '#92bad7' : '#41637b';
      ctx.beginPath();
      ctx.moveTo(cx + Math.cos(a) * r, cy + Math.sin(a) * r);
      ctx.lineTo(cx + Math.cos(a) * R, cy + Math.sin(a) * R);
      ctx.stroke();
    }

    ctx.strokeStyle = '#335469';
    ctx.lineWidth = 1;
    for (const k of [0.333, 0.667, 1]) {
      ctx.beginPath();
      ctx.arc(cx, cy, R * k, 0, Math.PI * 2);
      ctx.stroke();
    }
    ctx.beginPath();
    ctx.moveTo(cx - R, cy);
    ctx.lineTo(cx + R, cy);
    ctx.moveTo(cx, cy - R);
    ctx.lineTo(cx, cy + R);
    ctx.stroke();

    ctx.fillStyle = '#adcce1';
    ctx.font = '11px system-ui';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillText(t('full.full-big-c.compass.canvas.right'), cx + R + 17, cy);
    ctx.fillText(t('full.full-big-c.compass.canvas.left'), cx - R - 17, cy);
    ctx.fillText(t('full.full-big-c.compass.canvas.noseUp'), cx, cy - R - 8);
    ctx.fillText(t('full.full-big-c.compass.canvas.noseDown'), cx, cy + R + 8);

    const ratio = covered / 8;
    const hue = 205 - 65 * ratio;
    const n = trail.length;

    if (n >= 2) {
      ctx.lineWidth = 1.6;
      for (let i = 1; i < n; i++) {
        const a = trail[i - 1]!;
        const b = trail[i]!;
        const [ax, ay] = project(a.roll, a.pitch);
        const [bx, by] = project(b.roll, b.pitch);
        ctx.strokeStyle = 'hsl(' + hue + ' 85% 58%)';
        ctx.globalAlpha = 0.12 + 0.8 * (i / n);
        ctx.beginPath();
        ctx.moveTo(cx + ax * R, cy - ay * R);
        ctx.lineTo(cx + bx * R, cy - by * R);
        ctx.stroke();
      }
      ctx.globalAlpha = 1;
    }

    if (hasSeen(1) && hasSeen(2)) {
      const v = get();
      const [px, py] = project(v[1]!, v[2]!);
      const sx = cx + px * R;
      const sy = cy - py * R;
      ctx.fillStyle = 'hsl(' + hue + ' 90% 62%)';
      ctx.beginPath();
      ctx.arc(sx, sy, 4, 0, Math.PI * 2);
      ctx.fill();
      ctx.strokeStyle = '#04121a';
      ctx.lineWidth = 1.5;
      ctx.stroke();
    } else {
      ctx.fillStyle = '#5d7486';
      ctx.font = '11px ui-monospace, monospace';
      ctx.fillText(t('full.full-big-c.compass.canvas.waiting'), cx, cy + R * 0.72);
    }
  }

  function reportStatus(status: number): string {
    return magCalStatusLabel(status, currentLocale()) || t('full.full-big-c.compass.report.unknownStatus', { status });
  }

  const QUADRANTS: MessageKey[] = [
    'full.full-big-c.compass.quadrant.rightNoseUp',
    'full.full-big-c.compass.quadrant.leftNoseUp',
    'full.full-big-c.compass.quadrant.rightNoseDown',
    'full.full-big-c.compass.quadrant.leftNoseDown'
  ];
</script>

<div class="cal">
  <div class="actions">
    <!-- 校准进行中不能再点：重复发 241 会被飞控 TEMP_REJECTED，
         而用户看到「暂时拒绝」只会更慌，还会打断飞控当前的状态机 -->
    <button class="big" disabled={busy || running || blocked} onclick={start}>
      {running
        ? t('full.full-big-c.compass.btn.running')
        : stage === 'failed'
          ? t('full.full-big-c.compass.btn.recalibrate')
          : t('full.full-big-c.compass.btn.start')}
    </button>

    <b>{t('full.full-big-c.compass.title')}</b>
    <span class="dim">
      {px4 ? t('full.full-big-c.compass.subtitle.px4') : t('full.full-big-c.compass.subtitle.apm')}
    </span>
    {#if blocked}<span class="note">{blockText}</span>{/if}
    {#if running}
      <button class="big" disabled={busy} onclick={cancel}>{t('full.full-big-c.compass.btn.cancel')}</button>
    {/if}
    <!--
      罗盘校准完成或失败后，飞控都要求重启才生效。
      以前只能写一句「请重启飞控」，用户得自己去找；现在就地给按钮，
      完成时高亮成琥珀色。
    -->
    {#if !running && !blocked}<RebootButton highlight={rebootNeeded} />{/if}
    {#if note !== null}<span class="note">{msgText(note)}</span>{/if}
  </div>

  <div class="stage">
    {#if stage === 'idle'}
      <span class="dim">{t('full.full-big-c.compass.stage.idle')}</span>
    {:else if pendingStart}
      <span>{t('full.full-big-c.compass.stage.pendingStart')}</span>
    {:else if stage === 'rotating'}
      {#if px4 && curSide !== null}
        <span class="warn">
          {t('full.full-big-c.compass.stage.currentSide')}<strong>{sideLabel(curSide, currentLocale())}</strong> —— {magSideHint(
            curSide,
            currentLocale()
          )}
        </span>
      {:else if px4}
        <span class="warn">{t('full.full-big-c.compass.stage.waitFirstSide')}</span>
      {:else}
        <span class="warn">{t('full.full-big-c.compass.stage.rotateHint')}</span>
      {/if}
    {:else if stage === 'done'}
      <span class="ok">
        {t('full.full-big-c.compass.stage.done')}{rebootNeeded ? t('full.full-big-c.compass.stage.rebootRequired') : ''}
      </span>
    {:else if stage === 'failed'}
      <span class="bad">
        {t('full.full-big-c.compass.stage.failed')}{rebootNeeded
          ? t('full.full-big-c.compass.stage.failedRebootSuffix')
          : ''}
      </span>
    {/if}
    {#if progress !== null}<span class="pct">{t('full.full-big-c.compass.stage.progress', { progress })}</span>{/if}
    {#if lastFcText !== ''}<span class="fc">{lastFcText}</span>{/if}
  </div>

  <!--
    转动提示（六面引导时最需要）：
      · 环形进度 = 本面已经转过多少度（360° 一圈）
      · 文字给出「绕哪根轴、往哪转、顺逆都行」
    注意这个数字只是即时反馈：够不够由飞控判，罗盘没校好时 yaw 本身还会漂。
  -->
  {#if px4 && running}
    <div class="turn">
      <div
        class="ring"
        class:full={turnDeg >= TURN_FULL}
        style={'--p:' + ((Math.min(turnDeg, TURN_FULL) / TURN_FULL) * 100).toFixed(1) + '%'}
      ></div>
      <div class="tinfo">
        <div class="tmain">
          {#if curSide !== null}
            <span class="arrow" class:back={yawRateDps < -TURN_DEADBAND}>
              {yawRateDps < -TURN_DEADBAND ? '↺' : '↻'}
            </span>
            <span>
              {t('full.full-big-c.compass.turn.holdPrefix', { side: sideLabel(curSide, currentLocale()) })}<strong>
                {t('full.full-big-c.compass.turn.verticalAxis')}
              </strong>{t('full.full-big-c.compass.turn.holdSuffix')}
            </span>
          {:else}
            <span class="dim">{t('full.full-big-c.compass.turn.waitSide')}</span>
          {/if}
        </div>
        <div class="tsub">
          {#if curSide !== null}
            {turnDirection} · {t('full.full-big-c.compass.turn.turned', {
              deg: Math.round(Math.min(turnDeg, TURN_FULL)),
              full: TURN_FULL
            })}
            {#if turnDeg >= TURN_FULL}<span class="ok">{t('full.full-big-c.compass.turn.fullCircle')}</span>{/if}
            <span class="dim">{t('full.full-big-c.compass.turn.eitherDir')}</span>
          {:else}
            <span class="dim">{t('full.full-big-c.compass.turn.oneAtATime')}</span>
          {/if}
        </div>
      </div>
    </div>
  {/if}

  {#if dupSide !== null}
    <div class="dup">⚠ {t('full.full-big-c.compass.dupWarn', { side: sideLabel(dupSide, currentLocale()) })}</div>
  {/if}

  {#if progress !== null && progress > 0}
    <div class="prog"><div class="pbar"><div class="pfill" style="width: {progress}%"></div></div></div>
  {/if}

  {#if px4}
    <!-- PX4：六个面的状态（只画 SENS_MAG_SIDES 要的那几面） -->
    <div class="sides">
      {#each sides as s (s)}
        {@const st = sideState[s]}
        <div class="side" class:cur={curSide === s} class:done={st === 'completed'}>
          <span class="sn">{sideLabel(s, currentLocale())}</span>
          <span class="ss">
            {st === 'completed'
              ? t('full.full-big-c.compass.side.done')
              : st === 'in-progress'
                ? t('full.full-big-c.compass.side.rotating')
                : t('full.full-big-c.compass.side.waiting')}
          </span>
        </div>
      {/each}
    </div>
    <div class="hint">{t('full.full-big-c.compass.sides.hint')}</div>
  {:else}
    <!-- ArduPilot：没有「面」，只有每个罗盘的进度与最终质量 -->
    <div class="percomp">
      {#each perCompass as line, i (i)}
        <div class="pc">{msgText(line)}</div>
      {/each}
    </div>
  {/if}

  {#if reports.length > 0}
    <div class="reports">
      {#each reports as r, i (i)}
        <div class="rep">
          {t('full.full-big-c.compass.report.line', {
            compass: r.compass,
            status: reportStatus(r.status),
            fitness: r.fitness.toFixed(1)
          })}
        </div>
      {/each}
    </div>
  {/if}

  <div class="visual">
    <canvas bind:this={canvas} class="tilt" aria-label={t('full.full-big-c.compass.canvas.aria')}></canvas>
    <section class="coverage">
      <div class="metric">{t('full.full-big-c.compass.coverage.title')} <strong>{covered} / 8</strong></div>
      <div class="matrix">
        <span>{t('full.full-big-c.compass.matrix.direction')}</span><span>
          {t('full.full-big-c.compass.matrix.within', { tilt: TILT_DEG })}
        </span><span>{t('full.full-big-c.compass.matrix.beyond', { tilt: TILT_DEG })}</span>
        {#each QUADRANTS as qk, i (qk)}
          <span>{t(qk)}</span>
          {#each [i, i + 4] as index (index)}
            <span class="zone" class:on={octantOn[index]}>
              {octantOn[index] ? t('full.full-big-c.compass.zone.covered') : t('full.full-big-c.compass.zone.pending')}
            </span>
          {/each}
        {/each}
      </div>
      <div class="dim">{t('full.full-big-c.compass.sampleNote', { n: sampleCount })}</div>
    </section>
  </div>

  <div class="tips">
    {#if px4}
      <div>
        {t('full.full-big-c.compass.tips.px4Pre')}<strong>{t('full.full-big-c.compass.tips.px4Strong')}</strong>{t(
          'full.full-big-c.compass.tips.px4Mid'
        )}<b>{t('full.full-big-c.compass.tips.px4NoBtn')}</b>{t('full.full-big-c.compass.tips.px4Tail')}
      </div>
      <div class="dim">
        {t('full.full-big-c.compass.tips.px4DonePrefix')}<code>[cal] calibration done: mag</code>{t(
          'full.full-big-c.compass.tips.px4DoneSuffix'
        )}
      </div>
    {:else}
      <div>
        {t('full.full-big-c.compass.tips.apmPre')}<strong>{t('full.full-big-c.compass.tips.apmStrong')}</strong>{t(
          'full.full-big-c.compass.tips.apmMid'
        )}<code>MAG_CAL_PROGRESS</code>{t('full.full-big-c.compass.tips.apmMid2')}<code>MAG_CAL_REPORT</code>{t(
          'full.full-big-c.compass.tips.apmTail'
        )}
      </div>
      <div class="dim">{t('full.full-big-c.compass.tips.apmCleanup')}</div>
    {/if}
    <div class="dim">{t('full.full-big-c.compass.tips.general')}</div>
  </div>
</div>

<style>
  .cal {
    box-sizing: border-box;
    height: 100%;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .dim {
    color: #89a5ba;
    font-size: 11px;
  }
  .fc {
    margin-left: auto;
    font-size: 11px;
    color: #8aa4bb;
    font-family: ui-monospace, monospace;
  }
  .stage {
    display: flex;
    align-items: baseline;
    gap: 8px;
    flex-wrap: wrap;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 5px 8px;
  }
  .stage .ok {
    color: #35d07f;
  }
  .stage .warn {
    color: #ffb020;
  }
  .stage .bad {
    color: #ff6b6b;
  }
  .stage strong {
    color: #ffd479;
    font-weight: 600;
  }
  .stage .pct {
    color: #c9d7e2;
    font-family: ui-monospace, monospace;
  }
  .prog {
    display: flex;
    align-items: center;
  }
  /* 转动提示：环形进度 + 文字 */
  .turn {
    display: flex;
    align-items: center;
    gap: 10px;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 6px 8px;
  }
  .ring {
    flex: none;
    width: 34px;
    height: 34px;
    border-radius: 50%;
    background: conic-gradient(#2d6ba8 var(--p), #12202c 0);
    -webkit-mask: radial-gradient(circle, transparent 54%, #000 55%);
    mask: radial-gradient(circle, transparent 54%, #000 55%);
  }
  .ring.full {
    background: conic-gradient(#35d07f var(--p), #12202c 0);
  }
  .tinfo {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .tmain {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    color: #c9d7e2;
  }
  .tmain strong {
    color: #ffd479;
    font-weight: 600;
  }
  .arrow {
    font-size: 16px;
    color: #4aa3ff;
    line-height: 1;
  }
  .arrow.back {
    color: #d9a441;
  }
  .tsub {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    font-size: 11px;
    color: #8aa4bb;
    font-family: ui-monospace, monospace;
  }
  .tsub .ok {
    color: #35d07f;
  }
  /* 重复摆放已采集的面：橙色警示条，别用红色（不是错误，是提醒） */
  .dup {
    font-size: 11px;
    line-height: 1.6;
    color: #ffb020;
    background: #241d10;
    border: 1px solid #4a3a1d;
    border-radius: 4px;
    padding: 5px 8px;
  }
  .pbar {
    flex: 1;
    height: 6px;
    background: #12202c;
    border-radius: 3px;
    overflow: hidden;
  }
  .pfill {
    height: 100%;
    background: #35d07f;
    transition: width 0.2s;
  }
  .sides {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 5px;
  }
  .side {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 4px 6px;
    border: 1px solid #24303d;
    border-radius: 4px;
    background: #12202c;
    color: #c9d7e2;
  }
  .side.cur {
    border-color: #35d07f;
    background: #12301f;
    color: #8ee9b0;
  }
  .side.done {
    border-color: #1f5a35;
    color: #8ee9b0;
  }
  .sn {
    font-size: 11px;
  }
  .ss {
    font-size: 11px;
    color: #89a5ba;
    font-family: ui-monospace, monospace;
  }
  .side.cur .ss,
  .side.done .ss {
    color: #35d07f;
  }
  .hint {
    font-size: 11px;
    color: #89a5ba;
  }
  .percomp {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .pc {
    font-size: 11px;
    color: #c9d7e2;
    font-family: ui-monospace, monospace;
  }
  .visual {
    display: grid;
    grid-template-columns: minmax(0, 1.3fr) minmax(230px, 1fr);
    gap: 10px;
  }
  .tilt,
  .coverage {
    background: #09141f;
    border: 1px solid #243e52;
    border-radius: 8px;
    box-sizing: border-box;
  }
  .tilt {
    width: 100%;
    min-width: 0;
    height: clamp(220px, 42vh, 440px);
  }
  .coverage {
    padding: 12px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .metric {
    display: flex;
    align-items: center;
    justify-content: space-between;
    color: #bcdaec;
  }
  .metric strong {
    color: #5eddb3;
    font-size: 18px;
  }
  .matrix {
    flex: 1;
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    text-align: center;
    gap: 5px;
    color: #a4bfd4;
  }
  .matrix span {
    display: grid;
    place-items: center;
  }
  .zone {
    border-radius: 5px;
    background: #132533;
    color: #8da6bb;
  }
  .zone.on {
    color: #6defba;
    background: #123930;
  }
  @media (max-height: 540px) {
    .tilt {
      height: clamp(130px, 36vh, 186px);
    }
    .coverage {
      padding: 5px;
      gap: 4px;
      font-size: 11px;
    }
    .metric strong {
      font-size: 13px;
    }
    .matrix {
      gap: 2px;
    }
  }
  @container guide (max-width:510px) {
    .visual {
      grid-template-columns: 1fr;
    }
  }
  .reports {
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 4px 8px;
  }
  .rep {
    font-size: 11px;
    color: #c9d7e2;
    font-family: ui-monospace, monospace;
  }
  .actions {
    flex-wrap: wrap;
    position: sticky;
    top: 0;
    z-index: 1;
    background: #0c151e;
    padding: 2px;
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .big {
    padding: 6px 16px;
    background: #12202c;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 4px;
    cursor: pointer;
    font-size: 12px;
  }
  .big:hover:not(:disabled) {
    background: #182838;
  }
  .big:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }
  .note {
    font-size: 11px;
    color: #8aa4bb;
  }
  .tips {
    font-size: 11px;
    color: #8aa4bb;
    line-height: 1.7;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 6px 8px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .tips code {
    font-family: ui-monospace, monospace;
    color: #cfe3f5;
  }
</style>
