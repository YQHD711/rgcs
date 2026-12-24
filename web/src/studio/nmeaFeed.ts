/**
 * NMEA 0183 UDP 输出控制通道（proto/nmea.md）。
 *
 * 服务端把本机 GPS 位置编成 GGA/RMC 经 UDP 发给外部设备（天线跟踪器 / 图传 /
 * 第二地面站）。本模块只保存 `nmea.state`，并把 configure / get 交给 App 的
 * sendControl；不含 socket（在服务端），因此回放模式下也能配置（只是无遥测源不发）。
 *
 * **默认关闭**：没有显式配置 target 之前服务端不发任何包，避免误发到网络。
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
export interface NmeaState {
  enabled: boolean;
  target: string | null;
  rateHz: number;
  sentFrames: number;
  lastSentAgeMs: number | null;
  lastError: string | null;
  /** 页面控制通道是否可用（页面 WS 已连接） */
  available: boolean;
  /** 本地配置错误 / 发送失败提示 */
  error: string;
}

export const nmeaState: NmeaState = {
  enabled: false,
  target: null,
  rateHz: 2,
  sentFrames: 0,
  lastSentAgeMs: null,
  lastError: null,
  available: false,
  error: ''
};

let transport: ((text: string) => boolean) | null = null;

export function setNmeaTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

export function setNmeaAvailable(v: boolean): void {
  nmeaState.available = v;
  if (!v) nmeaState.error = '';
}

/** 吃掉 nmea.state / nmea.error；是本模块的帧返回 true。 */
export function ingestNmeaFrame(frame: { type: string } & Record<string, unknown>): boolean {
  if (frame.type === 'nmea.error') {
    nmeaState.error =
      typeof frame.message === 'string' && frame.message !== ''
        ? frame.message
        : tr('full.full-studio.nmeaFeed.nmeaConfigurationFailed');
    return true;
  }
  if (frame.type !== 'nmea.state') return false;
  nmeaState.enabled = frame.enabled === true;
  nmeaState.target = typeof frame.target === 'string' && frame.target !== '' ? frame.target : null;
  nmeaState.rateHz =
    typeof frame.rateHz === 'number' && Number.isFinite(frame.rateHz)
      ? Math.min(10, Math.max(1, Math.round(frame.rateHz)))
      : 2;
  nmeaState.sentFrames =
    typeof frame.sentFrames === 'number' && Number.isFinite(frame.sentFrames)
      ? Math.max(0, Math.round(frame.sentFrames))
      : 0;
  nmeaState.lastSentAgeMs =
    typeof frame.lastSentAgeMs === 'number' && Number.isFinite(frame.lastSentAgeMs)
      ? Math.max(0, frame.lastSentAgeMs)
      : null;
  nmeaState.lastError = typeof frame.lastError === 'string' && frame.lastError !== '' ? frame.lastError : null;
  // 服务端持续上报的错误（UDP 绑定/发送失败）也要显示；
  // 一帧新的正常状态到来即清空上一条本地错误提示（nmea.error 是一次性的）。
  nmeaState.error = nmeaState.lastError ?? '';
  return true;
}

function send(obj: Record<string, unknown>): boolean {
  if (transport === null) {
    nmeaState.error = tr('full.full-studio.nmeaFeed.pageIsNotConnectedTo');
    return false;
  }
  const ok = transport(JSON.stringify(obj));
  if (!ok) nmeaState.error = tr('full.full-studio.nmeaFeed.sendFailedControlChannelIs');
  return ok;
}

/** 配置 NMEA 输出；传 null 的字段不改。 */
export function configureNmea(opts: { enabled?: boolean; target?: string | null; rateHz?: number }): boolean {
  const payload: Record<string, unknown> = {};
  if (opts.enabled !== undefined) payload.enabled = opts.enabled;
  if (opts.target !== undefined && opts.target !== null) payload.target = opts.target;
  if (opts.rateHz !== undefined) payload.rateHz = opts.rateHz;
  return send({ type: 'nmea.configure', ...payload });
}

/** 主动查询当前状态。 */
export function requestNmeaGet(): boolean {
  return send({ type: 'nmea.get' });
}

/** 测试重置（仅测试脚本调用）。 */
export function resetNmeaForTest(): void {
  nmeaState.enabled = false;
  nmeaState.target = null;
  nmeaState.rateHz = 2;
  nmeaState.sentFrames = 0;
  nmeaState.lastSentAgeMs = null;
  nmeaState.lastError = null;
  nmeaState.available = false;
  nmeaState.error = '';
  transport = null;
}
