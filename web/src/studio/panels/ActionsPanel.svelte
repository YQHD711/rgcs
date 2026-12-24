<script lang="ts">
  /**
   * 动作面板：飞行模式切换 + 解锁/上锁 + 起飞/降落/返航/任务开始 + 引导动作。
   *
   * 对应 MP 的 Flight Data 页右下角那排按钮。**所有动作都走服务端白名单**：
   * 前端只是按钮，真正决定能不能发的是 crates/server/src/command_cmd.rs 的 ALLOWED。
   *
   * 一次只允许一条命令在途（proto/command.md §4），所以按钮在有在途命令时全部禁用——
   * 不是体验问题，是契约要求。
   *
   * 引导动作（改高 / 绕圈 / 设 Home / 暂停继续）对标 QGC 的 Guided 工具条：
   *   - 引导改高不是 COMMAND_LONG，而是位置目标（guided.goto），飞控不回 ACK；
   *   - 绕圈 / 设 Home / 暂停继续走 command.send，排队等 ACK；
   *   - 圆心与 Home 坐标取遥测当前位置（字段 7/8/9），无遥测时按钮禁用。
   */
  import { onMount } from 'svelte';
  import { commit, get, hasSeen } from '../../state/telemetry';
  import { RESULT_NAMES, commandState, isBusy, sendCommand, sendRawFrame } from '../commandFeed';
  import { setGuidedPending } from '../guidedFeed';
  import {
    AUTOPILOT_UNKNOWN,
    F_ARMED,
    F_CUSTOM_MODE,
    F_SYS_STATUS,
    armBlockReason,
    canArmInMode,
    modeCodeText,
    modeColor,
    modeDetail,
    modeCommandParams,
    modeName,
    quickModes,
    readAutopilot,
    rtlMode
  } from '../../lib/vehicleMode';
  import { t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';

  /** 界面提示：存 key(+params) 以便切换语言后重新渲染；命令原文/未知结果按需放进 raw 或参数。 */
  type UiText = { key: MessageKey; params?: Record<string, string | number> };
  function uiText(x: UiText | null): string {
    return x === null ? '' : t(x.key, x.params);
  }

  const REFRESH_MS = 200;

  let armed = $state(false);
  /**
   * 当前固件（HEARTBEAT.autopilot）。-1 = 还没收到心跳。
   *
   * **面板里现读而不是传参**：这个面板是注册表拉的，没有 props 入口
   * （registry 由别的任务维护，不该为了这件事去改它）。
   */
  let ap = $state(AUTOPILOT_UNKNOWN);
  /**
   * 快捷模式按钮的编号表，随固件切换。默认给 ArduPilot 那一套：
   * 心跳没到时按钮全是禁用 + '—'，这张表只提供占位长度。
   *
   * **为什么不能共用一张表**：两套编号在同一批数字上含义不同——
   * ArduCopter 的 6 是 RTL，PX4 的 6 是 OFFBOARD。点错就是两种完全不同的结果。
   */
  let quick = $state<readonly number[]>(quickModes(AUTOPILOT_UNKNOWN));
  let mode = $state(-1);
  let sysStatus = $state(-1);
  let seen = $state(false);
  let takeoffAlt = $state('10');

  /** 命令状态要能触发重渲染：commandState 是普通对象，靠 tick 拉 */
  let busy = $state(false);
  let lastText = $state<UiText | null>(null);

  onMount(() => {
    const snap = get();
    const timer = window.setInterval(() => {
      commit();
      const has = hasSeen(F_CUSTOM_MODE);
      seen = has;
      ap = readAutopilot();
      quick = quickModes(ap);
      if (has) {
        armed = snap[F_ARMED]! > 0.5;
        mode = Math.round(snap[F_CUSTOM_MODE]!);
        sysStatus = Math.round(snap[F_SYS_STATUS]!);
      }
      busy = isBusy();
      const l = commandState.last;
      lastText = l === null ? null : describe(l.command, l.result, l.error, l.elapsedMs);
    }, REFRESH_MS);
    return () => window.clearInterval(timer);
  });

  function describe(cmd: number, result: number, error: string, ms: number): UiText {
    if (error !== '') return { key: 'full.full-rest-a.actions.last.error', params: { error } };
    const name = RESULT_NAMES[result];
    if (name === undefined)
      return {
        key: 'full.full-rest-a.actions.last.unknown',
        params: { cmd, result, ms: Math.round(ms) }
      };
    return {
      key: 'full.full-rest-a.camera.last.result',
      params: { command: cmd, result: name, ms: Math.round(ms) }
    };
  }

  function setMode(next: number): void {
    // DO_SET_MODE: param1 = MAV_MODE_FLAG_CUSTOM_MODE_ENABLED(1)
    //
    // **param2/param3 的编码按固件分**（真机撞出来的）：
    //   ArduPilot  param2 = 模式编号（0..27），param3 不用
    //   PX4        param2 = main_mode 数值，param3 = sub_mode 数值
    //
    // 把 HEARTBEAT 的 `custom_mode` 原样发回去是不行的——PX4 会回
    // `Unsupported main mode`，连 MANUAL 都拒绝。
    const c = modeCommandParams(ap, next);
    sendCommand(
      176,
      { param1: 1, param2: c.param2, param3: c.param3 },
      t('full.full-rest-a.actions.cmd.setMode', { mode: modeName(ap, next) })
    );
  }

  function setArmed(want: boolean): void {
    // COMPONENT_ARM_DISARM: param1 = 1 解锁 / 0 上锁；param2 = 21196 强制解锁（不支持）
    sendCommand(
      400,
      { param1: want ? 1 : 0 },
      want ? t('full.full-rest-a.actions.arm.unlock') : t('full.full-rest-a.actions.arm.lock')
    );
  }

  function takeoff(): void {
    const alt = Number(takeoffAlt);
    if (!Number.isFinite(alt) || alt <= 0) return;
    sendCommand(22, { param1: 0, param7: alt }, t('full.full-rest-a.actions.cmd.takeoff', { alt }));
  }

  // ---- 引导动作（对标 QGC Guided 工具条）----
  // 字段 7/8/9 = lat(deg) / lon(deg) / alt_msl(m)，遥测已归一化成度与米。
  const F_LAT = 7;
  const F_LON = 8;
  const F_ALT_MSL = 9;
  const F_ALT_REL = 10;

  /** 引导改高的目标高度（相对 home，米）。默认用当前相对高度 + 10 m。 */
  let guidedAlt = $state('30');
  /** 绕圈半径（米，正=顺时针）。默认 30 m，与 QGC 的一致。 */
  let orbitRadius = $state('30');
  /** 绕圈切向速度（m/s）。 */
  let orbitSpeed = $state('5');
  /** 引导动作本地提示（飞控不 ACK 位置目标时尤其需要「已投递」反馈）。 */
  let guidedNote = $state<UiText | null>(null);

  function currentPos(): { lat: number; lon: number; altMsl: number; altRel: number } | null {
    if (!hasSeen(F_LAT) || !hasSeen(F_LON) || !hasSeen(F_ALT_MSL)) return null;
    const v = get();
    const lat = v[F_LAT]!;
    const lon = v[F_LON]!;
    const altMsl = v[F_ALT_MSL]!;
    if (!Number.isFinite(lat) || !Number.isFinite(lon) || !Number.isFinite(altMsl)) return null;
    return { lat, lon, altMsl, altRel: hasSeen(F_ALT_REL) ? v[F_ALT_REL]! : 0 };
  }

  /** 引导改高：保持当前经纬度，只改高度。飞控不回 ACK，只显示「已投递」。 */
  function guidedChangeAlt(): void {
    const p = currentPos();
    if (p === null) {
      guidedNote = { key: 'full.full-rest-a.actions.note.noPosAlt' };
      return;
    }
    const alt = Number(guidedAlt);
    if (!Number.isFinite(alt) || alt < -10 || alt > 500) {
      guidedNote = { key: 'full.full-rest-a.actions.note.altRange' };
      return;
    }
    const ok = sendRawFrame({ type: 'guided.goto', lat: p.lat, lon: p.lon, alt });
    if (ok) {
      setGuidedPending(p.lat, p.lon, alt);
      guidedNote = { key: 'full.full-rest-a.actions.note.deliveredAlt', params: { alt } };
    } else {
      guidedNote = { key: 'full.full-rest-a.actions.note.sendFailed' };
    }
  }

  /** 设 Home 为当前位置：param1=1，飞控用自身当前位置，不依赖遥测精度的坐标。 */
  function setHomeHere(): void {
    sendCommand(179, { param1: 1 }, t('full.full-rest-a.actions.cmd.setHome'));
  }

  /** 暂停 / 继续任务：param1=0 暂停、1 继续。 */
  function pauseContinue(cont: boolean): void {
    sendCommand(
      193,
      { param1: cont ? 1 : 0 },
      cont ? t('full.full-rest-a.actions.cmd.continue') : t('full.full-rest-a.actions.cmd.pause')
    );
  }

  /** 绕圈：以当前位置为圆心，半径/速度显式给出（服务端不放行 NaN/0）。 */
  function orbitHere(): void {
    const p = currentPos();
    if (p === null) {
      guidedNote = { key: 'full.full-rest-a.actions.note.noPosOrbit' };
      return;
    }
    const radius = Number(orbitRadius);
    const speed = Number(orbitSpeed);
    if (!Number.isFinite(radius) || radius === 0 || Math.abs(radius) < 5 || Math.abs(radius) > 500) {
      guidedNote = { key: 'full.full-rest-a.actions.note.radiusRange' };
      return;
    }
    if (!Number.isFinite(speed) || speed < 1 || speed > 30) {
      guidedNote = { key: 'full.full-rest-a.actions.note.speedRange' };
      return;
    }
    const ok = sendCommand(
      34,
      {
        param1: radius,
        param2: speed,
        param3: 0, // 机头朝圆心（ORBIT_YAW_BEHAVIOUR_HOLD_FRONT_TO_CIRCLE_CENTER）
        param4: 0, // 无限圈，直到手动停止
        param5: p.lat,
        param6: p.lon,
        param7: p.altMsl
      },
      t('full.full-rest-a.actions.cmd.orbit')
    );
    guidedNote = ok
      ? { key: 'full.full-rest-a.actions.note.orbitSent' }
      : { key: 'full.full-rest-a.actions.note.sendFailed' };
  }
</script>

<div class="ap">
  <div class="hdr">
    <span class="mode" style:color={modeColor(ap, mode)}>{seen ? modeName(ap, mode) : '—'}</span>
    <span class="grow"></span>
    <span class="arm" class:on={armed}>
      {armed ? t('full.full-rest-a.actions.arm.armed') : t('full.full-rest-a.actions.arm.disarmed')}
    </span>
  </div>
  <!-- 第二行放编号与中文注解：PX4 的模式名（ALTCTL / OFFBOARD）对普通用户不直观，
       而 custom_mode 是 main/sub 组合，光看十进制数字也认不出来 -->
  <div class="sub">
    {#if seen}
      <span class="mnum">{modeCodeText(ap, mode)}</span>
      {#if modeDetail(ap, mode) !== ''}<span class="mzh">{modeDetail(ap, mode)}</span>{/if}
    {:else}
      <span class="mnum">{t('full.full-rest-a.actions.noHeartbeat')}</span>
    {/if}
  </div>

  <div class="grid">
    {#each [...new Set(quick)] as m (m)}
      <button
        class="mb"
        class:cur={mode === m}
        disabled={busy || !seen}
        title={seen
          ? modeName(ap, m) +
            (modeDetail(ap, m) !== ''
              ? t('full.full-rest-a.actions.tooltip.detail', { detail: modeDetail(ap, m) })
              : '')
          : ''}
        onclick={() => setMode(m)}
      >
        {seen ? modeName(ap, m) : '—'}
      </button>
    {/each}
  </div>

  <div class="row">
    {#if armed}
      <button class="big warn" disabled={busy || !seen} onclick={() => setArmed(false)}>
        {t('full.full-rest-a.actions.arm.lock')}
      </button>
    {:else}
      <!-- 当前模式不允许解锁时禁用按钮：直接点会得 result=4，不如先说清楚 -->
      <button
        class="big ok"
        disabled={busy || !seen || !canArmInMode(ap, mode)}
        title={armBlockReason(ap, mode) || t('full.full-rest-a.actions.arm.tooltip')}
        onclick={() => setArmed(true)}
      >
        {t('full.full-rest-a.actions.arm.unlock')}
      </button>
    {/if}
    <label class="alt">
      {t('full.full-rest-a.actions.takeoffAlt')}
      <input
        type="text"
        inputmode="decimal"
        bind:value={takeoffAlt}
        onkeydown={(e) => {
          if (e.key === 'Enter') takeoff();
        }}
      />
      m
    </label>
    <button
      class="big"
      disabled={busy || !seen || !armed}
      onclick={takeoff}
      title={t('full.full-rest-a.actions.takeoff.title')}
    >
      {t('full.full-rest-a.actions.takeoff')}
    </button>
  </div>

  <div class="row">
    <!-- 返航的模式号按固件取：写死 6 在 PX4 上是 OFFBOARD（把控制权交给机载程序），飞机不会回来 -->
    <button class="big" disabled={busy || !seen} onclick={() => setMode(rtlMode(ap))}>
      {t('full.full-rest-a.actions.rtl')}
    </button>
    <button
      class="big"
      disabled={busy || !seen}
      onclick={() => sendCommand(21, {}, t('full.full-rest-a.actions.cmd.land'))}
    >
      {t('full.full-rest-a.actions.cmd.land')}
    </button>
    <button
      class="big"
      disabled={busy || !seen}
      onclick={() => sendCommand(300, {}, t('full.full-rest-a.actions.cmd.startMission'))}
    >
      {t('full.full-rest-a.actions.cmd.startMission')}
    </button>
  </div>

  <!-- 引导动作（对标 QGC Guided）：改高走位置目标（不排队），其余走命令队列 -->
  <div class="sec">{t('full.full-rest-a.actions.guided')}</div>
  <div class="row">
    <label class="alt">
      {t('full.full-rest-a.actions.guided.toAlt')}
      <input
        type="text"
        inputmode="decimal"
        bind:value={guidedAlt}
        onkeydown={(e) => {
          if (e.key === 'Enter') guidedChangeAlt();
        }}
      />
      m
    </label>
    <button class="big" disabled={busy || currentPos() === null} onclick={guidedChangeAlt}>
      {t('full.full-rest-a.actions.guided.changeAlt')}
    </button>
  </div>
  <div class="row">
    <button
      class="big"
      disabled={busy || !seen}
      onclick={() => pauseContinue(false)}
      title={t('full.full-rest-a.actions.pause.title')}
    >
      {t('full.full-rest-a.actions.pause')}
    </button>
    <button
      class="big"
      disabled={busy || !seen}
      onclick={() => pauseContinue(true)}
      title={t('full.full-rest-a.actions.continue.title')}
    >
      {t('full.full-rest-a.actions.continue')}
    </button>
    <button
      class="big"
      disabled={busy || !seen}
      onclick={setHomeHere}
      title={t('full.full-rest-a.actions.setHome.title')}
    >
      {t('full.full-rest-a.actions.setHome')}
    </button>
  </div>
  <div class="row">
    <label class="alt">
      {t('full.full-rest-a.actions.radius')}
      <input type="text" inputmode="decimal" bind:value={orbitRadius} />
      m
    </label>
    <label class="alt">
      {t('full.full-rest-a.actions.speed')}
      <input type="text" inputmode="decimal" bind:value={orbitSpeed} />
      m/s
    </label>
    <button
      class="big"
      disabled={busy || currentPos() === null || !armed}
      onclick={orbitHere}
      title={t('full.full-rest-a.actions.orbit.title')}
    >
      {t('full.full-rest-a.actions.orbit')}
    </button>
  </div>
  {#if guidedNote !== null}
    <div class="note dim">{uiText(guidedNote)}</div>
  {/if}

  {#if !seen}
    <div class="note warn">{t('full.full-rest-a.actions.note.noHeartbeatDisable')}</div>
  {:else if !armed}
    {#if !canArmInMode(ap, mode)}
      <!-- 上一轮实测：LAND 模式下点解锁会得 result=4，而当时的提示还写着"可以解锁"。
           这条放最前因为它决定了"现在能不能解锁"，比上一条命令的回执更重要。 -->
      <div class="note warn">{armBlockReason(ap, mode)}</div>
    {:else if sysStatus === 3}
      <div class="note">{t('full.full-rest-a.actions.note.standby')}</div>
    {:else}
      <div class="note">{t('full.full-rest-a.actions.note.sysStatus', { status: sysStatus })}</div>
    {/if}
  {/if}

  {#if busy}
    <div class="note run">{t('full.full-rest-a.camera.busy')}</div>
  {:else if lastText !== null}
    <div class="note dim">{uiText(lastText)}</div>
  {/if}
</div>

<style>
  .ap {
    height: 100%;
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px;
    font-size: 12px;
  }
  .hdr {
    display: flex;
    align-items: baseline;
    gap: 6px;
  }
  .mode {
    font-size: 20px;
    font-weight: 600;
    /* PX4 的名字更长（AUTO.MISSION / OFFBOARD），窄面板里要能截断而不是把"已解锁"挤掉 */
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .sub {
    display: flex;
    align-items: baseline;
    gap: 6px;
    flex-wrap: wrap;
    margin-top: -4px;
  }
  .mzh {
    color: #8aa4bb;
    font-size: 11px;
  }
  .mnum {
    color: #5d7486;
    font-size: 11px;
    font-family: ui-monospace, monospace;
  }
  .grow {
    flex: 1;
  }
  .arm {
    padding: 1px 8px;
    border-radius: 3px;
    font-size: 11px;
    background: #1d2a36;
    color: #8aa4bb;
  }
  .arm.on {
    background: #3a1d1d;
    color: #ff9b9b;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 4px;
  }
  .mb {
    padding: 6px 4px;
    background: #121c26;
    color: #cfe3f5;
    border: 1px solid #1d2a36;
    border-radius: 3px;
    font-size: 11px;
    cursor: pointer;
    /* AUTO.MISSION 这类长名在 4 列网格里放不下：截断 + title 显示全名 */
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .mb:hover:not(:disabled) {
    background: #182838;
    border-color: #2b3d4f;
  }
  .mb.cur {
    background: #16283a;
    border-color: #4aa3ff;
    color: #9fd0ff;
  }
  .mb:disabled,
  .big:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }
  .row {
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .big {
    flex: 1;
    padding: 8px 6px;
    background: #12202c;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 4px;
    font-size: 12px;
    cursor: pointer;
  }
  .big:hover:not(:disabled) {
    background: #182838;
  }
  .big.ok {
    background: #12301f;
    border-color: #1f5a35;
    color: #8ee9b0;
  }
  .big.warn {
    background: #3a1d1d;
    border-color: #5a2a2a;
    color: #ffb0b0;
  }
  .sec {
    color: #5d7486;
    font-size: 10px;
    letter-spacing: 0.08em;
    margin-top: 2px;
  }
  .alt {
    display: flex;
    align-items: center;
    gap: 4px;
    color: #8aa4bb;
    white-space: nowrap;
  }
  .alt input {
    width: 3.2rem;
    padding: 3px 4px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-family: ui-monospace, monospace;
  }
  .note {
    font-size: 11px;
    color: #8aa4bb;
  }
  .note.run {
    color: #ffb020;
  }
  .note.dim {
    color: #5d7486;
  }
  .note.warn {
    color: #d9a441;
  }

  @media (orientation: landscape) and (pointer: coarse) {
    .ap {
      overflow-y: auto;
      box-sizing: border-box;
    }
    .ap > * {
      flex-shrink: 0;
    }
  }
</style>
