<script lang="ts">
  /**
   * 相机 / 云台面板（对应 MP 的 Camera Gimbal 页）。
   *
   * 命令（白名单同步，见 proto/command.md §2.9）：
   *   203 DO_DIGICAM_CONTROL        触发一次拍照（legacy 快门）
   *   205 DO_MOUNT_CONTROL          legacy 云台指向（MAVLINK_TARGETING）
   *   1000 DO_GIMBAL_MANAGER_PITCHYAW 云台 v2 角度（PX4 / MAVLink 云台协议）
   *   195 DO_SET_ROI_LOCATION       相机/云台指向指定经纬高
   *   206 DO_SET_CAM_TRIGG_DIST     按距离自动拍照（含立即触发一次）
   *
   * 云台 v2 姿态回读走 raw 通道的 GIMBAL_DEVICE_ATTITUDE_STATUS(285)，四元数在前端
   * 转欧拉角显示。没收到不报错，只显示「—」——不是每套云台都上报姿态。
   *
   * 不做预置位/RC 跟随模式：那些依赖 RC 通道映射或飞控内部状态机，地面站只能设参数。
   *
   * **固件差异（PX4）**：拍照/云台命令都是 MAVLink 标准，两套固件都收；但「配置在
   * 哪」完全不同 —— PX4 没有 `CAM_TRIG_*` / `MNT_*`，拍照走 `TRIG_*`
   * （TRIG_INTERFACE / TRIG_MODE / TRIG_ACT_TIME），云台走 MAVLink 云台协议 v2。
   */
  import { onMount } from 'svelte';
  import { RESULT_NAMES, commandState, isBusy, sendCommand } from '../commandFeed';
  import { acquireParams, getParamValue } from '../paramsFeed';
  import { isPx4Now } from '../autopilotStore.svelte';
  import { addRawObserver, dropWant, setWant } from '../rawFeed.ts';
  import { gimbalEulerFromFrame, GIMBAL_ATT_MSG } from '../gimbalAttitude.ts';
  import type { RawFrame } from '../../lib/decode.ts';

  const px4 = $derived(isPx4Now());

  const REFRESH_MS = 400;

  let busy = $state(false);
  let lastText = $state('');
  let shots = $state(0);

  // 云台角度（MAVLink 约定：pitch 正朝下、负朝上，单位度）
  let pitch = $state(0);
  let roll = $state(0);
  let yaw = $state(0);

  /** 从参数读出来的云台能力（只读展示，改这些要去参数面板） */
  let mntType = $state<number | null>(null);
  let mntMode = $state<number | null>(null);
  let servoMin = $state<number | null>(null);
  let servoMax = $state<number | null>(null);

  /** PX4 的拍照触发配置（没有 MNT_*，只有 TRIG_*） */
  let trigMode = $state<number | null>(null);
  let trigIface = $state<number | null>(null);
  let trigTime = $state<number | null>(null);

  // ---- 云台 v2（1000）----
  // GIMBAL_MANAGER_FLAGS bit0=ROLL_LOCK bit1=PITCH_LOCK bit2=YAW_LOCK bit3=FOLLOW
  // 角度模式常用：LOCK（2|4=6，相对世界 horizon / 绝对北）或 FOLLOW（8，相对机体）。
  let v2Mode = $state<'follow' | 'lock'>('follow');
  let v2Pitch = $state(0);
  let v2Yaw = $state(0);
  let v2Device = $state('0');

  // ---- ROI（195）----
  let roiLat = $state('');
  let roiLon = $state('');
  let roiAlt = $state('0');

  // ---- 距离触发（206）----
  let trigDist = $state('30');

  // ---- 姿态回读（GIMBAL_DEVICE_ATTITUDE_STATUS 285）----
  let gimbalAtt = $state<{ pitch: number; yaw: number; roll: number; ok: boolean } | null>(null);
  const WANT_ID = 'camera-gimbal-att';
  let unObserver: (() => void) | null = null;

  function refresh(): void {
    busy = isBusy();
    const l = commandState.last;
    if (l !== null) {
      lastText =
        l.error !== ''
          ? '失败：' + l.error
          : '命令 ' +
            l.command +
            ' → ' +
            (RESULT_NAMES[l.result] ?? l.result) +
            ' · ' +
            Math.round(l.elapsedMs) +
            ' ms';
      if (l.command === 203 && l.result === 0 && l.error === '') shots++;
    }
    mntType = getParamValue('MNT_TYPE');
    mntMode = getParamValue('MNT_DEFLT_MODE');
    servoMin = getParamValue('MNT_RC_IN_TILT');
    servoMax = getParamValue('MNT_STAB_TILT');
    trigMode = getParamValue('TRIG_MODE');
    trigIface = getParamValue('TRIG_INTERFACE');
    trigTime = getParamValue('TRIG_ACT_TIME');
  }

  /** 消费云台姿态 raw 帧；返回是否为本模块关心的消息。 */
  function ingestGimbalFrame(frame: RawFrame): boolean {
    const e = gimbalEulerFromFrame(frame);
    if (e !== null) gimbalAtt = { ...e, ok: true };
    return frame.msg === GIMBAL_ATT_MSG;
  }

  /** DO_DIGICAM_CONTROL: param6=1 表示"立即拍摄"（其余参数留 0 由相机默认决定） */
  function shoot(): void {
    sendCommand(203, { param6: 1 }, '拍照');
  }

  /** DO_MOUNT_CONTROL: param1=pitch param2=roll param3=yaw param7=MAVLINK_TARGETING(2) */
  function point(): void {
    sendCommand(205, { param1: pitch, param2: roll, param3: yaw, param7: 2 }, '云台指向');
  }

  /** 中性位置：pitch=0 表示水平（ArduPilot 的 MNT_NEUTRAL_* 通常也是这个值） */
  function neutral(): void {
    pitch = 0;
    roll = 0;
    yaw = 0;
    point();
  }

  /**
   * 云台 v2 角度指向（1000）。
   * MAVLink v2 约定 pitch 正朝上、yaw 正朝右（与 legacy 205 的 pitch 正朝下相反），
   * 所以这里的 pitch 输入框语义与上面 legacy 区不同，UI 会分别标注。
   * flags: follow=8（相对机体），lock=2|4=6（相对世界）。
   */
  function pointV2(): void {
    const dev = Number(v2Device);
    const flags = v2Mode === 'lock' ? 6 : 8;
    sendCommand(1000, { param1: v2Pitch, param2: v2Yaw, param5: flags, param7: dev }, '云台 v2 指向');
  }

  /** ROI 指向经纬高（195）：坐标显式，缺一不可（服务端强校验）。 */
  function pointRoi(): void {
    const lat = Number(roiLat);
    const lon = Number(roiLon);
    const alt = Number(roiAlt);
    if (!Number.isFinite(lat) || !Number.isFinite(lon) || !Number.isFinite(alt)) return;
    sendCommand(195, { param5: lat, param6: lon, param7: alt }, 'ROI 指向');
  }

  /** 按距离触发拍照（206）：距离 0 = 停止，param3=1 = 立即拍一张。 */
  function setTrigDist(): void {
    const dist = Number(trigDist);
    if (!Number.isFinite(dist) || dist < 0) return;
    sendCommand(206, { param1: dist }, dist > 0 ? '设置触发距离' : '停止距离触发');
  }

  function shootNow(): void {
    sendCommand(206, { param1: 0, param3: 1 }, '立即拍照');
  }

  onMount(() => {
    const release = acquireParams();
    const timer = window.setInterval(refresh, REFRESH_MS);
    refresh();
    // 云台姿态回读只在面板打开时订阅 raw，关闭即退订（避免无谓带宽）。
    setWant(WANT_ID, [GIMBAL_ATT_MSG], 10);
    unObserver = addRawObserver((_entry, frame) => ingestGimbalFrame(frame));
    return () => {
      window.clearInterval(timer);
      dropWant(WANT_ID);
      if (unObserver !== null) {
        unObserver();
        unObserver = null;
      }
      release();
    };
  });
</script>

<div class="cg">
  <div class="hdr">
    <b>相机 / 云台</b>
    <span class="dim">拍照 · 云台 v2 · ROI · 距离触发</span>
  </div>

  <div class="blk">
    <div class="bt">相机</div>
    <div class="row">
      <button class="big" disabled={busy} onclick={shoot}>拍照</button>
      <span class="dim">本次会话已触发 {shots} 次</span>
    </div>
    <div class="hint">
      下发 <strong>DO_DIGICAM_CONTROL(param6=1)</strong>。
      {#if px4}
        拍照方式由 <code>TRIG_INTERFACE</code> / <code>TRIG_MODE</code> /
        <code>TRIG_ACT_TIME</code> 决定（PX4 没有 <code>CAM_TRIG_*</code>）。未接相机时飞控仍回 result=0，但不会成像。
      {:else}
        需飞控侧配置 <code>CAM_TRIGG_TYPE</code> / <code>CAM_DURATION</code>，且相机接好快门线。 未接相机时飞控仍回
        result=0，但不会成像。
      {/if}
    </div>
  </div>

  <div class="blk">
    <div class="bt">云台（MAVLINK_TARGETING）</div>
    <div class="row">
      <label class="fld">
        <span>俯仰</span>
        <input type="range" min="-90" max="90" step="1" bind:value={pitch} />
        <b>{pitch}°</b>
      </label>
    </div>
    <div class="row">
      <label class="fld">
        <span>横滚</span>
        <input type="range" min="-45" max="45" step="1" bind:value={roll} />
        <b>{roll}°</b>
      </label>
    </div>
    <div class="row">
      <label class="fld">
        <span>偏航</span>
        <input type="range" min="-180" max="180" step="1" bind:value={yaw} />
        <b>{yaw}°</b>
      </label>
    </div>
    <div class="row">
      <button class="big" disabled={busy} onclick={point}>指向</button>
      <button class="big" disabled={busy} onclick={neutral}>回中</button>
    </div>
    <div class="hint">
      俯仰遵循 MAVLink 约定：<strong>正数朝下</strong>。超出 ±90°/±45°/±180°
      的值会被服务端拒绝，防止云台顶到机械限位堵转。
    </div>
  </div>

  <div class="blk">
    <div class="bt">云台 v2（DO_GIMBAL_MANAGER_PITCHYAW · 1000）</div>
    <div class="row">
      <label class="fld">
        <span>模式</span>
        <select bind:value={v2Mode}>
          <option value="follow">FOLLOW（相对机体）</option>
          <option value="lock">LOCK（相对世界）</option>
        </select>
      </label>
      <label class="fld">
        <span>设备</span>
        <input type="number" min="0" max="255" step="1" bind:value={v2Device} />
      </label>
    </div>
    <div class="row">
      <label class="fld">
        <span>俯仰</span>
        <input type="range" min="-90" max="90" step="1" bind:value={v2Pitch} />
        <b>{v2Pitch}°</b>
      </label>
    </div>
    <div class="row">
      <label class="fld">
        <span>偏航</span>
        <input type="range" min="-180" max="180" step="1" bind:value={v2Yaw} />
        <b>{v2Yaw}°</b>
      </label>
    </div>
    <div class="row">
      <button class="big" disabled={busy} onclick={pointV2}>v2 指向</button>
    </div>
    <div class="hint">
      v2 约定 pitch <strong>正朝上</strong>（与上面 legacy 区相反），yaw 正朝右。设备 0 = 所有云台。只支持角度模式；角度
      ±180° 由服务端校验。
    </div>
    <div class="att">
      <span>实时姿态</span>
      {#if gimbalAtt}
        <b>R {gimbalAtt.roll.toFixed(0)}° · P {gimbalAtt.pitch.toFixed(0)}° · Y {gimbalAtt.yaw.toFixed(0)}°</b>
      {:else}
        <b class="dim">未收到 GIMBAL_DEVICE_ATTITUDE_STATUS</b>
      {/if}
    </div>
  </div>

  <div class="blk">
    <div class="bt">ROI 指向（DO_SET_ROI_LOCATION · 195）</div>
    <div class="row">
      <label class="fld"><span>纬度</span><input type="number" step="0.00001" bind:value={roiLat} /></label>
      <label class="fld"><span>经度</span><input type="number" step="0.00001" bind:value={roiLon} /></label>
    </div>
    <div class="row">
      <label class="fld"><span>海拔 m</span><input type="number" step="1" bind:value={roiAlt} /></label>
      <button class="big" disabled={busy} onclick={pointRoi}>指向该点</button>
    </div>
    <div class="hint">让云台/相机持续指向一个地面目标。经纬高必须都填（缺省会被服务端拒绝，避免指向 (0,0)）。</div>
  </div>

  <div class="blk">
    <div class="bt">距离触发拍照（DO_SET_CAM_TRIGG_DIST · 206）</div>
    <div class="row">
      <label class="fld">
        <span>间隔 m</span><input type="number" min="0" max="10000" step="1" bind:value={trigDist} />
      </label>
      <button class="big" disabled={busy} onclick={setTrigDist}>设置</button>
      <button class="big" disabled={busy} onclick={shootNow}>立即拍</button>
    </div>
    <div class="hint">
      每飞过设定距离自动拍一张；填 0 = 停止自动触发。「立即拍」不依赖快门线参数， 走 param3=1 触发一次。
    </div>
  </div>

  {#if px4}
    <!-- PX4 没有 MNT_*：云台不进参数表，走 MAVLink 云台协议；只把拍照触发配置摆出来 -->
    <div class="blk">
      <div class="bt">拍照触发配置（只读，改去参数面板）</div>
      {#each [{ k: 'TRIG_MODE', v: trigMode }, { k: 'TRIG_INTERFACE', v: trigIface }, { k: 'TRIG_ACT_TIME', v: trigTime }] as r (r.k)}
        {#if r.v !== null}
          <div class="kv"><span>{r.k}</span><b>{r.v}</b></div>
        {/if}
      {/each}
      {#if trigMode === null && trigIface === null && trigTime === null}
        <div class="hint">
          这台飞控没有 <code>TRIG_*</code> 参数：PX4 只为<b>启用了触发模块</b>的机型生成它们。
        </div>
      {/if}
      <div class="hint">
        PX4 的云台不走参数：用 <code>DO_MOUNT_CONTROL</code> 或 MAVLink 云台协议 v2 （<code>
          GIMBAL_MANAGER_SET_ATTITUDE
        </code>）。上面的「指向」发的是前者。
      </div>
    </div>
  {:else}
    <div class="blk">
      <div class="bt">云台配置（只读，改去参数面板）</div>
      <div class="kv"><span>MNT_TYPE</span><b>{mntType ?? '—'}</b></div>
      <div class="kv"><span>MNT_DEFLT_MODE</span><b>{mntMode ?? '—'}</b></div>
      <div class="kv"><span>MNT_RC_IN_TILT</span><b>{servoMin ?? '—'}</b></div>
      <div class="kv"><span>MNT_STAB_TILT</span><b>{servoMax ?? '—'}</b></div>
    </div>
  {/if}

  {#if busy}
    <div class="note run">命令在途…（一次只允许一条）</div>
  {:else if lastText !== ''}
    <div class="note">{lastText}</div>
  {/if}
</div>

<style>
  .cg {
    height: 100%;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .hdr {
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .blk {
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 8px;
  }
  .bt {
    font-size: 11px;
    color: #4aa3ff;
    margin-bottom: 6px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 6px;
  }
  .fld {
    display: flex;
    align-items: center;
    gap: 6px;
    color: #8aa4bb;
    flex: 1;
  }
  .fld input[type='range'] {
    flex: 1;
  }
  .fld input[type='number'],
  .fld select {
    flex: 1;
    min-width: 0;
    padding: 3px 5px;
    background: #0b131a;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
  }
  .att {
    display: flex;
    justify-content: space-between;
    gap: 8px;
    margin-top: 6px;
    padding-top: 6px;
    border-top: 1px solid #16222d;
    font-size: 11px;
  }
  .att span {
    color: #5d7486;
  }
  .att b {
    color: #00e5c0;
    font-family: ui-monospace, monospace;
  }
  .att b.dim {
    color: #5d7486;
    font-weight: normal;
  }
  .fld b {
    color: #c9d7e2;
    font-family: ui-monospace, monospace;
    min-width: 3rem;
    text-align: right;
  }
  .big {
    flex: 1;
    padding: 7px;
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
  .hint {
    font-size: 11px;
    color: #5d7486;
    line-height: 1.6;
  }
  .kv {
    display: flex;
    justify-content: space-between;
    font-size: 11px;
    line-height: 1.7;
  }
  .kv span {
    color: #8aa4bb;
  }
  .kv b {
    color: #c9d7e2;
    font-family: ui-monospace, monospace;
  }
  .note {
    font-size: 11px;
    color: #8aa4bb;
  }
  .note.run {
    color: #ffb020;
  }
</style>
