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
  import { t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';

  /** 最近一条命令结果：存 key(+params) 以便切换语言后重新渲染。 */
  type UiText = { key: MessageKey; params?: Record<string, string | number> };
  function uiText(x: UiText | null): string {
    return x === null ? '' : t(x.key, x.params);
  }

  const px4 = $derived(isPx4Now());

  const REFRESH_MS = 400;

  let busy = $state(false);
  let lastText = $state<UiText | null>(null);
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
          ? { key: 'full.full-rest-a.camera.last.error', params: { error: l.error } }
          : {
              key: 'full.full-rest-a.camera.last.result',
              params: {
                command: l.command,
                result: RESULT_NAMES[l.result] ?? l.result,
                ms: Math.round(l.elapsedMs)
              }
            };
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
    sendCommand(203, { param6: 1 }, t('full.full-rest-a.camera.cmd.photo'));
  }

  /** DO_MOUNT_CONTROL: param1=pitch param2=roll param3=yaw param7=MAVLINK_TARGETING(2) */
  function point(): void {
    sendCommand(205, { param1: pitch, param2: roll, param3: yaw, param7: 2 }, t('full.full-rest-a.camera.cmd.point'));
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
    sendCommand(
      1000,
      { param1: v2Pitch, param2: v2Yaw, param5: flags, param7: dev },
      t('full.full-rest-a.camera.cmd.pointV2')
    );
  }

  /** ROI 指向经纬高（195）：坐标显式，缺一不可（服务端强校验）。 */
  function pointRoi(): void {
    const lat = Number(roiLat);
    const lon = Number(roiLon);
    const alt = Number(roiAlt);
    if (!Number.isFinite(lat) || !Number.isFinite(lon) || !Number.isFinite(alt)) return;
    sendCommand(195, { param5: lat, param6: lon, param7: alt }, t('full.full-rest-a.camera.cmd.roi'));
  }

  /** 按距离触发拍照（206）：距离 0 = 停止，param3=1 = 立即拍一张。 */
  function setTrigDist(): void {
    const dist = Number(trigDist);
    if (!Number.isFinite(dist) || dist < 0) return;
    sendCommand(
      206,
      { param1: dist },
      dist > 0 ? t('full.full-rest-a.camera.cmd.setTrig') : t('full.full-rest-a.camera.cmd.stopTrig')
    );
  }

  function shootNow(): void {
    sendCommand(206, { param1: 0, param3: 1 }, t('full.full-rest-a.camera.cmd.shootNow'));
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
    <b>{t('full.full-rest-a.camera.title')}</b>
    <span class="dim">{t('full.full-rest-a.camera.subtitle')}</span>
  </div>

  <div class="blk">
    <div class="bt">{t('full.full-rest-a.camera.block.camera')}</div>
    <div class="row">
      <button class="big" disabled={busy} onclick={shoot}>{t('full.full-rest-a.camera.cmd.photo')}</button>
      <span class="dim">{t('full.full-rest-a.camera.shots', { n: shots })}</span>
    </div>
    <div class="hint">
      {t('full.full-rest-a.camera.hint.digicamBefore')}<strong>DO_DIGICAM_CONTROL(param6=1)</strong>{t(
        'full.full-rest-a.camera.hint.digicamAfter'
      )}
      {#if px4}
        {t('full.full-rest-a.camera.hint.px4Before')}<code>TRIG_INTERFACE</code> / <code>TRIG_MODE</code> /
        <code>TRIG_ACT_TIME</code>{t('full.full-rest-a.camera.hint.px4After')}<code>CAM_TRIG_*</code>{t(
          'full.full-rest-a.camera.hint.px4Tail'
        )}
      {:else}
        {t('full.full-rest-a.camera.hint.apmBefore')}<code>CAM_TRIGG_TYPE</code> / <code>CAM_DURATION</code>{t(
          'full.full-rest-a.camera.hint.apmAfter'
        )}
      {/if}
    </div>
  </div>

  <div class="blk">
    <div class="bt">{t('full.full-rest-a.camera.block.gimbalLegacy')}</div>
    <div class="row">
      <label class="fld">
        <span>{t('full.full-rest-a.camera.field.pitch')}</span>
        <input type="range" min="-90" max="90" step="1" bind:value={pitch} />
        <b>{pitch}°</b>
      </label>
    </div>
    <div class="row">
      <label class="fld">
        <span>{t('full.full-rest-a.camera.field.roll')}</span>
        <input type="range" min="-45" max="45" step="1" bind:value={roll} />
        <b>{roll}°</b>
      </label>
    </div>
    <div class="row">
      <label class="fld">
        <span>{t('full.full-rest-a.camera.field.yaw')}</span>
        <input type="range" min="-180" max="180" step="1" bind:value={yaw} />
        <b>{yaw}°</b>
      </label>
    </div>
    <div class="row">
      <button class="big" disabled={busy} onclick={point}>{t('full.full-rest-a.camera.point')}</button>
      <button class="big" disabled={busy} onclick={neutral}>{t('full.full-rest-a.camera.neutral')}</button>
    </div>
    <div class="hint">
      {t('full.full-rest-a.camera.hint.legacyBefore')}<strong>
        {t('full.full-rest-a.camera.hint.legacyStrong')}
      </strong>{t('full.full-rest-a.camera.hint.legacyAfter')}
    </div>
  </div>

  <div class="blk">
    <div class="bt">{t('full.full-rest-a.camera.block.gimbalV2')}</div>
    <div class="row">
      <label class="fld">
        <span>{t('full.full-rest-a.camera.field.mode')}</span>
        <select bind:value={v2Mode}>
          <option value="follow">{t('full.full-rest-a.camera.option.follow')}</option>
          <option value="lock">{t('full.full-rest-a.camera.option.lock')}</option>
        </select>
      </label>
      <label class="fld">
        <span>{t('full.full-rest-a.camera.field.device')}</span>
        <input type="number" min="0" max="255" step="1" bind:value={v2Device} />
      </label>
    </div>
    <div class="row">
      <label class="fld">
        <span>{t('full.full-rest-a.camera.field.pitch')}</span>
        <input type="range" min="-90" max="90" step="1" bind:value={v2Pitch} />
        <b>{v2Pitch}°</b>
      </label>
    </div>
    <div class="row">
      <label class="fld">
        <span>{t('full.full-rest-a.camera.field.yaw')}</span>
        <input type="range" min="-180" max="180" step="1" bind:value={v2Yaw} />
        <b>{v2Yaw}°</b>
      </label>
    </div>
    <div class="row">
      <button class="big" disabled={busy} onclick={pointV2}>{t('full.full-rest-a.camera.pointV2')}</button>
    </div>
    <div class="hint">
      {t('full.full-rest-a.camera.hint.v2Before')}<strong>{t('full.full-rest-a.camera.hint.v2Strong')}</strong>{t(
        'full.full-rest-a.camera.hint.v2After'
      )}
    </div>
    <div class="att">
      <span>{t('full.full-rest-a.camera.livePose')}</span>
      {#if gimbalAtt}
        <b>R {gimbalAtt.roll.toFixed(0)}° · P {gimbalAtt.pitch.toFixed(0)}° · Y {gimbalAtt.yaw.toFixed(0)}°</b>
      {:else}
        <b class="dim">{t('full.full-rest-a.camera.noAttitude')}</b>
      {/if}
    </div>
  </div>

  <div class="blk">
    <div class="bt">{t('full.full-rest-a.camera.block.roi')}</div>
    <div class="row">
      <label class="fld">
        <span>{t('full.full-rest-a.rtk.field.lat')}</span><input type="number" step="0.00001" bind:value={roiLat} />
      </label>
      <label class="fld">
        <span>{t('full.full-rest-a.rtk.field.lon')}</span><input type="number" step="0.00001" bind:value={roiLon} />
      </label>
    </div>
    <div class="row">
      <label class="fld">
        <span>{t('full.full-rest-a.camera.field.roiAlt')}</span><input type="number" step="1" bind:value={roiAlt} />
      </label>
      <button class="big" disabled={busy} onclick={pointRoi}>{t('full.full-rest-a.camera.pointRoi')}</button>
    </div>
    <div class="hint">{t('full.full-rest-a.camera.hint.roi')}</div>
  </div>

  <div class="blk">
    <div class="bt">{t('full.full-rest-a.camera.block.trig')}</div>
    <div class="row">
      <label class="fld">
        <span>{t('full.full-rest-a.camera.field.interval')}</span><input
          type="number"
          min="0"
          max="10000"
          step="1"
          bind:value={trigDist}
        />
      </label>
      <button class="big" disabled={busy} onclick={setTrigDist}>{t('full.full-rest-a.camera.set')}</button>
      <button class="big" disabled={busy} onclick={shootNow}>{t('full.full-rest-a.camera.shootNow')}</button>
    </div>
    <div class="hint">
      {t('full.full-rest-a.camera.hint.trig')}
    </div>
  </div>

  {#if px4}
    <!-- PX4 没有 MNT_*：云台不进参数表，走 MAVLink 云台协议；只把拍照触发配置摆出来 -->
    <div class="blk">
      <div class="bt">{t('full.full-rest-a.camera.block.trigCfg')}</div>
      {#each [{ k: 'TRIG_MODE', v: trigMode }, { k: 'TRIG_INTERFACE', v: trigIface }, { k: 'TRIG_ACT_TIME', v: trigTime }] as r (r.k)}
        {#if r.v !== null}
          <div class="kv"><span>{r.k}</span><b>{r.v}</b></div>
        {/if}
      {/each}
      {#if trigMode === null && trigIface === null && trigTime === null}
        <div class="hint">
          {t('full.full-rest-a.camera.trigNone1')}<code>TRIG_*</code>{t('full.full-rest-a.camera.trigNone2')}<b>
            {t('full.full-rest-a.camera.trigNoneStrong')}
          </b>{t('full.full-rest-a.camera.trigNone3')}
        </div>
      {/if}
      <div class="hint">
        {t('full.full-rest-a.camera.hint.px4Gimbal1')}<code>DO_MOUNT_CONTROL</code>{t(
          'full.full-rest-a.camera.hint.px4Gimbal2'
        )}<code>GIMBAL_MANAGER_SET_ATTITUDE</code>{t('full.full-rest-a.camera.hint.px4Gimbal3')}
      </div>
    </div>
  {:else}
    <div class="blk">
      <div class="bt">{t('full.full-rest-a.camera.block.gimbalCfg')}</div>
      <div class="kv"><span>MNT_TYPE</span><b>{mntType ?? '—'}</b></div>
      <div class="kv"><span>MNT_DEFLT_MODE</span><b>{mntMode ?? '—'}</b></div>
      <div class="kv"><span>MNT_RC_IN_TILT</span><b>{servoMin ?? '—'}</b></div>
      <div class="kv"><span>MNT_STAB_TILT</span><b>{servoMax ?? '—'}</b></div>
    </div>
  {/if}

  {#if busy}
    <div class="note run">{t('full.full-rest-a.camera.busy')}</div>
  {:else if lastText !== null}
    <div class="note">{uiText(lastText)}</div>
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
