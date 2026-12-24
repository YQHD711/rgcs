/**
 * 手动控制通道（WS 帧 `manual.control` / `manual.error`）。
 *
 * 为什么单独一个模块，而不是复用 commandFeed：
 *   commandFeed 只发 COMMAND_LONG（按命令号 + 参数表），**不接受任意文本帧**；
 *   而手动控制是 20 Hz 的高频帧，走的是另一条语义（不是"一次只允许一条在途"）。
 *   两者混在一起会让"命令在途"的判定被 20 Hz 的杆量帧污染，所以分开放。
 *
 * 分层照抄 commandFeed / logFeed：**面板不持有 WebSocket**。
 * App.svelte 是唯一知道链路的地方，它把 `link.sendControl` 注入进来：
 *
 *     setManualTransport((text) => link.sendControl(text));
 *
 * 面板只调 sendManual()。没注入时 sendManual() 返回 false 并写 manualState.transportError，
 * 面板据此显示"控制通道未接通"——**不会静默丢掉用户的杆量**。
 *
 * 单位（proto/frames.md）：
 *   x = 俯仰 -1000..1000（正 = 抬头）
 *   y = 横滚 -1000..1000（正 = 右滚）
 *   z = 油门     0..1000（0 = 全关，没有负值）
 *   r = 偏航 -1000..1000（正 = 右转）
 *
 * 服务端拒绝时会回 `{ type: 'manual.error', code }`：
 *   not_armed = 未解锁（后端在解锁前一律不把杆量转给飞控）
 *   forbidden = 帧里的数值超范围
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
export interface ManualAxes {
  x: number;
  y: number;
  z: number;
  r: number;
}

/** 手动控制通道的状态。**普通对象**：它每帧都可能被写，包响应式没有意义。 */
export const manualState = {
  /** 发送口是否已注入（= App 那边有链路对象）。注意它不代表链路当前是 OPEN */
  available: false,
  /**
   * 服务端最近一次拒绝的错误码（'not_armed' / 'forbidden' / ...）。
   * '' = 没有未处理的错误。**收到一次成功帧不清它**，由面板的解锁状态变化来清。
   */
  error: '',
  /** error 拆开的两半：code 查中文文案，message 是服务端附带的细节 */
  code: '',
  message: '',
  /** 本地发送失败的原因（没有发送口 / 链路不是 OPEN），'' = 没有 */
  transportError: '',
  /** 成功发出的帧数与最后一帧的时间戳（performance.now 口径），调试用 */
  sent: 0,
  sentAt: 0
};

let transport: ((text: string) => boolean) | null = null;

/**
 * 注入发送口。App.svelte 在建立/拆除链路时调用一次（与 setCommandTransport 同一个位置）。
 * 传 null = 链路没了。
 */
export function setManualTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
  manualState.available = fn !== null;
  if (fn === null) {
    // 链路消失时把"上一次的错误"也清掉：那是旧连接的结论，留着只会误导演示
    manualState.transportError = tr('full.full-studio.manualFeed.controlChannelNotConnected');
    manualState.error = '';
  }
}

/** 有符号轴：非有限值按 0 处理（NaN 会让 Math.round 之后变成 NaN 一帧发出去） */
function clampSigned(v: number): number {
  if (!Number.isFinite(v)) return 0;
  return Math.max(-1000, Math.min(1000, Math.round(v)));
}

/** 油门：只有正向 0..1000。负值在协议里不合法，本地先夹住，省一次 forbidden 往返 */
function clampThrottle(v: number): number {
  if (!Number.isFinite(v)) return 0;
  return Math.max(0, Math.min(1000, Math.round(v)));
}

export function clampManualAxes(a: ManualAxes): ManualAxes {
  return { x: clampSigned(a.x), y: clampSigned(a.y), z: clampThrottle(a.z), r: clampSigned(a.r) };
}

/**
 * 发一帧杆量。返回 false = 这一帧没出去（调用方**不要**把本地状态当成已同步）。
 * 调用方负责限频（面板里是 20 Hz），这里不做节流——节流放发送方才能按"值变没变"决定发不发。
 */
export function sendManual(axes: ManualAxes): boolean {
  if (transport === null) {
    manualState.transportError = tr('full.full-studio.manualFeed.controlChannelNotConnected');
    return false;
  }
  const a = clampManualAxes(axes);
  const ok = transport(JSON.stringify({ type: 'manual.control', x: a.x, y: a.y, z: a.z, r: a.r }));
  if (!ok) {
    manualState.transportError = tr('full.full-studio.manualFeed.failedToSendControlFrame');
    return false;
  }
  manualState.transportError = '';
  manualState.sent++;
  manualState.sentAt = performance.now();
  return true;
}

/**
 * 吃一条服务端的 manual.error。
 *
 * decode.ts 的 ControlFrame 联合类型里还没有 manual.* —— 在协议补上之前，
 * 这类帧会被解析成 { type:'unknown', unknownType:'manual.error' }，**code 就丢了**。
 * 所以这里按"code + message"收，接线的调用方直接传字段值即可
 * （在 decode.ts / App 的帧分发处加一支 manual.error 时顺手调用它）。
 */
export function ingestManualError(code: string, message?: string): void;
export function ingestManualError(frame: { code?: unknown; message?: unknown }): void;
export function ingestManualError(codeOrFrame: string | { code?: unknown; message?: unknown }, message = ''): void {
  // 两种调用方式都收：拆开的 (code, message) 是推荐写法（能查到中文文案），
  // 直接把整帧传进来是为了让 App.svelte 那边少写两行时也能编译。
  // 整帧形式在 decode.ts 还没给 manual.error 加类型之前拿不到 code（会被解析成
  // unknown 帧，字段已经丢了），那时只能显示兜底文案。
  let code: string;
  let msg: string;
  if (typeof codeOrFrame === 'string') {
    code = codeOrFrame;
    msg = message;
  } else {
    code = typeof codeOrFrame.code === 'string' ? codeOrFrame.code : 'manual.error';
    msg = typeof codeOrFrame.message === 'string' ? codeOrFrame.message : '';
  }
  manualState.code = code;
  manualState.message = msg;
  manualState.error = msg === '' ? code : code + tr('full.full-studio.manualFeed.msg') + msg;
}

/** 清掉错误显示（面板在解锁状态变化、或用户重新推杆时调用） */
export function clearManualError(): void {
  manualState.error = '';
  manualState.code = '';
  manualState.message = '';
}

/**
 * 错误码 → 人话。不认识的码原样显示，避免把服务端新增的错误吞掉。
 *
 * 参数是**拆开的** code 与 message：早期版本让调用方传拼好的 'code：message'，
 * 结果一带 message 就翻译不出来（实测 forbidden：x out of range 会原样漏给用户）。
 * 所以这里两个参数分开，message 只作为后缀。
 */
export function manualErrorText(code: string, message = ''): string {
  let text = code;
  if (code === 'not_armed') text = tr('full.full-studio.manualFeed.theFlightControllerIsNot');
  else if (code === 'forbidden') text = tr('full.full-studio.manualFeed.stickInputIsOutsideThe');
  return message === ''
    ? text
    : text + tr('full.full-studio.manualFeed.msg2') + message + tr('full.full-studio.manualFeed.msg3');
}
