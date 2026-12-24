<script lang="ts">
  /**
   * 屏幕虚拟摇杆（对应 QGC 的 Virtual Joystick）。
   *
   * **布局为什么是双摇杆而不是单摇杆 + 滑条**：QGC 的手感来自"两个拇指各管一件事"——
   * 左手油门/偏航，右手俯仰/横滚。单摇杆 + 三个滑条在平板上要三个手指，反而更糟。
   *
   * **左摇杆的纵轴是油门，所以它不回中**（默认在最低 = 油门全关），
   * 松手后停在松手那一刻的位置。其余三个轴（俯仰/横滚/偏航）松手一律回 0。
   * 这是 arb 里的（也是所有真实遥控器的）约定：油门是"档位"，姿态是"瞬时量"。
   *
   * **自绘而不是用 <input type="range">**：滑块只有一个自由度，
   * 而两个摇杆各有两轴；用四个滑块拼出来既不像摇杆，也在窄面板里放不下。
   *
   * 三条安全设计：
   *   1. 未解锁（遥测字段 armed）时**根本不接管 pointer**，也不发帧——
   *      后端也会回 not_armed，但那是第二道闸，不该让用户以为"推了没反应"是坏了；
   *   2. 顶部警告写在最显眼处：这一帧真的会让桨转；
   *   3. 油门不自动回落，所以警告里明说"要回零请手动拉到底"——
   *      不能一边说"松手安全"，一边把油门留在半开。
   *
   * 数据通路（PITFALLS F2）：杆量是 20 Hz 的高频量，**不进 $state**，
   * 放普通对象 + rAF 重绘；只有四个读数与解锁状态按 10 Hz 镜像给模板。
   */
  import { onMount } from 'svelte';
  import { commit, get, hasSeen } from '../../state/telemetry';
  import { F_ARMED } from '../../lib/vehicleMode';
  import { clearManualError, manualState, sendManual, type ManualAxes } from '../manualFeed';
  import { t, type MessageKey } from '../../lib/i18n/lang.svelte';

  /** 错误提示：存 key 或服务端原始错误码，切换语言时重新渲染 */
  type JoyErr = { key: MessageKey } | { code: string; message: string };
  const MANUAL_ERR_KEYS: Record<string, MessageKey> = {
    not_armed: 'full.full-rest-b.joy.errNotArmed',
    forbidden: 'full.full-rest-b.joy.errForbidden'
  };

  /** 协议上限（manualFeed 里也是这个口径） */
  const AXIS_MAX = 1000;
  /** 发帧周期：20 Hz。手动控制的约定频率，再快没有意义（飞控的姿态环也就 100–400 Hz） */
  const SEND_MS = 50;
  /** 读数镜像周期：10 Hz。给人看数字，10 Hz 足够，不必每帧写模板 */
  const REFRESH_MS = 100;
  /** 死区（归一化 0..1）：手柄在中心 5% 以内按 0 处理，防止"手一碰就几十" */
  const DEADZONE = 0.05;
  /** 手柄半径 / 底盘半径 */
  const KNOB_RATIO = 0.17;
  /** 底盘到画布边缘的留白（CSS px）：手柄描边不被裁 */
  const PAD = 9;
  /** 内联 strong 里的长 key：用常量避免美化工具在标签内换行插入空白 */
  const WARN_C_KEY: MessageKey = 'full.full-rest-b.joy.warnC';
  const WARN_E_KEY: MessageKey = 'full.full-rest-b.joy.warnE';

  /**
   * 一个摇杆的几何状态。**故意是普通对象**：
   * 它每个 pointermove 都会变，写进 $state 会让 Svelte 每帧整棵组件树重新求值。
   */
  interface StickGeom {
    /** 归一化 -1..1，右为正 */
    nx: number;
    /** 归一化 -1..1，上为正（屏幕坐标要取反） */
    ny: number;
    /** 正在拖它的指针 id（null = 没有）。多点触摸时靠它区分"是哪根手指" */
    ptr: number | null;
  }

  /** 左摇杆：纵向油门（初始最低 = ny -1）、横向偏航 */
  const leftStick: StickGeom = { nx: 0, ny: -1, ptr: null };
  /** 右摇杆：纵向俯仰、横向横滚 */
  const rightStick: StickGeom = { nx: 0, ny: 0, ptr: null };

  let leftCanvas = $state<HTMLCanvasElement | null>(null);
  let rightCanvas = $state<HTMLCanvasElement | null>(null);

  /** armed 是否收到过（没收到时不能当成"未解锁"，要显示"未知"） */
  let seenArmed = $state(false);
  let armed = $state(false);
  /** 给模板的四个轴读数（10 Hz 镜像） */
  let shown = $state<ManualAxes>({ x: 0, y: 0, z: 0, r: 0 });
  let err = $state<JoyErr | null>(null);

  function errText(e: JoyErr | null): string {
    if (e === null) return '';
    if ('key' in e) return t(e.key);
    const base = MANUAL_ERR_KEYS[e.code] ? t(MANUAL_ERR_KEYS[e.code]!) : e.code;
    return e.message === '' ? base : base + t('full.full-rest-b.joy.errSuffix', { message: e.message });
  }

  /** 能不能操作摇杆 = 解锁且状态已知。模板与事件里共用这一个判据 */
  function armedOk(): boolean {
    return seenArmed && armed;
  }

  function clampUnit(v: number): number {
    if (!Number.isFinite(v)) return 0;
    return Math.max(-1, Math.min(1, v));
  }

  /** 把几何状态折算成协议帧的四个整数 */
  function axesNow(): ManualAxes {
    return {
      // 右摇杆向上 = 抬头 = x 正
      x: Math.round(clampUnit(rightStick.ny) * AXIS_MAX),
      // 右摇杆向右 = 右滚 = y 正
      y: Math.round(clampUnit(rightStick.nx) * AXIS_MAX),
      // 左摇杆纵轴 -1..1 映射到油门 0..1000：-1 = 全关，+1 = 全开
      z: Math.round(((clampUnit(leftStick.ny) + 1) / 2) * AXIS_MAX),
      // 左摇杆向右 = 右转 = r 正
      r: Math.round(clampUnit(leftStick.nx) * AXIS_MAX)
    };
  }

  function sameAxes(a: ManualAxes, b: ManualAxes): boolean {
    return a.x === b.x && a.y === b.y && a.z === b.z && a.r === b.r;
  }

  /**
   * 上一次真正发出去的杆量。20 Hz 循环用它判断"值变没变"：
   * 只是按住没动时照发（让后端知道链路还在），静止且没变就一帧都不发。
   */
  let lastSent: ManualAxes = { x: 0, y: 0, z: 0, r: 0 };

  /** 松手立刻补一帧：归中最多晚 SEND_MS（50 ms），但能早一点就早一点 */
  function sendNow(): void {
    if (!armedOk()) return;
    const a = axesNow();
    if (sendManual(a)) lastSent = a;
  }

  /**
   * 把一个 pointer 的落点写进摇杆状态。
   *
   * 死区只作用在**归中轴**上：油门没有"中心"，它的 0 是"油门全关"这个有意义的位置，
   * 给油门加死区会把手一抖也变成 0，反而更危险。
   */
  function setStick(geom: StickGeom, nx: number, ny: number, throttle: boolean): void {
    geom.nx = Math.abs(nx) < DEADZONE ? 0 : nx;
    if (throttle) {
      geom.ny = ny;
    } else {
      geom.ny = Math.abs(ny) < DEADZONE ? 0 : ny;
    }
  }

  let raf = 0;

  /** 合并重绘：一次 pointermove 可能来好几条事件，一帧只画一次 */
  function requestDraw(): void {
    if (raf !== 0) return;
    raf = requestAnimationFrame(() => {
      raf = 0;
      const lc = leftCanvas;
      if (lc !== null) {
        const ctx = lc.getContext('2d');
        if (ctx !== null) drawPad(lc, ctx, leftStick, true);
      }
      const rc = rightCanvas;
      if (rc !== null) {
        const ctx = rc.getContext('2d');
        if (ctx !== null) drawPad(rc, ctx, rightStick, false);
      }
    });
  }

  /**
   * 画一个摇杆：圆形底盘 + 十字准星 + 可拖动的圆点。
   * throttle 为 true 时额外画一条竖向刻度（油门只有一根轴有意义，不加十字以外的装饰）。
   */
  function drawPad(canvas: HTMLCanvasElement, ctx: CanvasRenderingContext2D, geom: StickGeom, throttle: boolean): void {
    const rect = canvas.getBoundingClientRect();
    const w = Math.max(1, Math.round(rect.width));
    const h = Math.max(1, Math.round(rect.height));
    // dpr 卡在 2：和 render/hud.ts 同一取舍——dpr 3 的填充率翻倍，看不出差别
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    const pw = Math.round(w * dpr);
    const ph = Math.round(h * dpr);
    if (canvas.width !== pw || canvas.height !== ph) {
      canvas.width = pw;
      canvas.height = ph;
    }
    // 之后一律用 CSS px 作图：事件里的命中计算也用同一套单位，不用换来换去
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const cx = w / 2;
    const cy = h / 2;
    const r = Math.max(10, Math.min(w, h) / 2 - PAD);
    const live = armedOk();

    // 1) 底盘
    ctx.beginPath();
    ctx.arc(cx, cy, r, 0, Math.PI * 2);
    ctx.fillStyle = '#080f15';
    ctx.fill();
    ctx.lineWidth = 1;
    ctx.strokeStyle = live ? '#2a3a4a' : '#1b2733';
    ctx.stroke();

    // 2) 十字准星
    ctx.beginPath();
    ctx.moveTo(cx - r, cy);
    ctx.lineTo(cx + r, cy);
    ctx.moveTo(cx, cy - r);
    ctx.lineTo(cx, cy + r);
    ctx.strokeStyle = '#14202b';
    ctx.stroke();

    // 3) 死区圈（只有归中轴有死区，油门不画）
    if (!throttle) {
      ctx.beginPath();
      ctx.arc(cx, cy, r * DEADZONE, 0, Math.PI * 2);
      ctx.setLineDash([2, 3]);
      ctx.strokeStyle = '#1d3040';
      ctx.stroke();
      ctx.setLineDash([]);
    }

    // 4) 油门刻度：底 0 / 顶 1000，明确"往上推是加油门"
    if (throttle) {
      ctx.beginPath();
      ctx.moveTo(cx, cy - r);
      ctx.lineTo(cx, cy + r);
      ctx.strokeStyle = '#17252f';
      ctx.stroke();
      ctx.font = '9px ui-monospace, monospace';
      ctx.fillStyle = '#5d7486';
      ctx.textAlign = 'center';
      ctx.fillText('1000', cx, cy - r + 9);
      ctx.fillText('0', cx, cy + r - 2);
    }

    // 5) 手柄
    const hx = cx + clampUnit(geom.nx) * r;
    const hy = cy - clampUnit(geom.ny) * r;
    ctx.beginPath();
    ctx.arc(hx, hy, Math.max(5, r * KNOB_RATIO), 0, Math.PI * 2);
    ctx.fillStyle = live ? 'rgba(74, 163, 255, 0.85)' : 'rgba(93, 116, 134, 0.45)';
    ctx.fill();
    ctx.lineWidth = 1.5;
    ctx.strokeStyle = live ? '#a8d6ff' : '#3d5266';
    ctx.stroke();
  }

  onMount(() => {
    const lc = leftCanvas;
    const rc = rightCanvas;

    /**
     * 给一个 canvas 挂 pointer 事件，返回解绑函数。
     *
     * **用 addEventListener 而不是模板里的 onpointerdown**：与 render/ 目录里的
     * canvas 组件保持一致（map.ts / plot.ts 都是这样），模板上的事件处理器会触发
     * a11y 的静态元素交互警告，而这里的 canvas 本来就有 aria-label + role。
     */
    function attach(canvas: HTMLCanvasElement, geom: StickGeom, throttle: boolean): () => void {
      /** 指针落点 → 归一化杆量（超出圆盘就按方向缩回圆周） */
      function write(ev: PointerEvent): void {
        const rect = canvas.getBoundingClientRect();
        const cx = rect.width / 2;
        const cy = rect.height / 2;
        const r = Math.max(1, Math.min(rect.width, rect.height) / 2 - PAD);
        let dx = (ev.clientX - rect.left - cx) / r;
        let dy = (ev.clientY - rect.top - cy) / r;
        // 夹到单位圆：不这么做的方形映射会让斜方向的量变成 √2 倍
        const len = Math.hypot(dx, dy);
        if (len > 1) {
          dx /= len;
          dy /= len;
        }
        // 屏幕 y 向下，杆量 y 向上（抬头 / 加油门），所以取反
        setStick(geom, dx, -dy, throttle);
        requestDraw();
      }

      function down(ev: PointerEvent): void {
        // 未解锁：**不接管事件**，连 preventDefault 都不做，免得吞掉页面滚动
        if (!armedOk()) return;
        // 鼠标只认左键；触摸与笔没有 button 概念（pointerdown 的 button 为 0）
        if (ev.pointerType === 'mouse' && ev.button !== 0) return;
        // 触摸时阻止浏览器把手势当成滚动/缩放——不然拖一半页面先滚了
        ev.preventDefault();
        geom.ptr = ev.pointerId;
        // 捕获指针：拖出圆盘（甚至拖出面板）仍然收到事件，松手也一定会来
        try {
          canvas.setPointerCapture(ev.pointerId);
        } catch {
          // 指针已经失效（合成事件 / 已被别的元素捕获）：不捕获也能画，
          // 只是拖出画布后收不到 move，up 仍然由 pointerup/pointercancel 兜住
        }
        // 点到哪就跳到哪（QGC 也是这样），不要求必须先按住圆点
        write(ev);
        sendNow();
      }

      function move(ev: PointerEvent): void {
        if (geom.ptr !== ev.pointerId) return;
        write(ev);
      }

      function up(ev: PointerEvent): void {
        if (geom.ptr !== ev.pointerId) return;
        geom.ptr = null;
        if (!throttle) {
          // 姿态轴回中：这是"松手就停"的唯一实现，不能省
          geom.nx = 0;
          geom.ny = 0;
        }
        // 油门保持：z 停在松手那一刻（QGC 与所有真实遥控器一致）
        requestDraw();
        sendNow();
      }

      canvas.addEventListener('pointerdown', down);
      canvas.addEventListener('pointermove', move);
      canvas.addEventListener('pointerup', up);
      // 指针被系统抢走（来电、切手势）时也要回中，否则姿态轴会卡在最后的值
      canvas.addEventListener('pointercancel', up);
      canvas.addEventListener('lostpointercapture', up);
      return () => {
        canvas.removeEventListener('pointerdown', down);
        canvas.removeEventListener('pointermove', move);
        canvas.removeEventListener('pointerup', up);
        canvas.removeEventListener('pointercancel', up);
        canvas.removeEventListener('lostpointercapture', up);
      };
    }

    const detach: Array<() => void> = [];
    if (lc !== null) detach.push(attach(lc, leftStick, true));
    if (rc !== null) detach.push(attach(rc, rightStick, false));

    // 面板被拖动改尺寸 / 旋转屏幕 / 软键盘顶起时都要重算底盘的像素半径
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(() => requestDraw()) : null;
    if (ro !== null) {
      if (lc !== null) ro.observe(lc);
      if (rc !== null) ro.observe(rc);
    } else {
      window.addEventListener('resize', requestDraw);
    }

    // ---- 20 Hz 发帧循环 ----
    //
    // 只在"值变了"或"正按住"时发：静止的杆量重复发只会占带宽，
    // 而且后端的 manual 通道会把它再转给飞控一次，没有意义。
    const sendTimer = window.setInterval(() => {
      if (!armedOk()) return;
      const a = axesNow();
      const held = leftStick.ptr !== null || rightStick.ptr !== null;
      if (!held && sameAxes(a, lastSent)) return;
      // 发成功才更新 lastSent：失败（链路断开）时下一 tick 会重试，不会假装已同步
      if (sendManual(a)) lastSent = a;
    }, SEND_MS);

    // ---- 10 Hz 状态镜像 ----
    let prevArmed = false;
    const pollTimer = window.setInterval(() => {
      // 读快照前先 commit：与 ActionsPanel 同一顺序（脏槽 → 读端）
      commit();
      const has = hasSeen(F_ARMED);
      seenArmed = has;
      armed = has && (get()[F_ARMED] ?? 0) > 0.5;
      shown = axesNow();
      // 解锁了就把上一次的 not_armed 抹掉：那是上锁状态下的结论，已经过期
      if (armed && !prevArmed && manualState.error !== '') clearManualError();
      prevArmed = armed;

      if (manualState.error !== '') {
        // 存 code 与 message，渲染时按当前语言取文案（见 manualFeed.ts）
        err = { code: manualState.code, message: manualState.message };
      } else if (manualState.transportError !== '') {
        err = {
          key: manualState.available
            ? 'full.full-rest-b.joy.errTransportFailed'
            : 'full.full-rest-b.joy.errTransportUnavailable'
        };
      } else if (!manualState.available) {
        // 链路对象还没把手动控制出口注入进来（见 manualFeed.ts 顶部）
        err = { key: 'full.full-rest-b.joy.errNoOutput' };
      } else {
        err = null;
      }

      // 解锁状态变化会影响底盘配色与遮罩，顺手重绘一次
      requestDraw();
    }, REFRESH_MS);

    requestDraw();

    return () => {
      window.clearInterval(sendTimer);
      window.clearInterval(pollTimer);
      for (const fn of detach) fn();
      if (ro !== null) {
        ro.disconnect();
      } else {
        window.removeEventListener('resize', requestDraw);
      }
      if (raf !== 0) {
        cancelAnimationFrame(raf);
        raf = 0;
      }
    };
  });

  /** 带符号显示：+123 / -450（0 不显示符号） */
  function fmt(v: number): string {
    return v > 0 ? '+' + v : String(v);
  }
</script>

<div class="joy">
  <div class="hdr">
    <b>{t('full.full-rest-b.joy.title')}</b>
    <span class="dim">{t('full.full-rest-b.joy.subtitle')}</span>
    <span class="grow"></span>
    <span class="arm" class:on={armedOk()}>
      {!seenArmed
        ? t('full.full-rest-b.joy.armUnknown')
        : armed
          ? t('full.full-rest-b.joy.armed')
          : t('full.full-rest-b.joy.disarmed')}
    </span>
  </div>

  <!-- prettier-ignore -->
  <div class="warn"><strong>{t('full.full-rest-b.joy.warnA')}</strong>{t('full.full-rest-b.joy.warnB')}<strong>{t(WARN_C_KEY)}</strong>{t('full.full-rest-b.joy.warnD')}<strong>{t(WARN_E_KEY)}</strong>{t('full.full-rest-b.joy.warnF')}</div>

  <div class="pads">
    <div class="pad">
      <canvas class="cv" bind:this={leftCanvas} aria-label={t('full.full-rest-b.joy.leftAria')}></canvas>
      <span class="tag">{t('full.full-rest-b.joy.leftTag')}</span>
    </div>
    <div class="pad">
      <canvas class="cv" bind:this={rightCanvas} aria-label={t('full.full-rest-b.joy.rightAria')}></canvas>
      <span class="tag">{t('full.full-rest-b.joy.rightTag')}</span>
    </div>
    {#if !armedOk()}
      <!-- 遮罩只挡视觉不挡事件（pointer-events: none）：事件层已经在 down() 里按解锁状态拦过了 -->
      <div class="mask">
        {seenArmed ? t('full.full-rest-b.joy.maskDisarmed') : t('full.full-rest-b.joy.maskUnknown')}
      </div>
    {/if}
  </div>

  <div class="readout">
    <div class="cell">
      <span class="k">{t('full.full-rest-b.joy.pitch')}</span><span class="v">{fmt(shown.x)}</span>
    </div>
    <div class="cell"><span class="k">{t('full.full-rest-b.joy.roll')}</span><span class="v">{fmt(shown.y)}</span></div>
    <div class="cell"><span class="k">{t('full.full-rest-b.joy.throttle')}</span><span class="v">{shown.z}</span></div>
    <div class="cell"><span class="k">{t('full.full-rest-b.joy.yaw')}</span><span class="v">{fmt(shown.r)}</span></div>
  </div>

  {#if err !== null}
    <div class="err">{errText(err)}</div>
  {/if}
</div>

<style>
  .joy {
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
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .grow {
    flex: 1;
  }
  .arm {
    font-size: 11px;
    color: #8aa4bb;
  }
  .arm.on {
    color: #35d07f;
    font-weight: 600;
  }
  .warn {
    font-size: 11px;
    color: #d9a441;
    background: #2a2113;
    border: 1px solid #4a3a1d;
    border-radius: 4px;
    padding: 6px 8px;
    line-height: 1.65;
    font-family: ui-sans-serif, system-ui, 'PingFang SC', 'Microsoft YaHei', sans-serif;
  }
  .warn strong {
    color: #ffd479;
    font-weight: 600;
  }
  .pads {
    position: relative;
    flex: 1 1 auto;
    min-height: 168px;
    display: flex;
    gap: 10px;
  }
  .pad {
    position: relative;
    flex: 1 1 0;
    min-width: 0;
  }
  .cv {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    display: block;
    /* 触摸拖摇杆时不要让浏览器把这次拖动当成页面滚动 */
    touch-action: none;
  }
  .tag {
    position: absolute;
    left: 4px;
    bottom: 2px;
    font-size: 11px;
    color: #5d7486;
    pointer-events: none;
  }
  .mask {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 0 12px;
    text-align: center;
    background: rgba(6, 12, 17, 0.72);
    border-radius: 6px;
    color: #ffb020;
    font-weight: 600;
    font-size: 12px;
    pointer-events: none;
  }
  .readout {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 4px;
  }
  .cell {
    display: flex;
    flex-direction: column;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 3px;
    padding: 2px 5px;
  }
  .k {
    font-size: 11px;
    color: #5d7486;
  }
  .v {
    font-family: ui-monospace, monospace;
    font-size: 12px;
    color: #cfe3f5;
  }
  .err {
    font-size: 11px;
    color: #ff8c8c;
  }
</style>
