/**
 * 集结点通道（proto/rally.md）。
 *
 * 与任务/围栏不同，rally 的上传没有逐条回执：服务端先写 RALLY_TOTAL 参数，
 * 等飞控回读确认后才逐条推点。前端只负责发请求和展示进度/结果。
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
import type { RallyPointRaw } from '../lib/decode';

export interface RallyState {
  points: RallyPointRaw[];
  dir: '' | 'download' | 'upload';
  stage: 'idle' | 'running' | 'done' | 'failed';
  received: number;
  total: number;
  error: string;
  /** 是否连到活链路（回放模式下服务端会回 not_supported） */
  available: boolean;
}

export const rallyState: RallyState = {
  points: [],
  dir: '',
  stage: 'idle',
  received: 0,
  total: 0,
  error: '',
  available: false
};

let transport: ((text: string) => boolean) | null = null;

export function setRallyTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

export function setRallyAvailable(v: boolean): void {
  rallyState.available = v;
  // 链路断开/回放：进行中的操作不会再有结果，复位到初始 idle，避免界面永久 running
  if (!v && rallyState.stage === 'running') {
    rallyState.dir = '';
    rallyState.stage = 'idle';
    rallyState.received = 0;
    rallyState.total = 0;
    rallyState.error = '';
  }
}

export function ingestRallyFrame(frame: { type: string } & Record<string, unknown>): boolean {
  switch (frame.type) {
    case 'rally.points': {
      const raw = Array.isArray(frame.points) ? frame.points : [];
      rallyState.points = raw.map((p) => {
        const r = p as Record<string, unknown>;
        return {
          lat: Number(r.lat ?? 0),
          lng: Number(r.lng ?? 0),
          alt: Number(r.alt ?? 0),
          break_alt: Number(r.break_alt ?? 0),
          land_dir: Number(r.land_dir ?? 0),
          flags: Number(r.flags ?? 1)
        };
      });
      return true;
    }
    case 'rally.progress': {
      rallyState.dir = frame.dir === 'upload' ? 'upload' : 'download';
      rallyState.stage = frame.stage === 'done' ? 'done' : frame.stage === 'failed' ? 'failed' : 'running';
      rallyState.received = Number(frame.received ?? 0);
      rallyState.total = Number(frame.total ?? 0);
      if (rallyState.stage === 'running') rallyState.error = '';
      return true;
    }
    case 'rally.error': {
      rallyState.error = String(frame.message ?? frame.code ?? tr('full.full-studio.rallyFeed.rallyOperationFailed'));
      rallyState.stage = 'failed';
      return true;
    }
    default:
      return false;
  }
}

function send(obj: Record<string, unknown>): boolean {
  if (transport === null) {
    rallyState.error = tr('full.full-studio.rallyFeed.connectionUnavailableCommandNotSent');
    return false;
  }
  let ok = false;
  try {
    ok = transport(JSON.stringify(obj));
  } catch {
    ok = false;
  }
  if (!ok) {
    // 没发出去：保留原状态（不能先置 running 再返回 false），只记原因
    rallyState.error = tr('full.full-studio.rallyFeed.connectionUnavailableCommandNotSent');
    return false;
  }
  rallyState.error = '';
  if (rallyState.stage !== 'running') {
    rallyState.dir = obj.type === 'rally.upload' ? 'upload' : 'download';
    rallyState.stage = 'running';
    rallyState.received = 0;
    rallyState.total = 0;
  }
  return true;
}

export function requestRallyGet(): boolean {
  return send({ type: 'rally.get' });
}

export function requestRallyUpload(points: RallyPointRaw[]): boolean {
  return send({ type: 'rally.upload', points });
}

export function requestRallyClear(): boolean {
  return send({ type: 'rally.clear' });
}

export function matchesRally(expected: RallyPointRaw[], actual: RallyPointRaw[]): boolean {
  return (
    expected.length === actual.length &&
    expected.every((a, i) => {
      const b = actual[i]!;
      return (
        Math.abs(a.lat - b.lat) <= 1e-7 &&
        Math.abs(a.lng - b.lng) <= 1e-7 &&
        a.alt === b.alt &&
        a.break_alt === b.break_alt &&
        a.land_dir === b.land_dir &&
        a.flags === b.flags
      );
    })
  );
}
