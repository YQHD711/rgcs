/**
 * 天线跟踪器控制通道（随主 /ws 的 JSON 控制帧）。
 *
 * 服务端每 200ms 广播 tracker.state（启用且配置有效、且有飞行器定位时）；
 * tracker.configure / tracker.get 由本模块经 App 绑定的 send 函数发出。
 * 状态与页面↔gcsd 连接有关，与飞控链路无关，但"有指向"依赖飞控 GPS 遥测。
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
export interface TrackerState {
  enabled: boolean;
  /** 跟踪器坐标是否已配置为有效经纬度（非 0,0）。 */
  configured: boolean;
  lat: number;
  lon: number;
  alt: number;
  /** 是否有可用的指向解算（需要飞行器有效定位）。 */
  available: boolean;
  azimuthDeg: number | null;
  elevationDeg: number | null;
  groundM: number | null;
  slantM: number | null;
  /** 最近解算的 Unix 秒。 */
  solvedAt: number | null;
  lastError: string | null;
  /** 页面控制通道是否可用。 */
  linkReady: boolean;
  error: string;
}

function blankState(): TrackerState {
  return {
    enabled: false,
    configured: false,
    lat: 0,
    lon: 0,
    alt: 0,
    available: false,
    azimuthDeg: null,
    elevationDeg: null,
    groundM: null,
    slantM: null,
    solvedAt: null,
    lastError: null,
    linkReady: false,
    error: ''
  };
}

export const trackerState: TrackerState = blankState();

let transport: ((text: string) => boolean) | null = null;

export function setTrackerTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

export function setTrackerAvailable(v: boolean): void {
  trackerState.linkReady = v;
  if (!v) trackerState.error = '';
}

function num(o: Record<string, unknown>, k: string): number | null {
  const v = o[k];
  return typeof v === 'number' && Number.isFinite(v) ? v : null;
}

function bool(o: Record<string, unknown>, k: string, dflt = false): boolean {
  const v = o[k];
  return typeof v === 'boolean' ? v : dflt;
}

function str(o: Record<string, unknown>, k: string): string | null {
  const v = o[k];
  return typeof v === 'string' ? v : null;
}

/** 吃掉一条 tracker.state / tracker.error 帧；是本模块帧返回 true。 */
export function ingestTrackerFrame(frame: { type: string } & Record<string, unknown>): boolean {
  if (frame.type === 'tracker.error') {
    trackerState.error = str(frame, 'message') ?? tr('full.full-studio.trackerFeed.trackerConfigurationFailed');
    return true;
  }
  if (frame.type !== 'tracker.state') return false;
  const data = frame.data;
  if (data === null || typeof data !== 'object' || Array.isArray(data)) return true;
  const d = data as Record<string, unknown>;
  trackerState.enabled = bool(d, 'enabled');
  trackerState.configured = bool(d, 'configured');
  trackerState.lat = num(d, 'lat') ?? 0;
  trackerState.lon = num(d, 'lon') ?? 0;
  trackerState.alt = num(d, 'alt') ?? 0;
  trackerState.available = bool(d, 'available');
  trackerState.azimuthDeg = num(d, 'azimuthDeg');
  trackerState.elevationDeg = num(d, 'elevationDeg');
  trackerState.groundM = num(d, 'groundM');
  trackerState.slantM = num(d, 'slantM');
  trackerState.solvedAt = num(d, 'solvedAt');
  trackerState.lastError = str(d, 'lastError');
  trackerState.error = '';
  return true;
}

function send(obj: Record<string, unknown>): boolean {
  if (transport === null || !trackerState.linkReady) {
    trackerState.error = tr('full.full-studio.trackerFeed.notConnectedTrackerConfigurationNot');
    return false;
  }
  let ok = false;
  try {
    ok = transport(JSON.stringify(obj));
  } catch {
    ok = false;
  }
  trackerState.error = ok ? '' : tr('full.full-studio.trackerFeed.notConnectedTrackerConfigurationNot');
  return ok;
}

/** 配置跟踪器（可只给部分字段）。 */
export function requestTrackerConfigure(patch: {
  enabled?: boolean;
  lat?: number;
  lon?: number;
  alt?: number;
}): boolean {
  return send({ type: 'tracker.configure', ...patch });
}

export function requestTrackerGet(): boolean {
  return send({ type: 'tracker.get' });
}
