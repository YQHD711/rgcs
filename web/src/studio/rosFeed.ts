/**
 * 内置 ROS 2 数据源（Foxglove Bridge 只读客户端，拓展版）—— 前端快照与封装。
 * 服务端事件：ros.state / ros.channels / ros.message / ros.decodeError / ros.error。
 * 每个频道在内存中保留最近 MAX_SAMPLES 个样本（含完整解码值）供 Raw 与 Plot 使用。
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
export interface RosChannel {
  id: number;
  topic: string;
  encoding: string;
  schemaName: string;
  schemaEncoding: string;
  messageCount: number;
}

export interface RosMessage {
  type: 'ros.message';
  channelId: number;
  topic: string;
  seq: number;
  timestampNs: number;
  truncated: boolean;
  value: unknown;
}

export interface RosSample {
  seq: number;
  timestampNs: number;
  value: unknown;
}

export interface RosFrame {
  type: string;
  [key: string]: unknown;
}

export interface RosNumericLeaf {
  path: string;
  value: number;
}

export type RosRichKind = 'image' | 'compressed_image' | 'occupancy_grid' | 'laser_scan' | 'point_cloud2';

export interface RosRichMessage {
  type: 'ros.rich';
  channelId: number;
  seq: number;
  kind: RosRichKind;
  data: Record<string, unknown>;
}

/** 按 schemaName 选择专用视图；与后端 `ros2::rich_kind_for_schema` 保持一致。 */
export function richKindForSchema(schemaName: string): RosRichKind | null {
  const t = schemaName.trim().toLowerCase().replace('/msg/', '/');
  switch (t) {
    case 'sensor_msgs/image':
      return 'image';
    case 'sensor_msgs/compressedimage':
      return 'compressed_image';
    case 'nav_msgs/occupancygrid':
      return 'occupancy_grid';
    case 'sensor_msgs/laserscan':
      return 'laser_scan';
    case 'sensor_msgs/pointcloud2':
      return 'point_cloud2';
    default:
      return null;
  }
}

export function richKindLabel(kind: RosRichKind | null): string {
  switch (kind) {
    case 'image':
    case 'compressed_image':
      return tr('full.full-studio.rosFeed.image');
    case 'occupancy_grid':
      return tr('full.full-studio.rosFeed.occupancyGrid');
    case 'laser_scan':
      return tr('full.full-studio.rosFeed.laserScan');
    case 'point_cloud2':
      return tr('full.full-studio.rosFeed.pointCloud');
    default:
      return tr('full.full-studio.rosFeed.customView');
  }
}

export type RosTextKind = 'string' | 'log' | 'diagnostics';

/** 文本 / 日志类消息的专用文本视图。 */
export function textKindForSchema(schemaName: string): RosTextKind | null {
  const t = schemaName.trim().toLowerCase().replace('/msg/', '/');
  switch (t) {
    case 'std_msgs/string':
      return 'string';
    case 'rcl_interfaces/log':
    case 'rosgraph_msgs/log':
      return 'log';
    case 'diagnostic_msgs/diagnosticarray':
      return 'diagnostics';
    default:
      return null;
  }
}

export function textKindLabel(kind: RosTextKind | null): string {
  switch (kind) {
    case 'string':
      return tr('full.full-studio.rosFeed.text');
    case 'log':
      return tr('full.full-studio.rosFeed.log');
    case 'diagnostics':
      return tr('full.full-studio.rosFeed.diagnostic');
    default:
      return tr('full.full-studio.rosFeed.text');
  }
}

export const MAX_SAMPLES = 300;

export const rosState = {
  available: false,
  url: '',
  status: 'idle' as string,
  error: '',
  serverName: '',
  channelCount: 0,
  subscribed: [] as number[],
  droppedFrames: 0,
  channels: [] as RosChannel[],
  latest: {} as Record<number, RosMessage>,
  samples: {} as Record<number, RosSample[]>,
  decodeErrors: {} as Record<number, string>,
  rich: {} as Record<number, RosRichMessage>,
  richErrors: {} as Record<number, string>,
  commandError: ''
};

let transport: ((text: string) => boolean) | null = null;
const listeners = new Set<(frame: RosFrame) => void>();

export function setRosTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

export function setRosAvailable(v: boolean): void {
  rosState.available = v;
}

export function resetRosData(): void {
  rosState.channels = [];
  rosState.latest = {};
  rosState.samples = {};
  rosState.decodeErrors = {};
  rosState.rich = {};
  rosState.richErrors = {};
  rosState.commandError = '';
  rosState.channelCount = 0;
  rosState.subscribed = [];
  rosState.droppedFrames = 0;
}

export function resetRosState(): void {
  rosState.url = '';
  rosState.status = 'idle';
  rosState.error = '';
  rosState.serverName = '';
  resetRosData();
}

export function onRosFrame(fn: (frame: RosFrame) => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

function num(v: unknown, fallback = 0): number {
  return typeof v === 'number' && Number.isFinite(v) ? v : fallback;
}

export function ingestRosFrame(frame: RosFrame): boolean {
  switch (frame.type) {
    case 'ros.state': {
      const nextUrl = String(frame.url ?? '');
      const nextStatus = String(frame.status ?? 'idle');
      const urlChanged = nextUrl !== rosState.url;
      if (urlChanged || nextStatus === 'idle') {
        resetRosData();
        if (!nextUrl || nextStatus === 'idle') rosState.serverName = '';
      }
      rosState.url = nextUrl;
      rosState.status = nextStatus;
      rosState.error = String(frame.error ?? '');
      if (frame.serverName !== undefined) rosState.serverName = String(frame.serverName ?? '');
      rosState.channelCount = num(frame.channelCount, rosState.channels.length);
      rosState.subscribed = Array.isArray(frame.subscribed)
        ? (frame.subscribed as unknown[]).map((x) => num(x)).filter((x) => x > 0)
        : [];
      rosState.droppedFrames = num(frame.droppedFrames);
      if (nextStatus === 'connected') rosState.commandError = '';
      break;
    }
    case 'ros.channels': {
      const raw = Array.isArray(frame.channels) ? (frame.channels as Record<string, unknown>[]) : [];
      const prev = new Map(rosState.channels.map((c) => [c.id, c]));
      rosState.channels = raw.map((c) => ({
        id: num(c.id),
        topic: String(c.topic ?? ''),
        encoding: String(c.encoding ?? ''),
        schemaName: String(c.schemaName ?? ''),
        schemaEncoding: String(c.schemaEncoding ?? ''),
        messageCount: num(c.messageCount, prev.get(num(c.id))?.messageCount ?? 0)
      }));
      rosState.channelCount = rosState.channels.length;
      const ids = new Set(rosState.channels.map((c) => c.id));
      for (const key of Object.keys(rosState.latest)) if (!ids.has(Number(key))) delete rosState.latest[Number(key)];
      for (const key of Object.keys(rosState.samples)) if (!ids.has(Number(key))) delete rosState.samples[Number(key)];
      for (const key of Object.keys(rosState.rich)) if (!ids.has(Number(key))) delete rosState.rich[Number(key)];
      for (const key of Object.keys(rosState.richErrors))
        if (!ids.has(Number(key))) delete rosState.richErrors[Number(key)];
      break;
    }
    case 'ros.message': {
      const msg: RosMessage = {
        type: 'ros.message',
        channelId: num(frame.channelId),
        topic: String(frame.topic ?? ''),
        seq: num(frame.seq),
        timestampNs: num(frame.timestampNs),
        truncated: Boolean(frame.truncated),
        value: frame.value
      };
      if (msg.channelId <= 0) break;
      if (typeof frame.droppedFrames === 'number') rosState.droppedFrames = frame.droppedFrames;
      rosState.latest[msg.channelId] = msg;
      const list = rosState.samples[msg.channelId] ?? (rosState.samples[msg.channelId] = []);
      list.push({ seq: msg.seq, timestampNs: msg.timestampNs, value: msg.value });
      if (list.length > MAX_SAMPLES) list.splice(0, list.length - MAX_SAMPLES);
      const ch = rosState.channels.find((c) => c.id === msg.channelId);
      if (ch) ch.messageCount = Math.max(ch.messageCount + 1, msg.seq);
      delete rosState.decodeErrors[msg.channelId];
      break;
    }
    case 'ros.decodeError': {
      const id = num(frame.channelId);
      if (id > 0) rosState.decodeErrors[id] = String(frame.message ?? tr('full.full-studio.rosFeed.decodeFailed'));
      break;
    }
    case 'ros.rich': {
      const id = num(frame.channelId);
      const kind = String(frame.kind ?? '') as RosRichKind;
      if (id <= 0) break;
      rosState.rich[id] = {
        type: 'ros.rich',
        channelId: id,
        seq: num(frame.seq),
        kind,
        data: (frame.data && typeof frame.data === 'object' ? frame.data : {}) as Record<string, unknown>
      };
      delete rosState.richErrors[id];
      break;
    }
    case 'ros.richError': {
      const id = num(frame.channelId);
      if (id > 0)
        rosState.richErrors[id] = String(frame.message ?? tr('full.full-studio.rosFeed.richDataDecodeFailed'));
      break;
    }
    case 'ros.error':
      rosState.commandError = String(frame.message ?? frame.code ?? tr('full.full-studio.rosFeed.rosDataSourceError'));
      break;
    default:
      return false;
  }
  for (const fn of listeners) fn(frame);
  return true;
}

function send(obj: Record<string, unknown>): boolean {
  if (transport === null) {
    rosState.commandError = tr('full.full-studio.rosFeed.notConnectedCannotSendRos');
    return false;
  }
  rosState.commandError = '';
  if (!transport(JSON.stringify(obj))) return false;
  return true;
}

export function requestRosGet(): boolean {
  return send({ type: 'ros.get' });
}

export function requestRosConnect(url: string): boolean {
  const t = url.trim();
  if (t === '') {
    rosState.commandError = tr('full.full-studio.rosFeed.enterAFoxgloveBridgeAddress');
    return false;
  }
  return send({ type: 'ros.configure', url: t });
}

export function requestRosDisconnect(): boolean {
  return send({ type: 'ros.disconnect' });
}

export function requestRosSubscribe(channelId: number, enabled: boolean): boolean {
  return send({ type: 'ros.subscribe', channelId, enabled });
}

/** 从解码后的消息值提取数值叶子字段（供曲线选择；跳过 $preview 等截断占位对象）。 */
export function collectNumericLeaves(value: unknown, maxLeaves = 400, maxArrayItems = 64): RosNumericLeaf[] {
  const out: RosNumericLeaf[] = [];
  const walk = (v: unknown, path: string, depth: number): void => {
    if (out.length >= maxLeaves || depth > 12) return;
    if (typeof v === 'number' && Number.isFinite(v)) {
      if (path !== '') out.push({ path, value: v });
      return;
    }
    if (Array.isArray(v)) {
      const n = Math.min(v.length, maxArrayItems);
      for (let i = 0; i < n; i++) walk(v[i], `${path}[${i}]`, depth + 1);
      return;
    }
    if (v !== null && typeof v === 'object') {
      for (const [k, child] of Object.entries(v as Record<string, unknown>)) {
        if (k.startsWith('$')) continue;
        walk(child, path === '' ? k : `${path}.${k}`, depth + 1);
      }
    }
  };
  walk(value, '', 0);
  return out;
}

/** 按 collectNumericLeaves 生成的路径读取数值（非数值返回 null）。 */
export function getAtPath(value: unknown, path: string): number | null {
  let cur: unknown = value;
  const re = /([^.[\]]+)|\[(\d+)\]/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(path)) !== null) {
    if (cur === null || cur === undefined) return null;
    if (m[1] !== undefined) {
      if (typeof cur !== 'object') return null;
      cur = (cur as Record<string, unknown>)[m[1]];
    } else {
      if (!Array.isArray(cur)) return null;
      cur = cur[Number(m[2])];
    }
  }
  return typeof cur === 'number' && Number.isFinite(cur) ? cur : null;
}

export function formatRosTime(ns: number): string {
  if (!Number.isFinite(ns) || ns <= 0) return '—';
  const ms = Math.floor(ns / 1e6);
  const d = new Date(ms);
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  const ss = String(d.getSeconds()).padStart(2, '0');
  const frac = String(ms % 1000).padStart(3, '0');
  return `${hh}:${mm}:${ss}.${frac}`;
}
