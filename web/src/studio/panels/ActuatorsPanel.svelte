<script lang="ts">
  /**
   * 执行器面板：**电机测试、舵机测试、输出功能分配、Relay 在同一页**。
   *
   * 对标 QGC 的 Vehicle Setup → Actuators。合并的理由和传感器那页一样：
   * 装机时这四件事是**连着做**的 —— 先确认哪个通道接哪个电机（功能分配），
   * 再逐个转一下确认转向与编号（电机测试），然后校舵盘（舵机测试），
   * 最后试继电器。分成三个面板的结果是用户来回切、还要自己在脑子里对齐通道号。
   *
   * ## 页内四块
   *
   *   1. 电机：数量 / 布局图 / 单个与顺序测试 / 逐个识别
   *   2. 输出通道：SERVOn_FUNCTION（或 PX4 的 PWM_x_FUNCn）**可选可写**，
   *      连同 MIN/MAX/REVERSED 一起改，改完立刻写入飞控
   *   3. 舵机：低/中/高/停 与滑块（DO_SET_SERVO）
   *   4. Relay：DO_SET_RELAY 通断
   *
   * ## 安全
   *
   * 一切动作都要求先勾「桨已拆除」。命令走服务端白名单，前端禁用只是提示。
   */
  import PanelEditor from './dsl/PanelEditor.svelte';
  import { onMount } from 'svelte';
  import { currentLocale, enumText, t, type MessageKey, type MessageParams } from '../../lib/i18n/lang.svelte';

  type Text = string | (() => string);
  function tx(v: Text): string {
    return typeof v === 'function' ? v() : v;
  }
  type UiNote = { key: MessageKey; params?: MessageParams };
  import { acquireParams, getParamMeta, getParamValue, paramsState, submitWrite, writeStateOf } from '../paramsFeed';
  import { RESULT_NAMES, commandState, isBusy, sendCommand } from '../commandFeed';
  // 滑块用 ACTUATOR_TEST（高频重发），按钮仍用 DO_SET_SERVO（持久设定）
  import { actuatorStop, actuatorTest } from '../actuatorFeed';
  import { isPx4Now } from '../autopilotStore.svelte';
  import { airframeOf, px4AirframeOf, stackOf, type Airframe } from '../../lib/airframe';
  import { PX4_AIRFRAMES } from '../../lib/px4Airframes.generated';
  import {
    PX4_DSHOT_PROTO_OPTIONS,
    PX4_DSHOT_PROTO_VALUES,
    PX4_MOTOR_POLES,
    PX4_OUTPUT_CHANNELS,
    PX4_PWM_REV,
    PX4_PWM_TIM_GROUPS
  } from '../../lib/paramNames';
  import { localizeParamTable } from '../../lib/paramNames';

  import { isPanelEnabled } from '../edition';

  const REFRESH_MS = 500;
  /** ArduPilot 支持到 32 个输出；多数装机只用前 8 个 */
  const MAX_CH = 32;
  /** 单个电机测试的默认时长（秒）。QGC 默认 2 秒 */
  const DEFAULT_DURATION = 2;
  /** 依次测试时两个电机之间的间隔（毫秒） */
  const SEQ_GAP_MS = 400;

  const px4 = $derived(isPx4Now());

  interface ChRow {
    /** DO_SET_SERVO 的 param1 */
    ch: number;
    label: string;
    /** FUNCTION 参数的完整名字（可写） */
    fnName: string;
    fn: number | null;
    minName: string;
    maxName: string;
    /** ArduPilot 有 SERVOn_REVERSED；PX4 没有对应参数 */
    revName: string | null;
    min: number | null;
    max: number | null;
    rev: boolean;
    /** 本地记的「这个通道目前停在哪个 PWM」—— 飞控不回报，只有我们自己知道 */
    live: number | null;
  }

  let rows = $state<ChRow[]>([]);
  let relayCount = $state(0);
  const relays = $derived(Array.from({ length: relayCount }, (_, i) => i));
  let {
    config,
    panelId,
    editing,
    updateConfig
  }: {
    config: Record<string, unknown>;
    panelId: string;
    editing: boolean;
    updateConfig: (patch: Record<string, unknown>) => void;
  } = $props();

  const groups = [
    {
      label: () => t('full.full-big-b.act.group.motors'),
      sections: [
        ['test', () => t('full.full-big-b.act.section.test')],
        ['params', () => t('full.full-big-b.act.section.params')]
      ]
    },
    {
      label: () => t('full.full-big-b.act.group.outputsServos'),
      sections: [
        ['outputs', () => t('full.full-big-b.act.section.outputs')],
        ['protocol', () => t('full.full-big-b.act.section.protocol')],
        ...(isPanelEnabled('def-servo') ? ([['servo', () => t('full.full-big-b.act.section.servo')]] as const) : [])
      ]
    },
    {
      label: () => t('full.full-big-b.act.group.relays'),
      sections: [
        ...(isPanelEnabled('def-relay')
          ? ([['relay-config', () => t('full.full-big-b.act.section.config')]] as const)
          : []),
        ['relay', () => t('full.full-big-b.act.section.test')]
      ]
    }
  ] as const;
  const group = $derived(groups.find((entry) => entry.sections.some(([key]) => key === config.section)) ?? groups[0]);
  const section = $derived(group.sections.find(([key]) => key === config.section)?.[0] ?? group.sections[0][0]);

  let online = $state(false);
  let busy = $state(false);
  let lastText = $state<UiNote | null>(null);
  const lastTextText = $derived(lastText ? t(lastText.key, lastText.params) : '');
  let propsRemoved = $state(false);
  let showAll = $state(false);

  // ---- 电机区 ----
  let assignedMotors = $state(0);
  let motorCount = $state(4);
  /** 手动指定电机数（默认按功能分配自动数出来） */
  let motorCountManual = $state<number | null>(null);
  let throttlePct = $state(10);
  let durationS = $state(DEFAULT_DURATION);
  let testingMotor = $state<number | null>(null);
  /** 是否正在测试（顺序测试的停转间隙里也为真，「停止」要一直可用） */
  let testing = $state(false);
  let canvas: HTMLCanvasElement | null | undefined = $state();

  /** 机架参数：ArduPilot 用 FRAME_CLASS/FRAME_TYPE，PX4 用 SYS_AUTOSTART */
  let frameClass = $state<number | null>(null);
  let frameType = $state<number | null>(null);
  let sysAutostart = $state<number | null>(null);

  /**
   * 当前机架的电机几何与旋向。**没有权威数据就是 null**，
   * 界面据此不画位置与旋向 —— 画一张猜的图比不画危险得多。
   *
   * ## 为什么是 `$state` 而不是 `$derived`（2026-12-14 用户报障「机架对不上」的另一半）
   *
   * `px4AirframeOf(getParamValue)` 读的是参数缓存 —— 一个**普通 Map**，不是 `$state`。
   * 写成 `$derived` 之后，它只在「依赖的响应式量变了」时重算：PX4 下依赖只有 `px4`，
   * 而 `px4` 在**第一帧心跳**时就翻成 true，那时参数一条都还没拉到，
   * 于是几何永远是 null，面板一直显示「无可用电机几何数据」——
   * 除非用户早就在别的面板里把参数拉完过（那时才碰巧画得出图）。
   *
   * 改为在 `build()`（每 400 ms 一次）里重算，参数一到就自动出现。
   */
  let airframe = $state<Airframe | null>(null);
  /** PX4 机架身份（SYS_AUTOSTART → 名称/类型），与 QGC 同源的上游元数据 */
  const px4Meta = $derived(px4 && sysAutostart !== null ? (PX4_AIRFRAMES[Math.round(sysAutostart)] ?? null) : null);

  /** 电机圆半径（像素） */
  const MOTOR_R = 13;

  /**
   * 电机号 → `DO_MOTOR_TEST` 的 param1。
   *
   * param1 是**测试序号**而不是电机号：固件 `output_test_seq()` 按 `_test_order`
   * 找电机，Quad X 下序号 2 驱动的是电机 4。按电机号发会转错电机。
   */
  function testOrderOf(no: number): number {
    return airframe?.motors.find((m) => m.no === no)?.testOrder ?? no;
  }

  /**
   * 输出协议参数：**两边是两组完全不同的参数**，而且改错会让电调不出力。
   *
   * 名字全部来自各自的固件元数据（ArduPilot 的 pdef / PX4 的 px4-params-1.18.txt），
   * 由 scripts/check-px4-params.mjs 校验存在性 —— 不凭记忆拼参数名。
   */
  const ARDU_PROTO_PARAMS: { fw: 'ardu' | 'px4'; name: string; label: Text; hint: Text }[] = [
    {
      fw: 'ardu',
      name: 'MOT_PWM_TYPE',
      label: () => t('full.full-big-b.act.proto.motPwmType.label'),
      hint: () => t('full.full-big-b.act.proto.motPwmType.hint')
    },
    {
      fw: 'ardu',
      name: 'SERVO_DSHOT_RATE',
      label: () => t('full.full-big-b.act.proto.dshotRate.label'),
      hint: () => t('full.full-big-b.act.proto.dshotRate.hint')
    },
    {
      fw: 'ardu',
      name: 'SERVO_BLH_OTYPE',
      label: () => t('full.full-big-b.act.proto.blhOtype.label'),
      hint: () => t('full.full-big-b.act.proto.blhOtype.hint')
    },
    {
      fw: 'ardu',
      name: 'SERVO_BLH_MASK',
      label: () => t('full.full-big-b.act.proto.blhMask.label'),
      hint: () => t('full.full-big-b.act.proto.blhMask.hint')
    }
  ];

  /**
   * PX4 输出定时器组的通道归属（来自 data/px4-parameters.xml 的 long_desc）：
   *   PWM_MAIN_TIM0 = MAIN 1–2，TIM1 = MAIN 3–4，TIM2 = MAIN 5–8
   *   PWM_AUX_TIM0  = AUX 1–4，TIM1 = AUX 5–6，TIM2 = AUX 7–8
   * 上一版按「每 4 个通道一组」切，把 MAIN 1–4 映射到 TIM0（实际只管 1–2）、
   * MAIN 5–8 映射到 TIM1（管 3–4），TIM2 永远选不到。
   */
  const PX4_TIM_GROUP_SPECS: readonly { label: string; timParam: string; channels: readonly number[] }[] = [
    { label: 'MAIN 1–2', timParam: PX4_PWM_TIM_GROUPS.main[0], channels: [1, 2] },
    { label: 'MAIN 3–4', timParam: PX4_PWM_TIM_GROUPS.main[1], channels: [3, 4] },
    { label: 'MAIN 5–8', timParam: PX4_PWM_TIM_GROUPS.main[2], channels: [5, 6, 7, 8] },
    { label: 'AUX 1–4', timParam: PX4_PWM_TIM_GROUPS.aux[0], channels: [9, 10, 11, 12] },
    { label: 'AUX 5–6', timParam: PX4_PWM_TIM_GROUPS.aux[1], channels: [13, 14] },
    { label: 'AUX 7–8', timParam: PX4_PWM_TIM_GROUPS.aux[2], channels: [15, 16] }
  ];
  const PX4_DSHOT_VALUES: readonly number[] = PX4_DSHOT_PROTO_VALUES;
  const PX4_BOOL_PARAMS: readonly string[] = ['DSHOT_BIDIR_EDT', 'DSHOT_3D_ENABLE'];

  /** 某组定时器的协议下拉：把固件元数据里的枚举与标准 DShot/BDShot/PWM 档位合并（不同板卡元数据枚举不全） */
  function px4ProtoOptions(timParam: string, current: number | null): { value: number; text: string }[] {
    const meta = getParamMeta(timParam)?.values ?? [];
    const seen: number[] = [];
    const merged: { value: number; text: string }[] = [];
    for (const o of [...PX4_DSHOT_PROTO_OPTIONS, ...meta]) {
      if (seen.includes(o.value)) continue;
      seen.push(o.value);
      merged.push(o);
    }
    if (current !== null && !seen.includes(current)) {
      merged.push({ value: current, text: t('full.full-big-b.act.proto.currentValue', { value: current }) });
    }
    return merged;
  }

  function px4ParamStep(name: string): string {
    return name === 'DSHOT_MIN' ? '0.01' : '1';
  }

  /** 当前固件要显示哪几项协议参数（PX4 的标签/提示按当前语言从 paramNames 取） */
  const protoParams = $derived.by(() => {
    const loc = currentLocale();
    const px4Rows = localizeParamTable('outputProtocol', loc).map((x) => ({
      fw: 'px4' as const,
      name: x.name,
      label: () => x.label,
      hint: () => x.hint
    }));
    return [...ARDU_PROTO_PARAMS, ...px4Rows].filter((x) => (px4 ? x.fw === 'px4' : x.fw === 'ardu'));
  });

  /** 该电机对应的输出通道行（按功能编号反查） */
  function motorRow(motorNo: number): ChRow | undefined {
    const want = (px4 ? PX4_MOTOR_FN_BASE : ARDU_MOTOR_FN_BASE) + motorNo - 1;
    return rows.find((r) => r.fn === want);
  }

  /**
   * 当前是不是**数字协议**（DShot / BLHeli）。
   *
   * 这一点决定了「反向」该写哪个参数 —— 写错参数不会报错，只是没效果：
   *
   *   ArduPilot  PWM    -> SERVOn_REVERSED（反转脉宽）
   *   ArduPilot  DShot  -> SERVO_BLH_RVMASK（让电调自己反，脉宽反转对数字协议无意义）
   *   PX4        PWM    -> PWM_MAIN_REV / PWM_AUX_REV（按组的位掩码，没有按通道的参数）
   *   PX4        DShot  -> **没有参数**：旋向写在电调 EEPROM，由电调指令设置（MAV_CMD_CONFIGURE_ACTUATOR
   *                        / nsh `dshot reverse|normal` + `save`）。PX4 的 DSHOT_MOT_POLn 是磁极数。
   */
  function dshotActive(): boolean {
    if (px4) {
      // 协议来自各定时器组的 PWM_MAIN_TIMn / PWM_AUX_TIMn（不是 DSHOT_ESC_TYPE，那是 ESC 固件类型）
      const groups = [...PX4_PWM_TIM_GROUPS.main, ...PX4_PWM_TIM_GROUPS.aux];
      return groups.some((n) => {
        const v = getParamValue(n);
        return v !== null && PX4_DSHOT_VALUES.includes(Math.round(v));
      });
    }
    const t = getParamValue('MOT_PWM_TYPE');
    return t !== null && t >= 4 && t <= 7;
  }

  /**
   * 输出口是**按定时器组**共享协议的，不可能逐通道配。
   *
   * STM32 上一个定时器管 4 个通道，同组通道的协议/频率必须一致；
   * 固件也只提供组级接口：
   *   ArduPilot  SERVO_BLH_MASK（位掩码，但硬件要求同组一起设，否则行为不可预期）
   *   PX4        PWM_MAIN_TIM0..2 / PWM_AUX_TIM0..2（每组一个参数）
   * 所以界面按 4 个一组展示，并说清「实际分组以飞控板文档为准」——
   * 地面站读不到板子的定时器映射表，编一份只会让人设错。
   */
  /** 输出通道按「4 个一组」切开，组头挂该组的协议参数（PX4 的 TIM）或整组开关（APM 的掩码） */
  interface OutGroup {
    label: string;
    /** PX4：这组的定时器参数名；ArduPilot 为 null（用掩码勾选） */
    timParam: string | null;
    rows: ChRow[];
  }

  const outGroups: OutGroup[] = $derived.by(() => {
    const out: OutGroup[] = [];
    if (px4) {
      for (const spec of PX4_TIM_GROUP_SPECS) {
        const chunk = rows.filter((r) => spec.channels.includes(r.ch));
        if (chunk.length === 0) continue;
        out.push({ label: spec.label, timParam: spec.timParam, rows: chunk });
      }
      return out;
    }
    for (let i = 0; i < rows.length; i += 4) {
      const chunk = rows.slice(i, i + 4);
      out.push({
        label: t('full.full-big-b.act.outGroup.label', { from: i + 1, to: i + chunk.length }),
        timParam: null,
        rows: chunk
      });
    }
    return out;
  });

  /** 组协议写入（模板里不做非空断言，统一走这里） */
  function setGroupProtocol(name: string | null, v: number): void {
    if (name === null) return;
    setParam(name, v);
  }

  function inBlhMask(ch: number): boolean {
    const m = Math.round(getParamValue('SERVO_BLH_MASK') ?? 0);
    return ((m >> (ch - 1)) & 1) === 1;
  }

  /** 整组一起开关：硬件要求同组一致，所以这里不提供单通道开关 */
  function groupOn(chs: number[]): boolean {
    return chs.some((c) => inBlhMask(c));
  }

  function setGroup(chs: number[], on: boolean): void {
    let cur = Math.round(getParamValue('SERVO_BLH_MASK') ?? 0);
    for (const c of chs) {
      const bit = 1 << (c - 1);
      cur = on ? cur | bit : cur & ~bit;
    }
    setParam('SERVO_BLH_MASK', cur);
  }

  /**
   * **电机方向只有数字协议（DShot/BLHeli）才写得动**，这是这一块最容易搞错的地方。
   *
   *   ArduPilot + DShot  SERVO_BLH_RVMASK（让电调自己反向 → 真的改旋向）
   *   PX4 + DShot        DSHOT_MOT_POLn（电机极性 → 真的改旋向）
   *   PWM（两边）        **没有参数**：PX4 的 PWM_MAIN_REV 与 ArduPilot 的 SERVOn_REVERSED
   *                      反的是「输出行程」（高/低脉宽互换），对电调等于把油门值取反，
   *                      不是改变旋向 —— 勾了它飞机会在地面满转或者反过来。
   *                      正确做法是交换电机的三根线。
   *
   * 上一版在 PWM 分支里写了 PWM_x_REV / SERVOn_REVERSED，那是按「舵机」的语义套到电机上，
   * 已修：PWM 下电机的方向框直接禁用，并把原因写在 title 与提示条里。
   */
  function motorDirWritable(): boolean {
    // PX4 没有旋向参数（DSHOT_MOT_POLn 是磁极数），旋向走电调指令，不在这里用参数框表示
    return !px4 && dshotActive();
  }

  /** 该电机当前是否被设成反向（仅 ArduPilot DShot：SERVO_BLH_RVMASK） */
  function motorPolarity(motorNo: number): boolean {
    if (px4 || !dshotActive()) return false;
    const row = motorRow(motorNo);
    if (row === undefined) return false;
    const m = Math.round(getParamValue('SERVO_BLH_RVMASK') ?? 0);
    return ((m >> (row.ch - 1)) & 1) === 1;
  }

  /** 这个功能值是不是电机 */
  function isMotorFn(fn: number | null): boolean {
    if (fn === null) return false;
    return px4 ? fn >= 101 && fn <= 108 : fn >= 33 && fn <= 40;
  }

  /** 电机号（1..8）；不是电机返回 null */
  function motorNoOf(r: ChRow): number | null {
    if (!isMotorFn(r.fn) || r.fn === null) return null;
    return r.fn - (px4 ? 101 : 33) + 1;
  }

  /** 舵机通道的反向状态：ArduPilot 读 SERVOn_REVERSED，PX4 读 PWM_x_REV 的对应位 */
  function channelRevOn(r: ChRow): boolean {
    if (r.revName !== null) return r.rev;
    if (!px4) return false;
    const name = r.ch <= 8 ? PX4_PWM_REV.main : PX4_PWM_REV.aux;
    const bit = r.ch <= 8 ? r.ch - 1 : r.ch - 9;
    return ((Math.round(getParamValue(name) ?? 0) >> bit) & 1) === 1;
  }

  /** 舵机通道反向写入 */
  function setChannelRev(r: ChRow, on: boolean): void {
    if (r.revName !== null) {
      setParam(r.revName, on ? 1 : 0);
      return;
    }
    if (!px4) return;
    const name = r.ch <= 8 ? PX4_PWM_REV.main : PX4_PWM_REV.aux;
    const bit = r.ch <= 8 ? r.ch - 1 : r.ch - 9;
    const cur = Math.round(getParamValue(name) ?? 0);
    setParam(name, on ? cur | (1 << bit) : cur & ~(1 << bit));
  }

  /** 设定电机方向：PWM 下不给写，只说明该怎么做 */
  function setMotorPolarity(motorNo: number, rev: boolean): void {
    if (px4) {
      lastText = { key: 'full.full-big-b.act.last.px4DirNote' };
      return;
    }
    if (!dshotActive()) {
      lastText = { key: 'full.full-big-b.act.last.pwmDirNote' };
      return;
    }
    const row = motorRow(motorNo);
    if (row === undefined) return;
    const cur = Math.round(getParamValue('SERVO_BLH_RVMASK') ?? 0);
    const bit = 1 << (row.ch - 1);
    setParam('SERVO_BLH_RVMASK', rev ? cur | bit : cur & ~bit);
  }

  /**
   * PX4 电调配置命令（MAV_CMD_CONFIGURE_ACTUATOR 311）：QGC 的 Set Spin Direction / Beep 走同一条。
   * param1: 1=蜂鸣 2=3D 开 3=3D 关 4=旋向 1（正常） 5=旋向 2（反转）；param5=电机输出功能号（1..8 = Motor1..8）。
   * PX4 DShot 驱动收到后下发对应 DShot 命令，并在旋向/3D 变更后自动发 SAVE_SETTINGS（等价旧版 nsh 的 dshot save）。
   */
  function escConfigure(cfg: number, motorNo: number, label: string): void {
    if (!propsRemoved) return;
    if (
      !sendCommand(
        311,
        { param1: cfg, param5: motorNo },
        label + ' · ' + t('full.full-big-b.act.cmd.motor', { n: motorNo })
      )
    ) {
      lastText = commandState.last?.error
        ? { key: 'full.full-big-b.act.last.commandFailed', params: { error: commandState.last.error } }
        : { key: 'full.full-big-b.act.last.commandNotSent' };
    }
  }

  /** ArduPilot 的功能编号：33..40 是 Motor1..8 */
  const ARDU_MOTOR_FN_BASE = 33;
  /** PX4 的功能编号：101..108 是 Motor1..8 */
  const PX4_MOTOR_FN_BASE = 101;

  /**
   * 功能编号 -> 显示名。
   *
   * 完整枚举由固件提供（下拉里看得到），这里只翻译几个最常看的，
   * 其余显示数值 —— 编一张自己猜的表比显示数字更危险。
   */
  function fnNameOf(v: number | null): string {
    if (v === null) return '—';
    if (v === 0) return t('full.full-big-b.act.fn.unassigned');
    if (px4) {
      if (v >= 101 && v <= 108) return t('full.full-big-b.act.fn.motor', { n: v - 100 });
      if (v >= 201 && v <= 208) return t('full.full-big-b.act.fn.servo', { n: v - 200 });
      return t('full.full-big-b.act.fn.function', { n: v });
    }
    if (v >= 33 && v <= 40) return t('full.full-big-b.act.fn.motor', { n: v - 32 });
    const map: Record<number, string> = {
      51: 'RCIN1',
      52: 'RCIN2',
      53: 'RCIN3',
      54: 'RCIN4',
      19: t('full.full-big-b.act.fn.elevonLeft'),
      20: t('full.full-big-b.act.fn.elevonRight'),
      21: t('full.full-big-b.act.fn.rudder'),
      22: t('full.full-big-b.act.fn.elevator'),
      23: t('full.full-big-b.act.fn.flap'),
      24: t('full.full-big-b.act.fn.aileron'),
      7: t('full.full-big-b.act.fn.gimbalPitch'),
      8: t('full.full-big-b.act.fn.gimbalRoll'),
      9: t('full.full-big-b.act.fn.gimbalYaw')
    };
    return map[v] ?? t('full.full-big-b.act.fn.function', { n: v });
  }

  /** 该通道的功能下拉选项（来自固件元数据；没有就不给下拉，只显示数值） */
  function fnOptions(fnName: string): { value: number; text: string }[] {
    return getParamMeta(fnName)?.values ?? [];
  }

  function build(): void {
    online = commandState.available;
    busy = isBusy() || !online;
    if (!online) propsRemoved = false;
    const l = commandState.last;
    if (l !== null) {
      lastText =
        l.error !== ''
          ? { key: 'full.full-big-b.act.last.failed', params: { error: l.error } }
          : {
              key: 'full.full-big-b.act.last.result',
              params: {
                command: l.command,
                result: RESULT_NAMES[l.result] ?? String(l.result),
                ms: Math.round(l.elapsedMs)
              }
            };
    }

    // 机架参数决定电机几何与旋向（ArduPilot 侧）；PX4 走 SYS_AUTOSTART，这里没有对应数据
    frameClass = px4 ? null : (getParamValue('FRAME_CLASS') ?? null);
    frameType = px4 ? null : (getParamValue('FRAME_TYPE') ?? null);
    sysAutostart = px4 ? (getParamValue('SYS_AUTOSTART') ?? null) : null;
    // 几何必须在这里重算（见上面 airframe 的注释）：参数是普通 Map，不会触发 $derived
    airframe = px4 ? px4AirframeOf(getParamValue) : airframeOf(frameClass, frameType);

    const out: ChRow[] = [];

    if (px4) {
      for (const c of PX4_OUTPUT_CHANNELS) {
        const fn = getParamValue(c.fn);
        const min = getParamValue(c.min);
        const max = getParamValue(c.max);
        const hasMeta = getParamMeta(c.fn) !== null;
        if (!hasMeta && fn === null && min === null && max === null && !showAll) continue;
        const prev = rows.find((r) => r.ch === c.channel);
        out.push({
          ch: c.channel,
          label: c.group + c.index,
          fnName: c.fn,
          fn: fn ?? null,
          minName: c.min,
          maxName: c.max,
          revName: null,
          min: min ?? null,
          max: max ?? null,
          rev: false,
          live: prev?.live ?? null
        });
      }
      rows = out;
      relayCount = 0;
      countMotors(out);
      drawLayout();
      return;
    }

    for (let ch = 1; ch <= MAX_CH; ch++) {
      const fnName = 'SERVO' + ch + '_FUNCTION';
      const meta = getParamMeta(fnName);
      const fn = getParamValue(fnName);
      if (meta === null && fn === null && !showAll) continue;
      const revRaw = getParamValue('SERVO' + ch + '_REVERSED');
      const prev = rows.find((r) => r.ch === ch);
      out.push({
        ch,
        label: 'CH' + ch,
        fnName,
        fn: fn ?? null,
        minName: 'SERVO' + ch + '_MIN',
        maxName: 'SERVO' + ch + '_MAX',
        revName: 'SERVO' + ch + '_REVERSED',
        min: getParamValue('SERVO' + ch + '_MIN') ?? null,
        max: getParamValue('SERVO' + ch + '_MAX') ?? null,
        rev: (revRaw ?? 0) > 0.5,
        live: prev?.live ?? null
      });
    }
    rows = out;
    countMotors(out);

    let n = 0;
    for (const nm of ['RELAY_PIN', 'RELAY_PIN2', 'RELAY_PIN3', 'RELAY_PIN4']) {
      const v = getParamValue(nm);
      if (v !== null && v !== -1) n++;
    }
    relayCount = n;
    drawLayout();
  }

  /** 从功能分配里数出有几个电机（QGC 也是这么推导的） */
  function countMotors(list: ChRow[]): void {
    let n = 0;
    for (const r of list) {
      if (r.fn === null) continue;
      if (
        px4
          ? r.fn >= PX4_MOTOR_FN_BASE && r.fn < PX4_MOTOR_FN_BASE + 8
          : r.fn >= ARDU_MOTOR_FN_BASE && r.fn < ARDU_MOTOR_FN_BASE + 8
      ) {
        n++;
      }
    }
    assignedMotors = n;
    motorCount = motorCountManual ?? (n > 0 ? n : 4);
  }

  /**
   * 画一段带箭头的圆弧表示旋向（俯视）。
   *
   * 画布 y 轴向下，角度增大即屏幕上的顺时针方向，所以 cw 用 anticlockwise=false。
   * 上一版把反向画成 `arc(..., anticlockwise=true)`，结果不是镜像短弧而是一个近 300° 的环。
   */
  function drawSpin(ctx: CanvasRenderingContext2D, x: number, y: number, r: number, cw: boolean, color: string): void {
    const start = -Math.PI * 0.75;
    const sweep = Math.PI * 1.5;
    const end = cw ? start + sweep : start - sweep;
    ctx.strokeStyle = color;
    ctx.fillStyle = color;
    ctx.lineWidth = 1.6;
    ctx.beginPath();
    ctx.arc(x, y, r, start, end, !cw);
    ctx.stroke();
    // 箭头落在弧的终点，沿切线方向
    const tx = x + Math.cos(end) * r;
    const ty = y + Math.sin(end) * r;
    const dx = cw ? -Math.sin(end) : Math.sin(end);
    const dy = cw ? Math.cos(end) : -Math.cos(end);
    const head = 6;
    const nx = -dy;
    const ny = dx;
    ctx.beginPath();
    ctx.moveTo(tx + dx * head, ty + dy * head);
    ctx.lineTo(tx - dx * head * 0.3 + nx * head * 0.55, ty - dy * head * 0.3 + ny * head * 0.55);
    ctx.lineTo(tx - dx * head * 0.3 - nx * head * 0.55, ty - dy * head * 0.3 - ny * head * 0.55);
    ctx.closePath();
    ctx.fill();
  }

  /**
   * 画机架俯视图：位置与旋向全部来自 `airframe`（转录自 ArduPilot 电机矩阵）。
   *
   * 屏幕映射只做一次，保证是**俯视而不是镜像**：
   *   sx = cx + y * R（y 向右）   sy = cy - x * R（x 向前 = 屏幕上方）
   * 镜像会把左右装反，比不画更糟。
   */
  function drawLayout(): void {
    const c = canvas;
    if (!c) return;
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
    ctx.clearRect(0, 0, w, h);

    const cx = w / 2;
    const cy = h / 2 + 6;
    const R = Math.min(w, h) * 0.3;

    // 机头方向（屏幕上方）
    ctx.strokeStyle = '#ffb020';
    ctx.lineWidth = 2;
    ctx.beginPath();
    ctx.moveTo(cx, cy - R * 1.75);
    ctx.lineTo(cx, cy - R * 1.3);
    ctx.stroke();
    ctx.fillStyle = '#ffb020';
    ctx.beginPath();
    ctx.moveTo(cx, cy - R * 1.9);
    ctx.lineTo(cx - 4, cy - R * 1.72);
    ctx.lineTo(cx + 4, cy - R * 1.72);
    ctx.closePath();
    ctx.fill();
    ctx.font = '9px ui-monospace, monospace';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillText(t('full.full-big-b.act.canvas.nose'), cx, cy - R * 2.08);

    const af = airframe;
    if (af === null) {
      // 没有权威数据就只说不知道：不画位置、不画旋向
      ctx.fillStyle = '#5d7486';
      ctx.font = '11px ui-monospace, monospace';
      ctx.fillText(t('full.full-big-b.act.canvas.noGeom'), cx, cy - 7);
      ctx.fillText(t('full.full-big-b.act.canvas.noGeomSpin'), cx, cy + 9);
      return;
    }

    // 机臂（同轴电机共用一根臂）：按位置去重
    const arms: { x: number; y: number }[] = [];
    for (const m of af.motors) {
      if (arms.some((a) => Math.abs(a.x - m.x) < 0.01 && Math.abs(a.y - m.y) < 0.01)) continue;
      arms.push({ x: m.x, y: m.y });
    }
    ctx.strokeStyle = '#24303d';
    ctx.lineWidth = 3;
    for (const p of arms) {
      ctx.beginPath();
      ctx.moveTo(cx, cy);
      ctx.lineTo(cx + p.y * R, cy - p.x * R);
      ctx.stroke();
    }

    // 机体中心
    ctx.fillStyle = '#3b4b5a';
    ctx.beginPath();
    ctx.arc(cx, cy, 6, 0, Math.PI * 2);
    ctx.fill();

    // 同轴电机（Y6 / X8 / 十二轴）在图上要错开画
    const stack = stackOf(af.motors);
    for (const m of af.motors) {
      const st = stack.get(m.no) ?? { index: 0, size: 1 };
      const ax = m.y * R;
      const ay = -m.x * R;
      const len = Math.hypot(ax, ay) || 1;
      // 同轴成对：沿机臂法线左右错开，读起来是「这根臂上有两个电机」
      const nx = -ay / len;
      const ny = ax / len;
      const off = (st.index - (st.size - 1) / 2) * (2 * MOTOR_R + 3);
      const x = cx + ax + nx * off;
      const y = cy + ay + ny * off;
      const on = testingMotor === m.no;

      ctx.fillStyle = on ? '#35d07f' : '#2d6ba8';
      ctx.beginPath();
      ctx.arc(x, y, MOTOR_R, 0, Math.PI * 2);
      ctx.fill();
      ctx.strokeStyle = on ? '#8ee9b0' : '#3d5a75';
      ctx.lineWidth = 2;
      ctx.stroke();
      ctx.fillStyle = '#eaf3fb';
      ctx.font = 'bold 12px ui-monospace, monospace';
      ctx.fillText(String(m.no), x, y + 1);

      // 旋向：固件表里 yaw 系数为 0 的电机不参与偏航差动，没有旋向可言
      if (m.spin !== 'NONE') {
        drawSpin(ctx, x, y, MOTOR_R + 6, m.spin === 'CW', on ? '#8ee9b0' : '#5d7486');
      }
    }
  }

  /** 单个测试的高亮收尾定时器 */
  let singleTimer = 0;
  /** 依次测试的待发队列与定时器 */
  let seqQueue: number[] = [];
  let seqTimer = 0;

  function motorTestParams(no: number, throttle: number, duration: number): Record<string, number> {
    return { param1: testOrderOf(no), param2: 0, param3: throttle, param4: duration, param5: 1, param6: 0 };
  }

  /** 驱动单个电机：`DO_MOTOR_TEST(209)`，param1 = 测试序号 */
  function testMotor(no: number): void {
    if (!propsRemoved) return;
    window.clearTimeout(singleTimer);
    window.clearTimeout(seqTimer);
    seqQueue = [];
    testingMotor = no;
    testing = true;
    sendCommand(
      209,
      motorTestParams(no, throttlePct, durationS),
      t('full.full-big-b.act.cmd.motorTest', { n: no, throttle: throttlePct, duration: durationS })
    );
    drawLayout();
    singleTimer = window.setTimeout(
      () => {
        testingMotor = null;
        testing = false;
        drawLayout();
      },
      durationS * 1000 + 200
    );
  }

  /**
   * 依次测试：**逐个发命令**，与 QGC 的做法一致，因此 ArduPilot 与 PX4 行为相同。
   *
   * 上一条命令还在等回执时先不发下一条 —— 命令通道一次只允许一条在途，
   * 抢发会被直接拒绝，表现为「跳过一个电机」。
   */
  function testAll(): void {
    if (!propsRemoved) return;
    window.clearTimeout(singleTimer);
    window.clearTimeout(seqTimer);
    const byOrder = [...(airframe?.motors ?? [])].sort((a, b) => a.testOrder - b.testOrder).map((m) => m.no);
    seqQueue = byOrder.length > 0 ? byOrder : Array.from({ length: motorCount }, (_, i) => i + 1);
    testing = true;
    runNext();
  }

  function runNext(): void {
    if (seqQueue.length === 0) {
      testingMotor = null;
      testing = false;
      drawLayout();
      return;
    }
    if (isBusy()) {
      seqTimer = window.setTimeout(runNext, 150);
      return;
    }
    const no = seqQueue.shift() as number;
    testingMotor = no;
    drawLayout();
    const ok = sendCommand(
      209,
      motorTestParams(no, throttlePct, durationS),
      t('full.full-big-b.act.cmd.motorTest', { n: no, throttle: throttlePct, duration: durationS })
    );
    if (!ok) {
      seqQueue = [];
      testingMotor = null;
      testing = false;
      drawLayout();
      return;
    }
    seqTimer = window.setTimeout(runNext, durationS * 1000 + SEQ_GAP_MS);
  }

  /**
   * 停止：与 QGC 一致 —— 发一条**油门 0、时长 0** 的测试命令。
   *
   * ArduPilot 侧这会立刻走 `motor_test_stop()`（结束测试并上锁）。
   * 上一版那个按钮叫「停止标记」，只清界面高亮，电机还在按原时长转。
   */
  function stopTest(): void {
    window.clearTimeout(singleTimer);
    window.clearTimeout(seqTimer);
    seqQueue = [];
    const no = testingMotor ?? 1;
    testingMotor = null;
    testing = false;
    drawLayout();
    sendCommand(209, motorTestParams(no, 0, 0), t('full.full-big-b.act.cmd.stopMotorTest'));
  }

  /** 测试某个通道：lvl 1=低 2=中 3=高 */
  function testChannel(ch: number, lvl: 1 | 2 | 3): void {
    const row = rows.find((r) => r.ch === ch);
    if (row === undefined) return;
    const lo = row.min ?? 1100;
    const hi = row.max ?? 1900;
    const pwm = Math.round(lvl === 1 ? lo : lvl === 2 ? (lo + hi) / 2 : hi);
    sendCommand(
      183,
      { param1: ch, param2: pwm },
      t('full.full-big-b.act.cmd.channelOutput', { label: row.label, pwm })
    );
    rows = rows.map((r) => (r.ch === ch ? { ...r, live: pwm } : r));
  }

  function preview(ch: number, pwm: number): void {
    rows = rows.map((r) => (r.ch === ch ? { ...r, live: pwm } : r));
  }

  // ---- 保持式测试（ACTUATOR_TEST）----
  // 按住滑块时每 100 ms 重发一次当前值；松手发 NaN 停止。
  // QGC 的 Actuator Testing 就是这个模型（100 ms 看门狗 + 停止发 NaN）。
  let holdTimer = 0;
  let holdCh: number | null = null;

  function beginHold(ch: number): void {
    if (!propsRemoved) return;
    const row = rows.find((r) => r.ch === ch);
    if (row === undefined || row.fn === null || row.fn <= 0) return;
    endHold();
    holdCh = ch;
    const tick = (): void => {
      const cur = rows.find((r) => r.ch === ch);
      if (cur === undefined || cur.fn === null) return;
      actuatorTest(cur.fn, cur.live ?? cur.min ?? 1100, 1);
    };
    tick();
    holdTimer = window.setInterval(tick, 100);
  }

  function endHold(): void {
    window.clearInterval(holdTimer);
    holdTimer = 0;
    if (holdCh !== null) {
      const row = rows.find((r) => r.ch === holdCh);
      if (row !== undefined && row.fn !== null && row.fn > 0) actuatorStop(row.fn);
      holdCh = null;
    }
  }

  function stopChannel(ch: number): void {
    const row = rows.find((r) => r.ch === ch);
    if (row === undefined) return;
    // ArduPilot 没有「释放舵机」，把 MIN 发回去就是回中位
    const lo = Math.round(row.min ?? 1100);
    sendCommand(
      183,
      { param1: ch, param2: lo },
      t('full.full-big-b.act.cmd.channelCenter', { label: row.label, pwm: lo })
    );
    rows = rows.map((r) => (r.ch === ch ? { ...r, live: null } : r));
  }

  function toggleRelay(n: number, on: boolean): void {
    sendCommand(
      181,
      { param1: n, param2: on ? 1 : 0 },
      on ? t('full.full-big-b.act.cmd.relayClose', { n: n + 1 }) : t('full.full-big-b.act.cmd.relayOpen', { n: n + 1 })
    );
  }

  /** 改功能分配 / 行程 / 反向：直接写参数（走参数通道的串行写入） */
  function setParam(name: string, value: number): void {
    if (!submitWrite(name, value)) lastText = { key: 'full.full-big-b.act.last.writeRejected' };
  }

  function writeHint(name: string): string {
    const w = writeStateOf(name);
    if (w === undefined) return '';
    if (w.phase === 'sending') return t('full.full-big-b.act.write.sending');
    if (w.phase === 'done') return t('full.full-big-b.act.write.done');
    if (w.phase === 'failed') return t('full.full-big-b.act.write.failed', { error: w.error });
    return '';
  }

  onMount(() => {
    const release = acquireParams();
    const timer = window.setInterval(build, REFRESH_MS);
    build();
    return () => {
      window.clearInterval(timer);
      window.clearTimeout(singleTimer);
      window.clearTimeout(seqTimer);
      release();
    };
  });
</script>

<div class="act">
  <div class="hdr">
    <nav aria-label={t('full.full-big-b.act.nav.groupsAria')}>
      {#each groups as entry, gi (gi)}
        <button
          aria-pressed={group === entry}
          disabled={testing && group !== entry}
          onclick={() => {
            if (group !== entry) updateConfig({ section: entry.sections[0][0] });
          }}
        >
          {tx(entry.label)}
        </button>
      {/each}
    </nav>
    <nav class="subnav" aria-label={t('full.full-big-b.act.nav.subAria', { group: tx(group.label) })}>
      {#each group.sections as [key, label] (key)}
        <button
          aria-pressed={section === key}
          disabled={testing && section !== key}
          onclick={() => updateConfig({ section: key })}
        >
          {tx(label)}
        </button>
      {/each}
    </nav>
    <span class="grow"></span>
    <span class="dim">{online ? (px4 ? 'PX4' : 'ArduPilot') : t('full.full-big-b.act.header.testUnavailable')}</span>
    {#if section === 'outputs'}
      <label class="chk">
        <input type="checkbox" bind:checked={showAll} />{t('full.full-big-b.act.header.showAll')}
      </label>
    {/if}
    {#if testing}<button class="tb stop" onclick={stopTest}>{t('full.full-big-b.act.header.stopTest')}</button>{/if}
  </div>
  {#if lastText}<div class="note" role="status">{lastTextText}</div>{/if}
  {#if section === 'params' || section === 'servo' || section === 'relay-config'}
    {@const def = section === 'params' ? 'motor' : section === 'servo' ? 'servo' : 'relay'}
    <div class="parameters">
      {#key def}
        <PanelEditor config={{ def }} panelType={'def-' + def} {panelId} {editing} />
      {/key}
    </div>
  {:else}
    <div class="warn">
      <strong>{t('full.full-big-b.act.safety.heading')}</strong>{t('full.full-big-b.act.safety.body')}
      <label class="chk inline">
        <input type="checkbox" disabled={!online} bind:checked={propsRemoved} />{t(
          'full.full-big-b.act.safety.propsRemoved'
        )}
      </label>
    </div>

    {#if section === 'test'}
      <!-- ============ 电机测试 ============ -->
      <div class="sec">
        <div class="sec-h">
          <b>{t('full.full-big-b.act.motor.heading')}</b>
          <span class="dim">
            {#if px4}
              {px4Meta !== null ? px4Meta.name + ' · ' + px4Meta.type : t('full.full-big-b.act.motor.px4Airframe')}
              {#if sysAutostart !== null}{t('full.full-big-b.act.motor.autostart', {
                  n: Math.round(sysAutostart)
                })}{/if}
            {:else if airframe !== null}
              {airframe.name}{t('full.full-big-b.act.motor.frameInfo', {
                cls: frameClass ?? '—',
                type: frameType ?? '—'
              })}
            {:else}
              {t('full.full-big-b.act.motor.frameUnknown')}
            {/if}
            · {assignedMotors
              ? t('full.full-big-b.act.motor.assigned', { n: assignedMotors })
              : t('full.full-big-b.act.motor.noneAssigned', { n: motorCount })}
          </span>
        </div>
        <div class="motors">
          <canvas bind:this={canvas} class="layout"></canvas>
          <div class="mctl">
            <div class="settings">
              <label>
                {t('full.full-big-b.act.motor.throttle')}
                <input class="num" type="number" min="1" max="100" step="1" bind:value={throttlePct} /> %
              </label>
              <label>
                {t('full.full-big-b.act.motor.duration')}
                <input class="num" type="number" min="1" max="30" step="1" bind:value={durationS} /> s
              </label>
            </div>
            <div class="mbtns">
              {#each Array.from({ length: motorCount }, (_, i) => i + 1) as n (n)}
                <button
                  class="mb"
                  disabled={!propsRemoved || busy}
                  title={airframe !== null
                    ? t('full.full-big-b.act.motor.driveTitle', { n })
                    : t('full.full-big-b.act.motor.driveSeqTitle', { n })}
                  onclick={() => testMotor(n)}
                >
                  {n}
                </button>
              {/each}
              <button class="tb" disabled={!propsRemoved || busy} onclick={testAll}>
                {t('full.full-big-b.act.motor.testAll')}
              </button>
              <button class="tb" disabled={!testing} onclick={stopTest}>{t('full.full-big-b.act.motor.stop')}</button>
            </div>

            <div class="dim small">
              {t('full.full-big-b.act.motor.hint', { duration: durationS })}
            </div>

            {#if airframe !== null}
              <div class="dim small">
                {px4 ? t('full.full-big-b.act.motor.legendPx4') : t('full.full-big-b.act.motor.legendArdu')}{t(
                  'full.full-big-b.act.motor.legendSpin'
                )}
              </div>
              {#if airframe.motors.length !== motorCount}
                <div class="warn small">
                  <strong>{t('full.full-big-b.act.motor.countMismatchHeading')}</strong>{t(
                    'full.full-big-b.act.motor.countMismatchBody',
                    { defined: airframe.motors.length, assigned: motorCount }
                  )}
                </div>
              {/if}
            {:else}
              <div class="warn small">
                <strong>{t('full.full-big-b.act.motor.noGeomHeading')}</strong>
                {px4
                  ? t('full.full-big-b.act.motor.noGeomPrefixPx4')
                  : t('full.full-big-b.act.motor.noGeomPrefixArdu')}{t('full.full-big-b.act.motor.noGeomAfter')}
              </div>
            {/if}

            {#if px4}
              {#if dshotActive()}
                <div class="polrow">
                  {#each Array.from({ length: motorCount }, (_, i) => i + 1) as n (n)}
                    <span class="pol escpol" title={t('full.full-big-b.act.esc.configTitle', { n })}>
                      <b>{n}</b>
                      <button
                        class="tb"
                        disabled={!propsRemoved || busy}
                        onclick={() => escConfigure(1, n, t('full.full-big-b.act.esc.beepLabel'))}
                      >
                        {t('full.full-big-b.act.esc.beep')}
                      </button>
                      <button
                        class="tb"
                        disabled={!propsRemoved || busy}
                        onclick={() => escConfigure(4, n, t('full.full-big-b.act.esc.forwardLabel'))}
                      >
                        {t('full.full-big-b.act.esc.forward')}
                      </button>
                      <button
                        class="tb"
                        disabled={!propsRemoved || busy}
                        onclick={() => escConfigure(5, n, t('full.full-big-b.act.esc.reverseLabel'))}
                      >
                        {t('full.full-big-b.act.esc.reverse')}
                      </button>
                      <button
                        class="tb"
                        disabled={!propsRemoved || busy}
                        onclick={() => escConfigure(2, n, t('full.full-big-b.act.esc.3dOnLabel'))}
                      >
                        {t('full.full-big-b.act.esc.3dOn')}
                      </button>
                      <button
                        class="tb"
                        disabled={!propsRemoved || busy}
                        onclick={() => escConfigure(3, n, t('full.full-big-b.act.esc.3dOffLabel'))}
                      >
                        {t('full.full-big-b.act.esc.3dOff')}
                      </button>
                    </span>
                  {/each}
                </div>
                <div class="dim small">
                  {t('full.full-big-b.act.esc.note1')}<code>DSHOT_MOT_POLn</code>{t('full.full-big-b.act.esc.note2')}<b>
                    {t('full.full-big-b.act.esc.noteNot')}
                  </b>{t('full.full-big-b.act.esc.note3')}
                  <code>MAV_CMD_CONFIGURE_ACTUATOR(311)</code>{t('full.full-big-b.act.esc.note4')}<code>
                    dshot beep1 / reverse / normal / save
                  </code>{t('full.full-big-b.act.esc.note5')}
                </div>
              {:else}
                <div class="dim small">
                  {t('full.full-big-b.act.esc.px4PwmNote')}
                </div>
              {/if}
            {:else if dshotActive()}
              <div class="polrow">
                {#each Array.from({ length: motorCount }, (_, i) => i + 1) as n (n)}
                  <label class="pol" title={t('full.full-big-b.act.dir.dshotTitle')}>
                    <input
                      type="checkbox"
                      checked={motorPolarity(n)}
                      onchange={(e) => setMotorPolarity(n, e.currentTarget.checked)}
                    />{t('full.full-big-b.act.dir.reverse', { n })}
                  </label>
                {/each}
              </div>
              <div class="dim small">
                {t('full.full-big-b.act.dir.dshotHint')}
              </div>
            {:else}
              <div class="dim small">{t('full.full-big-b.act.dir.pwmHint')}</div>
            {/if}
          </div>
        </div>
      </div>
    {:else if section === 'outputs'}
      <!-- ============ 输出通道 ============ -->
      <div class="sec">
        <div class="sec-h">
          <b>{t('full.full-big-b.act.outputs.heading')}</b>
          <span class="dim">{t('full.full-big-b.act.outputs.subtitle')}</span>
        </div>

        {#if paramsState.stage === 'idle' && rows.length === 0}
          <div class="empty">{t('full.full-big-b.act.outputs.emptyDisconnected')}</div>
        {:else if rows.length === 0}
          <div class="empty">
            {t('full.full-big-b.act.outputs.emptyLoading', {
              received: paramsState.received,
              total: paramsState.total || '?'
            })}
          </div>
        {:else}
          <div class="thead">
            <span class="c1">{t('full.full-big-b.act.col.channel')}</span><span class="c2">
              {t('full.full-big-b.act.col.function')}
            </span><span class="c3">{t('full.full-big-b.act.col.min')}</span><span class="c4">
              {t('full.full-big-b.act.col.max')}
            </span><span class="c5">{t('full.full-big-b.act.col.reversed')}</span><span class="c6">
              {t('full.full-big-b.act.col.test')}
            </span>
          </div>
          {#each outGroups as g (g.label)}
            <div class="ghead">
              <span class="glab">{g.label}</span>
              {#if g.timParam !== null}
                {@const curProto = getParamValue(g.timParam) ?? null}
                {@const tops = px4ProtoOptions(g.timParam, curProto)}
                <select
                  class="sel gsel"
                  value={curProto ?? 0}
                  onchange={(e) => setGroupProtocol(g.timParam, Number(e.currentTarget.value))}
                >
                  {#each tops as o (o.value)}
                    <option value={o.value}>{enumText(o)}</option>
                  {/each}
                </select>
                <span class="wh">{writeHint(g.timParam)}</span>
                <span class="gsub">{t('full.full-big-b.act.outputs.groupProtocol', { name: g.timParam })}</span>
              {:else}
                <label class="pol">
                  <input
                    type="checkbox"
                    checked={groupOn(g.rows.map((r) => r.ch))}
                    onchange={(e) =>
                      setGroup(
                        g.rows.map((r) => r.ch),
                        e.currentTarget.checked
                      )}
                  />{t('full.full-big-b.act.outputs.wholeGroupBlh')}
                </label>
              {/if}
            </div>
            {#each g.rows as r (r.ch)}
              {@const opts = fnOptions(r.fnName)}
              <div class="row">
                <span class="c1">{r.label}</span>
                <span class="c2">
                  {#if opts.length > 0}
                    <select
                      class="sel"
                      value={r.fn ?? 0}
                      onchange={(e) => setParam(r.fnName, Number(e.currentTarget.value))}
                    >
                      {#each opts as o (o.value)}
                        <option value={o.value}>{enumText(o)}</option>
                      {/each}
                    </select>
                  {:else}
                    <span class="ro" title={r.fnName}>{fnNameOf(r.fn)}</span>
                  {/if}
                  {#if writeHint(r.fnName) !== ''}<span class="wh">{writeHint(r.fnName)}</span>{/if}
                </span>
                <span class="c3">
                  <input
                    class="num"
                    type="number"
                    step="1"
                    value={r.min ?? 1000}
                    onchange={(e) => setParam(r.minName, Number(e.currentTarget.value))}
                  />
                </span>
                <span class="c4">
                  <input
                    class="num"
                    type="number"
                    step="1"
                    value={r.max ?? 2000}
                    onchange={(e) => setParam(r.maxName, Number(e.currentTarget.value))}
                  />
                </span>
                <span class="c5">
                  {#if isMotorFn(r.fn)}
                    {#if px4}
                      <!-- PX4 没有「电机方向」参数（DSHOT_MOT_POLn 是磁极数）：旋向写在电调里 -->
                      <span class="ro" title={t('full.full-big-b.act.outputs.px4DirTitle')}> — </span>
                    {:else}
                      <!--
                  电机方向：只有 DShot/BLHeli 有参数。PWM 下禁用 ——
                  SERVOn_REVERSED / PWM_x_REV 反的是输出行程，不是旋向。
                -->
                      <input
                        type="checkbox"
                        checked={motorPolarity(motorNoOf(r) ?? 0)}
                        disabled={!motorDirWritable()}
                        title={motorDirWritable()
                          ? t('full.full-big-b.act.outputs.motorDirDshot')
                          : t('full.full-big-b.act.outputs.motorDirPwm')}
                        onchange={(e) => setMotorPolarity(motorNoOf(r) ?? 0, e.currentTarget.checked)}
                      />
                    {/if}
                  {:else}
                    <!-- 舵机：ArduPilot 写 SERVOn_REVERSED，PX4 写 PWM_x_REV 的对应位 -->
                    <input
                      type="checkbox"
                      checked={channelRevOn(r)}
                      title={t('full.full-big-b.act.outputs.servoReverseTitle')}
                      onchange={(e) => setChannelRev(r, e.currentTarget.checked)}
                    />
                  {/if}
                </span>
                <span class="c6">
                  <button class="tb" disabled={!propsRemoved || busy} onclick={() => testChannel(r.ch, 1)}>
                    {t('full.full-big-b.act.outputs.low')}
                  </button>
                  <button class="tb" disabled={!propsRemoved || busy} onclick={() => testChannel(r.ch, 2)}>
                    {t('full.full-big-b.act.outputs.mid')}
                  </button>
                  <button class="tb" disabled={!propsRemoved || busy} onclick={() => testChannel(r.ch, 3)}>
                    {t('full.full-big-b.act.outputs.high')}
                  </button>
                  <button class="tb" disabled={!propsRemoved || busy} onclick={() => stopChannel(r.ch)}>
                    {t('full.full-big-b.act.outputs.stop')}
                  </button>
                  <!-- 按住 = 每 100 ms 重发（ACTUATOR_TEST）；松手发 NaN 停止 -->
                  <input
                    class="sld"
                    type="range"
                    min={Math.round(r.min ?? 1100)}
                    max={Math.round(r.max ?? 1900)}
                    step="5"
                    value={r.live ?? Math.round(r.min ?? 1100)}
                    disabled={!propsRemoved || busy}
                    oninput={(e) => preview(r.ch, Number(e.currentTarget.value))}
                    onpointerdown={() => beginHold(r.ch)}
                    onpointerup={endHold}
                    onpointercancel={endHold}
                  />
                  <span class="live">{r.live === null ? '' : r.live + ' µs'}</span>
                </span>
              </div>
            {/each}
          {/each}
        {/if}
      </div>
    {:else if section === 'protocol'}
      <!-- ============ 输出协议 / DShot 配置 ============ -->
      <div class="sec">
        <div class="sec-h">
          <b>{px4 ? t('full.full-big-b.act.protocol.headingPx4') : t('full.full-big-b.act.protocol.headingArdu')}</b>
          <span class="dim">
            {px4 ? t('full.full-big-b.act.protocol.subtitlePx4') : t('full.full-big-b.act.protocol.subtitleArdu')}
          </span>
        </div>
        {#if px4}
          <!-- PX4 的磁极数（DSHOT_MOT_POLn）在 DShot 参数下面单独排，避免再被误当成旋向 -->
        {/if}
        {#each protoParams as pp (pp.name)}
          {@const meta = getParamMeta(pp.name)}
          {@const cur = getParamValue(pp.name)}
          {@const opts = meta?.values ?? []}
          <div class="prow">
            <span class="plab" title={pp.name}>{tx(pp.label)}</span>
            {#if px4 && PX4_BOOL_PARAMS.includes(pp.name)}
              <select class="sel" value={cur ?? 0} onchange={(e) => setParam(pp.name, Number(e.currentTarget.value))}>
                <option value={0}>{t('full.full-big-b.act.protocol.off0')}</option>
                <option value={1}>{t('full.full-big-b.act.protocol.on1')}</option>
              </select>
            {:else if opts.length > 0}
              <select class="sel" value={cur ?? 0} onchange={(e) => setParam(pp.name, Number(e.currentTarget.value))}>
                {#each opts as o (o.value)}
                  <option value={o.value}>{enumText(o)}</option>
                {/each}
              </select>
            {:else}
              <input
                class="num"
                type="number"
                step={px4 ? px4ParamStep(pp.name) : '1'}
                value={cur ?? 0}
                onchange={(e) => setParam(pp.name, Number(e.currentTarget.value))}
              />
            {/if}
            <span class="wh">{writeHint(pp.name)}</span>
            <span class="dim small">{tx(pp.hint)}</span>
          </div>
        {/each}
        {#if px4}
          <div class="prow">
            <span class="plab">{t('full.full-big-b.act.protocol.poleCount')}</span>
            <div class="polrow">
              {#each Array.from({ length: Math.max(1, motorCount) }, (_, i) => i + 1) as n (n)}
                {@const poleName = PX4_MOTOR_POLES[n - 1] ?? 'DSHOT_MOT_POL1'}
                <label class="pol" title={poleName}>
                  {t('full.full-big-b.act.protocol.motorN', { n })}
                  <input
                    class="num pole"
                    type="number"
                    min="2"
                    max="400"
                    step="2"
                    value={getParamValue(poleName) ?? 14}
                    onchange={(e) => setParam(poleName, Number(e.currentTarget.value))}
                  />
                  {#if writeHint(poleName) !== ''}<span class="wh">{writeHint(poleName)}</span>{/if}
                </label>
              {/each}
            </div>
          </div>
          <div class="dim small">
            {t('full.full-big-b.act.protocol.polesNotePre')}<code>DSHOT_MOT_POLn</code>{t(
              'full.full-big-b.act.protocol.polesNotePost'
            )}
          </div>
        {/if}
        <!--
      输出协议**按定时器组**配置，不是逐通道：
      STM32 一个定时器管 4 个通道，同组通道的协议/频率必须一致。
      地面站读不到板子的定时器映射表，所以按最常见的 4 个一组展示，
      并明确写「实际分组以飞控板文档为准」。
    -->
        {#if px4}
          <div class="dim small">
            {t('full.full-big-b.act.proto.px4.pre')}<strong>{t('full.full-big-b.act.proto.px4.headerRows')}</strong>{t(
              'full.full-big-b.act.proto.px4.afterHeader'
            )}<code>PWM_MAIN_TIM0..2</code> / <code>PWM_AUX_TIM0..2</code>{t(
              'full.full-big-b.act.proto.px4.afterAux'
            )}<strong>{t('full.full-big-b.act.proto.px4.fmu')}</strong>{t(
              'full.full-big-b.act.proto.px4.afterFmu'
            )}<strong>{t('full.full-big-b.act.proto.px4.aux')}</strong>{t(
              'full.full-big-b.act.proto.px4.afterAux2'
            )}<strong>{t('full.full-big-b.act.proto.px4.main')}</strong>{t('full.full-big-b.act.proto.px4.afterMain')}
          </div>
          <div class="dim small">
            <code>DSHOT_ESC_TYPE</code>{t('full.full-big-b.act.proto.px4.esc1')}<strong>
              {t('full.full-big-b.act.proto.px4.not')}
            </strong>{t('full.full-big-b.act.proto.px4.esc2')}<code>DSHOT_TEL_CFG</code>{t(
              'full.full-big-b.act.proto.px4.esc3'
            )}<code>DSHOT_MIN=0</code>{t('full.full-big-b.act.proto.px4.esc4')}
          </div>
        {:else}
          <div class="dim small">
            {t('full.full-big-b.act.proto.ardu.pre')}<code>SERVO_BLH_MASK</code>{t(
              'full.full-big-b.act.proto.ardu.post'
            )}
          </div>
        {/if}
        <div class="dim small">
          {t('full.full-big-b.act.proto.outro.pre')}<strong>
            {t('full.full-big-b.act.proto.outro.powerCycle')}
          </strong>{t('full.full-big-b.act.proto.outro.post')}
        </div>
      </div>
    {:else if section === 'relay'}
      <!-- ============ Relay ============ -->
      <div class="sec">
        <div class="sec-h">
          <b>{t('full.full-big-b.act.relay.heading')}</b>
          <span class="dim">
            {px4
              ? t('full.full-big-b.act.relay.px4None')
              : relayCount > 0
                ? t('full.full-big-b.act.relay.configured', { n: relayCount })
                : t('full.full-big-b.act.relay.notConfigured')}
          </span>
        </div>
        {#if px4}
          <div class="dim small">
            {t('full.full-big-b.act.relay.px4Note')}
          </div>
        {:else if relayCount > 0}
          <div class="relays">
            {#each relays as i (i)}
              <div class="relay">
                <span class="rn">relay {i + 1}</span>
                <button class="tb" disabled={busy} onclick={() => toggleRelay(i, true)}>
                  {t('full.full-big-b.act.relay.close')}
                </button>
                <button class="tb" disabled={busy} onclick={() => toggleRelay(i, false)}>
                  {t('full.full-big-b.act.relay.open')}
                </button>
              </div>
            {/each}
          </div>
        {:else}
          <div class="dim small">{t('full.full-big-b.act.relay.noPin')}</div>
        {/if}
      </div>
    {/if}
  {/if}
</div>

<style>
  .act {
    height: 100%;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .parameters {
    flex: 1;
    min-height: 150px;
  }
  nav {
    display: flex;
    gap: 4px;
    max-width: 100%;
    overflow-x: auto;
  }
  nav button {
    white-space: nowrap;
    border: 1px solid #263c4e;
    border-radius: 6px;
    padding: 6px 10px;
    font: inherit;
    background: #111e29;
    color: #adc4d7;
  }
  nav button[aria-pressed='true'] {
    color: #72e9b3;
    background: #10362e;
    border-color: #288560;
  }
  nav button:disabled {
    opacity: 0.5;
  }
  .subnav {
    border-left: 1px solid #263c4e;
    padding-left: 8px;
  }
  .subnav button {
    padding-inline: 8px;
    background: #0e1821;
  }
  .hdr .stop {
    color: #ffaba1;
    border-color: #ae5148;
  }
  .hdr {
    position: sticky;
    top: 0;
    z-index: 2;
    background: #0d151e;
    flex-wrap: wrap;
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .dim.small {
    font-size: 11px;
    line-height: 1.6;
  }
  .grow {
    flex: 1;
  }
  .chk {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: 11px;
    color: #8aa4bb;
  }
  .chk.inline {
    margin-left: auto;
    color: #ffb020;
    font-weight: 600;
  }
  .warn {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 10px;
    align-items: center;
    font-size: 11px;
    color: #d9a441;
    background: #2a2113;
    border: 1px solid #4a3a1d;
    border-radius: 4px;
    padding: 6px 8px;
    line-height: 1.65;
  }
  .warn strong {
    color: #ffd479;
    font-weight: 600;
  }
  .sec {
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 8px;
    background: #0b131a;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .sec-h {
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .motors {
    display: flex;
    flex-wrap: wrap;
    gap: 10px;
    align-items: stretch;
  }
  .layout {
    flex: none;
    width: 190px;
    height: 190px;
    background: #070c11;
    border: 1px solid #16222d;
    border-radius: 4px;
  }
  .mctl {
    flex: 1 1 260px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
  }
  .settings,
  .settings label {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    color: #a9c0d2;
  }
  .settings {
    column-gap: 20px;
  }
  .settings .num {
    width: 72px;
  }
  .mbtns {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .mb {
    width: 38px;
    padding: 4px 0;
    background: #12202c;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 4px;
    cursor: pointer;
    font-size: 12px;
    font-family: ui-monospace, monospace;
  }
  .mb:hover:not(:disabled) {
    background: #182838;
  }
  .mb:disabled,
  .tb:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }
  .thead {
    display: flex;
    gap: 4px;
    font-size: 11px;
    color: #5d7486;
    border-bottom: 1px solid #16222d;
    padding-bottom: 3px;
  }
  .row {
    display: flex;
    gap: 4px;
    align-items: center;
    padding: 2px 0;
  }
  .c1 {
    width: 46px;
    flex: none;
    font-family: ui-monospace, monospace;
    color: #c9d7e2;
  }
  .c2 {
    flex: 1 1 120px;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .c3,
  .c4 {
    flex: none;
    width: 58px;
  }
  .c5 {
    flex: none;
    width: 26px;
    text-align: center;
  }
  .c6 {
    flex: 2 1 240px;
    display: flex;
    align-items: center;
    gap: 3px;
    min-width: 0;
  }
  .sel {
    width: 100%;
    background: #12202c;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    padding: 2px 4px;
    font-size: 11px;
  }
  .ro {
    font-size: 11px;
    color: #c9d7e2;
  }
  .wh {
    font-size: 11px;
    color: #8aa4bb;
    white-space: nowrap;
  }
  .num {
    width: 100%;
    background: #12202c;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    padding: 2px 4px;
    font-size: 11px;
    font-family: ui-monospace, monospace;
  }
  .tb {
    padding: 2px 6px;
    background: #12202c;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    cursor: pointer;
    font-size: 11px;
    white-space: nowrap;
  }
  .tb:hover:not(:disabled) {
    background: #182838;
  }
  .sld {
    flex: 1;
    min-width: 40px;
  }
  .live {
    width: 52px;
    flex: none;
    font-size: 11px;
    color: #8aa4bb;
    font-family: ui-monospace, monospace;
    text-align: right;
  }
  .warn.small {
    font-size: 11px;
    line-height: 1.6;
  }
  /* 组头：一行说明这是哪一段输出 + 该组的协议 */
  .ghead {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 8px;
    padding: 4px 6px;
    background: #0f1a24;
    border: 1px solid #16222d;
    border-radius: 4px;
  }
  .glab {
    font-size: 11px;
    color: #cfe3f5;
    font-weight: 600;
    min-width: 84px;
  }
  .gsel {
    width: 150px;
  }
  .gsub {
    font-size: 11px;
    color: #5d7486;
    font-family: ui-monospace, monospace;
  }
  .polrow {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .pol {
    display: flex;
    align-items: center;
    gap: 3px;
    font-size: 11px;
    color: #8aa4bb;
  }
  .escpol {
    gap: 3px;
    padding: 2px 4px;
    border: 1px solid #16222d;
    border-radius: 4px;
    background: #0f1a24;
  }
  .escpol b {
    color: #c9d7e2;
    font-family: ui-monospace, monospace;
    min-width: 10px;
    text-align: center;
  }
  .num.pole {
    width: 54px;
    flex: none;
  }
  .sec code {
    color: #9fc3e0;
    font-family: ui-monospace, monospace;
  }
  .prow {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .plab {
    width: 108px;
    flex: none;
    font-size: 11px;
    color: #c9d7e2;
  }
  .prow .sel,
  .prow .num {
    width: 180px;
    flex: none;
  }
  .relays {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .relay {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .rn {
    font-size: 11px;
    color: #8aa4bb;
  }
  .empty {
    color: #8aa4bb;
    font-size: 11px;
    padding: 6px 0;
  }
  .note {
    font-size: 11px;
    color: #8aa4bb;
    font-family: ui-monospace, monospace;
  }
</style>
