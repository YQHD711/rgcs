<script lang="ts">
  import { onMount } from 'svelte';
  import { isPx4Now } from '../autopilotStore.svelte';
  import { calibrationBlock, calibrationCommand } from '../calibrationGuard';
  import { acquireParams, getParamValue, shortestF32 } from '../paramsFeed';
  import { RESULT_NAMES, commandState, isBusy } from '../commandFeed';
  import { isPx4, readAutopilot } from '../../lib/vehicleMode';
  import { currentLocale, t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';
  // 校准命令**只能**从这里构造：参数位写错就是另一件事，而界面上看不出来。
  import { CAL_CMD, DO_START_MAG_CAL, preflightParams, startMagCalParams } from '../../lib/calibProtocol';
  //
  // 引导面板：它们各自是自包含的（有自己的「开始校准」按钮、STATUSTEXT 解析、
  // 姿态/覆盖绘制）。这里只做入口，点开就展开，不重复实现一遍。
  import AccelCalibPanel from './AccelCalibPanel.svelte';
  import CompassCalibPanel from './CompassCalibPanel.svelte';
  // 校准后重启飞控是这一步的常规收尾（罗盘尤其），就地给按钮省一次找入口
  import RebootButton from './RebootButton.svelte';
  // 配置区直接复用声明式渲染器：一份 defs/*.json 驱动，写入走 params.set
  import PanelEditor from './dsl/PanelEditor.svelte';

  /**
   * 每份 def 的 config 对象必须**稳定**：模板里现写 { def: 'x' } 每次渲染都是新对象，
   * 会让子组件反复重建（面板内有输入框，重建会丢焦点）。
   */
  const DEF_CFG: Record<string, Record<string, unknown>> = {
    compass: { def: 'compass' },
    airspeed: { def: 'airspeed' },
    battery: { def: 'battery' },
    orientation: { def: 'orientation' }
  };

  const REFRESH_MS = 400;

  interface Item {
    key: string;
    nameKey: MessageKey;
    /** 判断是否已校准：任一参数非零即认为校准过 */
    probes: string[];
    /** 触发用的命令与参数 */
    cmd: number;
    params: Record<string, number>;
    /** 物理步骤提示（做不到的部分，如实写） */
    physicalKey: MessageKey;
    /**
     * 判定方向：
     *   'nonzero' —— 校准后写入非零偏移（加速度计、罗盘）
     *   'zero'    —— 校准后应接近 0（水平微调：trim 为 0 表示"不需要修正"）
     * 第一版把水平微调也按 nonzero 判，于是 trim=0 被读成"未校准"——判反了。
     */
    polarity: 'nonzero' | 'zero';
    done: boolean | null;
    /**
     * 状态标签的可选改写。
     *
     * 空速计这一类「装了/没装」不等于「校了/没校」——直接显示「已校准」会骗人。
     * 所以文案由数据本身决定，而不是由 probe 的极性决定。
     */
    doneLabelKey?: MessageKey;
    undoneLabelKey?: MessageKey;
    /**
     * 这一项没有「开始校准」命令，只有状态和配置。
     *
     * 电池就是这样：飞控没有对应的 MAV_CMD，校准=按实测电压改分压比，
     * 那是参数写入而不是命令。给一个点了没反应的按钮不如不给。
     */
    noTrigger?: boolean;
    /**
     * 不判状态、也不显示「已校准/未校准」的项。
     *
     * 安装朝向就是这种：AHRS_ORIENTATION = 0 表示正装，那是**合法配置**，
     * 按「非零才算配置过」判会把它显示成「未配置」——直接误导用户去乱改。
     */
    noState?: boolean;
    /**
     * 这项对应的**声明式配置定义**（defs/<id>.json）。
     *
     * 校准和配置是同一件事的两半：校完还要改安装朝向、偏角、融合开关。
     * 以前它们在面板栏里是两个独立面板（「传感器校准」和「罗盘」各占一栏），
     * 用户得来回切。现在配置直接展开在这一项下面，参数写入仍走同一套
     * params.set 串行队列（渲染器是 dsl/PanelEditor，声明式，没有重复代码）。
     */
    def?: string;
    /** 配置区那一行说明（每项不同，别用一句通用文案糊过去） */
    cfgHintKey?: MessageKey;
    /**
     * PX4 的对应项。**没有就说明这个传感器 PX4 上不通过这个面板校**。
     *
     * 参数名依据真机实测（PX4 1.18）：
     * ```
     * CAL_ACC0_ID  = 6946826   <- 校准过就是非零的设备 ID
     * CAL_GYRO0_ID = 6684682
     * CAL_MAG0_ID  = 396321
     * SENS_BOARD_X_OFF = 0.5517（水平微调，弧度）
     * ```
     * 命令都是 `PREFLIGHT_CALIBRATION`(241)，只是 param 位不同（照 QGC 的
     * `Vehicle::startCalibration`）：
     * ```
     * param1 = 陀螺   param2 = 罗盘   param3 = 气压/空速
     * param5 = 1 加速度计六面    param5 = 2 水平
     * param6 = 2 空速（PX4）
     * ```
     * **param6 = 1 是 ArduPilot 的「罗盘电机干扰」，param7 = 1 是 ESC 电调校准**——
     * 这两个位曾经被当成加速度计和罗盘用过，界面上完全看不出来。
     */
    px4?: {
      probes: string[];
      cmd: number;
      params: Record<string, number>;
      physicalKey: MessageKey;
      polarity: 'nonzero' | 'zero';
    };
  }

  /**
   * 参数名依据 ArduPilot 的校准存储位置：
   *   加速度计 INS_ACCOFFS_*（校准后写入非零偏移）
   *   罗盘     COMPASS_OFS_*（同上）
   *   水平     AHRS_TRIM_*（微调量，接近 0 才算"已调平"）
   */
  const ITEMS: Item[] = [
    {
      key: 'orientation',
      nameKey: 'full.full-rest-a.calib.name.orientation',
      // 「正装 = 0」本身就是合法配置，所以这一项不判状态：
      // 按「非零才算配置过」会把默认的正装显示成「未配置」，把人骗去乱改。
      probes: [],
      cmd: 0,
      params: {},
      physicalKey: 'full.full-rest-a.calib.physical.orientation',
      polarity: 'nonzero',
      done: null,
      noTrigger: true,
      noState: true,
      def: 'orientation',
      cfgHintKey: 'full.full-rest-a.calib.cfgHint.orientation',
      px4: {
        probes: [],
        cmd: 0,
        params: {},
        physicalKey: 'full.full-rest-a.calib.physical.orientationPx4',
        polarity: 'nonzero'
      }
    },
    {
      key: 'accel',
      nameKey: 'full.full-rest-a.calib.name.accel',
      probes: ['INS_ACCOFFS_X', 'INS_ACCOFFS_Y', 'INS_ACCOFFS_Z'],
      cmd: CAL_CMD,
      // 六面加速度计：param5 = 1（QGC 的 CalibrationAccel）
      params: preflightParams('accel6'),
      physicalKey: 'full.full-rest-a.calib.physical.accel',
      polarity: 'nonzero',
      done: null,
      px4: {
        probes: ['CAL_ACC0_ID'],
        cmd: CAL_CMD,
        params: preflightParams('accel6'),
        physicalKey: 'full.full-rest-a.calib.physical.accelPx4',
        polarity: 'nonzero'
      }
    },
    {
      key: 'compass',
      nameKey: 'full.full-rest-a.calib.name.compass',
      probes: ['COMPASS_OFS_X', 'COMPASS_OFS_Y', 'COMPASS_OFS_Z'],
      // ArduPilot 的罗盘校准是 DO_START_MAG_CAL(42424)：param1 = 罗盘掩码，param3 = 完成后保存
      cmd: DO_START_MAG_CAL,
      params: startMagCalParams(1),
      physicalKey: 'full.full-rest-a.calib.physical.compass',
      polarity: 'nonzero',
      done: null,
      // 罗盘的安装朝向、偏角、融合开关都在这一份定义里（原「罗盘」声明式面板）
      def: 'compass',
      cfgHintKey: 'full.full-rest-a.calib.cfgHint.compass',
      px4: {
        probes: ['CAL_MAG0_ID'],
        cmd: CAL_CMD,
        params: preflightParams('mag'),
        physicalKey: 'full.full-rest-a.calib.physical.compassPx4',
        polarity: 'nonzero'
      }
    },
    {
      key: 'level',
      nameKey: 'full.full-rest-a.calib.name.level',
      probes: ['AHRS_TRIM_X', 'AHRS_TRIM_Y'],
      cmd: CAL_CMD,
      // 水平：param5 = 2（不是 param6！）
      params: preflightParams('level'),
      physicalKey: 'full.full-rest-a.calib.physical.level',
      polarity: 'zero',
      done: null,
      px4: {
        // PX4 把水平微调存成 SENS_BOARD_X_OFF / Y_OFF（弧度），校准后接近 0 表示不用修正
        probes: ['SENS_BOARD_X_OFF', 'SENS_BOARD_Y_OFF'],
        cmd: CAL_CMD,
        params: preflightParams('level'),
        physicalKey: 'full.full-rest-a.calib.physical.level',
        polarity: 'zero'
      }
    },
    {
      key: 'gyro',
      nameKey: 'full.full-rest-a.calib.name.gyro',
      // ArduPilot 没有单独的「陀螺校准」参数（开机自校），所以这一项只对 PX4 有意义
      probes: [],
      cmd: CAL_CMD,
      params: preflightParams('gyro'),
      physicalKey: 'full.full-rest-a.calib.physical.gyro',
      polarity: 'nonzero',
      done: null,
      px4: {
        probes: ['CAL_GYRO0_ID'],
        cmd: CAL_CMD,
        params: preflightParams('gyro'),
        physicalKey: 'full.full-rest-a.calib.physical.gyro',
        polarity: 'nonzero'
      }
    },
    {
      key: 'airspeed',
      nameKey: 'full.full-rest-a.calib.name.airspeed',
      // ARSPD_TYPE != 0 只表示「装了空速计」，不代表校准过 —— 文案里要写清
      probes: ['ARSPD_TYPE'],
      cmd: CAL_CMD,
      // ArduPilot 的气压/空速共用 param3（QGC: CalibrationAPMPressureAirspeed）
      params: preflightParams('apmAirspeed'),
      physicalKey: 'full.full-rest-a.calib.physical.airspeed',
      polarity: 'nonzero',
      done: null,
      doneLabelKey: 'full.full-rest-a.calib.done.airspeed',
      undoneLabelKey: 'full.full-rest-a.calib.undone.airspeed',
      def: 'airspeed',
      cfgHintKey: 'full.full-rest-a.calib.cfgHint.airspeed',
      px4: {
        probes: ['SYS_HAS_NUM_ASPD'],
        cmd: CAL_CMD,
        // PX4 的空速是 param6=2（1 已废弃）
        params: preflightParams('airspeed'),
        physicalKey: 'full.full-rest-a.calib.physical.airspeedPx4',
        polarity: 'nonzero'
      }
    },
    {
      key: 'battery',
      nameKey: 'full.full-rest-a.calib.name.battery',
      // BATT_MONITOR = 0 表示不用电池监控（ArduPilot 的枚举）
      probes: ['BATT_MONITOR'],
      cmd: 0,
      params: {},
      physicalKey: 'full.full-rest-a.calib.physical.battery',
      polarity: 'nonzero',
      done: null,
      doneLabelKey: 'full.full-rest-a.calib.done.battery',
      undoneLabelKey: 'full.full-rest-a.calib.undone.battery',
      noTrigger: true,
      def: 'battery',
      cfgHintKey: 'full.full-rest-a.calib.cfgHint.battery',
      px4: {
        // PX4 用 BAT1_SOURCE（0 = disabled）
        probes: ['BAT1_SOURCE'],
        cmd: 0,
        params: {},
        physicalKey: 'full.full-rest-a.calib.physical.batteryPx4',
        polarity: 'nonzero'
      }
    }
  ];

  let items = $state<Item[]>([]);
  /**
   * 当前固件是不是 PX4。
   *
   * 两套固件的**参数名、命令、参数位全都不一样**，所以每一项都带一个 px4 分支：
   *   * 是否已校准：ArduPilot 读 INS_ACCOFFS_* / COMPASS_OFS_* / AHRS_TRIM_*，
   *     PX4 读 CAL_ACC0_ID / CAL_GYRO0_ID / CAL_MAG0_ID / SENS_BOARD_*_OFF；
   *   * 触发：加速度计两边都是 241 param5=1，但水平是 param5=2，
   *     罗盘 PX4 走 241 param2=1、ArduPilot 走 42424 DO_START_MAG_CAL。
   */
  let px4 = $state(false);
  let busy = $state(false);
  let {
    config = {},
    updateConfig
  }: {
    config?: Record<string, unknown>;
    updateConfig?: (patch: Record<string, unknown>) => void;
  } = $props();
  let running = $state(false);
  /** null = 尚未刷新（显示「等待飞控连接」）；校准守卫返回的阻塞文案由模块另行本地化 */
  let block = $state<string | null>(null);
  type UiResult = { key: MessageKey; params?: Record<string, string | number> } | { raw: string };
  let result = $state<UiResult | null>(null);
  const request = calibrationCommand();
  let firmware = $state(0);
  let readings = $state<Record<string, number | null>>({});
  const selected = $derived(items.find((it) => it.key === config.section) ?? items[0]);
  const configure = $derived(config.sensorConfig === true && !!selected?.def);
  const blockText = $derived(block === null ? t('full.full-rest-a.calib.block.waiting') : block);
  /** 初始（null）也视为阻塞中的「等待飞控连接」，刷新后 calibrationBlock() 返回空串才放行 */
  const hasBlock = $derived(block === null || block !== '');

  function resultText(r: UiResult | null): string {
    if (!r) return '';
    return 'key' in r ? t(r.key, r.params) : r.raw;
  }

  function status(it: Item): string {
    const src = px4 ? it.px4 : it;
    if (!src) return t('full.full-rest-a.calib.status.unsupported');
    if (it.noState) return t('full.full-rest-a.calib.status.config');
    if (!src.probes.length) return t('full.full-rest-a.calib.status.manual');
    if (it.done === null) return t('full.full-rest-a.calib.status.noReadings');
    if (it.key === 'level')
      return it.done ? t('full.full-rest-a.calib.status.zeroTrim') : t('full.full-rest-a.calib.status.trim');
    if (px4 && it.key === 'battery') return t('full.full-rest-a.calib.status.powerConfig');
    if (px4 && src.probes[0]?.endsWith('_ID'))
      return it.done ? t('full.full-rest-a.calib.status.deviceId') : t('full.full-rest-a.calib.status.noDeviceId');
    return it.done
      ? t(it.doneLabelKey ?? 'full.full-rest-a.calib.status.offset')
      : t(it.undoneLabelKey ?? 'full.full-rest-a.calib.status.zeroOffset');
  }

  function select(key: string): void {
    if (running || isBusy() || key === selected?.key) return;
    result = null;
    updateConfig?.({ section: key, sensorConfig: false });
  }

  function refresh(): void {
    firmware = readAutopilot();
    px4 = isPx4Now();
    block = calibrationBlock(currentLocale());
    for (const it of items) {
      // 按固件选用哪一套 probes；PX4 上没定义 px4 的项（ArduPilot 独有的）不判
      const src = px4 ? it.px4 : it;
      if (src === undefined) {
        it.done = null;
        continue;
      }
      let any = false;
      let anySeen = false;
      for (const p of src.probes) {
        const v = getParamValue(p);
        readings[p] = v;
        if (v === null) continue;
        anySeen = true;
        if (Math.abs(v) > 1e-6) any = true;
      }
      // 只描述读到的参数值，校准成功由引导页的飞控反馈确认。
      it.done = anySeen ? (src.polarity === 'nonzero' ? any : !any) : null;
    }
    busy = isBusy();
    const ack = request.poll();
    if (ack)
      result = ack.error
        ? { raw: ack.error }
        : {
            key: 'full.full-rest-a.calib.ack',
            params: {
              status: RESULT_NAMES[ack.result] ?? ack.result,
              ms: Math.round(ack.elapsedMs)
            }
          };
  }

  function trigger(it: Item): void {
    const src = px4 ? it.px4 : it;
    if (!src || !src.cmd || calibrationBlock(currentLocale()) || isBusy() || running || px4 !== isPx4(readAutopilot()))
      return;
    if (
      !window.confirm(
        t('full.full-rest-a.calib.confirm', {
          name: t(it.nameKey),
          physical: t(src.physicalKey)
        })
      )
    )
      return;
    if (calibrationBlock(currentLocale()) || isBusy() || px4 !== isPx4(readAutopilot())) return;
    if (request.send(src.cmd, src.params, t('full.full-rest-a.calib.cmdLabel', { name: t(it.nameKey) }))) {
      busy = true;
      result = { key: 'full.full-rest-a.calib.awaiting' };
    } else
      result = commandState.last?.error
        ? { raw: commandState.last.error }
        : { key: 'full.full-rest-a.calib.sendFailed' };
  }

  onMount(() => {
    // 深拷贝一份，避免直接改常量表
    items = ITEMS.map((x) => ({ ...x }));
    const release = acquireParams();
    const timer = window.setInterval(refresh, REFRESH_MS);
    refresh();
    return () => {
      window.clearInterval(timer);
      release();
    };
  });
</script>

<div class="sensors">
  <nav aria-label={t('full.full-rest-a.calib.list.label')}>
    {#each items as it (it.key)}
      <button aria-pressed={selected === it} disabled={running || busy} onclick={() => select(it.key)}>
        <b>{t(it.nameKey)}</b>
        <small>{selected === it && running ? t('full.full-rest-a.calib.status.calibrating') : status(it)}</small>
      </button>
    {/each}
  </nav>
  {#if selected}
    {@const it = selected}
    {@const src = px4 ? it.px4 : it}
    {@const configMode = it.noTrigger || configure}
    <section>
      <header>
        <strong title={it.cfgHintKey ? t(it.cfgHintKey) : src ? t(src.physicalKey) : ''}>{t(it.nameKey)}</strong>
        <span>{px4 ? 'PX4' : firmware === 3 ? 'ArduPilot' : t('full.full-rest-a.calib.mode.detecting')}</span>
        <span class:warn={hasBlock}>{blockText || t('full.full-rest-a.calib.block.locked')}</span>
        {#if it.def && !it.noTrigger}
          <button
            aria-pressed={!configure}
            disabled={running || busy}
            onclick={() => updateConfig?.({ sensorConfig: false })}
          >
            {t('full.full-rest-a.calib.tab.guide')}
          </button>
          <button
            aria-pressed={configure}
            disabled={running || busy}
            onclick={() => updateConfig?.({ sensorConfig: true })}
          >
            {t('full.full-rest-a.calib.tab.config')}
          </button>
        {/if}
        {#if !running && !hasBlock && (it.key !== 'compass' || configure)}<RebootButton />{/if}
      </header>
      {#if src}
        {#if configMode && it.def}
          <div class="content">
            {#key it.def}
              <PanelEditor
                config={DEF_CFG[it.def]}
                panelId={'calib-' + it.key}
                panelType={'def-' + it.def}
                editing={false}
              />
            {/key}
          </div>
        {:else}
          {#if src.probes.length}
            <div class="values">
              {#each src.probes as p (p)}
                {@const v = readings[p]}
                <span>{p} <b>{v == null ? '—' : shortestF32(v)}</b></span>
              {/each}
            </div>
          {/if}
          <div class="content">
            {#if it.key === 'accel'}
              <AccelCalibPanel bind:running />
            {:else if it.key === 'compass'}
              <CompassCalibPanel bind:running />
            {:else}
              <div class="simple">
                <h3>{t('full.full-rest-a.calib.title', { name: t(it.nameKey) })}</h3>
                <p>{t(src.physicalKey)}</p>
                <button disabled={busy || hasBlock} onclick={() => trigger(it)}>
                  {t('full.full-rest-a.calib.start')}
                </button>
                <p role="status">
                  {resultText(result) || blockText || t('full.full-rest-a.calib.startHint')}
                </p>
              </div>
            {/if}
          </div>
        {/if}
      {:else}
        <p>{t('full.full-rest-a.calib.unsupported')}</p>
      {/if}
    </section>
  {/if}
</div>

<style>
  .sensors {
    container-type: inline-size;
    display: flex;
    height: 100%;
    font-size: 12px;
    color: #c7d9e5;
  }
  nav {
    flex: 0 0 clamp(112px, 17cqw, 196px);
    overflow: auto;
    padding: 6px;
    border-right: 1px solid #203646;
  }
  button {
    border: 1px solid #284356;
    border-radius: 6px;
    padding: 6px 10px;
    color: inherit;
    background: #10202d;
    cursor: pointer;
  }
  nav button {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 3px;
    width: 100%;
    margin-bottom: 4px;
    text-align: left;
    min-height: 39px;
  }
  button:hover:enabled {
    border-color: #54cda0;
  }
  button[aria-pressed='true'],
  .simple button:enabled {
    background: #11362d;
    border-color: #25986e;
    color: #67edb9;
  }
  button:disabled {
    opacity: 0.6;
    cursor: default;
  }
  small,
  header span {
    color: #94afc1;
    font-size: 11px;
  }
  section {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    overflow: auto;
  }
  header,
  .values {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 5px 12px;
    padding: 6px 10px;
    border-bottom: 1px solid #203646;
  }
  header strong {
    font-size: 14px;
  }
  header span:last-of-type {
    margin-right: auto;
  }
  .warn {
    color: #f6bd6a;
  }
  .values {
    font:
      11px Consolas,
      monospace;
    color: #94afc1;
  }
  .values b {
    color: #82d4ff;
  }
  .content {
    container: guide / inline-size;
    flex: 1;
    min-height: 190px;
    overflow: auto;
  }
  .simple {
    padding: 8px 18px;
    line-height: 1.6;
  }
  @container (max-width:720px) {
    nav {
      flex-basis: 96px;
      padding: 4px;
    }
    nav button {
      padding: 4px 6px;
      font-size: 12px;
    }
    header,
    .values {
      gap: 4px 8px;
      padding: 4px 6px;
    }
  }
  @media (max-height: 540px) {
    header,
    .values {
      padding: 3px 8px;
    }
    nav button {
      min-height: 30px;
      padding: 4px 6px;
    }
    header button {
      padding: 4px 8px;
    }
  }
</style>
