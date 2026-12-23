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
  let lastText = $state('');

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
      lastText = l === null ? '' : describe(l.command, l.result, l.error, l.elapsedMs);
    }, REFRESH_MS);
    return () => window.clearInterval(timer);
  });

  function describe(cmd: number, result: number, error: string, ms: number): string {
    if (error !== '') return '失败：' + error;
    const name = RESULT_NAMES[result] ?? '未知(' + result + ')';
    return '命令 ' + cmd + ' → ' + name + ' · ' + Math.round(ms) + ' ms';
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
    sendCommand(176, { param1: 1, param2: c.param2, param3: c.param3 }, '切换到 ' + modeName(ap, next));
  }

  function setArmed(want: boolean): void {
    // COMPONENT_ARM_DISARM: param1 = 1 解锁 / 0 上锁；param2 = 21196 强制解锁（不支持）
    sendCommand(400, { param1: want ? 1 : 0 }, want ? '解锁' : '上锁');
  }

  function takeoff(): void {
    const alt = Number(takeoffAlt);
    if (!Number.isFinite(alt) || alt <= 0) return;
    sendCommand(22, { param1: 0, param7: alt }, '起飞到 ' + alt + ' m');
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
  let guidedNote = $state('');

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
      guidedNote = '没有定位数据，无法改高';
      return;
    }
    const alt = Number(guidedAlt);
    if (!Number.isFinite(alt) || alt < -10 || alt > 500) {
      guidedNote = '高度需在 -10..500 m（相对 home）';
      return;
    }
    const ok = sendRawFrame({ type: 'guided.goto', lat: p.lat, lon: p.lon, alt });
    if (ok) {
      setGuidedPending(p.lat, p.lon, alt);
      guidedNote = '已投递：保持当前位置，改高到 ' + alt + ' m';
    } else {
      guidedNote = '发送失败：链路不可用';
    }
  }

  /** 设 Home 为当前位置：param1=1，飞控用自身当前位置，不依赖遥测精度的坐标。 */
  function setHomeHere(): void {
    sendCommand(179, { param1: 1 }, '设 Home 为当前位置');
  }

  /** 暂停 / 继续任务：param1=0 暂停、1 继续。 */
  function pauseContinue(cont: boolean): void {
    sendCommand(193, { param1: cont ? 1 : 0 }, cont ? '继续任务' : '暂停任务');
  }

  /** 绕圈：以当前位置为圆心，半径/速度显式给出（服务端不放行 NaN/0）。 */
  function orbitHere(): void {
    const p = currentPos();
    if (p === null) {
      guidedNote = '没有定位数据，无法绕圈';
      return;
    }
    const radius = Number(orbitRadius);
    const speed = Number(orbitSpeed);
    if (!Number.isFinite(radius) || radius === 0 || Math.abs(radius) < 5 || Math.abs(radius) > 500) {
      guidedNote = '半径需为 ±5..500 m（负值 = 逆时针）';
      return;
    }
    if (!Number.isFinite(speed) || speed < 1 || speed > 30) {
      guidedNote = '切向速度需在 1..30 m/s';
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
      '围绕当前位置绕圈'
    );
    guidedNote = ok ? '已下发绕圈命令，等待飞控回执' : '发送失败：链路不可用';
  }
</script>

<div class="ap">
  <div class="hdr">
    <span class="mode" style:color={modeColor(ap, mode)}>{seen ? modeName(ap, mode) : '—'}</span>
    <span class="grow"></span>
    <span class="arm" class:on={armed}>{armed ? '已解锁' : '未解锁'}</span>
  </div>
  <!-- 第二行放编号与中文注解：PX4 的模式名（ALTCTL / OFFBOARD）对普通用户不直观，
       而 custom_mode 是 main/sub 组合，光看十进制数字也认不出来 -->
  <div class="sub">
    {#if seen}
      <span class="mnum">{modeCodeText(ap, mode)}</span>
      {#if modeDetail(ap, mode) !== ''}<span class="mzh">{modeDetail(ap, mode)}</span>{/if}
    {:else}
      <span class="mnum">没有心跳</span>
    {/if}
  </div>

  <div class="grid">
    {#each [...new Set(quick)] as m (m)}
      <button
        class="mb"
        class:cur={mode === m}
        disabled={busy || !seen}
        title={seen ? modeName(ap, m) + (modeDetail(ap, m) !== '' ? '（' + modeDetail(ap, m) + '）' : '') : ''}
        onclick={() => setMode(m)}
      >
        {seen ? modeName(ap, m) : '—'}
      </button>
    {/each}
  </div>

  <div class="row">
    {#if armed}
      <button class="big warn" disabled={busy || !seen} onclick={() => setArmed(false)}>上锁</button>
    {:else}
      <!-- 当前模式不允许解锁时禁用按钮：直接点会得 result=4，不如先说清楚 -->
      <button
        class="big ok"
        disabled={busy || !seen || !canArmInMode(ap, mode)}
        title={armBlockReason(ap, mode) || '解锁电机'}
        onclick={() => setArmed(true)}
      >
        解锁
      </button>
    {/if}
    <label class="alt">
      起飞高度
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
    <button class="big" disabled={busy || !seen || !armed} onclick={takeoff} title="需要先解锁">起飞</button>
  </div>

  <div class="row">
    <!-- 返航的模式号按固件取：写死 6 在 PX4 上是 OFFBOARD（把控制权交给机载程序），飞机不会回来 -->
    <button class="big" disabled={busy || !seen} onclick={() => setMode(rtlMode(ap))}>返航 (RTL)</button>
    <button class="big" disabled={busy || !seen} onclick={() => sendCommand(21, {}, '降落')}>降落</button>
    <button class="big" disabled={busy || !seen} onclick={() => sendCommand(300, {}, '开始任务')}>开始任务</button>
  </div>

  <!-- 引导动作（对标 QGC Guided）：改高走位置目标（不排队），其余走命令队列 -->
  <div class="sec">引导动作</div>
  <div class="row">
    <label class="alt">
      改高到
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
    <button class="big" disabled={busy || currentPos() === null} onclick={guidedChangeAlt}>改高</button>
  </div>
  <div class="row">
    <button
      class="big"
      disabled={busy || !seen}
      onclick={() => pauseContinue(false)}
      title="暂停当前任务，飞机保持位置"
    >
      暂停
    </button>
    <button class="big" disabled={busy || !seen} onclick={() => pauseContinue(true)} title="继续执行被暂停的任务">
      继续
    </button>
    <button
      class="big"
      disabled={busy || !seen}
      onclick={setHomeHere}
      title="把返航点设为飞控当前位置（未解锁时操作更安全）"
    >
      设 Home
    </button>
  </div>
  <div class="row">
    <label class="alt">
      半径
      <input type="text" inputmode="decimal" bind:value={orbitRadius} />
      m
    </label>
    <label class="alt">
      速度
      <input type="text" inputmode="decimal" bind:value={orbitSpeed} />
      m/s
    </label>
    <button
      class="big"
      disabled={busy || currentPos() === null || !armed}
      onclick={orbitHere}
      title="以当前位置为圆心绕圈；半径负值 = 逆时针。需要 GUIDED / OFFBOARD 模式"
    >
      绕圈
    </button>
  </div>
  {#if guidedNote !== ''}
    <div class="note dim">{guidedNote}</div>
  {/if}

  {#if !seen}
    <div class="note warn">还没有心跳 —— 没有心跳时所有动作都禁用</div>
  {:else if !armed}
    {#if !canArmInMode(ap, mode)}
      <!-- 上一轮实测：LAND 模式下点解锁会得 result=4，而当时的提示还写着"可以解锁"。
           这条放最前因为它决定了"现在能不能解锁"，比上一条命令的回执更重要。 -->
      <div class="note warn">{armBlockReason(ap, mode)}</div>
    {:else if sysStatus === 3}
      <div class="note">飞控处于 STANDBY，可以解锁</div>
    {:else}
      <div class="note">系统状态 {sysStatus}，解锁可能被拒（LED 闪烁模式可查原因）</div>
    {/if}
  {/if}

  {#if busy}
    <div class="note run">命令在途…（一次只允许一条）</div>
  {:else if lastText !== ''}
    <div class="note dim">{lastText}</div>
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
