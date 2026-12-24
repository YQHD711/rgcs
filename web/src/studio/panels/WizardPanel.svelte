<script lang="ts">
  /**
   * 装机向导（对应 MP 的 Setup Wizard）。
   *
   * **不是一个把现有面板串起来的导航器**——那样只是省了点击。
   * 这里每一步都做**真实的判断**，告诉用户"这步过了没有"：
   *   - 机架类型设了没（FRAME_CLASS 是否为 0）
   *   - 加速度计校准过没（INS_ACCOFFS 是否全零，未校准就是全零）
   *   - 罗盘认到没（COMPASS_DEV_ID 是否为 0）
   *   - 遥控有没有数据（RC_CHANNELS 通道值是否全 0）
   *   - 失效保护开没开、飞行模式合不合理、围栏开没开
   *
   * 判断依据都是**能读到的参数/遥测**，没有一项靠"用户说我做了"。
   */
  import { onMount } from 'svelte';
  import Note from '../Note.svelte';
  import { acquireParams, getParamValue } from '../paramsFeed';
  import { copterModeName } from '../../lib/vehicleMode';
  import { isPx4Now } from '../autopilotStore.svelte';
  import { PX4_WIZARD } from '../../lib/paramNames';
  import InlineMd from '../InlineMd.svelte';
  import { t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';

  /** 当前是不是 PX4：六步的**判据参数全都不一样**（见 buildPx4 的注释） */
  const px4 = $derived(isPx4Now());

  const REFRESH_MS = 500;

  type Status = 'pass' | 'fail' | 'unknown' | 'na';

  /** 存 key + 参数（而不是译文），切换语言时模板重新渲染。 */
  type Text = { key: MessageKey; params?: Record<string, string | number> } | { raw: string };

  interface Step {
    key: string;
    title: MessageKey;
    /** 这一步为什么重要 */
    why: MessageKey;
    status: Status;
    /** 当前情况的说明 */
    detail: Text;
    /** 没过时该怎么办 */
    fix: MessageKey;
  }

  let steps = $state<Step[]>([]);

  /** 六项全都读不到参数 —— 实际会发生（没连飞控），这时要单独说一句 */
  let valueMissing = $state(false);

  /** 读参数；读不到返回 null（区分"没拉完"与"值为 0"） */
  function p(name: string): number | null {
    return getParamValue(name) ?? null;
  }

  /**
   * PX4 的六步检查。
   *
   * 参数名全部来自 src/lib/paramNames.ts 的 PX4_WIZARD —— 那边的每一项都由
   * scripts/check-px4-params.mjs 对照 data/px4-params-1.18.txt 校验过，
   * 所以这里不会出现"凭记忆写的参数名"。
   *
   * 注意**判据和 ArduPilot 不一样**，不是换个参数名就完事：
   * PX4 用 CAL_ACC0_ID / CAL_MAG0_ID 这类**传感器 ID** 表示"校没校过"，
   * ArduPilot 用 INS_ACCOFFS_* 是否全零。
   */
  function buildPx4(): void {
    const out: Step[] = [];
    const missing = (param: string): Text => ({
      key: 'full.full-big-c.wizard.detail.missing',
      params: { param }
    });
    const paramValue = (param: string, value: string | number): Text => ({
      key: 'full.full-big-c.wizard.detail.paramValue',
      params: { param, value }
    });

    // 1) 机型配置
    const airframe = p(PX4_WIZARD.airframe.name);
    out.push({
      key: 'frame',
      title: 'full.full-big-c.wizard.frame.titlePx4',
      why: 'full.full-big-c.wizard.frame.whyPx4',
      status: airframe === null ? 'unknown' : airframe === 0 ? 'fail' : 'pass',
      detail:
        airframe === null
          ? missing(PX4_WIZARD.airframe.name)
          : airframe === 0
            ? {
                key: 'full.full-big-c.wizard.frame.detailUnsetPx4',
                params: { param: PX4_WIZARD.airframe.name }
              }
            : paramValue(PX4_WIZARD.airframe.name, airframe),
      fix: 'full.full-big-c.wizard.frame.fixPx4'
    });

    // 2) 加速度计校准
    const accId = p(PX4_WIZARD.accelId.name);
    out.push({
      key: 'accel',
      title: 'full.full-big-c.wizard.accel.title',
      why: 'full.full-big-c.wizard.accel.why',
      status: accId === null ? 'unknown' : accId === 0 ? 'fail' : 'pass',
      detail:
        accId === null
          ? missing(PX4_WIZARD.accelId.name)
          : accId === 0
            ? {
                key: 'full.full-big-c.wizard.accel.detailZeroPx4',
                params: { param: PX4_WIZARD.accelId.name }
              }
            : {
                key: 'full.full-big-c.wizard.accel.detailSetPx4',
                params: { param: PX4_WIZARD.accelId.name, value: accId }
              },
      fix: 'full.full-big-c.wizard.accel.fixPx4'
    });

    // 3) 罗盘
    const magId = p(PX4_WIZARD.magId.name);
    out.push({
      key: 'compass',
      title: 'full.full-big-c.wizard.compass.title',
      why: 'full.full-big-c.wizard.compass.whyPx4',
      status: magId === null ? 'unknown' : magId === 0 ? 'fail' : 'pass',
      detail:
        magId === null
          ? missing(PX4_WIZARD.magId.name)
          : magId === 0
            ? {
                key: 'full.full-big-c.wizard.compass.detailZero',
                params: { param: PX4_WIZARD.magId.name }
              }
            : paramValue(PX4_WIZARD.magId.name, magId),
      fix: 'full.full-big-c.wizard.compass.fixPx4'
    });

    // 4) 失效保护（PX4 是「动作编号」，0 = 没有动作）
    const rcl = p(PX4_WIZARD.rclAction.name);
    const dll = p(PX4_WIZARD.dllAction.name);
    const fsOn = (rcl ?? 0) > 0 || (dll ?? 0) > 0;
    out.push({
      key: 'failsafe',
      title: 'full.full-big-c.wizard.failsafe.title',
      why: 'full.full-big-c.wizard.failsafe.whyPx4',
      status: rcl === null ? 'unknown' : fsOn ? 'pass' : 'fail',
      detail:
        rcl === null
          ? missing(PX4_WIZARD.rclAction.name)
          : {
              key: 'full.full-big-c.wizard.failsafe.detailPx4',
              params: {
                rclName: PX4_WIZARD.rclAction.name,
                rcl,
                dllName: PX4_WIZARD.dllAction.name,
                dll: dll ?? '—'
              }
            },
      fix: 'full.full-big-c.wizard.failsafe.fixPx4'
    });

    // 5) 飞行模式槽
    //
    // **不翻译编号**：COM_FLTMODE1..6 的值是 PX4 的 nav_state 编号，
    // 而参数清单里只有名字、没有枚举定义（我们的 pdef 是 ArduPilot 的）。
    // 编一套"6 就是返航"的对照表就等于拿错的语义标模式名 —— 比不翻译危险得多。
    // 显式列 6 项：键名字符串拼出来的查表一旦拼错就是运行时 undefined，
    // 这里多写几行换来类型检查（svelte-check 能直接报出来）。
    const modeParams = [
      PX4_WIZARD.mode1,
      PX4_WIZARD.mode2,
      PX4_WIZARD.mode3,
      PX4_WIZARD.mode4,
      PX4_WIZARD.mode5,
      PX4_WIZARD.mode6
    ];
    const modes: number[] = [];
    for (const m of modeParams) {
      const v = p(m.name);
      if (v !== null) modes.push(v);
    }
    out.push({
      key: 'modes',
      title: 'full.full-big-c.wizard.modes.titlePx4',
      why: 'full.full-big-c.wizard.modes.whyPx4',
      status: modes.length === 0 ? 'unknown' : 'pass',
      detail:
        modes.length === 0
          ? { key: 'full.full-big-c.wizard.modes.detailMissingPx4' }
          : {
              key: 'full.full-big-c.wizard.modes.detailPx4',
              params: { values: modes.join(' / ') }
            },
      fix: 'full.full-big-c.wizard.modes.fixPx4'
    });

    // 6) 围栏（GF_* 没有总开关：半径/高度为 0 即关闭）
    const gfHor = p(PX4_WIZARD.gfHor.name);
    const gfVer = p(PX4_WIZARD.gfVer.name);
    const gfOn = (gfHor ?? 0) > 0 || (gfVer ?? 0) > 0;
    out.push({
      key: 'fence',
      title: 'full.full-big-c.wizard.fence.title',
      why: 'full.full-big-c.wizard.fence.whyPx4',
      status: gfHor === null ? 'unknown' : gfOn ? 'pass' : 'na',
      detail:
        gfHor === null
          ? missing(PX4_WIZARD.gfHor.name)
          : gfOn
            ? {
                key: 'full.full-big-c.wizard.fence.detailPx4On',
                params: { hor: gfHor ?? 0, ver: gfVer ?? 0 }
              }
            : { key: 'full.full-big-c.wizard.fence.detailPx4Off' },
      fix: 'full.full-big-c.wizard.fence.fixPx4'
    });

    steps = out;
    valueMissing = out.length > 0 && out.every((s) => s.status === 'unknown');
  }

  function build(): void {
    const out: Step[] = [];

    // ---- PX4 的六步 ----------------
    //
    // 每一步的**判据都换了**（不是只有参数名换了）：
    //   机架     FRAME_CLASS  → SYS_AUTOSTART（0 = 没选机型）
    //   加速度计 INS_ACCOFFS_* 全零 → CAL_ACC0_ID = 0（PX4 用传感器 ID 记校没校过）
    //   罗盘     COMPASS_DEV_ID → CAL_MAG0_ID
    //   失效保护 FS_THR_ENABLE/FS_GCS_ENABLE → NAV_RCL_ACT / NAV_DLL_ACT（0 = 无动作）
    //   飞行模式 FLTMODE1..6 → COM_FLTMODE1..6（值是 nav_state 编号，不翻译）
    //   围栏     FENCE_ENABLE → GF_MAX_HOR_DIST / GF_MAX_VER_DIST（0 = 关）
    if (px4) {
      buildPx4();
      return;
    }

    // 1) 机架类型
    const fc = p('FRAME_CLASS');
    const ft = p('FRAME_TYPE');
    out.push({
      key: 'frame',
      title: 'full.full-big-c.wizard.frame.title',
      why: 'full.full-big-c.wizard.frame.why',
      status: fc === null ? 'unknown' : fc === 0 ? 'fail' : 'pass',
      detail:
        fc === null
          ? { key: 'full.full-big-c.wizard.detail.missing', params: { param: 'FRAME_CLASS' } }
          : fc === 0
            ? { key: 'full.full-big-c.wizard.frame.detailZero' }
            : { key: 'full.full-big-c.wizard.frame.detail', params: { fc, ft: ft ?? '?' } },
      fix: 'full.full-big-c.wizard.frame.fix'
    });

    // 2) 加速度计
    // 未校准时偏移全为零；校准后至少有一个非零
    const ax = p('INS_ACCOFFS_X');
    const ay = p('INS_ACCOFFS_Y');
    const az = p('INS_ACCOFFS_Z');
    const accAllZero = ax === 0 && ay === 0 && az === 0;
    out.push({
      key: 'accel',
      title: 'full.full-big-c.wizard.accel.title',
      why: 'full.full-big-c.wizard.accel.why',
      status: ax === null ? 'unknown' : accAllZero ? 'fail' : 'pass',
      detail:
        ax === null
          ? { key: 'full.full-big-c.wizard.detail.missing', params: { param: 'INS_ACCOFFS_*' } }
          : accAllZero
            ? { key: 'full.full-big-c.wizard.accel.detailZero' }
            : { raw: `INS_ACCOFFS = (${ax.toFixed(3)}, ${ay?.toFixed(3)}, ${az?.toFixed(3)})` },
      fix: 'full.full-big-c.wizard.accel.fix'
    });

    // 3) 罗盘
    const c1 = p('COMPASS_DEV_ID');
    out.push({
      key: 'compass',
      title: 'full.full-big-c.wizard.compass.title',
      why: 'full.full-big-c.wizard.compass.why',
      status: c1 === null ? 'unknown' : c1 === 0 ? 'fail' : 'pass',
      detail:
        c1 === null
          ? { key: 'full.full-big-c.wizard.detail.missing', params: { param: 'COMPASS_DEV_ID' } }
          : c1 === 0
            ? { key: 'full.full-big-c.wizard.compass.detailZero', params: { param: 'COMPASS_DEV_ID' } }
            : { raw: `COMPASS_DEV_ID = ${c1}` },
      fix: 'full.full-big-c.wizard.compass.fix'
    });

    // 4) 失效保护
    const fsThr = p('FS_THR_ENABLE');
    const fsGcs = p('FS_GCS_ENABLE');
    const fsOn = (fsThr ?? 0) > 0 || (fsGcs ?? 0) > 0;
    out.push({
      key: 'failsafe',
      title: 'full.full-big-c.wizard.failsafe.title',
      why: 'full.full-big-c.wizard.failsafe.why',
      status: fsThr === null ? 'unknown' : fsOn ? 'pass' : 'fail',
      detail:
        fsThr === null
          ? { key: 'full.full-big-c.wizard.failsafe.detailMissingApm' }
          : {
              key: (fsThr === 0
                ? (fsGcs ?? 0) === 0
                  ? 'full.full-big-c.wizard.failsafe.detailApmOffOff'
                  : 'full.full-big-c.wizard.failsafe.detailApmOffOn'
                : (fsGcs ?? 0) === 0
                  ? 'full.full-big-c.wizard.failsafe.detailApmOnOff'
                  : 'full.full-big-c.wizard.failsafe.detailApmOnOn') as MessageKey
            },
      fix: 'full.full-big-c.wizard.failsafe.fix'
    });

    // 5) 飞行模式
    const m1 = p('FLTMODE1');
    const modes: number[] = [];
    for (let i = 1; i <= 6; i++) {
      const v = p('FLTMODE' + i);
      if (v !== null) modes.push(v);
    }
    const hasStab = modes.some((m) => m === 0 || m === 2);
    out.push({
      key: 'modes',
      title: 'full.full-big-c.wizard.modes.title',
      why: 'full.full-big-c.wizard.modes.why',
      status: m1 === null ? 'unknown' : hasStab ? 'pass' : 'fail',
      detail:
        m1 === null
          ? { key: 'full.full-big-c.wizard.modes.detailMissingApm' }
          : {
              key: 'full.full-big-c.wizard.modes.detailApm',
              params: { modes: modes.map((m) => copterModeName(m)).join(' / ') }
            },
      fix: 'full.full-big-c.wizard.modes.fix'
    });

    // 6) 围栏
    const fe = p('FENCE_ENABLE');
    out.push({
      key: 'fence',
      title: 'full.full-big-c.wizard.fence.title',
      why: 'full.full-big-c.wizard.fence.why',
      status: fe === null ? 'unknown' : (fe ?? 0) > 0 ? 'pass' : 'na',
      detail:
        fe === null
          ? { key: 'full.full-big-c.wizard.detail.missing', params: { param: 'FENCE_ENABLE' } }
          : (fe ?? 0) > 0
            ? { key: 'full.full-big-c.wizard.fence.detailOn' }
            : { key: 'full.full-big-c.wizard.fence.detailOff' },
      fix: 'full.full-big-c.wizard.fence.fix'
    });

    steps = out;
    // **六项总是渲染**：即使读不到参数，也要让用户看到有哪六项要检查，
    // 只是每项的状态是 unknown + 那句"读不到"。
    // 之前是 `ready = out.some(s => s.status !== 'unknown')`，
    // 结果是"六项全都读不到"时整块不显示——反而什么都没告诉用户。

    // 全部 unknown = 有定义但一个值都没读到（没连飞控 / 参数未推完）
    valueMissing = out.length > 0 && out.every((s) => s.status === 'unknown');
  }

  onMount(() => {
    const release = acquireParams();
    const timer = window.setInterval(build, REFRESH_MS);
    build();
    return () => {
      window.clearInterval(timer);
      release();
    };
  });

  const passed = $derived(steps.filter((s) => s.status === 'pass').length);
  const failed = $derived(steps.filter((s) => s.status === 'fail').length);
  const required = $derived(steps.filter((s) => s.status !== 'na').length);

  function icon(s: Status): string {
    return s === 'pass' ? '✓' : s === 'fail' ? '✗' : s === 'na' ? '·' : '?';
  }
</script>

<div class="wiz">
  <div class="hdr">
    <b>{t('full.full-big-c.wizard.head.title')}</b>
    <span class="cnt" class:allok={failed === 0 && required > 0}>
      {t('full.full-big-c.wizard.head.passed', { passed, required })}
    </span>
    {#if failed > 0}<span class="bad">{t('full.full-big-c.wizard.head.failed', { failed })}</span>{/if}
  </div>

  {#if px4}
    <!-- 六步在 PX4 上照做，只是每步的判据参数换了（见 buildPx4 的注释） -->
    <Note title={t('full.full-big-c.wizard.px4Note.title')} tone="info">
      {t('full.full-big-c.wizard.px4Note.lead')}<code>SYS_AUTOSTART</code>{t(
        'full.full-big-c.wizard.px4Note.afterAirframe'
      )}<code>CAL_ACC0_ID</code> / <code>CAL_MAG0_ID</code>{t('full.full-big-c.wizard.px4Note.afterCal')}<code>
        NAV_RCL_ACT
      </code>
      / <code>NAV_DLL_ACT</code>{t('full.full-big-c.wizard.px4Note.afterFailsafe')}<code>COM_FLTMODE1..6</code>{t(
        'full.full-big-c.wizard.px4Note.afterModes'
      )}<code>GF_MAX_HOR_DIST</code> / <code>GF_MAX_VER_DIST</code>{t('full.full-big-c.wizard.px4Note.afterFence')}
      <strong>{t('full.full-big-c.wizard.px4Note.strong')}</strong>{t('full.full-big-c.wizard.px4Note.strongTail')}
    </Note>
  {/if}

  {#if valueMissing}
    <div class="warn">
      {t('full.full-big-c.wizard.valueMissing.pre')}<strong>
        {t('full.full-big-c.wizard.valueMissing.strong')}
      </strong>{t('full.full-big-c.wizard.valueMissing.post')}
    </div>
  {/if}

  {#if steps.length === 0}
    <div class="empty">{t('full.full-big-c.wizard.empty')}</div>
  {:else}
    {#each steps as s (s.key)}
      <div class="step" class:ok={s.status === 'pass'} class:bad={s.status === 'fail'} class:na={s.status === 'na'}>
        <div class="sh">
          <span class="ic">{icon(s.status)}</span>
          <span class="tt">{t(s.title)}</span>
        </div>
        <div class="detail">
          {#if 'raw' in s.detail}{s.detail.raw}{:else}<InlineMd text={t(s.detail.key, s.detail.params)} />{/if}
        </div>
        {#if s.status === 'fail'}
          <div class="fix">→ {t(s.fix)}</div>
        {/if}
        <div class="why">{t(s.why)}</div>
      </div>
    {/each}
  {/if}
</div>

<style>
  .wiz {
    height: 100%;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .hdr {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .cnt {
    font-size: 11px;
    color: #8aa4bb;
  }
  .cnt.allok {
    color: #35d07f;
  }
  .bad {
    font-size: 11px;
    color: #ff6b6b;
  }
  .empty {
    color: #5d7486;
    font-size: 11px;
  }
  .warn {
    font-size: 11px;
    color: #d9a441;
    background: #2a2113;
    border: 1px solid #4a3a1d;
    border-radius: 3px;
    padding: 5px 7px;
    line-height: 1.6;
  }
  .step {
    background: #0b131a;
    border: 1px solid #16222d;
    border-left: 3px solid #2a3a48;
    border-radius: 4px;
    padding: 6px 8px;
  }
  .step.ok {
    border-left-color: #35d07f;
  }
  .step.bad {
    border-left-color: #ff6b6b;
  }
  .step.na {
    border-left-color: #3a4a58;
    opacity: 0.75;
  }
  .sh {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .ic {
    width: 1em;
    text-align: center;
    font-weight: bold;
  }
  .step.ok .ic {
    color: #35d07f;
  }
  .step.bad .ic {
    color: #ff6b6b;
  }
  .step.na .ic {
    color: #5d7486;
  }
  .tt {
    color: #c9d7e2;
  }
  .detail {
    font-size: 11px;
    color: #8aa4bb;
    font-family: ui-monospace, monospace;
    margin-top: 3px;
  }
  .fix {
    font-size: 11px;
    color: #d9a441;
    margin-top: 3px;
    line-height: 1.5;
  }
  .why {
    font-size: 11px;
    color: #5d7486;
    margin-top: 3px;
    line-height: 1.5;
  }
</style>
