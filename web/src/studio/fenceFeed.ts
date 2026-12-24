/**
 * 多边形围栏通道（proto/fence.md）。
 *
 * 上传没有逐条回执：服务端先写 FENCE_TOTAL = 顶点数 + 2（含 return point
 * 与闭合点），等回读确认后逐条推 FENCE_POINT。这里只发请求并展示结果。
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
import type { FencePointRaw } from '../lib/decode';

export interface FencePolygonState {
  /** 飞控里的围栏（null = 没有多边形围栏） */
  returnPoint: FencePointRaw | null;
  vertices: FencePointRaw[];
  dir: '' | 'download' | 'upload';
  stage: 'idle' | 'running' | 'done' | 'failed';
  received: number;
  total: number;
  error: string;
  available: boolean;
}

export const fencePolyState: FencePolygonState = {
  returnPoint: null,
  vertices: [],
  dir: '',
  stage: 'idle',
  received: 0,
  total: 0,
  error: '',
  available: false
};

let transport: ((text: string) => boolean) | null = null;

export function setFenceTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

export function setFenceAvailable(v: boolean): void {
  fencePolyState.available = v;
  // 链路断开/回放：进行中的操作不会再有结果，复位到初始 idle，避免界面永久 running
  if (!v && fencePolyState.stage === 'running') {
    fencePolyState.dir = '';
    fencePolyState.stage = 'idle';
    fencePolyState.received = 0;
    fencePolyState.total = 0;
    fencePolyState.error = '';
  }
}

export function ingestFenceFrame(frame: { type: string } & Record<string, unknown>): boolean {
  switch (frame.type) {
    case 'fence.polygon': {
      const rp = frame.return_point as Record<string, unknown> | null | undefined;
      fencePolyState.returnPoint =
        rp && typeof rp === 'object' ? { lat: Number(rp.lat ?? 0), lon: Number(rp.lon ?? 0) } : null;
      const raw = Array.isArray(frame.vertices) ? frame.vertices : [];
      fencePolyState.vertices = raw.map((p) => {
        const r = p as Record<string, unknown>;
        return { lat: Number(r.lat ?? 0), lon: Number(r.lon ?? 0) };
      });
      return true;
    }
    case 'fence.progress': {
      fencePolyState.dir = frame.dir === 'upload' ? 'upload' : 'download';
      fencePolyState.stage = frame.stage === 'done' ? 'done' : frame.stage === 'failed' ? 'failed' : 'running';
      fencePolyState.received = Number(frame.received ?? 0);
      fencePolyState.total = Number(frame.total ?? 0);
      if (fencePolyState.stage === 'running') fencePolyState.error = '';
      return true;
    }
    case 'fence.error': {
      fencePolyState.error = String(
        frame.message ?? frame.code ?? tr('full.full-studio.fenceFeed.fenceOperationFailed')
      );
      fencePolyState.stage = 'failed';
      return true;
    }
    default:
      return false;
  }
}

function send(obj: Record<string, unknown>): boolean {
  if (transport === null) {
    fencePolyState.error = tr('full.full-studio.fenceFeed.connectionUnavailableCommandNotSent');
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
    fencePolyState.error = tr('full.full-studio.fenceFeed.connectionUnavailableCommandNotSent');
    return false;
  }
  fencePolyState.error = '';
  fencePolyState.dir = obj.type === 'fence.polygon.set' ? 'upload' : 'download';
  fencePolyState.stage = 'running';
  fencePolyState.received = 0;
  fencePolyState.total = 0;
  return true;
}

export function requestFenceGet(): boolean {
  return send({ type: 'fence.polygon.get' });
}

export function requestFenceSet(vertices: FencePointRaw[], return_point?: FencePointRaw | null): boolean {
  const obj: Record<string, unknown> = { type: 'fence.polygon.set', vertices };
  if (return_point) obj.return_point = return_point;
  return send(obj);
}

export function requestFenceClear(): boolean {
  return send({ type: 'fence.polygon.clear' });
}

export function matchesFence(expected: FencePointRaw[], actual: FencePointRaw[]): boolean {
  return (
    expected.length === actual.length &&
    expected.every((a, i) => {
      const b = actual[i]!;
      return Math.fround(a.lat) === Math.fround(b.lat) && Math.fround(a.lon) === Math.fround(b.lon);
    })
  );
}
