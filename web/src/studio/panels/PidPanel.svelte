<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import {
    acquireParams,
    getParamMeta,
    getParamValue,
    paramsState,
    submitWrite,
    writeStateOf,
    onWriteSettled,
    parameterSession,
    isWriteBusy
  } from '../paramsFeed';
  import { pidReview } from '../pidReview.svelte';
  import { checkPidBatch, type PidItem, pidMatches, pidName, pidPeer, pidValid } from '../pid';
  import { commandState } from '../commandFeed';
  import InlineMd from '../InlineMd.svelte';
  import { isPx4Now } from '../autopilotStore.svelte';
  import { localizeParamTable } from '../../lib/paramNames';
  import { formatStep } from '../../lib/numFmt';
  import { currentLocale, t, type MessageKey, type MessageParams } from '../../lib/i18n/lang.svelte';

  /** 一段文案：静态字符串，或调用时才按当前语言取词的函数（切换语言立即更新）。 */
  type Text = string | (() => string);
  function tx(v: Text): string {
    return typeof v === 'function' ? v() : v;
  }
  type UiNote = { key: MessageKey; params?: MessageParams };

  const REFRESH_MS = 300;

  /**
   * 当前是不是 PX4。
   *
   * 固件号本身不是 $state，读一次不会跟随变化 —— 用 autopilotStore 的响应式落点。
   * 两套参数**层结构一样、参数名完全不一样**，所以下面每层都有两份说法。
   */
  const px4 = $derived(isPx4Now());

  interface Row {
    param: string;
    label: Text;
    hint: Text;
    value: number | null;
    min: number;
    max: number;
    step: number;
    /**
     * 滑块区间**不是**飞控元数据给的，是兜底值。
     *
     * 界面必须以 `≈` 标出来 —— 兜底区间只保证"拖得到"，不保证那是飞控认的
     * 上下限（超了会被固件 clamp 或拒绝），不说清楚等于在撒谎。
     */
    approx: boolean;
    unit: string;
  }
  interface Axis {
    title: Text;
    rows: Row[];
  }

  /**
   * 参数按**控制环**分四层，而不是一锅端。
   *
   * 为什么要分层：ArduCopter 的控制是级联的——
   * 位置环算速度、速度环算角度、姿态环算角速度、速率环算电机输出。
   * 调参的因果方向也是这个顺序：**先让内环干净，调外环才有意义**。
   * 一锅端会让人从位置环开始调，然后在外环振荡里永远找不到原因。
   *
   * 每层给一句「什么时候该调这一层」，比只列参数有用。
   */
  /**
   * 一层参数。**两种给法**：
   *
   *   axes + fields  —— 名字由 `pre + '_' + suffix` 拼出来（速率环/姿态环是这种规整命名）
   *   params         —— 直接给完整参数名
   *
   * 为什么允许两种：位置环与导航层的命名**不规整**——
   * `PSC_VELXY_IMAX` 的后缀是 `IMAX` 不是 `_IMAX`，
   * 硬用拼接模型会拼出 `PSC_VELXY__IMAX`（双下划线）全部查不到，
   * 界面上就是一片空白。
   */
  interface Layer {
    key: string;
    /** 完整标题（title 属性 + when 区用） */
    title: Text;
    /** 按钮上的短标签（窄面板里必须短） */
    short: Text;
    /** 什么时候该调这一层 */
    when: Text;
    axes?: { title: Text; pre: string }[];
    fields?: { suffix: string; label: Text; hint: Text }[];
    params?: { name: string; label: Text; hint: Text }[];
    /**
     * **第三种给法：分节 + 完整参数名**（PX4 用这个）。
     *
     * 为什么需要：PX4 的速率环按轴分组（横滚/俯仰/偏航各 5 项），
     * 但组内名字不规整（MC_ROLLRATE_P 与 MPC_XY_VEL_P_ACC 是两种形状），
     * 拼接模型不成立；用 params 铺平又会丢掉「哪几行是同一个轴」这层信息。
     */
    sections?: { title: Text; params: readonly { name: string; label: Text; hint: Text }[] }[];
  }

  const ARD_LAYERS: Layer[] = [
    {
      key: 'rate',
      title: () => t('full.full-big-b.pid.layer.rate.title'),
      short: () => t('full.full-big-b.pid.layer.rate.short'),
      when: () => t('full.full-big-b.pid.layer.ard.rate.when'),
      axes: [
        { title: () => t('full.full-big-b.pid.axis.roll'), pre: 'ATC_RAT_RLL' },
        { title: () => t('full.full-big-b.pid.axis.pitch'), pre: 'ATC_RAT_PIT' },
        { title: () => t('full.full-big-b.pid.axis.yaw'), pre: 'ATC_RAT_YAW' }
      ],
      fields: [
        { suffix: 'P', label: 'P', hint: () => t('full.full-big-b.pid.layer.ard.rate.field.p.hint') },
        { suffix: 'I', label: 'I', hint: () => t('full.full-big-b.pid.layer.ard.rate.field.i.hint') },
        { suffix: 'D', label: 'D', hint: () => t('full.full-big-b.pid.layer.ard.rate.field.d.hint') },
        { suffix: 'FF', label: 'FF', hint: () => t('full.full-big-b.pid.layer.ard.rate.field.ff.hint') },
        {
          suffix: 'FLTD',
          label: () => t('full.full-big-b.pid.layer.ard.rate.field.fltd.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.rate.field.fltd.hint')
        }
      ]
    },
    {
      key: 'angle',
      title: () => t('full.full-big-b.pid.layer.angle.title'),
      short: () => t('full.full-big-b.pid.layer.angle.short'),
      when: () => t('full.full-big-b.pid.layer.ard.angle.when'),
      axes: [
        { title: () => t('full.full-big-b.pid.axis.roll'), pre: 'ATC_ANG_RLL' },
        { title: () => t('full.full-big-b.pid.axis.pitch'), pre: 'ATC_ANG_PIT' },
        { title: () => t('full.full-big-b.pid.axis.yaw'), pre: 'ATC_ANG_YAW' }
      ],
      fields: [
        {
          suffix: 'P',
          label: () => t('full.full-big-b.pid.layer.ard.angle.field.p.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.angle.field.p.hint')
        }
      ]
    },
    {
      key: 'pos',
      title: () => t('full.full-big-b.pid.layer.pos.title'),
      short: () => t('full.full-big-b.pid.layer.pos.short'),
      when: () => t('full.full-big-b.pid.layer.pos.when'),
      // **直接给完整参数名，不做拼接**。
      // 上一版用 `pre + '_' + suffix` 拼，而这里 suffix 自己带下划线
      // （`_IMAX`/`_SPEED`），拼出来是 `PSC_VELXY__IMAX`（双下划线）——
      // 全部查不到，界面上一片空白。这一层的命名规则和速率环不一样，
      // 拼接模型在这里不成立。
      // **参数名来自 ArduCopter 4.6+ 的实际命名**，与 4.5 及更早完全不同：
      //   旧：PSC_POSXY_P / PSC_VELXY_* / PSC_POSZ_P / PSC_VELZ_*
      //   新：PSC_NE_*（North-East，水平两轴合一）/ PSC_D_*（Down，垂直）
      //
      // 这不是猜的：用 SITL 4.7.2 拉了一遍参数表，PSC_ 下确实只有这 32 个，
      // 旧的 PSC_POSXY_P 一个都没有，WPNAV_* 整组消失。
      params: [
        {
          name: 'PSC_NE_POS_P',
          label: () => t('full.full-big-b.pid.layer.ard.pos.horizPosP.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.pos.horizPosP.hint')
        },
        {
          name: 'PSC_NE_VEL_P',
          label: () => t('full.full-big-b.pid.layer.ard.pos.horizVelP.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.pos.horizVelP.hint')
        },
        {
          name: 'PSC_NE_VEL_I',
          label: () => t('full.full-big-b.pid.layer.ard.pos.horizVelI.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.pos.horizVelI.hint')
        },
        {
          name: 'PSC_NE_VEL_IMAX',
          label: () => t('full.full-big-b.pid.layer.ard.pos.horizVelImax.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.pos.horizVelImax.hint')
        },
        {
          name: 'PSC_NE_VEL_D',
          label: () => t('full.full-big-b.pid.layer.ard.pos.horizVelD.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.pos.horizVelD.hint')
        },
        {
          name: 'PSC_NE_VEL_FLTD',
          label: () => t('full.full-big-b.pid.layer.ard.pos.horizVelFltd.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.pos.horizVelFltd.hint')
        },
        {
          name: 'PSC_D_POS_P',
          label: () => t('full.full-big-b.pid.layer.ard.pos.vertPosP.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.pos.vertPosP.hint')
        },
        {
          name: 'PSC_D_VEL_P',
          label: () => t('full.full-big-b.pid.layer.ard.pos.vertVelP.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.pos.vertVelP.hint')
        },
        {
          name: 'PSC_D_VEL_I',
          label: () => t('full.full-big-b.pid.layer.ard.pos.vertVelI.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.pos.vertVelI.hint')
        },
        {
          name: 'PSC_D_ACC_P',
          label: () => t('full.full-big-b.pid.layer.ard.pos.vertAccP.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.pos.vertAccP.hint')
        },
        {
          name: 'PSC_ANGLE_MAX',
          label: () => t('full.full-big-b.pid.layer.ard.pos.angleMax.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.pos.angleMax.hint')
        }
      ]
    },
    {
      key: 'nav',
      title: () => t('full.full-big-b.pid.layer.ard.nav.title'),
      short: () => t('full.full-big-b.pid.layer.nav.short'),
      when: () => t('full.full-big-b.pid.layer.nav.when'),
      //
      // **`WPNAV_*` 在 ArduCopter 4.6+ 已被移除**（实测 SITL 4.7.2 拉参数：WPNAV_ 前缀 0 个）。
      // 现在的对应物是 LOIT_*（悬停模式）与 PSC_ANGLE_MAX（倾角限制）。
      params: [
        {
          name: 'LOIT_ACC_MAX_M',
          label: () => t('full.full-big-b.pid.layer.ard.nav.accMax.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.nav.accMax.hint')
        },
        {
          name: 'LOIT_ANG_MAX',
          label: () => t('full.full-big-b.pid.layer.ard.nav.angMax.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.nav.angMax.hint')
        },
        {
          name: 'LOIT_BRK_ACC_M',
          label: () => t('full.full-big-b.pid.layer.ard.nav.brkAcc.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.nav.brkAcc.hint')
        },
        {
          name: 'LOIT_BRK_DELAY',
          label: () => t('full.full-big-b.pid.layer.ard.nav.brkDelay.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.nav.brkDelay.hint')
        },
        {
          name: 'LOIT_BRK_JRK_M',
          label: () => t('full.full-big-b.pid.layer.ard.nav.brkJrk.label'),
          hint: () => t('full.full-big-b.pid.layer.ard.nav.brkJrk.hint')
        }
      ]
    }
  ];

  /**
   * PX4 的四层。**参数名一个都不是猜的**，全部来自 src/lib/paramNames.ts，
   * 而那里的每个名字都由 scripts/check-px4-params.mjs 对照
   * data/px4-params-1.18.txt（真机 PX4 1.18.0-rc 导出的 1200 个参数名）逐条校验过。
   *
   * 与 ArduPilot 的**结构性差异**（不是名字差异，调法也不一样）：
   *   * 速率环多一个 K（总增益缩放，乘在 P/I/D/FF 上）；
   *   * 速率环**没有** FLTD 这种 D 项低通参数；
   *   * 姿态环每轴只有一个 P（MC_ROLL_P / MC_PITCH_P / MC_YAW_P）；
   *   * 位置环叫 MPC_*，加速度环增益写成 *_P_ACC 这种形状。
   */
  /** PX4 的四层（参数标签/提示/轴名按当前语言从 paramNames 的本地化表取；参数名保持不变）。 */
  const PX4_LAYERS = $derived.by((): Layer[] => {
    const loc = currentLocale();
    return [
      {
        key: 'rate',
        title: () => t('full.full-big-b.pid.layer.rate.title'),
        short: () => t('full.full-big-b.pid.layer.rate.short'),
        when: () => t('full.full-big-b.pid.layer.px4.rate.when'),
        sections: localizeParamTable('pidRate', loc).map((g) => ({ title: g.axis, params: g.params }))
      },
      {
        key: 'angle',
        title: () => t('full.full-big-b.pid.layer.angle.title'),
        short: () => t('full.full-big-b.pid.layer.angle.short'),
        when: () => t('full.full-big-b.pid.layer.px4.angle.when'),
        sections: [
          {
            title: () => t('full.full-big-b.pid.layer.px4.angle.section'),
            params: localizeParamTable('pidAngle', loc)
          }
        ]
      },
      {
        key: 'pos',
        title: () => t('full.full-big-b.pid.layer.pos.title'),
        short: () => t('full.full-big-b.pid.layer.pos.short'),
        when: () => t('full.full-big-b.pid.layer.pos.when'),
        sections: [
          {
            title: () => t('full.full-big-b.pid.layer.px4.pos.section'),
            params: localizeParamTable('pidPos', loc)
          }
        ]
      },
      {
        key: 'nav',
        title: () => t('full.full-big-b.pid.layer.px4.nav.title'),
        short: () => t('full.full-big-b.pid.layer.nav.short'),
        when: () => t('full.full-big-b.pid.layer.nav.when'),
        sections: [
          {
            title: () => t('full.full-big-b.pid.layer.px4.nav.section'),
            params: localizeParamTable('pidLimit', loc)
          }
        ]
      }
    ];
  });

  /** 当前固件用哪一套层定义 */
  const layers = $derived(px4 ? PX4_LAYERS : ARD_LAYERS);

  /** 当前看哪一层。默认速率环——按因果顺序，用户应该从里往外调 */
  let layerKey = $state('rate');
  const layer = $derived(layers.find((l) => l.key === layerKey) ?? layers[0]!);

  // 换层要重建 rows（不同层的参数完全不同）
  $effect(() => {
    // 读一次 layerKey 建立依赖（它唯一的用途就是当变更信号）
    const k = layerKey;
    currentLocale(); // 语言切换也触发重建（PX4 参数标签/提示随 locale 变）
    if (k !== '') untrack(build);
  });

  let axes = $state<Axis[]>([]);
  let loaded = $state(false);
  /**
   * 有元数据但一个值都没读到 —— 实际会发生（没连飞控 / 参数还没推完）。
   * 这时滑块会渲染在默认位置，看起来像"飞控里的值是 0.2"，其实不是。
   */
  let valueMissing = $state(false);

  /**
   * 从**当前固件的参数元数据**取区间与步进；取不到才用保守兜底。
   *
   * 两套固件的元数据走的是同一个 `params.meta` 通道（服务端按固件选文件）：
   *   ArduPilot → `data/apm.pdef.xml`（pdef）
   *   PX4       → `data/px4-parameters.xml`（v3，`<range>min max</range>` + `<increment>`）
   * 所以 PX4 的 `MC_*` 现在也能拿到真实区间 —— 上一版这里是"PX4 永远取不到"，
   * 面板只能给兜底，用户看到的就是「一根不知道拖到哪算过头的滑条」。
   *
   * 兜底仍然要留：元数据里确实有没写区间的参数（`MC_ROLLRATE_FF` 就是，只有
   * `R: 0 1` 之外的说明）。这时返回 approx = true，界面用 `≈` 标出来。
   */
  function rangeOf(param: string): { min: number; max: number; step: number; fromMeta: boolean } {
    const m = getParamMeta(param);
    if (m?.range !== undefined && m.range.length === 2 && m.range[1] > m.range[0]) {
      const span = m.range[1] - m.range[0];
      // 元数据没写 increment 时按 200 档分——足够细，又不会让滑块走到"抖一下改太多"
      const step = typeof m.increment === 'number' && m.increment > 0 ? m.increment : span / 200;
      return { min: m.range[0], max: m.range[1], step, fromMeta: true };
    }
    // 兜底：按常见量级给个能让用户拖起来的区间
    //   ArduPilot：PID 一般 0..1，滤波 0..100 Hz
    //   PX4      ：角速率上限是度/秒、速度/加速度是米制、油门是 0..1
    const isFilter = param.endsWith('FLTD') || param.endsWith('FLTE');
    if (isFilter) return { min: 0, max: 100, step: 1, fromMeta: false };
    if (/RATE_MAX$/.test(param)) return { min: 0, max: 1500, step: 5, fromMeta: false };
    if (/THR_HOVER$/.test(param)) return { min: 0, max: 1, step: 0.01, fromMeta: false };
    if (
      /^(MPC_XY_VEL_MAX|MPC_Z_VEL_MAX_UP|MPC_Z_VEL_MAX_DN|MPC_XY_CRUISE|MPC_ACC_HOR|MPC_TILTMAX|MPC_MAN_TILT_MAX)/.test(
        param
      )
    ) {
      return { min: 0, max: 50, step: 0.5, fromMeta: false };
    }
    // **兜底步进与量级挂钩**：D 项常在 1e-3 量级，用 1e-3 的步进会「一拖就翻倍」；
    // 这里按最终展示的精度取 3 位有效数字级别的步进。
    return { min: 0, max: 1, step: 0.001, fromMeta: false };
  }

  /**
   * 造一行。**判据是「pdef 里有定义 或 飞控里有值」**，不是「pdef 里有定义」。
   *
   * 为什么要改：PX4 的参数不在我们的 pdef 里（pdef 是 ArduPilot 的），
   * 原来的 makeRow 会把它们**全部过滤掉**，于是 PX4 上一个滑块都不显示 ——
   * 看起来就是"面板坏了"。而飞控上这些参数是实打实存在的，值也读得到。
   * 只要读得到值，就给一行（范围走 rangeOf 的兜底区间）。
   * 两头都没有（既无定义又无值）才返回 null，不画空壳。
   */
  function makeRow(param: string, label: Text, hint: Text): Row | null {
    param = pidName(param, getParamValue);
    if (getParamMeta(param) === null && getParamValue(param) === null) return null;
    const r = rangeOf(param);
    return {
      param,
      label,
      hint,
      value: getParamValue(param),
      min: r.min,
      max: r.max,
      step: r.step,
      approx: !r.fromMeta,
      unit: getParamMeta(param)?.units ?? ''
    };
  }

  let liveValues = $state<Record<string, number | null>>({});
  function build(): void {
    if (pidReview.pending)
      liveValues = Object.fromEntries(pidReview.pending.items.map((i) => [i.name, getParamValue(i.name)]));
    if (session !== parameterSession || firmware !== px4) {
      session = parameterSession;
      firmware = px4;
      message = entries.length ? { key: 'full.full-big-b.pid.msg.clearedOnChange' } : null;
      drafts = {};
      verified = {};
      guarded = [];
      pidReview.rollback = undefined;
      linked = false;
      queue = [];
    }
    online = commandState.available;
    const L = layer;
    const out: Axis[] = [];

    // 形式三：分节 + 完整参数名（PX4 的四层）
    if (L.sections !== undefined) {
      const secOut: Axis[] = [];
      for (const s of L.sections) {
        const rows: Row[] = [];
        for (const p of s.params) {
          const row = makeRow(p.name, p.label, p.hint);
          if (row !== null) rows.push(row);
        }
        secOut.push({ title: s.title, rows });
      }
      axes = secOut;
      loaded = secOut.some((a) => a.rows.length > 0);
      const allSec = secOut.flatMap((a) => a.rows);
      valueMissing = loaded && allSec.length > 0 && allSec.every((r) => r.value === null);
      return;
    }

    // 形式一：完整参数名（位置环/导航层）
    if (L.params !== undefined) {
      const rows: Row[] = [];
      for (const p of L.params) {
        const row = makeRow(p.name, p.label, p.hint);
        if (row !== null) rows.push(row);
      }
      out.push({ title: L.title, rows });
      axes = out;
      loaded = out.some((a) => a.rows.length > 0);
      const all = out.flatMap((a) => a.rows);
      valueMissing = loaded && all.length > 0 && all.every((r) => r.value === null);
      return;
    }

    // 形式二：pre + suffix 拼接（速率环/姿态环）
    for (const ax of L.axes ?? []) {
      const rows: Row[] = [];
      for (const f of L.fields ?? []) {
        const row = makeRow(ax.pre + '_' + f.suffix, f.label, f.hint);
        if (row !== null) rows.push(row);
      }
      out.push({ title: ax.title, rows });
    }
    axes = out;
    loaded = out.some((a) => a.rows.length > 0);
    // 全部行的 value 都是 null -> 有定义但没值
    const allRows = out.flatMap((a) => a.rows);
    valueMissing = loaded && allRows.length > 0 && allRows.every((r) => r.value === null);
  }

  type Change = { before: number; value: number };
  let drafts = $state<Record<string, Change>>({});
  let verified = $state<Record<string, Change>>({});
  let linked = $state(false);
  let online = $state(false);
  let session = parameterSession;
  let firmware = isPx4Now();
  let message = $state<UiNote | null>(null);
  const messageText = $derived(message ? t(message.key, message.params) : '');
  let queue = $state<string[]>([]);
  const busy = $derived(queue.length > 0);
  const entries = $derived(Object.entries(drafts));

  let guarded = $state<PidItem[]>([]);
  let batch: PidItem[] = [];
  const rollback = $derived(
    pidReview.rollback?.session === parameterSession && pidReview.rollback?.px4 === px4 ? pidReview.rollback.items : []
  );
  $effect(() => {
    const focus = pidReview.focus;
    if (focus && focus.px4 === px4) layerKey = focus.layer;
  });

  function stageReview(items: PidItem[], restore: boolean) {
    if (busy) return;
    if (!commandState.available || session !== parameterSession || firmware !== isPx4Now())
      return stop('full.full-big-b.pid.msg.connectFirst');
    if (entries.length) return stop('full.full-big-b.pid.msg.resolveDrafts');
    if (restore && pidReview.rollback?.session !== session)
      return stop('full.full-big-b.pid.msg.sessionChangedRollback');
    const warning = checkPidBatch(items, px4, getParamValue, rangeOf, drafts, currentLocale());
    if (warning) return stop({ key: 'full.full-big-b.pid.msg.checkFailed', params: { reason: warning } });
    if (!restore && !window.confirm(t('full.full-big-b.pid.confirm.stageReview'))) return;
    linked = false;
    for (const item of items) stage(item.name, item.value, false);
    guarded = items;
    if (!restore) {
      layerKey = pidReview.pending?.layer ?? 'rate';
      pidReview.pending = undefined;
    }
    message = restore
      ? { key: 'full.full-big-b.pid.msg.rollbackStaged' }
      : { key: 'full.full-big-b.pid.msg.candidatesStaged' };
  }

  function delta({ before, value }: Change): string {
    if (!Number.isFinite(value)) return t('full.full-big-b.pid.delta.enterNumber');
    if (before === 0) return t('full.full-big-b.pid.delta.fromZero', { signed: (value > 0 ? '+' : '') + value });
    const pct = ((value - before) / Math.abs(before)) * 100;
    return t('full.full-big-b.pid.delta.fromValue', {
      before,
      pct: (pct > 0 ? '+' : '') + Number(pct.toFixed(2)) + '%'
    });
  }

  function valid(name: string, change: Change): boolean {
    const { min, max } = rangeOf(name);
    return getParamValue(name) === change.before && pidValid(change.value, min, max);
  }

  function stage(name: string, value: number, pair = linked): void {
    if (busy || !commandState.available || session !== parameterSession || firmware !== isPx4Now()) return;
    const peer = pair ? pidPeer(name) : null;
    const names = peer ? [name, peer] : [name];
    if (names.some((n) => !Number.isFinite(getParamValue(n)))) {
      message = { key: 'full.full-big-b.pid.msg.peerMissing' };
      return;
    }
    message = null;
    for (const n of names) {
      const before = drafts[n]?.before ?? getParamValue(n)!;
      if (pidMatches(before, value)) delete drafts[n];
      else drafts[n] = { before, value };
    }
  }

  function stop(note: MessageKey | UiNote): void {
    queue = [];
    message = typeof note === 'string' ? { key: note } : note;
  }

  function sendNext(): void {
    const name = queue[0];
    if (!name) return stop('full.full-big-b.pid.msg.batchDone');
    const change = drafts[name];
    if (
      !commandState.available ||
      session !== parameterSession ||
      firmware !== isPx4Now() ||
      !change ||
      !valid(name, change)
    )
      return stop({ key: 'full.full-big-b.pid.msg.stateChanged', params: { name } });
    if (isWriteBusy() || !submitWrite(name, change.value))
      return stop({ key: 'full.full-big-b.pid.msg.submitFailed', params: { name } });
    message = { key: 'full.full-big-b.pid.msg.waitingReadback', params: { name, n: queue.length } };
  }

  function apply(): void {
    if (busy || !entries.length) return;
    if (guarded.some((item) => drafts[item.name] && pidMatches(item.value, drafts[item.name].value))) {
      if (
        entries.some(
          ([name, change]) => !guarded.some((item) => item.name === name && pidMatches(item.value, change.value))
        )
      )
        return stop('full.full-big-b.pid.msg.mixedBatch');
      const warning = checkPidBatch(guarded, px4, getParamValue, rangeOf, {}, currentLocale());
      if (warning) return stop({ key: 'full.full-big-b.pid.msg.checkFailed', params: { reason: warning } });
    }
    const invalid = entries.find(([n, c]) => !valid(n, c));
    if (invalid) return stop({ key: 'full.full-big-b.pid.msg.invalidValue', params: { name: invalid[0] } });
    const list = entries.map(([n, c]) => n + '   ' + c.before + ' → ' + c.value + ' ' + (getParamMeta(n)?.units ?? ''));
    if (!window.confirm(t('full.full-big-b.pid.confirm.apply', { list: list.join('\n') }))) return;
    batch = [];
    queue = entries.map(([n]) => n);
    sendNext();
  }

  onMount(() => {
    const release = acquireParams();
    const unsubscribe = onWriteSettled((name, ok, error) => {
      if (name !== queue[0]) return;
      const change = drafts[name]!;
      if (!ok) return stop({ key: 'full.full-big-b.pid.msg.writeFailed', params: { name, error } });
      const actual = writeStateOf(name)?.value ?? null;
      if (!pidMatches(change.value, actual)) {
        return stop({
          key: 'full.full-big-b.pid.msg.readbackMismatch',
          params: { name, actual: actual ?? t('full.full-big-b.pid.msg.unknown') }
        });
      }
      if (session !== parameterSession || firmware !== isPx4Now())
        return stop('full.full-big-b.pid.msg.sessionChangedReadback');
      batch.push({ name, before: actual!, value: change.before });
      pidReview.rollback = { session, px4: firmware, items: [...batch] };
      verified[name] = { before: verified[name]?.before ?? change.before, value: actual! };
      delete drafts[name];
      guarded = guarded.filter((item) => item.name !== name);
      queue.shift();
      build();
      sendNext();
    });
    const timer = window.setInterval(build, REFRESH_MS);
    build();
    return () => {
      unsubscribe();
      window.clearInterval(timer);
      release();
    };
  });
</script>

<div class="pid">
  <div class="hdr">
    <b>{t('full.full-big-b.pid.title')}</b>
    <span class="dim">{t('full.full-big-b.pid.subtitle')}</span>
    <label><input type="checkbox" bind:checked={linked} disabled={busy} /> {t('full.full-big-b.pid.linkLabel')}</label>
    <button
      disabled={busy || !entries.length}
      onclick={() => {
        drafts = {};
        guarded = [];
        message = null;
      }}
    >
      {t('full.full-big-b.pid.discardAll')}
    </button>
    <button class="apply" disabled={busy || !online || !entries.length} onclick={apply}>
      {t('full.full-big-b.pid.applyCount', { n: entries.length })}
    </button>
  </div>
  {#if pidReview.focus}
    <div class="review">
      {#if pidReview.focus.px4 !== px4}{t('full.full-big-b.pid.focusFirmwareMismatch')}
      {:else}
        {t('full.full-big-b.pid.focusLog', {
          names: pidReview.focus.names.map((n) => pidName(n, getParamValue)).join(' / ')
        })}
        <button
          onclick={() => {
            if (pidReview.focus) layerKey = pidReview.focus.layer;
          }}
        >
          {t('full.full-big-b.pid.focusLocate')}
        </button>
      {/if}
      <button onclick={() => (pidReview.focus = undefined)}>{t('full.full-big-b.pid.focusClear')}</button>
    </div>
  {/if}
  {#if pidReview.pending}
    {@const pending = pidReview.pending}
    <div class="review">
      <strong>{t('full.full-big-b.pid.pendingTitle', { source: pending.source })}</strong>
      {#each pending.items as item (item.name)}
        <div>
          {t('full.full-big-b.pid.pendingItem', {
            name: item.name,
            before: item.before,
            value: item.value,
            fc: liveValues[item.name] ?? t('full.full-big-b.pid.status.notRead')
          })}
        </div>
      {/each}
      <button disabled={busy || !online} onclick={() => stageReview(pending.items, false)}>
        {t('full.full-big-b.pid.pendingStage')}
      </button>
      <button disabled={busy} onclick={() => (pidReview.pending = undefined)}>
        {t('full.full-big-b.pid.pendingDiscard')}
      </button>
    </div>
  {/if}
  {#if rollback.length}
    <details class="review">
      <summary>{t('full.full-big-b.pid.rollbackTitle', { n: rollback.length })}</summary>
      {#each rollback as item (item.name)}
        <div>{item.name} · {item.before} → {item.value}</div>
      {/each}
      <button disabled={busy || !online} onclick={() => stageReview(rollback, true)}>
        {t('full.full-big-b.pid.rollbackStage')}
      </button>
    </details>
  {/if}
  {#if message}<div class="warn" role="status">{messageText}</div>{/if}
  {#if entries.length}
    <details>
      <summary>{t('full.full-big-b.pid.draftsSummary', { n: entries.length })}</summary>
      {#each entries as [name, change] (name)}
        <div class="preview">
          <code>{name}</code>
          {change.before} → {Number.isFinite(change.value)
            ? change.value
            : t('full.full-big-b.pid.status.invalidShort')}
          {getParamMeta(name)?.units ?? ''}
          <button
            disabled={busy}
            onclick={() => {
              delete drafts[name];
              message = null;
            }}
          >
            {t('full.full-big-b.pid.undo')}
          </button>
        </div>
      {/each}
    </details>
  {/if}

  <!--
    层切换。**按控制环的因果顺序排**，默认打开内环——
    调参必须从里往外：内环不干净，外面怎么调都是白调。
  -->
  <!--
    层按钮用**短标签**。完整标题（「① 速率环（内环，最先调）」）在窄面板里
    会折成三行，四个按钮就吃掉半个面板。完整说明放 title 与下方 when 区。
  -->
  <div class="layers">
    {#each layers as l, i (l.key)}
      <button
        class="lay"
        class:on={layerKey === l.key}
        title={tx(l.title) + '\n\n' + tx(l.when)}
        onclick={() => (layerKey = l.key)}
      >
        <span class="num">{i + 1}</span>{tx(l.short)}
      </button>
    {/each}
  </div>

  <!-- when 里有 `**重点**` 标记，必须走 InlineMd，否则星号原样显示 -->
  <div class="when">
    <strong>{t('full.full-big-b.pid.whenLabel')}</strong><InlineMd text={tx(layer.when)} />
  </div>

  {#if px4}
    <!-- 这一侧的结构说明：参数形状与常见经验里的那套不同，先说清楚再让人调 -->
    <div class="warn">
      {t('full.full-big-b.pid.px4Note.pre')}<code>MC_*</code> / <code>MPC_*</code>{t(
        'full.full-big-b.pid.px4Note.params'
      )}<strong>K</strong>{t('full.full-big-b.pid.px4Note.k')}
    </div>
  {/if}

  {#if valueMissing}
    <div class="warn">
      {t('full.full-big-b.pid.valueMissing.pre')}<strong>{t('full.full-big-b.pid.valueMissing.strong')}</strong>{t(
        'full.full-big-b.pid.valueMissing.post'
      )}
    </div>
  {/if}

  {#if !loaded}
    <!-- 与围栏面板同理：loaded 的判断是「pdef 里有 ATC_RAT_* 就算 loaded」，
         所以在没连飞控时也会渲染滑块（值显示 —）。
         走到这里只可能是 pdef 里没有这些参数。 -->
    <div class="empty">
      {#if paramsState.stage === 'idle'}
        {t('full.full-big-b.pid.empty.noData', { list: px4 ? 'MC_*' : 'ATC_RAT_*' })}
      {:else}
        {t('full.full-big-b.pid.empty.fetchingNoPid', {
          received: paramsState.received,
          total: paramsState.total || '?'
        })}
      {/if}
    </div>
  {:else}
    {#each axes as ax, axi (axi)}
      {#if ax.rows.length > 0}
        <div class="axis">
          <div class="atitle">{tx(ax.title)}</div>
          {#each ax.rows as r (r.param)}
            {@const draft = drafts[r.param]}
            {@const last = verified[r.param]}
            {@const v = draft?.value ?? r.value}
            {@const peer = linked ? pidPeer(r.param) : null}
            {@const missingPeer =
              peer && !axes.some((a) => a.rows.some((other) => other.param === peer && other.value !== null))}
            {@const locked = busy || !online || r.value === null || !!missingPeer}
            {@const invalid = draft && !valid(r.param, draft)}
            <div
              class="row"
              class:marked={pidReview.focus?.px4 === px4 &&
                pidReview.focus.names.some((n) => pidName(n, getParamValue) === r.param)}
              class:changed={!!draft}
            >
              <span class="lbl" title={tx(r.hint)}>{tx(r.label)} {r.unit}<code>{r.param}</code></span>
              <input
                class="slider"
                aria-label={tx(r.label) + ' ' + r.param}
                type="range"
                min={r.min}
                max={r.max}
                step={r.step}
                disabled={locked}
                value={Number.isFinite(v) ? v : r.min}
                oninput={(e) => stage(r.param, e.currentTarget.valueAsNumber)}
              />
              <div class="edit">
                <button
                  disabled={locked || v === null || !(v > r.min)}
                  aria-label={t('full.full-big-b.pid.row.decAria', { name: r.param })}
                  onclick={() => stage(r.param, Math.max(r.min, Number((v! - r.step).toPrecision(10))))}
                >
                  −
                </button>
                <input
                  type="number"
                  aria-label={t('full.full-big-b.pid.row.exactAria', { name: r.param })}
                  min={r.min}
                  max={r.max}
                  step="any"
                  value={Number.isFinite(v) ? v : ''}
                  disabled={locked}
                  placeholder="—"
                  oninput={(e) => stage(r.param, e.currentTarget.valueAsNumber)}
                />
                <button
                  disabled={locked || v === null || !(v < r.max)}
                  aria-label={t('full.full-big-b.pid.row.incAria', { name: r.param })}
                  onclick={() => stage(r.param, Math.min(r.max, Number((v! + r.step).toPrecision(10))))}
                >
                  +
                </button>
                {#if draft}
                  <button
                    disabled={busy}
                    onclick={() => {
                      delete drafts[r.param];
                      message = null;
                    }}
                  >
                    {t('full.full-big-b.pid.undo')}
                  </button>
                {:else if last && r.value === last.value && !pidMatches(last.before, last.value)}
                  <button
                    disabled={locked}
                    title={t('full.full-big-b.pid.row.restoreTitle', { value: last.before })}
                    onclick={() => stage(r.param, last.before, false)}
                  >
                    {t('full.full-big-b.pid.row.restore')}
                  </button>
                {/if}
              </div>
              <span class="st" class:bad={invalid} class:ok={!draft && last && r.value === last.value}>
                {#if invalid}
                  {draft.before !== r.value
                    ? t('full.full-big-b.pid.status.originalChanged')
                    : t('full.full-big-b.pid.status.outOfRange')}
                {:else if draft}
                  {delta(draft)}
                {:else if last && r.value === last.value}
                  {t('full.full-big-b.pid.status.verified', { delta: delta(last) })}
                {:else if missingPeer}
                  {t('full.full-big-b.pid.status.peerNotRead')}
                {:else if locked && !busy}
                  {t('full.full-big-b.pid.status.notRead')}
                {/if}
              </span>
              <!-- 刻度：下限 —— 上限。≈ 表示这个区间是兜底，不是飞控元数据给的 -->
              <div
                class="scale"
                title={r.approx
                  ? t('full.full-big-b.pid.scale.approxTip', { name: r.param })
                  : t('full.full-big-b.pid.scale.metaTip', { name: r.param })}
              >
                <span>{r.approx ? '≈' : ''}{formatStep(r.min, r.step)}</span>
                <span>{r.approx ? '≈' : ''}{formatStep(r.max, r.step)}</span>
              </div>
            </div>
          {/each}
        </div>
      {/if}
    {/each}
  {/if}
</div>

<style>
  .review {
    padding: 6px 10px;
    margin: 5px 0;
    border: 1px solid #2d6169;
    border-radius: 6px;
    color: #b9dce2;
    overflow-wrap: anywhere;
    max-height: 38vh;
    overflow: auto;
    flex: none;
  }
  .row.marked {
    box-shadow: inset 3px 0 #52d8a4;
    background: #133239;
  }

  .pid {
    container-type: inline-size;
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
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }
  .hdr label {
    margin-left: auto;
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .hdr button,
  .preview button,
  .edit button,
  .edit input {
    border: 1px solid #2a4256;
    background: #12212e;
    color: #cfe3f5;
    border-radius: 4px;
    font-size: 12px;
    padding: 4px 7px;
  }
  .hdr .apply:enabled {
    background: #35d07f;
    color: #071712;
    font-weight: 600;
  }
  button:disabled,
  input:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
  .edit,
  .preview {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .preview {
    padding: 3px 0;
  }
  summary {
    color: #ffbf57;
    cursor: pointer;
  }
  .edit {
    grid-area: num;
  }
  .edit button {
    white-space: nowrap;
  }
  .edit input {
    box-sizing: border-box;
    width: 84px;
    padding: 4px;
    text-align: right;
    font-family: Consolas, monospace;
    appearance: textfield;
  }
  .edit input::-webkit-inner-spin-button {
    appearance: none;
  }
  .changed input,
  .changed .st {
    color: #ffbf57;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  code {
    font-family: ui-monospace, monospace;
    background: #1a1408;
    color: #ffb020;
    padding: 0 3px;
    border-radius: 2px;
  }
  .layers {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    padding: 0 8px 4px;
  }
  .lay {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    background: #12202c;
    color: #8aa4bb;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    padding: 2px 7px;
    cursor: pointer;
    white-space: nowrap;
  }
  .lay .num {
    color: #4aa3ff;
    font-family: ui-monospace, monospace;
    font-weight: 600;
  }
  .lay.on .num {
    color: #8ee9b0;
  }
  .lay:hover {
    background: #182838;
  }
  .lay.on {
    background: #1b3550;
    color: #cfe3f5;
    border-color: #2f557f;
  }
  .when {
    margin: 0 8px 6px;
    padding: 5px 8px;
    background: #0d1a22;
    border-left: 3px solid #4aa3ff;
    border-radius: 3px;
    font-size: 11px;
    color: #9fb4c7;
    line-height: 1.65;
  }
  .when strong {
    color: #cfe3f5;
  }
  .warn {
    font-size: 11px;
    color: #d9a441;
    background: #2a2113;
    border: 1px solid #4a3a1d;
    border-radius: 3px;
    padding: 4px 6px;
    line-height: 1.5;
  }
  .empty {
    color: #5d7486;
    font-size: 11px;
  }
  .axis {
    flex-shrink: 0;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    column-gap: 28px;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 6px 8px;
  }
  @container (min-width: 1080px) {
    .axis {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
  }
  .atitle {
    grid-column: 1 / -1;
    color: #4aa3ff;
    font-size: 11px;
    margin-bottom: 4px;
  }
  .row {
    display: grid;
    grid-template-columns: 134px minmax(0, 1fr) 206px;
    grid-template-areas:
      'lbl slider num'
      'lbl scale st';
    column-gap: 8px;
    align-items: center;
    padding: 5px 0;
    line-height: 1.4;
  }
  @container (max-width: 490px) {
    .row {
      grid-template-columns: minmax(0, 1fr) auto;
      grid-template-areas: 'lbl num' 'slider slider' 'scale scale' 'st st';
    }
  }
  .lbl {
    grid-area: lbl;
    color: #c9d7e2;
    overflow-wrap: anywhere;
  }
  .lbl code {
    display: block;
    background: transparent;
    padding: 0;
    font:
      12px/1.4 Consolas,
      monospace;
    color: #8aa4bb;
  }
  .slider {
    grid-area: slider;
    width: 100%;
    min-width: 0;
    margin: 0;
    accent-color: #35d07f;
  }
  /* 滑块的上下限。10px + 暗色：是滑块的附属信息，不能跟数值抢注意力 */
  .scale {
    grid-area: scale;
    display: flex;
    justify-content: space-between;
    font-size: 10px;
    line-height: 1.2;
    color: #5d7486;
    font-family: ui-monospace, monospace;
    margin-top: -2px;
    user-select: none;
  }
  .num {
    grid-area: num;
    font-family: ui-monospace, monospace;
    color: #c9d7e2;
    text-align: right;
    overflow: hidden;
  }
  .st {
    grid-area: st;
    font-size: 11px;
    color: #5d7486;
    text-align: right;
  }
  .st.ok {
    color: #35d07f;
  }
  .row .st.bad {
    color: #ff6b6b;
  }
</style>
