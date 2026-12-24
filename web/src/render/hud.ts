/**
 * HUD 绘制（Canvas2D，自绘，无图表库）。
 *
 * 为什么是 Canvas2D 而不是框架模板（PITFALLS F2）：
 * 地平仪 @30–50 Hz，如果做成 DOM/SVG 节点由框架 diff，每帧都在生成虚拟树和样式重算，
 * iPad 上会直接掉到 15 Hz 以下。这里整块画面只有一个 <canvas>，每帧只读
 * 预分配的 Float32Array，**绘制路径上不创建数组/对象**。
 *
 * 降级策略（PITFALLS F3）：当前实现就是 Canvas2D 兜底路径，移动端 100% 可用。
 * TODO(webgl2): 以后加 WebGL2 后端时，必须先探测 gl2 + 必要扩展
 *   （EXT_color_buffer_float 在部分 iPad 上受限），探测失败要**静默回退到本文件**，
 *   绝不能出现「WebGL 初始化失败 → 白屏」。接口约定：
 *     createHud(canvas, { backend: 'auto' }) -> { start(), stop(), fps }
 *   两个后端读同一份 Float32Array，切换不影响状态层。
 *
 * 布局（从上到下）：
 *   ┌────────────── 航向带 ──────────────┐
 *   │ 速度带 │      地平仪       │ 高度带 │
 *   └────────────── 状态行 ──────────────┘
 */

import { translate, type MessageKey, type UiLocale } from '../lib/i18n/translate.ts';

/** 纯模块不在 Svelte 运行时里：优先显式 locale；省略时读 setLang 写入的 rgcs.lang（Node/测试下回退 zh-CN）。 */
function runtimeLocale(): UiLocale {
  try {
    const ls = (globalThis as { localStorage?: { getItem(k: string): string | null } }).localStorage;
    return ls?.getItem('rgcs.lang') === 'en' ? 'en' : 'zh-CN';
  } catch {
    return 'zh-CN';
  }
}
const tr = (key: MessageKey, params?: Record<string, string | number>): string =>
  translate(runtimeLocale(), key, params);
import { get, commit, markClean, hasSeen, stats } from '../state/telemetry';
import { modeName, readAutopilot } from '../lib/vehicleMode';
import { framesPerSecond, kbPerSecond } from '../lib/linkTraffic';

/** 字段 id 用常量，禁止用显示名做逻辑判断（PITFALLS C3） */
const F_ROLL = 1;
const F_PITCH = 2;
const F_YAW = 3;
const F_ALT_REL = 10;
const F_GROUNDSPEED = 15;
const F_AIRSPEED = 16;
const F_VZ = 18;
const F_CUSTOM_MODE = 37;

const RAD2DEG = 180 / Math.PI;
const TAU = Math.PI * 2;

const COLOR_BG = '#06090d';
const COLOR_FRAME = '#1b2a36';
const COLOR_LINE = '#2f4553';
const COLOR_TEXT = '#c9d7e2';
const COLOR_DIM = '#5d7486';
const COLOR_SKY = '#174a75';
const COLOR_GROUND = '#684821';
const COLOR_ACCENT = '#35d07f';
const COLOR_WARN = '#ffb020';

export interface HudHandle {
  start(): void;
  stop(): void;
  /** 最近一次统计的 HUD 帧率（Hz）——页面顶部和画布内都要显示（T0-V2 iPad 验收） */
  readonly fps: number;
  /** 立即重排（尺寸变化时自动调用，也可手动） */
  resize(): void;
  /** 更新已触发的自定义警告（由调用方求值后传入） */
  setAlarms(lines: AlarmLine[]): void;
}

export interface HudOptions {
  /** devicePixelRatio 上限。iPad dpr=2，超过 2 的收益极小但填充率翻倍 */
  maxDpr?: number;
  /** 显示哪些元素（缺省全开） */
  config?: Partial<HudConfig>;
}

/**
 * HUD 显示配置。
 *
 * 每一项对应一块画面。**默认全开**——不配就保持原来的完整 HUD，
 * 配置的目的是「在小面板里只留必要的」，不是「默认精简」。
 */
export interface HudConfig {
  /** 顶部航向带 */
  headingTape: boolean;
  /** 左侧速度带（含垂直速度） */
  speedTape: boolean;
  /** 右侧高度带 */
  altTape: boolean;
  /** Roll / Pitch 数字读数移到姿态球上方的独立条 */
  attitudeReadoutStrip: boolean;
  /** 中央 已锁定/已解锁 徽标 */
  centerBadge: boolean;
  /** 底部状态行各段 */
  statusBattery: boolean;
  statusGps: boolean;
  statusEkf: boolean;
  statusVibe: boolean;
  statusLink: boolean;
  /**
   * 自定义字段（最多 4 个）。显示在底部状态行中间，格式 `名称 值`。
   * 用字段 id 而不是名字——与 PITFALLS C3 一致。
   */
  customFields: number[];
  /**
   * 自定义警告（threshold 型）。**由外部求值后传进来**——
   * HUD 只管画，不负责判断（判断逻辑在 studio/alarms.ts，面板也要用同一份）。
   */
  alarmLines: AlarmLine[];
}

/** 一条已触发的警告，交给 HUD 画 */
export interface AlarmLine {
  text: string;
  level: 'warn' | 'fail';
}

export const HUD_CONFIG_DEFAULT: HudConfig = {
  headingTape: true,
  speedTape: true,
  altTape: true,
  attitudeReadoutStrip: false,
  centerBadge: true,
  statusBattery: true,
  statusGps: true,
  statusEkf: false,
  statusVibe: false,
  statusLink: true,
  customFields: [],
  alarmLines: []
};

export function createHud(canvas: HTMLCanvasElement, options: HudOptions = {}): HudHandle {
  const got = canvas.getContext('2d', { alpha: false });
  if (got === null) {
    // 极端情况：Canvas2D 都拿不到（内存耗尽 / 被策略禁用）。
    // 不抛异常，返回一个空壳，页面继续显示「disconnected」和文字面板。
    return {
      start() {},
      stop() {},
      get fps() {
        return 0;
      },
      resize() {},
      setAlarms() {}
    };
  }
  // 单独再取一次：draw 是函数声明（会被提升），TS 不会把上面的 null 检查
  // 传播进它的闭包，直接写 ctx 会报 «可能为 null»。
  const ctx: CanvasRenderingContext2D = got;

  const maxDpr = options.maxDpr ?? 2;
  const cfg: HudConfig = { ...HUD_CONFIG_DEFAULT, ...(options.config ?? {}) };
  let raf = 0;
  let running = false;
  let width = 0;
  let height = 0;
  let dpr = 1;

  // fps 统计
  let fps = 0;
  let fpsFrames = 0;
  let fpsStart = 0;
  let lastTs = 0;

  function resize(): void {
    const rect = canvas.getBoundingClientRect();
    const cssW = Math.max(1, Math.round(rect.width));
    const cssH = Math.max(1, Math.round(rect.height));
    const nextDpr = Math.min(maxDpr, window.devicePixelRatio || 1);
    if (cssW === width && cssH === height && nextDpr === dpr) return;
    width = cssW;
    height = cssH;
    dpr = nextDpr;
    canvas.width = Math.round(cssW * dpr);
    canvas.height = Math.round(cssH * dpr);
  }

  function draw(now: number): void {
    raf = requestAnimationFrame(draw);

    // 后台标签页恢复时 rAF 的 dt 可能是几十秒，直接丢弃这一窗统计。
    // 阈值取 1s 而不是 250ms：慢设备单帧 300–500ms 很常见，
    // 用 250ms 会每帧都重置窗口，fps 永远显示 0（实测无头浏览器就暴露过这个 bug）。
    if (lastTs !== 0) {
      const dt = now - lastTs;
      if (dt > 1000) {
        fpsStart = now;
        fpsFrames = 0;
      }
    }
    lastTs = now;

    fpsFrames++;
    if (fpsStart === 0) fpsStart = now;
    const win = now - fpsStart;
    if (win >= 500) {
      fps = (fpsFrames * 1000) / win;
      fpsStart = now;
      fpsFrames = 0;
    }

    // 1) 把脏槽同步到读取端（正比于变化字段数，不是 256 次全拷）
    commit();
    // 2) 读端：整个绘制过程只读这一个数组
    const v = get();
    render(ctx, v, width, height, fps, cfg);
    // 3) 消费完清脏
    markClean();
  }

  function start(): void {
    if (running) return;
    running = true;
    resize();
    // 尺寸自适应：ResizeObserver 覆盖旋转屏幕 / 分屏 / 软键盘顶起
    if (typeof ResizeObserver !== 'undefined') {
      const ro = new ResizeObserver(() => resize());
      ro.observe(canvas);
      observer = ro;
    } else {
      window.addEventListener('resize', resize);
    }
    raf = requestAnimationFrame(draw);
  }

  let observer: ResizeObserver | null = null;

  function stop(): void {
    running = false;
    if (raf !== 0) cancelAnimationFrame(raf);
    raf = 0;
    if (observer !== null) {
      observer.disconnect();
      observer = null;
    } else {
      window.removeEventListener('resize', resize);
    }
  }

  return {
    start,
    stop,
    resize,
    get fps() {
      return fps;
    },
    setAlarms(lines: AlarmLine[]) {
      cfg.alarmLines = lines;
    }
  };
}

// ---------------------------------------------------------------------------
// 绘制
// ---------------------------------------------------------------------------

function render(
  ctx: CanvasRenderingContext2D,
  v: Float32Array,
  w: number,
  h: number,
  fps: number,
  cfg: HudConfig
): void {
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  const scale = w > 0 ? ctx.canvas.width / w : 1;
  // 用 CSS 像素坐标系绘制，线宽/字号跟设备无关；dpr 由这个 transform 承担
  ctx.setTransform(scale, 0, 0, scale, 0, 0);

  ctx.fillStyle = COLOR_BG;
  ctx.fillRect(0, 0, w, h);

  if (cfg.attitudeReadoutStrip) {
    renderCompactMapHud(ctx, v, w, h, cfg);
    return;
  }

  // **布局随配置变化**：关掉的带不再占位置，否则中间会留一块空白。
  //
  // 再加一层**尺寸降级**：手机单列时容器可能只有 320-400 px 宽，两条侧带
  // 各吃 52-96 px，中间姿态球就只剩一条缝（圆半径从 120 掉到 60 出头，
  // 俯仰梯的数字开始互相压）。这种情况下宁可不要侧带：姿态球是 HUD 的主体，
  // 速度/高度在底部状态行里仍有数字。
  const wantTape = cfg.speedTape || cfg.altTape;
  const probeTapeW = wantTape ? clamp(w * 0.15, 40, 96) : 0;
  const tapeFits = w - 2 * probeTapeW >= 180;
  const showSpeed = cfg.speedTape && tapeFits;
  const showAlt = cfg.altTape && tapeFits;
  const tapeW = showSpeed || showAlt ? probeTapeW : 0;
  // 航向带吃掉约 1/8 高度；容器本身就矮时它也关掉
  const showHead = cfg.headingTape && h >= 200;
  const headH = showHead ? clamp(h * 0.11, 28, 46) : 0;
  const attitudeReadoutH = cfg.attitudeReadoutStrip ? 24 : 0;
  const leftPad = showSpeed ? tapeW : 0;
  const rightPad = showAlt ? tapeW : 0;
  const attCx = (leftPad + (w - rightPad)) / 2;
  const bodyTop = headH + attitudeReadoutH;
  const bodyH = h - bodyTop;
  const attCy = bodyTop + bodyH / 2;
  // 底部状态行占的高度：两行（h ≥ 250）要 ~34 px，单行 16 px，另加 4 px 留白。
  // 少留这一段，俯仰梯的数字会和状态行糊在天地线上。
  const twoRows = h >= 250 || cfg.attitudeReadoutStrip;
  const statusPad = twoRows ? 38 : 20;
  const attR = Math.max(10, Math.min((w - leftPad - rightPad) / 2 - 12, bodyH / 2 - statusPad));

  if (showHead) drawHeadingTape(ctx, v, 0, 0, w, headH);
  if (cfg.attitudeReadoutStrip) drawAttitudeReadoutStrip(ctx, v, w, headH, attitudeReadoutH);
  // 航向带太矮时（headH 被 clamp 到 28 px）带子上的数字只有 ~11 px，肉眼读不出来；
  // 这种情况让姿态球里的 HDG 读数顶上，宁可两处都画，也别让方向彻底看不见。
  const yawReadable = showHead && (headH >= 30 || cfg.attitudeReadoutStrip);
  if (showSpeed) drawSpeedTape(ctx, v, 0, bodyTop, tapeW, bodyH);
  if (showAlt) drawAltTape(ctx, v, w - tapeW, bodyTop, tapeW, bodyH);
  drawAttitude(ctx, v, attCx, attCy, attR, yawReadable, !cfg.attitudeReadoutStrip);
  if (cfg.centerBadge) drawCenterBadge(ctx, v, attCx, attCy, attR);
  // 底部状态文字左移一个速度带的宽度：否则会和速度带底部的垂直速度读数叠字
  drawStatusLine(ctx, v, w, h, leftPad + 8, cfg);
  // 自定义警告：压在最上面（最后画），多条时只显示最严重的一条 + 计数
  drawAlarmBanner(ctx, w, h, cfg);

  // 外框：让画面边界清晰（iPad 强光下尤其重要）
  ctx.strokeStyle = COLOR_FRAME;
  ctx.lineWidth = 1;
  ctx.strokeRect(0.5, 0.5, w - 1, h - 1);
}

/** 地图专用紧凑 HUD：短数值栏替代大侧刻度，把地图留给航线与地形。 */
function renderCompactMapHud(
  ctx: CanvasRenderingContext2D,
  v: Float32Array,
  w: number,
  h: number,
  cfg: HudConfig
): void {
  const cx = w / 2;
  const cy = h / 2 + 5;
  const r = Math.max(8, Math.min(w * 0.16, cy - 34, h - cy - 21));
  drawAttitude(ctx, v, cx, cy, r, true, false);

  ctx.fillStyle = '#112231';
  ctx.fillRect(0, 0, w, 20);
  ctx.fillRect(0, h - 19, w, 19);
  ctx.textBaseline = 'middle';
  ctx.font = '600 10px ui-monospace, monospace';
  ctx.textAlign = 'left';
  ctx.fillStyle = COLOR_TEXT;
  const mode = hasSeen(F_CUSTOM_MODE) ? modeName(readAutopilot(), Math.round(v[F_CUSTOM_MODE]!)) : '—';
  ctx.fillText(mode, 7, 10, cx - 33);
  ctx.textAlign = 'center';
  ctx.fillStyle = COLOR_ACCENT;
  ctx.font = 'bold 13px ui-monospace, monospace';
  const yaw = Math.round(norm360(v[F_YAW]! * RAD2DEG)) % 360;
  ctx.fillText(hasSeen(F_YAW) ? pad3(yaw) + '°' : '—', cx, 10);
  if (cfg.centerBadge && hasSeen(36)) {
    const armed = v[36]! > 0.5;
    ctx.textAlign = 'right';
    ctx.font = '600 10px system-ui, sans-serif';
    ctx.fillStyle = armed ? '#ff6b6b' : COLOR_TEXT;
    ctx.fillText(armed ? tr('full.full-studio.hud.armed') : tr('full.full-studio.hud.disarmed'), w - 7, 10);
  }

  ctx.textAlign = 'center';
  for (const [field, label, x] of [
    [F_GROUNDSPEED, 'GS m/s', w * 0.16],
    [F_ALT_REL, 'ALT m', w * 0.84]
  ] as const) {
    ctx.fillStyle = COLOR_DIM;
    ctx.font = '10px ui-monospace, monospace';
    ctx.fillText(label, x, cy - 12);
    ctx.fillStyle = COLOR_TEXT;
    ctx.font = 'bold 15px ui-monospace, monospace';
    const value = v[field]!;
    ctx.fillText(hasSeen(field) ? format(Math.abs(value) < 0.05 ? 0 : value, 1) : '—', x, cy + 6, w * 0.29);
  }

  ctx.font = '600 10px ui-monospace, monospace';
  ctx.textAlign = 'left';
  if (cfg.statusBattery && hasSeen(21)) {
    const battery = v[21]!.toFixed(1) + 'V' + (hasSeen(23) ? ' ' + v[23]!.toFixed(0) + '%' : '');
    ctx.fillText(battery, 7, h - 9, cx - 10);
  }
  if (cfg.statusGps) {
    ctx.textAlign = 'right';
    const fix = hasSeen(27) ? fixName(v[27]!) : '—';
    const sats = hasSeen(28) ? ' ' + v[28]!.toFixed(0) + '★' : '';
    ctx.fillText('GPS ' + fix + sats, w - 7, h - 9, cx - 10);
  }
  drawAlarmBanner(ctx, w, h, cfg);
}

/**
 * @param yawInTape 顶部航向带是否已经能读出偏航数字（能读就不在球里重复画）。
 */
function drawAttitude(
  ctx: CanvasRenderingContext2D,
  v: Float32Array,
  cx: number,
  cy: number,
  r: number,
  yawInTape: boolean,
  showAngleReadout: boolean
): void {
  const roll = hasSeen(F_ROLL) ? v[F_ROLL]! : 0;
  const pitch = hasSeen(F_PITCH) ? v[F_PITCH]! : 0;
  // 每度多少像素：把 ±30° 铺满半径
  const ppd = r / 30;

  ctx.save();
  ctx.beginPath();
  ctx.arc(cx, cy, r, 0, TAU);
  ctx.clip();

  ctx.save();
  ctx.translate(cx, cy);
  // roll 为负：地平线反向旋转（飞机右倾，地平线左倾）
  ctx.rotate(-roll);
  // **pitch 是弧度，ppd 是「每度多少像素」**：这里必须乘 RAD2DEG。
  // 少了这一步，抬头 30°（0.52 rad）只把天地线推 0.52 px 而不是 96 px ——
  // 表现就是「俯仰像被定住，动的幅度比真实小几十倍」，而下面的数字读数又正常，
  // 于是看起来像数字和画面各说各话。梯子那一段用的是度数（deg * ppd）所以没受影响，
  // 只有天地线这一句错了，two 者叠加更像 bug。
  ctx.translate(0, pitch * RAD2DEG * ppd);

  const span = r * 4;
  ctx.fillStyle = COLOR_SKY;
  ctx.fillRect(-span, -span, span * 2, span);
  ctx.fillStyle = COLOR_GROUND;
  ctx.fillRect(-span, 0, span * 2, span);

  ctx.strokeStyle = '#e6eef5';
  ctx.lineWidth = 2;
  ctx.beginPath();
  ctx.moveTo(-span, 0);
  ctx.lineTo(span, 0);
  ctx.stroke();

  // 俯仰梯：每 10° 一条线，每 20° 带数字
  ctx.lineWidth = 1.2;
  ctx.strokeStyle = 'rgba(230,238,245,0.75)';
  ctx.fillStyle = 'rgba(230,238,245,0.85)';
  ctx.font = `${Math.round(r * 0.1)}px ui-monospace, monospace`;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  for (let deg = -30; deg <= 30; deg += 10) {
    if (deg === 0) continue;
    const y = -deg * ppd;
    const half = deg % 20 === 0 ? r * 0.3 : r * 0.16;
    ctx.beginPath();
    ctx.moveTo(-half, y);
    ctx.lineTo(half, y);
    ctx.stroke();
    if (deg % 20 === 0) {
      ctx.fillText(String(Math.abs(deg)), half + r * 0.15, y);
    }
  }
  ctx.restore();

  // 固定的飞机符号（不随 roll 转）
  ctx.strokeStyle = COLOR_WARN;
  ctx.fillStyle = COLOR_WARN;
  ctx.lineWidth = 2.5;
  const wing = r * 0.52;
  const gap = r * 0.12;
  ctx.beginPath();
  ctx.moveTo(cx - wing, cy);
  ctx.lineTo(cx - gap, cy);
  ctx.moveTo(cx + gap, cy);
  ctx.lineTo(cx + wing, cy);
  ctx.moveTo(cx - gap * 0.6, cy);
  ctx.lineTo(cx, cy + gap * 0.9);
  ctx.lineTo(cx + gap * 0.6, cy);
  ctx.stroke();

  ctx.restore();

  // 外圈 + roll 刻度（每 10° 一格，±60° 范围给足参考）
  ctx.strokeStyle = COLOR_LINE;
  ctx.lineWidth = 1.5;
  ctx.beginPath();
  ctx.arc(cx, cy, r, 0, TAU);
  ctx.stroke();

  ctx.strokeStyle = COLOR_DIM;
  ctx.lineWidth = 1;
  for (let deg = -60; deg <= 60; deg += 10) {
    const a = -Math.PI / 2 + (deg * Math.PI) / 180;
    const long = deg % 30 === 0;
    const r0 = r + (long ? 6 : 3);
    const r1 = r + 11;
    ctx.beginPath();
    ctx.moveTo(cx + Math.cos(a) * r0, cy + Math.sin(a) * r0);
    ctx.lineTo(cx + Math.cos(a) * r1, cy + Math.sin(a) * r1);
    ctx.stroke();
  }

  // roll 指针
  const ra = -Math.PI / 2 - roll;
  ctx.strokeStyle = COLOR_ACCENT;
  ctx.lineWidth = 2;
  const px = cx + Math.cos(ra) * (r + 10);
  const py = cy + Math.sin(ra) * (r + 10);
  ctx.beginPath();
  ctx.moveTo(px + Math.cos(ra) * 7, py + Math.sin(ra) * 7);
  ctx.lineTo(cx + Math.cos(ra + 0.15) * (r - 2), cy + Math.sin(ra + 0.15) * (r - 2));
  ctx.lineTo(cx + Math.cos(ra - 0.15) * (r - 2), cy + Math.sin(ra - 0.15) * (r - 2));
  ctx.closePath();
  ctx.fillStyle = COLOR_ACCENT;
  ctx.fill();

  // ---- 数字读数 ----
  //
  // **必须带前缀**：原来这里是两个裸数字并排（`-0.0°  -0.0°`），左边的其实是滚转、
  // 右边的是俯仰，但屏幕上没有任何东西说明这一点 —— 飞手只能靠位置猜，而两者都为 0
  // 时连猜的依据都没有。加 R / P 前缀，位置也按语义摆：滚转在左（对应滚转刻度），
  // 俯仰在右。
  if (showAngleReadout) {
    ctx.font = `${Math.round(clamp(r * 0.13, 10, 18))}px ui-monospace, monospace`;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillStyle = COLOR_ACCENT;
    const readY = cy + r * 0.92;
    ctx.fillText(hasSeen(F_ROLL) ? 'R ' + format(roll * RAD2DEG, 1) + '°' : 'R —', cx - r * 0.6, readY);
    ctx.fillText(hasSeen(F_PITCH) ? 'P ' + format(pitch * RAD2DEG, 1) + '°' : 'P —', cx + r * 0.6, readY);
  }

  // ---- 偏航 ----
  //
  // 航向带被关掉（面板高度 < 200 px）时，屏幕上就**一个航向数字都没有**了：
  // 滚转/俯仰还在，唯独方向丢了。这里补一个 HDG 读数，放在球内顶部
  // （0.88r 处，避开中央的「已锁定」徽标）。带子开着时不重复显示。
  if (!yawInTape) {
    const fs = Math.round(clamp(r * 0.12, 9, 15));
    ctx.font = `600 ${fs}px ui-monospace, monospace`;
    const txt = hasSeen(F_YAW) ? 'HDG ' + pad3(Math.round(norm360(v[F_YAW]! * RAD2DEG))) + '°' : 'HDG —';
    ctx.fillStyle = 'rgba(10,18,25,0.72)';
    const tw = ctx.measureText(txt).width;
    ctx.fillRect(cx - tw / 2 - 4, cy - r * 0.88 - fs * 0.7, tw + 8, fs * 1.4);
    ctx.fillStyle = COLOR_TEXT;
    ctx.fillText(txt, cx, cy - r * 0.88);
  }
}

/** 独立的横滚 / 俯仰读数条：避免数值压在姿态球刻度与地平线上。 */
function drawAttitudeReadoutStrip(
  ctx: CanvasRenderingContext2D,
  v: Float32Array,
  w: number,
  y: number,
  h: number
): void {
  const gap = 8;
  const chipW = Math.min(124, (w - 24) / 2);
  const chipH = 20;
  const cy = y + h / 2;
  const leftX = w / 2 - chipW - gap / 2;
  const rightX = w / 2 + gap / 2;
  const roll = hasSeen(F_ROLL) ? format(v[F_ROLL]! * RAD2DEG, 1) + '°' : '—';
  const pitch = hasSeen(F_PITCH) ? format(v[F_PITCH]! * RAD2DEG, 1) + '°' : '—';

  ctx.font = '600 11px ui-monospace, monospace';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  for (const x of [leftX, rightX]) {
    ctx.fillStyle = 'rgba(8,16,24,0.9)';
    ctx.fillRect(x, cy - chipH / 2, chipW, chipH);
    ctx.strokeStyle = COLOR_FRAME;
    ctx.lineWidth = 1;
    ctx.strokeRect(x + 0.5, cy - chipH / 2 + 0.5, chipW - 1, chipH - 1);
  }
  ctx.fillStyle = COLOR_DIM;
  ctx.fillText('R', leftX + chipW * 0.27, cy);
  ctx.fillText('P', rightX + chipW * 0.27, cy);
  ctx.fillStyle = COLOR_ACCENT;
  ctx.fillText(roll, leftX + chipW * 0.67, cy);
  ctx.fillText(pitch, rightX + chipW * 0.67, cy);
}

function drawHeadingTape(
  ctx: CanvasRenderingContext2D,
  v: Float32Array,
  x: number,
  y: number,
  w: number,
  h: number
): void {
  const cx = x + w / 2;
  // yaw 是 ATTITUDE.yaw（rad）；没收到过就不画针，只画带子
  const haveYaw = hasSeen(F_YAW);
  const hdg = haveYaw ? norm360(v[F_YAW]! * RAD2DEG) : 0;
  const pxPerDeg = clamp(w / 90, 3, 8); // 视野约 90°

  ctx.save();
  ctx.beginPath();
  ctx.rect(x, y, w, h);
  ctx.clip();

  ctx.fillStyle = '#0a1219';
  ctx.fillRect(x, y, w, h);

  ctx.font = `${Math.round(clamp(h * 0.42, 10, 15))}px ui-monospace, monospace`;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.strokeStyle = COLOR_LINE;
  ctx.lineWidth = 1;

  const halfCount = Math.ceil(w / 2 / (pxPerDeg * 10)) + 1;
  const base = Math.floor(hdg / 10) * 10;
  for (let i = -halfCount; i <= halfCount; i++) {
    const tickDeg = base + i * 10;
    const sx = cx + (tickDeg - hdg) * pxPerDeg;
    if (sx < x - 30 || sx > x + w + 30) continue;
    const major = tickDeg % 30 === 0;
    ctx.beginPath();
    ctx.moveTo(sx, y + h - (major ? 12 : 7));
    ctx.lineTo(sx, y + h - 1);
    ctx.stroke();
    if (major) {
      ctx.fillStyle = COLOR_DIM;
      ctx.fillText(headingLabel(tickDeg), sx, y + h * 0.36);
    }
  }

  // 中心指针 + 当前值
  ctx.strokeStyle = COLOR_ACCENT;
  ctx.lineWidth = 2;
  ctx.beginPath();
  ctx.moveTo(cx, y + h - 2);
  ctx.lineTo(cx, y + 4);
  ctx.stroke();

  ctx.fillStyle = '#0a1219';
  ctx.fillRect(cx - 26, y + 2, 52, h * 0.5);
  ctx.strokeStyle = COLOR_ACCENT;
  ctx.lineWidth = 1;
  ctx.strokeRect(cx - 26, y + 2, 52, h * 0.5);
  ctx.fillStyle = COLOR_ACCENT;
  ctx.font = `bold ${Math.round(clamp(h * 0.44, 10, 16))}px ui-monospace, monospace`;
  ctx.fillText(haveYaw ? pad3(Math.round(hdg)) + '°' : '—', cx, y + h * 0.29);

  ctx.restore();
  ctx.strokeStyle = COLOR_FRAME;
  ctx.lineWidth = 1;
  ctx.strokeRect(x + 0.5, y + 0.5, w - 1, h - 1);
}

function drawSpeedTape(
  ctx: CanvasRenderingContext2D,
  v: Float32Array,
  x: number,
  y: number,
  w: number,
  h: number
): void {
  const have = hasSeen(F_GROUNDSPEED);
  const val = have ? v[F_GROUNDSPEED]! : 0; // m/s（SI，不再换算）
  const pxPerUnit = clamp(h / 40, 3, 12); // 视野约 40 m/s
  const step = 5;

  ctx.save();
  ctx.beginPath();
  ctx.rect(x, y, w, h);
  ctx.clip();
  ctx.fillStyle = '#0a1219';
  ctx.fillRect(x, y, w, h);

  const cy = y + h / 2;
  ctx.font = `${Math.round(clamp(w * 0.2, 9, 13))}px ui-monospace, monospace`;
  ctx.textAlign = 'right';
  ctx.textBaseline = 'middle';
  ctx.strokeStyle = COLOR_LINE;
  ctx.lineWidth = 1;

  const halfCount = Math.ceil(h / 2 / (pxPerUnit * step)) + 1;
  const base = Math.floor(val / step) * step;
  for (let i = -halfCount; i <= halfCount; i++) {
    const tick = base + i * step;
    const sy = cy - (tick - val) * pxPerUnit;
    if (sy < y - 20 || sy > y + h + 20) continue;
    const major = tick % 10 === 0;
    ctx.beginPath();
    ctx.moveTo(x + w - (major ? 12 : 7), sy);
    ctx.lineTo(x + w - 1, sy);
    ctx.stroke();
    if (major) {
      ctx.fillStyle = COLOR_DIM;
      ctx.fillText(String(tick), x + w - 15, sy);
    }
  }

  // 当前值窗
  ctx.fillStyle = '#0a1219';
  ctx.fillRect(x + 2, cy - 12, w - 4, 24);
  ctx.strokeStyle = COLOR_ACCENT;
  ctx.strokeRect(x + 2, cy - 12, w - 4, 24);
  ctx.fillStyle = COLOR_ACCENT;
  ctx.font = `bold ${Math.round(clamp(w * 0.26, 11, 17))}px ui-monospace, monospace`;
  ctx.textAlign = 'center';
  ctx.fillText(have ? format(val, 1) : '—', x + w / 2, cy);

  // 单位标签（带底衬，否则会和滚动上来的刻度数字叠在一起）
  chip(ctx, 'GS m/s', x + w / 2, y + 14, w - 6);

  // 空速：**地速带里只画地速一个数是不够的** —— 飞手判断失速看的是空速，
  // 判断地速/风看的是地速。两个数并排放在同一条带上（上地速、下空速），
  // 和 Mission Planner 的左下角一致。定翼机没有空速计时 hasSeen 为假，不画。
  if (hasSeen(F_AIRSPEED) && h >= 140) {
    const as = v[F_AIRSPEED]!;
    ctx.font = `${Math.round(clamp(w * 0.2, 9, 12))}px ui-monospace, monospace`;
    ctx.textAlign = 'center';
    ctx.fillStyle = COLOR_DIM;
    ctx.fillText('AS ' + format(as, 1), x + w / 2, cy + 22);
  }

  // 垂直速度（VFR_HUD.climb 语义，单位 m/s）
  if (hasSeen(F_VZ)) {
    const vz = v[F_VZ]!;
    ctx.fillStyle = vz > 0.05 ? COLOR_ACCENT : vz < -0.05 ? COLOR_WARN : COLOR_DIM;
    ctx.fillText((vz >= 0 ? '▲' : '▼') + format(Math.abs(vz), 1), x + w / 2, y + h - 14);
  }

  ctx.restore();
  ctx.strokeStyle = COLOR_FRAME;
  ctx.strokeRect(x + 0.5, y + 0.5, w - 1, h - 1);
}

function drawAltTape(ctx: CanvasRenderingContext2D, v: Float32Array, x: number, y: number, w: number, h: number): void {
  const have = hasSeen(F_ALT_REL);
  const val = have ? v[F_ALT_REL]! : 0; // m
  const pxPerUnit = clamp(h / 120, 2, 8); // 视野约 120 m
  const step = 10;

  ctx.save();
  ctx.beginPath();
  ctx.rect(x, y, w, h);
  ctx.clip();
  ctx.fillStyle = '#0a1219';
  ctx.fillRect(x, y, w, h);

  const cy = y + h / 2;
  ctx.font = `${Math.round(clamp(w * 0.18, 9, 13))}px ui-monospace, monospace`;
  ctx.textAlign = 'left';
  ctx.textBaseline = 'middle';
  ctx.strokeStyle = COLOR_LINE;
  ctx.lineWidth = 1;

  const halfCount = Math.ceil(h / 2 / (pxPerUnit * step)) + 1;
  const base = Math.floor(val / step) * step;
  for (let i = -halfCount; i <= halfCount; i++) {
    const tick = base + i * step;
    const sy = cy - (tick - val) * pxPerUnit;
    if (sy < y - 20 || sy > y + h + 20) continue;
    const major = tick % 50 === 0;
    ctx.beginPath();
    ctx.moveTo(x + 1, sy);
    ctx.lineTo(x + (major ? 12 : 7), sy);
    ctx.stroke();
    if (major) {
      ctx.fillStyle = COLOR_DIM;
      ctx.fillText(String(tick), x + 15, sy);
    }
  }

  ctx.fillStyle = '#0a1219';
  ctx.fillRect(x + 2, cy - 12, w - 4, 24);
  ctx.strokeStyle = COLOR_ACCENT;
  ctx.strokeRect(x + 2, cy - 12, w - 4, 24);
  ctx.fillStyle = COLOR_ACCENT;
  ctx.font = `bold ${Math.round(clamp(w * 0.24, 11, 17))}px ui-monospace, monospace`;
  ctx.textAlign = 'center';
  ctx.fillText(have ? format(val, 1) : '—', x + w / 2, cy);

  chip(ctx, 'ALT m', x + w / 2, y + 14, w - 6);

  ctx.restore();
  ctx.strokeStyle = COLOR_FRAME;
  ctx.strokeRect(x + 0.5, y + 0.5, w - 1, h - 1);
}

/**
 * 自定义警告横幅。多条命中时只显示一条（fail 优先），右边标 `+N`。
 *
 * 为什么不全部列出：飞行中一眼能读的信息量有限，堆五行反而没人看。
 * 完整列表在「起飞前检查」面板里。
 */
function drawAlarmBanner(ctx: CanvasRenderingContext2D, w: number, h: number, cfg: HudConfig): void {
  if (cfg.alarmLines.length === 0) return;
  // fail 优先
  const fail = cfg.alarmLines.filter((a) => a.level === 'fail');
  const shown = fail.length > 0 ? fail : cfg.alarmLines;
  const first = shown[0]!;
  const extra = shown.length - 1;
  const fs = Math.round(clamp(h * 0.032, 10, 14));
  const bh = fs + 10;
  const by = h - bh - 22;
  const color = first.level === 'fail' ? '#ff5c5c' : '#ffb020';
  ctx.fillStyle = first.level === 'fail' ? 'rgba(120,20,20,0.85)' : 'rgba(90,60,10,0.85)';
  ctx.fillRect(0, by, w, bh);
  ctx.fillStyle = color;
  ctx.font = `600 ${fs}px ui-sans-serif, system-ui, 'PingFang SC', 'Microsoft YaHei', sans-serif`;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  const label = first.text + (extra > 0 ? '  (+' + extra + ')' : '');
  ctx.fillText(label, w / 2, by + bh / 2);
}

/** 底部状态行。左边链路统计，中间自定义字段，右边电池/GPS/EKF/振动。 */
function drawStatusLine(
  ctx: CanvasRenderingContext2D,
  v: Float32Array,
  w: number,
  h: number,
  leftPad: number,
  cfg: HudConfig
): void {
  const fs = Math.round(clamp(h * 0.028, 9, 12));
  //
  // **一行塞不下**：链路统计、自定义字段、模式、VIBE、EKF、GPS、电池 —— 七段字
  // 挤在同一个底边上，小面板里必然互相压。高度够就分两行：
  //   上行 = 模式 + 健康指标（VIBE / EKF / GPS / 电池）
  //   下行 = 链路统计 + 自定义字段
  // 高度不够时退回单行；地图 HUD 的角度条会强制双行状态区。
  const twoRows = h >= 250 || cfg.attitudeReadoutStrip;
  const y = h - 6;
  const yTop = twoRows ? y - fs - 3 : y;
  ctx.font = `${fs}px ui-monospace, SFMono-Regular, Menlo, monospace`;
  ctx.textBaseline = 'bottom';

  // ---- 模式（两行时放上行的最左；单行时并进链路那一段） ----
  const modeTxt = hasSeen(F_CUSTOM_MODE) ? modeName(readAutopilot(), Math.round(v[F_CUSTOM_MODE]!)) : '—';
  let modeRight = leftPad;
  if (twoRows) {
    ctx.textAlign = 'left';
    ctx.fillStyle = COLOR_ACCENT;
    ctx.fillText(modeTxt, leftPad, yTop);
    modeRight = leftPad + ctx.measureText(modeTxt).width + 10;
  }

  // ---- 左：链路统计 ----
  //
  // **按宽度降级**：这行和右边那串（VIBE/EKF/GPS/电池）是同一个底边上的两拨字，
  // 窄的时候（地图画中画 148 px、分格视图 300 px）两边会撞在一起，
  // 屏幕上看起来就是「GPS rep」这种糊成一团的字。
  // 所以先砍左半句：放得下就全给，放不下只留"有问题的那个数"。
  if (cfg.statusLink) {
    ctx.textAlign = 'left';
    ctx.fillStyle = COLOR_DIM;
    // 与顶栏同一口径：最近 1 秒真实 MAVLink 上下行（不是页面快照 fps）。
    // 旧的 seq/Hz/drop 已从 HUD 撤掉，留在悬停详情和「消息流速率」面板。
    const rxBytes = kbPerSecond(stats.linkRatesKnown ? stats.linkRxBytesPerS : null);
    const rxFrames = framesPerSecond(stats.linkRatesKnown ? stats.linkRxFramesPerS : null);
    const txBytes = kbPerSecond(stats.linkRatesKnown ? stats.linkTxBytesPerS : null);
    const txFrames = framesPerSecond(stats.linkRatesKnown ? stats.linkTxFramesPerS : null);
    const full = tr('full.full-studio.hud.kbSFramesSKb', { p0: rxBytes, p1: rxFrames, p2: txBytes, p3: txFrames });
    const mid = `↓ ${rxBytes}KB/s ${rxFrames}/s  ↑ ${txBytes}KB/s ${txFrames}/s`;
    const mini = `↓${rxFrames}/s ↑${txFrames}/s`;
    let txt = w >= 430 ? full : w >= 290 ? mid : mini;
    // 单行模式下模式名并进来（两行时它在上行最左）。
    // 窄面板（<300 px，地图画中画那种）不加：加上就一定和右边那串数字撞。
    if (!twoRows && w >= 300) txt = modeTxt + '  ' + txt;
    ctx.fillText(txt, leftPad, y);
  }

  // ---- 中：自定义字段（最多 4 个） ----
  if (cfg.customFields.length > 0) {
    const parts: string[] = [];
    for (const id of cfg.customFields.slice(0, 4)) {
      if (!hasSeen(id)) continue;
      parts.push(fieldLabel(id) + ' ' + format(v[id]!, fieldDecimals(id)));
    }
    if (parts.length > 0) {
      ctx.textAlign = 'center';
      ctx.fillStyle = COLOR_TEXT;
      ctx.fillText(parts.join('   '), w / 2, y);
    }
  }
  // 两行时自定义字段放上行（下行已被链路统计占用），避免与它重叠
  if (twoRows && cfg.customFields.length > 0) {
    const parts: string[] = [];
    for (const id of cfg.customFields.slice(0, 4)) {
      if (!hasSeen(id)) continue;
      parts.push(fieldLabel(id) + ' ' + format(v[id]!, fieldDecimals(id)));
    }
    if (parts.length > 0) {
      ctx.textAlign = 'center';
      ctx.fillStyle = COLOR_TEXT;
      ctx.fillText(parts.join('   '), w / 2, yTop);
    }
  }

  // ---- 右：从右往左依次拼 ----
  const segs: { text: string; color: string }[] = [];
  if (cfg.statusVibe) {
    // 振动峰值：三轴里最大的那个。>30 m/s² 是 ArduPilot 的告警线
    const peak = Math.max(
      hasSeen(49) ? Math.abs(v[49]!) : 0,
      hasSeen(50) ? Math.abs(v[50]!) : 0,
      hasSeen(51) ? Math.abs(v[51]!) : 0
    );
    segs.push({
      text: 'VIBE ' + peak.toFixed(1),
      color: peak > 30 ? COLOR_WARN : peak > 15 ? COLOR_TEXT : COLOR_DIM
    });
  }
  if (cfg.statusEkf) {
    // EKF 位置创新检验比：<0.8 好，<1 可用，>1 说明该测量已被滤波器拒绝
    if (hasSeen(48)) {
      const e = v[48]!;
      segs.push({ text: 'EKF ' + e.toFixed(2), color: e > 1 ? COLOR_WARN : e > 0.8 ? COLOR_TEXT : COLOR_ACCENT });
    } else {
      segs.push({ text: 'EKF —', color: COLOR_DIM });
    }
  }
  if (cfg.statusGps) {
    const fix = hasSeen(27) ? v[27]! : -1;
    const sats = hasSeen(28) ? v[28]! : -1;
    const eph = hasSeen(29) ? v[29]! : -1;
    // fix 3 = 3D，4 = DGPS，5 = RTK Float，6 = RTK Fixed
    const ok = fix >= 3;
    const label = fix < 0 ? 'GPS —' : `${fixName(fix)} ${sats.toFixed(0)}★`;
    segs.push({ text: eph >= 0 ? `${label} ${eph.toFixed(1)}m` : label, color: ok ? COLOR_TEXT : COLOR_WARN });
  }
  if (cfg.statusBattery) {
    if (hasSeen(21)) {
      const volt = v[21]!;
      const curr = hasSeen(22) ? v[22]! : -1;
      const pct = hasSeen(23) ? v[23]! : -1;
      let text = volt.toFixed(2) + 'V';
      if (curr >= 0) text += ' ' + curr.toFixed(1) + 'A';
      if (pct >= 0) text += ' ' + pct.toFixed(0) + '%';
      // 低于 3.5V/cell 折算到 4S ≈ 14V，这里只按绝对值粗判，逐机型阈值应该看参数
      segs.push({ text, color: volt > 0 && volt < 10 ? COLOR_WARN : COLOR_TEXT });
    }
  }

  ctx.textAlign = 'right';
  let x = w - 8;
  // 两行时健康指标走上行（不会被链路统计压到）；单行时窄面板只留最靠右两段
  const shown = !twoRows && w < 260 ? segs.slice(-2) : segs;
  const yRow = twoRows ? yTop : y;
  const start = cfg.attitudeReadoutStrip ? shown.length - 1 : 0;
  const end = cfg.attitudeReadoutStrip ? -1 : shown.length;
  const step = cfg.attitudeReadoutStrip ? -1 : 1;
  for (let i = start; i !== end; i += step) {
    const s = shown[i]!;
    ctx.fillStyle = s.color;
    const tw = ctx.measureText(s.text).width;
    // 与上行最左的模式名撞上就停（窄但高度够时会出现）
    if (twoRows && x - tw < modeRight) break;
    ctx.fillText(s.text, x, yRow);
    x -= tw + 12;
  }
}

/** 中央徽标：已解锁时显示红色块，未解锁显示暗色。比原来的大字克制。 */
function drawCenterBadge(ctx: CanvasRenderingContext2D, v: Float32Array, cx: number, cy: number, r: number): void {
  if (!hasSeen(36)) return;
  const armed = v[36]! > 0.5;
  const fs = Math.round(clamp(r * 0.13, 10, 18));
  const text = armed ? tr('full.full-studio.hud.armed') : tr('full.full-studio.hud.disarmed');
  ctx.font = `600 ${fs}px ui-sans-serif, system-ui, 'PingFang SC', 'Microsoft YaHei', sans-serif`;
  const tw = ctx.measureText(text).width;
  const padX = fs * 0.55;
  const padY = fs * 0.42;
  const bw = tw + padX * 2;
  const bh = fs + padY * 2;
  const by = cy - r * 0.62 - bh / 2;
  ctx.fillStyle = armed ? 'rgba(255,60,60,0.16)' : 'rgba(20,32,44,0.72)';
  ctx.fillRect(cx - bw / 2, by, bw, bh);
  ctx.strokeStyle = armed ? 'rgba(255,90,90,0.75)' : COLOR_FRAME;
  ctx.lineWidth = 1;
  ctx.strokeRect(cx - bw / 2 + 0.5, by + 0.5, bw - 1, bh - 1);
  ctx.fillStyle = armed ? '#ff6b6b' : COLOR_DIM;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillText(text, cx, by + bh / 2);
}

/** 字段显示名（底部自定义字段用）。只覆盖常用的，其余显示 #id */
function fieldLabel(id: number): string {
  switch (id) {
    case 10:
      return 'ALT';
    case 15:
      return 'GS';
    case 16:
      return 'AS';
    case 17:
      return 'THR';
    case 18:
      return 'VS';
    case 21:
      return 'BAT';
    case 22:
      return 'CUR';
    case 24:
      return 'LOAD';
    case 44:
      return 'PRS';
    case 46:
      return 'TEMP';
    case 52:
      return 'RSSI';
    case 53:
      return 'HOME';
    case 55:
      return 'WP';
    default:
      return '#' + id;
  }
}

function fieldDecimals(id: number): number {
  switch (id) {
    case 21:
      return 2;
    case 22:
      return 1;
    case 46:
      return 0;
    case 52:
      return 0;
    default:
      return 1;
  }
}

function fixName(fix: number): string {
  switch (Math.round(fix)) {
    case 0:
      return 'NOFIX';
    case 1:
      return 'NOFIX';
    case 2:
      return '2D';
    case 3:
      return '3D';
    case 4:
      return 'DGPS';
    case 5:
      return 'RTKF';
    case 6:
      return 'RTK';
    default:
      return 'GPS?';
  }
}

/** 居中文字 + 不透明底衬，用在会压在滚动态刻度上的标签 */
function chip(ctx: CanvasRenderingContext2D, label: string, cx: number, cy: number, maxW: number): void {
  const fs = Math.round(clamp(maxW * 0.13, 8, 12));
  ctx.font = `${fs}px ui-monospace, monospace`;
  const tw = Math.min(maxW, ctx.measureText(label).width + 8);
  ctx.fillStyle = '#0a1219';
  ctx.fillRect(cx - tw / 2, cy - fs * 0.85, tw, fs * 1.7);
  ctx.fillStyle = COLOR_DIM;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillText(label, cx, cy);
}

function clamp(x: number, lo: number, hi: number): number {
  return x < lo ? lo : x > hi ? hi : x;
}

function norm360(deg: number): number {
  const d = deg % 360;
  return d < 0 ? d + 360 : d;
}

function format(x: number, digits: number): string {
  if (!Number.isFinite(x)) return '—';
  return x.toFixed(digits);
}

function pad3(n: number): string {
  const s = String(n);
  return s.length >= 3 ? s : ('00' + s).slice(-3);
}

function headingLabel(deg: number): string {
  const d = ((deg % 360) + 360) % 360;
  if (d === 0) return 'N';
  if (d === 90) return 'E';
  if (d === 180) return 'S';
  if (d === 270) return 'W';
  return pad3(d);
}
