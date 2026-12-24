<script lang="ts">
  /**
   * 加速度计校准引导。
   *
   * 两套固件是**两种完全不同的流程**，这个面板不假装它们一样：
   *
   *   PX4       地面站发一条 241 就退出画面。飞控自己检测静止、自己确认每一面、
   *             自己进入下一面，用 [cal] 日志播报。用户摆好之后不用点任何东西。
   *   ArduPilot 双向握手：飞控发 COMMAND_LONG(42429) 说「现在请摆第 N 面」，
   *             用户摆好后地面站发 42429 回去，飞控采样完再发下一条。
   *             顺序固定：水平 → 左 → 右 → 机头朝下 → 机尾朝下 → 倒扣。
   *
   * ## 这一版修掉的错误
   *
   *   1. 命令位：PX4 曾经发 241 param6=1 —— 那个位在 PX4 上没有定义
   *      （在 ArduPilot 上是「罗盘电机干扰」，会让桨转起来）。
   *      加速度计两边都是 param5=1（QGC 的 CalibrationAccel）。
   *   2. 「确认这一面」曾经发 42429，但后端没有它的 MAV_CMD 映射，
   *      实际发出去的是 21 = NAV_WAYPOINT（飞向航点）。已修后端。
   *   3. 进度来源：ArduPilot 4.x 用 COMMAND_LONG(42429) 通知该摆哪一面，
   *      不是 STATUSTEXT。原来只在日志里找 "Place vehicle" 猜，猜不到就卡死。
   *   4. 删掉了「把油门推到最大」那条提示。那句是错的，且对多旋翼危险。
   */
  import { onMount } from 'svelte';
  import { commandState, isBusy } from '../commandFeed';
  import { calibrationBlock, calibrationCommand } from '../calibrationGuard';
  import { messages, onMessages } from '../messagesFeed';
  import { commit, get, hasSeen } from '../../state/telemetry';
  import { isPx4, readAutopilot } from '../../lib/vehicleMode';
  import { calibLink, resetCalibLink } from '../calibFeed';
  import PlaneIcon from './PlaneIcon.svelte';
  import {
    ACCELCAL_POS,
    ACCELCAL_POS_FAILED,
    ACCELCAL_POS_SUCCESS,
    ACCELCAL_VEHICLE_POS,
    CAL_CMD,
    cancelParams,
    deviation,
    parseCalText,
    preflightParams,
    READY_DEG,
    SIDE_TARGET,
    sideHint,
    sideLabel,
    wrap180,
    sideFromAccelcalPos,
    suggestNext,
    type CalSide
  } from '../../lib/calibProtocol';
  import { currentLocale, t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';

  /** 界面提示：存 key(+params) 以便切换语言后重新渲染；飞控/命令的原文放进 raw。 */
  type UiText = { key: MessageKey; params?: Record<string, string | number> } | { raw: string };
  function uiText(x: UiText | null): string {
    if (x === null) return '';
    return 'key' in x ? t(x.key, x.params) : x.raw;
  }

  const REFRESH_MS = 300;

  /** 六个面。pos 是 ACCELCAL_POS（ArduPilot 方言的面编号），也是 PlaneIcon 的姿态编号 */
  const FACES: { side: CalSide; pos: number }[] = [
    { side: 'level', pos: ACCELCAL_POS.level },
    { side: 'nose', pos: ACCELCAL_POS.nose },
    { side: 'left', pos: ACCELCAL_POS.left },
    { side: 'tail', pos: ACCELCAL_POS.tail },
    { side: 'right', pos: ACCELCAL_POS.right },
    { side: 'flipped', pos: ACCELCAL_POS.flipped }
  ];

  let { running = $bindable(false) }: { running?: boolean } = $props();
  const request = calibrationCommand();
  /** null = 尚未刷新（显示「等待飞控连接」）；校准守卫返回的阻塞文案由模块另行本地化 */
  let block = $state<string | null>(null);
  let cancelling = false;
  let firmware = 0;

  /** 飞控最近一次说的与校准有关的话（原话，不改写） */
  let lastFcText = $state('');
  let stage = $state<'idle' | 'placing' | 'done' | 'failed'>('idle');
  /**
   * 飞控正在等的面（null = 没说 / 不在校准中）。
   *
   * PX4 来自 [cal] <side> orientation detected；
   * ArduPilot 来自 COMMAND_LONG(42429) 的 param1。
   */
  let wantedSide = $state<CalSide | null>(null);
  /** 这个面是飞控点名的，还是我们按 PX4 的省力顺序建议的 */
  let fromFirmware = $state(false);
  let doneSides = $state<CalSide[]>([]);
  let progress = $state(0);
  let curRoll = $state(0);
  let curPitch = $state(0);
  /**
   * 是否已经收到过 ATTITUDE。
   *
   * **必须是 `$state`，不能在模板里直接写 `hasSeen(F_ROLL)`。**
   *
   * `hasSeen()` 读的是一个普通 `Uint8Array`，Svelte 看不见它变了。上一版模板里
   * 直接写 `{#if hasSeen(F_ROLL)}`，而这个分支的 `else` 又只显示一句静态文字 ——
   * 于是：挂载时还没收到姿态 → 渲染"还没收到 ATTITUDE" → 之后**再也没有任何
   * 响应式量变化去触发这块重渲染**（`curRoll/curPitch` 只在 hasSeen 为真时才赋值，
   * 是个死循环），那行字就永久挂在那里，哪怕 HUD 上角度已经在跳。
   *
   * 用户报的「明明实时一直有的」就是这一条。
   */
  let attSeen = $state(false);
  let busy = $state(false);
  let note = $state<UiText | null>(null);
  /** 飞控给的失败原因 */
  let detail = $state('');
  /**
   * 重复摆放已经采集过的面（PX4 的 [cal] <side> side already completed）。
   *
   * 飞控不会采纳这一面，但用户看不出来 —— 他会一直保持那个姿势、以为
   * 校正在等他。所以必须明确说「这面已经采过了，换一面」。
   */
  let dupWarn = $state<UiText | null>(null);
  let px4 = $state(false);

  /** 遥测里 roll/pitch 的字段下标（见 state/telemetry.ts 的帧布局） */
  const F_ROLL = 1;
  const F_PITCH = 2;
  const RAD2DEG = 180 / Math.PI;

  /** PX4 建议下一面（ArduPilot 不接受自选顺序，用它没意义） */
  const suggested = $derived(suggestNext(wantedSide, doneSides));
  const allDone = $derived(doneSides.length >= 6);
  const blockText = $derived(block === null ? t('full.full-rest-a.accel.block.waiting') : block);
  /** 初始（null）也视为阻塞中的「等待飞控连接」，刷新后 calibrationBlock() 返回空串才放行 */
  const hasBlock = $derived(block === null || block !== '');

  let livePose = $state({ roll: 0, pitch: 0 });
  let raf = 0;
  /** 已经处理过的 COMMAND_LONG 序号，避免同一条被 tick 反复消费 */
  let seenLongSeq = 0;
  /**
   * 立方体用的平滑姿态（弧度）。
   *
   * 直接拿 ATTITUDE 画会抖得很厉害（悬停时 roll/pitch 有 ±2° 噪声，
   * 60 fps 下看起来像在抽搐）。一阶低通足够：目标是「看得出往哪边倾」，
   * 不是「还原真实角速度」。
   */
  let rollSmooth = 0;
  let pitchSmooth = 0;

  /**
   * 「还差多少」+「往哪边转」。
   *
   * 只对**当前该摆的那一面**显示：六个面各写一个「差 90°」是纯噪声 ——
   * 上一版就是这样，用户会以为六个面需要同时满足同一个姿态。
   *
   * 方向按 FRD 约定：roll 正 = 右倾（右翼下沉），pitch 正 = 抬头。
   * 两轴里挑偏差大的那一个给提示 —— 人手一次只能纠正一个轴。
   */
  function guide(side: CalSide): string {
    const target = SIDE_TARGET[side];
    const dr = wrap180(target.roll - curRoll);
    const dp = wrap180(target.pitch - curPitch);
    if (Math.abs(dr) >= Math.abs(dp)) {
      return t('full.full-rest-a.accel.guide.roll', {
        dir: t(dr > 0 ? 'full.full-rest-a.accel.dir.right' : 'full.full-rest-a.accel.dir.left'),
        deg: Math.abs(Math.round(dr))
      });
    }
    return t(dp > 0 ? 'full.full-rest-a.accel.guide.pitchUp' : 'full.full-rest-a.accel.guide.pitchDown', {
      deg: Math.abs(Math.round(dp))
    });
  }

  function markDone(side: CalSide): void {
    if (!doneSides.includes(side)) doneSides = [...doneSides, side];
  }

  /**
   * 处理一条飞控发来的 COMMAND_LONG。
   *
   * 只有 ArduPilot 会发：它把「现在该摆哪一面」当成一条命令发出来，
   * 等地面站确认（QGC: APMSensorsComponentController::_handleCmdLongAccelcalVehiclePos）。
   * 最后用 param1 = 16777215（SUCCESS）/ 16777216（FAILED）收尾。
   */
  function handleFcCommandLong(): void {
    const f = calibLink.lastLong;
    if (f === null || f.command !== ACCELCAL_VEHICLE_POS) return;
    const pos = Math.round(f.param1);
    if (pos === ACCELCAL_POS_SUCCESS) {
      stage = 'done';
      wantedSide = null;
      progress = 100;
      running = false;
      return;
    }
    if (pos === ACCELCAL_POS_FAILED) {
      stage = 'failed';
      wantedSide = null;
      running = false;
      return;
    }
    const side = sideFromAccelcalPos(pos);
    if (side === null) return;
    // 飞控点到下一面 = 上一面采样完成
    if (wantedSide !== null && wantedSide !== side) markDone(wantedSide);
    wantedSide = side;
    fromFirmware = true;
    stage = 'placing';
    running = true;
  }

  /**
   * 处理 PX4 的 [cal] 日志。
   *
   * PX4 是自动的：检测到机体停在哪一面就报哪一面，我们只负责显示。
   * 结束那条是 calibration done: accel（不是 success —— QGC 认 done）。
   */
  function handleCalEvent(text: string): void {
    const ev = parseCalText(text);
    switch (ev.kind) {
      case 'detail':
        // 非 [cal] 前缀：飞控在报失败原因（motion during calibration 等）
        if (stage === 'placing') detail = ev.text;
        return;
      case 'started':
        if (ev.calType !== 'accel') return;
        stage = 'placing';
        wantedSide = null;
        fromFirmware = false;
        doneSides = [];
        progress = 0;
        detail = '';
        lastFcText = text;
        return;
      case 'side-begin':
        if (wantedSide !== null && wantedSide !== ev.side) markDone(wantedSide);
        if (wantedSide !== ev.side) dupWarn = null;
        wantedSide = ev.side;
        fromFirmware = true;
        stage = 'placing';
        lastFcText = text;
        return;
      case 'side-done':
        markDone(ev.side);
        if (wantedSide === ev.side) wantedSide = null;
        lastFcText = text;
        return;
      case 'side-dup':
        markDone(ev.side);
        lastFcText = text;
        dupWarn = {
          key: 'full.full-rest-a.accel.dupWarn',
          params: { side: sideLabel(ev.side, currentLocale()) }
        };
        return;
      case 'progress':
        progress = ev.percent;
        return;
      case 'done':
        if (ev.calType !== 'accel') return;
        stage = 'done';
        running = false;
        wantedSide = null;
        progress = 100;
        lastFcText = text;
        return;
      case 'cancelled':
        stage = 'idle';
        running = false;
        wantedSide = null;
        progress = 0;
        lastFcText = text;
        return;
      case 'failed':
        stage = 'failed';
        running = false;
        wantedSide = null;
        detail = ev.reason;
        lastFcText = text;
        return;
      case 'none':
        return;
    }
  }

  /**
   * ArduPilot 的 STATUSTEXT 兜底。
   *
   * 4.x 用 COMMAND_LONG 推进，但旧版本（以及 SITL 的某些路径）只发文本，
   * 措辞是 Place vehicle level and press any key / ... on its left side ...。
   * 文本能认出「哪一面」时也用来纠正状态，但优先级低于 42429。
   */
  function handleApmText(text: string): void {
    const t = text.toLowerCase();
    lastFcText = text;
    if (/calibration successful|calibration done/.test(t)) {
      stage = 'done';
      running = false;
      wantedSide = null;
      progress = 100;
      return;
    }
    if (/calibration failed/.test(t)) {
      stage = 'failed';
      running = false;
      wantedSide = null;
      return;
    }
    if (!/place vehicle|press any key/.test(t)) return;
    stage = 'placing';
    running = true;
    if (fromFirmware) return;
    let side: CalSide | null = null;
    if (/nose down/.test(t)) side = 'nose';
    else if (/nose up/.test(t)) side = 'tail';
    else if (/left side/.test(t)) side = 'left';
    else if (/right side/.test(t)) side = 'right';
    else if (/back side/.test(t)) side = 'flipped';
    else if (/level/.test(t)) side = 'level';
    if (side !== null) {
      if (wantedSide !== null && wantedSide !== side) markDone(wantedSide);
      wantedSide = side;
    }
  }

  function tick(): void {
    px4 = isPx4(readAutopilot());
    block = calibrationBlock(currentLocale());
    busy = isBusy();
    const ack = request.poll();
    if (running && (!commandState.available || (firmware && firmware !== readAutopilot()))) {
      running = cancelling = false;
      stage = 'idle';
      note = { key: 'full.full-rest-a.accel.note.connectionChanged' };
      return;
    }
    if (ack && cancelling) {
      cancelling = false;
      if (ack.error || ack.result !== 0)
        note = {
          key: 'full.full-rest-a.accel.note.cancelNotConfirmed',
          params: { reason: ack.error || ack.result }
        };
      else {
        running = false;
        stage = 'idle';
        progress = 0;
        note = { key: 'full.full-rest-a.accel.note.cancelAccepted' };
        wantedSide = null;
      }
    } else if (ack && running) {
      if (ack.error && /timeout|超时/i.test(ack.error)) note = { key: 'full.full-rest-a.accel.note.timeout' };
      else if (ack.error || ack.result !== 0) {
        note = ack.error ? { raw: ack.error } : { key: 'full.full-rest-a.accel.note.notAccepted' };
        if (ack.command === CAL_CMD) {
          running = false;
          stage = 'failed';
        }
      } else note = { key: 'full.full-rest-a.accel.note.accepted' };
    }
    if (calibLink.longSeq !== seenLongSeq) {
      seenLongSeq = calibLink.longSeq;
      // ArduPilot 的 42429 优先于日志推断
      if (!px4 && running) handleFcCommandLong();
    }
    attSeen = hasSeen(F_ROLL) && hasSeen(F_PITCH);
    if (attSeen) {
      commit();
      const v = get();
      curRoll = (v[F_ROLL] ?? 0) * RAD2DEG;
      curPitch = (v[F_PITCH] ?? 0) * RAD2DEG;
    }
  }

  function start(): void {
    if (running || isBusy() || calibrationBlock(currentLocale()) || px4 !== isPx4(readAutopilot())) return;
    firmware = readAutopilot();
    if (!window.confirm(t('full.full-rest-a.accel.confirm'))) return;
    if (isBusy() || calibrationBlock(currentLocale()) || firmware !== readAutopilot()) return;
    cancelling = false;
    resetCalibLink();
    seenLongSeq = 0;
    doneSides = [];
    wantedSide = null;
    fromFirmware = false;
    progress = 0;
    detail = '';
    dupWarn = null;
    note = null;
    lastFcText = '';
    stage = 'placing';
    running = true;
    // 两边都是 param5=1（QGC: CalibrationAccel）。命令位只能从 calibProtocol 取。
    if (!request.send(CAL_CMD, preflightParams('accel6'), t('full.full-rest-a.accel.cmd.accel'))) {
      running = false;
      stage = 'failed';
      note = { key: 'full.full-rest-a.accel.note.sendFailed' };
    } else busy = true;
  }

  /**
   * ArduPilot：告诉飞控「这一面摆好了」。
   *
   * PX4 不需要——它自己检测静止就自己确认了（QGC 对 PX4 那句就是 Hold still）。
   */
  function confirmSide(side: CalSide): void {
    if (
      px4 ||
      !running ||
      wantedSide !== side ||
      isBusy() ||
      calibrationBlock(currentLocale()) ||
      firmware !== readAutopilot()
    )
      return;
    if (
      !request.send(
        ACCELCAL_VEHICLE_POS,
        { param1: ACCELCAL_POS[side] },
        t('full.full-rest-a.accel.cmd.confirmSide', { side: sideLabel(side, currentLocale()) })
      )
    )
      note = { key: 'full.full-rest-a.accel.note.confirmSendFailed' };
  }

  /** 取消：PX4 用「241 全 0」，ArduPilot 也认这条（罗盘另有 42426） */
  function cancel(): void {
    if (!running || isBusy() || firmware !== readAutopilot()) return;
    cancelling = request.send(CAL_CMD, cancelParams(), t('full.full-rest-a.accel.cmd.cancel'));
    if (!cancelling) note = { key: 'full.full-rest-a.accel.note.cancelSendFailed' };
    else busy = true;
  }

  const RELEVANT = /\[cal\]|calibrat|place vehicle|press any key/i;

  onMount(() => {
    const timer = window.setInterval(tick, REFRESH_MS);
    const off = onMessages(() => {
      if (!running) return;
      const all = messages();
      const m = all[all.length - 1];
      if (!m || !RELEVANT.test(m.text)) return;
      if (isPx4(readAutopilot())) handleCalEvent(m.text);
      else handleApmText(m.text);
    });
    tick();

    const draw = (): void => {
      raf = requestAnimationFrame(draw);
      if (!attSeen) return;
      commit();
      const v = get();
      const dr = (v[F_ROLL] ?? 0) - rollSmooth;
      rollSmooth += Math.atan2(Math.sin(dr), Math.cos(dr)) * 0.2;
      pitchSmooth += ((v[F_PITCH] ?? 0) - pitchSmooth) * 0.2;
      const roll = Math.round(rollSmooth * RAD2DEG * 10) / 10;
      const pitch = Math.round(pitchSmooth * RAD2DEG * 10) / 10;
      if (roll !== livePose.roll || pitch !== livePose.pitch) livePose = { roll, pitch };
    };
    raf = requestAnimationFrame(draw);

    return () => {
      window.clearInterval(timer);
      off();
      cancelAnimationFrame(raf);
    };
  });
</script>

<div class="cal">
  <div class="actions">
    <button class="big" disabled={busy || running || hasBlock} onclick={start}>
      {running
        ? t('full.full-rest-a.calib.status.calibrating')
        : stage === 'failed'
          ? t('full.full-rest-a.accel.retry')
          : t('full.full-rest-a.calib.start')}
    </button>

    <b>{t('full.full-rest-a.accel.header', { n: stage === 'done' ? 6 : doneSides.length })}</b>
    <div class="steps" aria-hidden="true">
      {#each FACES as face, i (face.side)}<i class:filled={stage === 'done' || i < doneSides.length}></i>{/each}
    </div>
    <span class="dim">{px4 ? t('full.full-rest-a.accel.hint.auto') : t('full.full-rest-a.accel.hint.confirm')}</span>
    {#if hasBlock}<span class="note">{blockText}</span>{/if}
    {#if running}
      <button class="big" disabled={busy} onclick={cancel}>{t('full.full-rest-a.rc.cancel')}</button>
    {/if}
    {#if note !== null}<span class="note">{uiText(note)}</span>{/if}
  </div>

  <div class="stage">
    {#if stage === 'idle'}
      <span class="dim">{t('full.full-rest-a.accel.notStarted')}</span>
    {:else if stage === 'placing'}
      {#if wantedSide !== null}
        <span class="ok">
          {t('full.full-rest-a.accel.placeAt')}<strong>{sideLabel(wantedSide, currentLocale())}</strong>{t(
            'full.full-rest-a.accel.placeHint',
            { hint: sideHint(wantedSide, currentLocale()) }
          )}
        </span>
      {:else}
        <span class="ok">{t('full.full-rest-a.accel.placeAll')}</span>
      {/if}
    {:else if stage === 'done'}
      <span class="ok">{t('full.full-rest-a.accel.success')}</span>
    {:else if stage === 'failed'}
      <span class="bad">
        {t('full.full-rest-a.accel.failed')}{detail !== '' ? t('full.full-rest-a.accel.failedDetail', { detail }) : ''}
      </span>
    {/if}
    {#if lastFcText !== ''}<span class="fc">{lastFcText}</span>{/if}
  </div>

  {#if dupWarn !== null}
    <div class="dup">⚠ {uiText(dupWarn)}</div>
  {/if}

  {#if progress > 0}
    <div class="prog">
      <div class="pbar"><div class="pfill" style="width: {progress}%"></div></div>
      <span>{t('full.full-rest-a.accel.progress', { progress })}</span>
    </div>
  {/if}

  <div class="poses">
    <div class="live">
      <div class="model">
        <span class="caption">{t('full.full-rest-a.accel.livePose')}</span>
        <span class="nose">{t('full.full-rest-a.accel.noseMarker')}</span>
        {#if attSeen}<PlaneIcon pos={0} live={livePose} />{/if}
      </div>
      <div class="att">
        {#if attSeen}
          {t('full.full-rest-a.accel.att.roll')}<b>{curRoll.toFixed(0)}°</b>{t('full.full-rest-a.accel.att.mid')}<b>
            {curPitch.toFixed(0)}°
          </b>
        {:else}
          <span class="dim">{t('full.full-rest-a.accel.waitingAtt')}</span>
        {/if}
      </div>
    </div>
    <div class="faces">
      {#each FACES as f (f.pos)}
        {@const dev = deviation(f.side, curRoll, curPitch)}
        {@const ready = attSeen && dev <= READY_DEG}
        <!-- 飞控点名的那一面；飞控还没说时用「省力顺序」的建议面 -->
        {@const target = running && (wantedSide !== null ? wantedSide === f.side : px4 && suggested === f.side)}
        {@const isDone = doneSides.includes(f.side)}
        <button
          class="face"
          class:on={target}
          class:ready={target && ready}
          class:done={isDone}
          disabled={px4 || busy || hasBlock || !running || wantedSide !== f.side}
          title={px4
            ? sideHint(f.side, currentLocale())
            : sideHint(f.side, currentLocale()) + t('full.full-rest-a.accel.confirmTitleSuffix')}
          onclick={() => confirmSide(f.side)}
        >
          <span class="marker">
            {isDone || stage === 'done' ? '✓' : target ? t('full.full-rest-a.accel.target') : ''}
          </span>
          <PlaneIcon pos={f.pos} size={92} active={target} />
          <span class="fl">{sideLabel(f.side, currentLocale())}</span>
          <!--
            偏差只对**当前这一面**显示：
              · 摆到位 → 「保持不动」（自动确认）/「已到位，点这里」（手动确认）
              · 没到位 → 直接说往哪边翻多少度，比「差 37°」可操作
            其它面一律不写数字：六个「差 90°」只会让人以为要同时满足六个姿态。
          -->
          {#if isDone}
            <span class="fd ok">{t('full.full-rest-a.accel.captured')}</span>
          {:else if target && running && attSeen}
            <span class="fd" class:ok={ready}>
              {ready
                ? px4
                  ? t('full.full-rest-a.accel.holdStill')
                  : t('full.full-rest-a.accel.readyClick')
                : guide(f.side)}
            </span>
          {/if}
        </button>
      {/each}
    </div>
  </div>

  {#if running}
    <div class="count" class:done={allDone}>
      {t('full.full-rest-a.accel.doneCountBefore')}<b>{doneSides.length}</b> / 6
      {#if fromFirmware}{t('full.full-rest-a.accel.namedByFc')}{/if}
    </div>
  {/if}

  <div class="tips">
    {#if px4}
      {t('full.full-rest-a.accel.tips.px4Before')}<strong>{t('full.full-rest-a.accel.tips.px4Strong')}</strong>{t(
        'full.full-rest-a.accel.tips.px4After'
      )}
    {:else}
      {t('full.full-rest-a.accel.tips.apm')}
    {/if}
    <span class="dim">{t('full.full-rest-a.accel.tips.danger')}</span>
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
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 5px 8px;
  }
  .stage .ok {
    color: #35d07f;
  }
  .stage .bad {
    color: #ff6b6b;
  }
  .stage strong {
    color: #ffd479;
    font-weight: 600;
  }
  /* 重复摆放提醒：橙色（是提醒，不是错误） */
  .dup {
    font-size: 11px;
    line-height: 1.6;
    color: #ffb020;
    background: #241d10;
    border: 1px solid #4a3a1d;
    border-radius: 4px;
    padding: 5px 8px;
  }
  .model {
    position: relative;
    border: 1px solid #254254;
    border-radius: 8px;
    background:
      radial-gradient(ellipse at center, #15344988, transparent 75%),
      linear-gradient(#18304065 1px, transparent 1px) center/24px 24px,
      linear-gradient(90deg, #18304065 1px, transparent 1px) center/24px 24px,
      #09141f;
  }
  .model :global(svg) {
    position: absolute;
    width: 100%;
    height: 95%;
    inset: 4% 0 0;
  }
  .caption,
  .nose,
  .marker {
    position: absolute;
    top: 7px;
    font-size: 11px;
    z-index: 1;
  }
  .caption {
    left: 10px;
    color: #b0cbdf;
  }
  .nose {
    right: 10px;
    color: #ffbd52;
  }
  .marker {
    right: 8px;
    font-weight: bold;
    color: #64eeb7;
  }
  .steps {
    display: flex;
    gap: 3px;
  }
  .steps i {
    width: 13px;
    height: 5px;
    background: #2a4154;
    border-radius: 2px;
  }
  .steps .filled {
    background: #54dca2;
  }
  .face {
    position: relative;
    justify-content: center;
  }
  .face.done {
    background: #102923;
  }
  @media (min-height: 600px) {
    .poses {
      min-height: clamp(270px, 44vh, 460px);
    }
    .face :global(svg) {
      width: clamp(84px, 14vh, 140px);
      height: clamp(84px, 14vh, 140px);
    }
  }
  /* 当前姿态读数：一行小字，用来确认姿态遥测到底有没有到 */
  .att {
    display: flex;
    align-items: baseline;
    gap: 6px;
    font-size: 11px;
    color: #8aa4bb;
    font-family: ui-monospace, monospace;
  }
  .att b {
    color: #cfe3f5;
    font-weight: 600;
  }
  .prog {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 11px;
    color: #8aa4bb;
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
  .poses {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1.6fr);
    gap: 8px;
  }
  .live {
    display: grid;
    grid-template-rows: minmax(0, 1fr) auto;
    min-height: 0;
    min-width: 0;
  }
  .live .att {
    justify-content: center;
    padding: 4px 0;
  }
  .faces {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 5px;
  }
  .face {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 2px;
    background: #12202c;
    color: #c9d7e2;
    border: 1px solid #24303d;
    border-radius: 4px;
    padding: 4px 4px 6px;
    cursor: pointer;
    font-size: 11px;
    min-height: 96px;
  }
  .face:disabled {
    opacity: 1;
    cursor: not-allowed;
  }
  .face:hover:not(:disabled) {
    background: #182838;
  }
  .face.on {
    border-color: #e5ae4d;
    background: #322818;
    color: #ffcf80;
    opacity: 1;
  }
  .face.done {
    border-color: #1f5a35;
  }
  .fl {
    font-size: 11px;
  }
  .count {
    font-size: 11px;
    color: #8aa4bb;
  }
  .count b {
    color: #c9d7e2;
    font-family: ui-monospace, monospace;
  }
  .count.done {
    color: #35d07f;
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
    opacity: 1;
    cursor: not-allowed;
  }
  .note {
    font-size: 11px;
    color: #8aa4bb;
  }
  .face.on:not(.ready) .marker {
    color: #ffcf80;
  }
  .face.ready {
    color: #8ee9b0;
    background: #103f31;
    border-color: #58edb5;
  }
  .face .fd {
    font-size: 11px;
    color: #89a5ba;
    font-family: ui-monospace, monospace;
  }
  .face .fd.ok {
    color: #35d07f;
  }
  .tips {
    font-size: 11px;
    color: #8aa4bb;
    line-height: 1.7;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 6px 8px;
  }
  @container guide (max-width:540px) {
    .poses {
      grid-template-columns: 1fr;
      min-height: auto;
    }
    .live {
      height: 134px;
    }
  }
  @media (max-height: 540px) {
    .face {
      min-height: 65px;
      gap: 0;
      padding: 2px;
    }
    .face :global(svg) {
      width: 48px;
      height: 42px;
    }
    .cal {
      padding: 4px;
      gap: 3px;
    }
    .stage {
      padding: 3px 6px;
    }
    .live {
      max-height: 148px;
    }
    .steps {
      display: none;
    }
  }
</style>
