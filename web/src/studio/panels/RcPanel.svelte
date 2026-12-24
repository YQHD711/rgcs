<script lang="ts">
  /**
   * 遥控通道面板（对应 MP 的 Radio Calibration 页的实时条）。
   *
   * **为什么不加进 60 字段的遥测契约**：RC 通道只在调试/校准时看，
   * 为它扩契约（frames.md 加 8 个字段、protocol.rs、decode.ts 全要动）代价太大。
   * raw 通道本来就能订阅任意消息，直接订 RC_CHANNELS 即可，
   * 而且 raw 的限流（≤50 Hz）对看摇杆绰绰有余。
   */
  import RcCalibration from './RcCalibration.svelte';
  import { readPwm, type RcChannel } from '../rcCalibration';
  import PanelEditor from './dsl/PanelEditor.svelte';
  import { onMount } from 'svelte';
  import { dropWant, rawAt, rawStats, setWant, type RawEntry } from '../rawFeed';
  import { acquireParams, getParamValue } from '../paramsFeed';
  import { isPx4Now } from '../autopilotStore.svelte';
  import { PX4_RC_AXES } from '../../lib/paramNames';
  import { t, type MessageKey } from '../../lib/i18n/lang.svelte';

  const REFRESH_MS = 100;

  /** 当前是不是 PX4：只影响「从哪几个参数取 PWM 范围」与轴标签的参数名 */
  const px4 = $derived(isPx4Now());

  /**
   * 摇杆轴标签：通道号 → 轴名。
   *
   * 两边的**映射参数名不同**（ArduPilot 是 RCMAP_ROLL，PX4 是 RC_MAP_ROLL），
   * 但值都是「通道号」。把参数名差异收在这一张表里，界面逻辑不用分支。
   */
  const AXIS_KEYS: Record<string, MessageKey> = {
    RCMAP_ROLL: 'full.full-rest-b.rc.axis.roll',
    RCMAP_PITCH: 'full.full-rest-b.rc.axis.pitch',
    RCMAP_THROTTLE: 'full.full-rest-b.rc.axis.throttle',
    RCMAP_YAW: 'full.full-rest-b.rc.axis.yaw',
    RC_MAP_ROLL: 'full.full-rest-b.rc.axis.roll',
    RC_MAP_PITCH: 'full.full-rest-b.rc.axis.pitch',
    RC_MAP_THROTTLE: 'full.full-rest-b.rc.axis.throttle',
    RC_MAP_YAW: 'full.full-rest-b.rc.axis.yaw'
  };
  function axisLabel(param: string): string {
    return t(AXIS_KEYS[param] ?? 'full.full-rest-b.rc.axis.roll');
  }

  function axisMap(): { chan: number; text: string }[] {
    // PX4 的四个轴名**不在这里重抄**：PX4_RC_AXES 与 PX4_RC_MAP 共用同一份参数名，
    // 并由 scripts/check-px4-params.mjs 校验它们存在于 data/px4-params-1.18.txt。
    const pairs: { param: string; text: string }[] = px4
      ? PX4_RC_AXES.map((a) => ({ param: a.param, text: axisLabel(a.param) }))
      : [
          { param: 'RCMAP_ROLL', text: t('full.full-rest-b.rc.axis.roll') },
          { param: 'RCMAP_PITCH', text: t('full.full-rest-b.rc.axis.pitch') },
          { param: 'RCMAP_THROTTLE', text: t('full.full-rest-b.rc.axis.throttle') },
          { param: 'RCMAP_YAW', text: t('full.full-rest-b.rc.axis.yaw') }
        ];
    const out: { chan: number; text: string }[] = [];
    for (const p of pairs) {
      const v = getParamValue(p.param);
      if (v !== null && v > 0) out.push({ chan: v, text: p.text });
    }
    return out;
  }

  let locked = $state(false);
  let chans = $state<RcChannel[]>([]);
  let lastSeenMs = $state(0);
  let now = $state(0);
  let rssi = $state<number | null>(null);
  /** 通道号 → 轴名（横滚/俯仰/油门/偏航），来自 RCMAP_* 或 RC_MAP_* */
  let axes = $state<{ chan: number; text: string }[]>([]);

  /** 从最新一条 RC_CHANNELS 里取 chanN_raw */
  function findLatest(): RawEntry | null {
    const n = rawStats.buffered;
    for (let i = n - 1; i >= 0; i--) {
      const e = rawAt(i);
      if (!e || e.id <= lastId) break;
      if (e.msg === 'RC_CHANNELS' && e.compid === 1) return e;
    }
    return null;
  }

  function readChannels(e: RawEntry): void {
    chans = readPwm(e.fields, getParamValue);
    const r = e.fields['rssi'];
    rssi = typeof r === 'number' && r >= 0 && r < 255 ? r : null;
    lastSeenMs = performance.now();
    axes = axisMap();
  }

  let lastId = 0;

  let {
    panelId,
    editing
  }: {
    config: Record<string, unknown>;
    panelId: string;
    editing: boolean;
    updateConfig: (patch: Record<string, unknown>) => void;
  } = $props();

  onMount(() => {
    // 参数也要拉：PWM 范围与轴映射都在参数里（RC1_* / RCMAP_* / RC_MAP_*）
    const releaseParams = acquireParams();
    // 只要这一种消息：订阅列表越窄，同样的带宽下刷新越快。
    // 注意这是**并集**订阅（rawFeed.setWant）——别的面板要更多消息时我们一起收，
    // 面板自己只挑 RC_CHANNELS 用。
    const WANT_ID = 'rc-panel-' + panelId;
    lastId = rawAt(rawStats.buffered - 1)?.id ?? 0;
    setWant(WANT_ID, ['RC_CHANNELS'], 20);
    const timer = window.setInterval(() => {
      now = performance.now();
      const e = findLatest();
      if (e !== null) {
        lastId = e.id;
        readChannels(e);
      }
      // 语言切换时轴标签也要跟着变（即使没有新帧）
      axes = axisMap();
    }, REFRESH_MS);
    return () => {
      window.clearInterval(timer);
      dropWant(WANT_ID);
      releaseParams();
    };
  });

  /** 超过 2 秒没更新就算断开（飞控停止发 RC_CHANNELS 通常意味着遥控丢了） */
  const stale = $derived(lastSeenMs > 0 && now - lastSeenMs > 2000);
</script>

<div class="rc">
  <RcCalibration {chans} {px4} {now} {lastSeenMs} {axes} bind:locked />
  <div class="status">
    {#if !lastSeenMs}{t('full.full-rest-b.rc.waiting')}{:else if stale}{t('full.full-rest-b.rc.signalLost')}{:else}
      {t('full.full-rest-b.rc.liveInputs', { count: chans.length })}{rssi !== null
        ? t('full.full-rest-b.rc.rssiSuffix', { rssi })
        : ''}
    {/if}
  </div>
  {#if !locked}
    <details>
      <summary>{t('full.full-rest-b.rc.manualMap')}</summary>
      <div class="parameters">
        <PanelEditor config={{ def: 'rc-input' }} panelType="def-rc-input" {panelId} {editing} />
      </div>
    </details>
  {/if}
</div>

<style>
  .rc {
    height: 100%;
    box-sizing: border-box;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
  }
  .status {
    color: #91acbf;
    margin-bottom: 8px;
  }
  summary {
    cursor: pointer;
    color: #9cc6df;
  }
  .parameters {
    height: 440px;
  }
</style>
