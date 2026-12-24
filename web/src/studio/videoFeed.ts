/**
 * 视频控制通道（随主 /ws 的 JSON 控制帧）。
 *
 * 视频数据本身不走这里：H.264 的 config/frame 二进制消息走独立的 /video/ws（见 VideoPanel）。
 * 本模块只保存服务端广播的 video.state，并把 video.configure / video.get 交给 App 绑定的 send 函数。
 * 可用性只跟页面↔gcsd 连接有关，不依赖飞控链路：回放模式同样可以拉 RTSP。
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
export type VideoLinkState = 'idle' | 'connecting' | 'streaming' | 'error' | 'unsupported';

export interface VideoState {
  state: VideoLinkState;
  /** 服务端给的状态说明（已脱敏，可直接展示） */
  detail: string;
  /** avc1.xxxxxx；未知为空串 */
  codec: string;
  width: number;
  height: number;
  /** 页面控制通道是否可用（页面 WS 已连接） */
  available: boolean;
  /** 本地发送失败的原因（不是服务端状态；成功发送后清空） */
  error: string;
}

export const videoState: VideoState = {
  state: 'idle',
  detail: '',
  codec: '',
  width: 0,
  height: 0,
  available: false,
  error: ''
};

const LINK_STATES: ReadonlySet<string> = new Set(['idle', 'connecting', 'streaming', 'error', 'unsupported']);

let transport: ((text: string) => boolean) | null = null;

export function setVideoTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

export function setVideoAvailable(v: boolean): void {
  videoState.available = v;
  if (!v) videoState.error = '';
}

function num(o: Record<string, unknown>, k: string, dflt: number): number {
  const v = o[k];
  return typeof v === 'number' && Number.isFinite(v) ? v : dflt;
}

function str(o: Record<string, unknown>, k: string, dflt: string): string {
  const v = o[k];
  return typeof v === 'string' ? v : dflt;
}

/**
 * 吃掉一条视频控制帧；是本模块的帧返回 true，其余返回 false。
 * 字段防御式读取：未知 state 降级为 idle，负的宽高按 0（未知）。
 */
export function ingestVideoFrame(frame: { type: string } & Record<string, unknown>): boolean {
  if (frame.type !== 'video.state') return false;
  const raw = str(frame, 'state', 'idle');
  const state: VideoLinkState = LINK_STATES.has(raw) ? (raw as VideoLinkState) : 'idle';
  videoState.state = state;
  videoState.detail = str(frame, 'detail', '');
  videoState.codec = str(frame, 'codec', '');
  videoState.width = Math.max(0, Math.round(num(frame, 'width', 0)));
  videoState.height = Math.max(0, Math.round(num(frame, 'height', 0)));
  return true;
}

function send(obj: Record<string, unknown>): boolean {
  if (transport === null) {
    videoState.error = tr('full.full-studio.videoFeed.notConnectedCannotSendVideo');
    return false;
  }
  if (!videoState.available) {
    videoState.error = tr('full.full-studio.videoFeed.connectionUnavailableVideoControlCommand');
    return false;
  }
  let ok = false;
  try {
    ok = transport(JSON.stringify(obj));
  } catch {
    ok = false;
  }
  if (!ok) {
    videoState.error = tr('full.full-studio.videoFeed.connectionUnavailableVideoControlCommand');
    return false;
  }
  videoState.error = '';
  return true;
}

/** 配置视频源：url 去首尾空白；空串表示停止（断开）。不等待/不猜测服务端 state。 */
export function requestVideoConfigure(url: string): boolean {
  return send({ type: 'video.configure', url: url.trim() });
}

/** 主动要一次当前状态（服务端会广播 video.state）；不依赖响应。 */
export function requestVideoGet(): boolean {
  return send({ type: 'video.get' });
}
