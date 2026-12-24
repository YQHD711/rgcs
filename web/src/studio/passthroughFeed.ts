/**
 * 串口直通 / DShot（BLHeli 4way）直通通道（proto/passthrough.md）。
 *
 * 服务端广播：passthrough.state / passthrough.rx / passthrough.accepted / passthrough.denied，
 * passthrough.error / blheli.state / blheli.reply / blheli.error。
 * 电调配置有三种传输方式（回复/错误帧用 `source` 区分）：
 *   - link（飞控链路直通）：ArduPilot AP_BLHeli 原始 4way（source 缺省）或 PX4
 *     SERIAL_CONTROL ESC 通道桥接（source:"px4"，状态 blheli.px4.state）；
 *   - serial（独立串口）：本机 COM/tty 直接收发 4way（source:"serial"，状态 blheli.serial.state）。
 * 这里只维护快照、接收缓冲与发送封装；扫描逻辑在 PassthroughPanel 里按请求 id 编排。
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
export interface SerialPassthroughState {
  open: boolean;
  device: number;
  baud: number;
  timeoutMs: number;
  exclusive: boolean;
  txBytes: number;
  rxBytes: number;
  rxFrames: number;
}

export interface BlheliReplyFrame {
  type: 'blheli.reply' | 'blheli.error';
  id: number;
  cmd?: number;
  address?: number;
  payloadHex?: string;
  ack?: number;
  ackText?: string;
  ok?: boolean;
  code?: string;
  message?: string;
  /** 回复来源：'link'（ArduPilot 链路）/ 'px4'（PX4 SERIAL_CONTROL 桥接）/ 'serial'（独立串口） */
  source?: string;
}

export interface EscPendingInfo {
  id: number;
  cmd: number;
  address: number;
}

export interface EscSerialState {
  open: boolean;
  port: string;
  baud: number;
  pending: EscPendingInfo | null;
  error: string;
  busyId: number | null;
}

export interface Px4EscState {
  open: boolean;
  channel: number;
  /** 打开后约 2 s 的 PX4 直通任务启动等待（期间发数据会被 PX4 丢弃，应禁用请求） */
  settling: boolean;
  pending: EscPendingInfo | null;
  error: string;
  busyId: number | null;
}

export interface EscSerialPortInfo {
  name: string;
  desc: string;
  kind: string;
}

export interface PassthroughFrame {
  type: string;
  [key: string]: unknown;
}

const MAX_RX = 48 * 1024;
const MAX_TX_LOG = 200;

export const passthroughState = {
  available: false,
  serial: {
    open: false,
    device: 0,
    baud: 0,
    timeoutMs: 0,
    exclusive: true,
    txBytes: 0,
    rxBytes: 0,
    rxFrames: 0
  } as SerialPassthroughState,
  /** 串口直通收到的字节（仅保留最近 MAX_RX 字节） */
  rx: [] as number[],
  /** 最近发送的原始字节（十六进制，最多 MAX_TX_LOG 条） */
  txLog: [] as { at: number; hex: string }[],
  serialError: '',
  serialNotice: '',
  blheli: {
    open: false,
    pending: null as EscPendingInfo | null
  },
  blheliError: '',
  blheliBusyId: null as number | null,
  lastReply: null as BlheliReplyFrame | null,
  /** 接口查询结果（cmd 0x31/0x32/0x33） */
  blheliInfo: {
    protocolVersion: null as number | null,
    interfaceName: '',
    firmware: ''
  },
  /** 独立串口 4way 会话（server esc_serial 模块） */
  escSerial: {
    open: false,
    port: '',
    baud: 115200,
    pending: null as EscPendingInfo | null,
    error: '',
    busyId: null as number | null
  } as EscSerialState,
  /** 本机可选串口（escserial.list 返回） */
  escSerialPorts: [] as EscSerialPortInfo[],
  /** PX4 链路电调直通（SERIAL_CONTROL ESC0..7） */
  px4Esc: {
    open: false,
    channel: 0,
    settling: false,
    pending: null as EscPendingInfo | null,
    error: '',
    busyId: null as number | null
  } as Px4EscState
};

let transport: ((text: string) => boolean) | null = null;
const listeners = new Set<(frame: PassthroughFrame) => void>();

export function setPassthroughTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

export function setPassthroughAvailable(v: boolean): void {
  passthroughState.available = v;
}

export function resetPassthroughState(): void {
  passthroughState.serial = {
    open: false,
    device: 0,
    baud: 0,
    timeoutMs: 0,
    exclusive: true,
    txBytes: 0,
    rxBytes: 0,
    rxFrames: 0
  };
  passthroughState.rx = [];
  passthroughState.txLog = [];
  passthroughState.serialError = '';
  passthroughState.serialNotice = '';
  passthroughState.blheli = { open: false, pending: null };
  passthroughState.blheliError = '';
  passthroughState.blheliBusyId = null;
  passthroughState.lastReply = null;
  passthroughState.blheliInfo = { protocolVersion: null, interfaceName: '', firmware: '' };
  passthroughState.escSerial = {
    open: false,
    port: '',
    baud: 115200,
    pending: null,
    error: '',
    busyId: null
  };
  passthroughState.escSerialPorts = [];
  passthroughState.px4Esc = { open: false, channel: 0, settling: false, pending: null, error: '', busyId: null };
}

export function onPassthroughFrame(fn: (frame: PassthroughFrame) => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export function bytesToHex(bytes: Uint8Array): string {
  let s = '';
  for (const b of bytes) s += b.toString(16).padStart(2, '0');
  return s;
}

export function hexToBytes(hex: string): Uint8Array | null {
  const cleaned = hex.replace(/\s+/g, '');
  if (cleaned.length % 2 !== 0) return null;
  if (!/^[0-9a-fA-F]*$/.test(cleaned)) return null;
  const out = new Uint8Array(cleaned.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(cleaned.slice(i * 2, i * 2 + 2), 16);
  return out;
}

export function textToBytes(text: string, ending: string): Uint8Array {
  return new TextEncoder().encode(text + ending);
}

export function decodeRxText(bytes: number[]): string {
  const s = new TextDecoder('utf-8', { fatal: false }).decode(new Uint8Array(bytes));
  // 串口设备可能输出任意二进制：把除换行/制表外的控制字符替换成占位符，避免终端乱码
  let out = '';
  for (const ch of s) {
    const c = ch.codePointAt(0) ?? 0;
    if (c === 0x09 || c === 0x0a || (c >= 0x20 && c !== 0x7f)) out += ch;
    else out += '·';
  }
  return out;
}

export function formatRxHex(bytes: number[]): string {
  const lines: string[] = [];
  for (let off = 0; off < bytes.length; off += 16) {
    const chunk = bytes.slice(off, off + 16);
    const hex = chunk.map((b) => b.toString(16).padStart(2, '0')).join(' ');
    const ascii = chunk.map((b) => (b >= 0x20 && b < 0x7f ? String.fromCharCode(b) : '.')).join('');
    lines.push(off.toString(16).padStart(6, '0') + '  ' + hex.padEnd(47, ' ') + '  |' + ascii + '|');
  }
  return lines.join('\n');
}

function parseInterfaceName(payloadHex: string): string {
  const bytes = hexToBytes(payloadHex) ?? new Uint8Array();
  // ArduPilot 返回长度前缀字符串：{len, 'A','R','D','U'}
  const chars = bytes.length > 0 && bytes[0] === bytes.length - 1 ? bytes.slice(1) : bytes;
  return Array.from(chars)
    .map((b) => (b >= 0x20 && b < 0x7f ? String.fromCharCode(b) : `\\x${b.toString(16).padStart(2, '0')}`))
    .join('');
}

/** passthrough.error/denied 的已知 code → 词典；未知 code/旧后端回退原始 message。 */
function passthroughErrorText(raw: unknown): string {
  const frame = (raw ?? {}) as { code?: unknown; message?: unknown };
  const code = typeof frame.code === 'string' ? frame.code : '';
  const known: Record<string, MessageKey> = {
    not_supported: 'errors.passthrough.not_supported',
    busy: 'errors.passthrough.busy',
    not_accepted: 'errors.passthrough.rejected',
    rejected: 'errors.passthrough.rejected'
  };
  if (code !== '' && known[code] !== undefined) return tr(known[code]!);
  return String(frame.message ?? frame.code ?? tr('full.full-studio.passthroughFeed.passthroughCommandFailed'));
}
export function ingestPassthroughFrame(frame: PassthroughFrame): boolean {
  switch (frame.type) {
    case 'passthrough.state': {
      const wasOpen = passthroughState.serial.open;
      const open = Boolean(frame.open);
      passthroughState.serial = {
        open,
        device: Number(frame.device ?? 0),
        baud: Number(frame.baud ?? 0),
        timeoutMs: Number(frame.timeoutMs ?? 0),
        exclusive: Boolean(frame.exclusive),
        txBytes: Number(frame.txBytes ?? 0),
        rxBytes: Number(frame.rxBytes ?? 0),
        rxFrames: Number(frame.rxFrames ?? 0)
      };
      if (open && !wasOpen) {
        passthroughState.rx = [];
        passthroughState.txLog = [];
        passthroughState.serialError = '';
        passthroughState.serialNotice = '';
      }
      if (!open) passthroughState.serialNotice = '';
      break;
    }
    case 'passthrough.rx': {
      const bytes = hexToBytes(String(frame.hex ?? '')) ?? new Uint8Array();
      for (const b of bytes) passthroughState.rx.push(b);
      if (passthroughState.rx.length > MAX_RX) {
        passthroughState.rx.splice(0, passthroughState.rx.length - MAX_RX);
      }
      passthroughState.serial.txBytes = Number(frame.txBytes ?? passthroughState.serial.txBytes);
      passthroughState.serial.rxBytes = Number(frame.rxBytes ?? passthroughState.serial.rxBytes);
      passthroughState.serial.rxFrames = Number(frame.rxFrames ?? passthroughState.serial.rxFrames);
      break;
    }
    case 'passthrough.accepted': {
      passthroughState.serialNotice = tr('full.full-studio.passthroughFeed.queuedBytesFrames', {
        p0: Number(frame.bytes ?? 0),
        p1: Number(frame.chunks ?? 0)
      });
      passthroughState.serialError = '';
      break;
    }
    case 'passthrough.denied': {
      const denied = passthroughErrorText(frame);
      passthroughState.serialError = denied;
      break;
    }
    case 'passthrough.error': {
      const failed = passthroughErrorText(frame);
      passthroughState.serialError = failed;
      passthroughState.blheliError = failed;
      break;
    }
    case 'blheli.state': {
      const wasOpen = passthroughState.blheli.open;
      const open = Boolean(frame.open);
      passthroughState.blheli = {
        open,
        pending: (frame.pending as { id: number; cmd: number; address: number } | null) ?? null
      };
      if (open && !wasOpen) {
        passthroughState.lastReply = null;
        passthroughState.blheliError = '';
        passthroughState.blheliBusyId = null;
        passthroughState.blheliInfo = { protocolVersion: null, interfaceName: '', firmware: '' };
      }
      if (!open) {
        passthroughState.blheliBusyId = null;
        if (frame.reason === 'idle_timeout') {
          passthroughState.blheliError = tr('full.full-studio.passthroughFeed.idleTimeoutInterfaceexitWasSent');
        }
      }
      break;
    }
    case 'blheli.serial.state': {
      const wasOpen = passthroughState.escSerial.open;
      const open = Boolean(frame.open);
      passthroughState.escSerial.open = open;
      passthroughState.escSerial.port = String(frame.port ?? passthroughState.escSerial.port);
      const baud = Number(frame.baud ?? 0);
      if (baud > 0) passthroughState.escSerial.baud = baud;
      passthroughState.escSerial.pending = (frame.pending as EscPendingInfo | null | undefined) ?? null;
      // 服务端快照的 error 是权威值：超时/开关失败会写进快照，下一条请求开始、收到回复或关闭时
      // 服务端清空，这里全量同步（包括空字符串），避免超时提示滞留到下一次成功回复。
      if (typeof frame.error === 'string') {
        passthroughState.escSerial.error = frame.error;
      }
      if (open && !wasOpen) {
        passthroughState.escSerial.error = '';
        passthroughState.escSerial.busyId = null;
      }
      if (!open) passthroughState.escSerial.busyId = null;
      break;
    }
    case 'blheli.px4.state': {
      const wasOpen = passthroughState.px4Esc.open;
      const open = Boolean(frame.open);
      passthroughState.px4Esc.open = open;
      passthroughState.px4Esc.channel = Number(frame.channel ?? passthroughState.px4Esc.channel);
      passthroughState.px4Esc.settling = open && Boolean(frame.settling);
      passthroughState.px4Esc.pending = (frame.pending as EscPendingInfo | null | undefined) ?? null;
      if (open && !wasOpen) {
        passthroughState.px4Esc.error = '';
        passthroughState.px4Esc.busyId = null;
      }
      if (!open) {
        passthroughState.px4Esc.settling = false;
        passthroughState.px4Esc.busyId = null;
      }
      break;
    }
    case 'escserial.ports': {
      const list = Array.isArray(frame.ports) ? frame.ports : [];
      passthroughState.escSerialPorts = list.map((p) => {
        const o = (p ?? {}) as Record<string, unknown>;
        return {
          name: String(o.name ?? ''),
          desc: String(o.desc ?? ''),
          kind: String(o.kind ?? '')
        };
      });
      break;
    }
    case 'blheli.reply': {
      const source = String(frame.source ?? 'link');
      const reply: BlheliReplyFrame = {
        type: 'blheli.reply',
        id: Number(frame.id ?? 0),
        cmd: Number(frame.cmd ?? 0),
        address: Number(frame.address ?? 0),
        payloadHex: String(frame.payloadHex ?? ''),
        ack: Number(frame.ack ?? 0),
        ackText: String(frame.ackText ?? ''),
        ok: Boolean(frame.ok),
        source
      };
      passthroughState.lastReply = reply;
      if (source === 'serial') {
        if (reply.id === passthroughState.escSerial.busyId) passthroughState.escSerial.busyId = null;
      } else if (source === 'px4') {
        if (reply.id === passthroughState.px4Esc.busyId) passthroughState.px4Esc.busyId = null;
      } else if (reply.id === passthroughState.blheliBusyId) {
        passthroughState.blheliBusyId = null;
      }
      const errText = tr('full.full-studio.passthroughFeed.escInterfaceReturnedAnError', {
        p0: reply.ackText || 'ACK 0x' + (reply.ack ?? 0).toString(16)
      });
      if (reply.ok) {
        if (source === 'serial') passthroughState.escSerial.error = '';
        else if (source === 'px4') passthroughState.px4Esc.error = '';
        else passthroughState.blheliError = '';
        const payload = hexToBytes(reply.payloadHex ?? '') ?? new Uint8Array();
        if (reply.cmd === 0x31 && payload.length >= 1) {
          passthroughState.blheliInfo.protocolVersion = payload[0];
        } else if (reply.cmd === 0x32) {
          passthroughState.blheliInfo.interfaceName = parseInterfaceName(reply.payloadHex ?? '');
        } else if (reply.cmd === 0x33 && payload.length >= 2) {
          passthroughState.blheliInfo.firmware = `${payload[0]}.${String(payload[1]).padStart(2, '0')}`;
        }
      } else if (source === 'serial') {
        passthroughState.escSerial.error = errText;
      } else if (source === 'px4') {
        passthroughState.px4Esc.error = errText;
      } else {
        passthroughState.blheliError = errText;
      }
      break;
    }
    case 'blheli.error': {
      const id = Number(frame.id ?? 0);
      const source = String(frame.source ?? 'link');
      const msg = String(frame.message ?? frame.code ?? tr('full.full-studio.passthroughFeed.blheliPassthroughError'));
      if (source === 'serial') {
        passthroughState.escSerial.error = msg;
        if (id !== 0 && id === passthroughState.escSerial.busyId) passthroughState.escSerial.busyId = null;
      } else if (source === 'px4') {
        passthroughState.px4Esc.error = msg;
        if (id !== 0 && id === passthroughState.px4Esc.busyId) passthroughState.px4Esc.busyId = null;
      } else {
        passthroughState.blheliError = msg;
        if (id !== 0 && id === passthroughState.blheliBusyId) passthroughState.blheliBusyId = null;
      }
      break;
    }
    default:
      return false;
  }
  const typed = frame as PassthroughFrame;
  for (const fn of listeners) fn(typed);
  return true;
}

function send(obj: Record<string, unknown>): boolean {
  if (transport === null) {
    passthroughState.serialError = tr('full.full-studio.passthroughFeed.notConnectedCannotSendPassthrough');
    return false;
  }
  return transport(JSON.stringify(obj));
}

export function requestPassthroughGet(): boolean {
  const a = send({ type: 'passthrough.get' });
  const b = send({ type: 'blheli.get' });
  return a && b;
}

export function requestSerialOpen(device: number, baud: number, timeoutMs: number, exclusive: boolean): boolean {
  passthroughState.serialError = '';
  return send({ type: 'passthrough.open', device, baud, timeoutMs, exclusive });
}

export function requestSerialClose(): boolean {
  return send({ type: 'passthrough.close' });
}

export function requestSerialClear(): boolean {
  passthroughState.rx = [];
  passthroughState.txLog = [];
  passthroughState.serialError = '';
  passthroughState.serialNotice = '';
  return send({ type: 'passthrough.clear' });
}

export function requestSerialSend(bytes: Uint8Array): boolean {
  if (bytes.length === 0) {
    passthroughState.serialError = tr('full.full-studio.passthroughFeed.noDataToSend');
    return false;
  }
  const ok = send({ type: 'passthrough.send', hex: bytesToHex(bytes) });
  if (ok) {
    passthroughState.txLog.push({ at: Date.now(), hex: bytesToHex(bytes) });
    if (passthroughState.txLog.length > MAX_TX_LOG) passthroughState.txLog.shift();
  }
  return ok;
}

export function requestBlheliOpen(): boolean {
  passthroughState.blheliError = '';
  return send({ type: 'blheli.open' });
}

export function requestBlheliClose(): boolean {
  return send({ type: 'blheli.close' });
}

export function requestBlheliRequest(
  id: number,
  cmd: number,
  address: number,
  payloadHex: string,
  timeoutMs: number
): boolean {
  passthroughState.blheliBusyId = id;
  return send({ type: 'blheli.request', id, cmd, address, payloadHex, timeoutMs });
}

// ---- 独立串口 4way（escserial.*）----

export function requestEscSerialList(): boolean {
  return send({ type: 'escserial.list' });
}

export function requestEscSerialGet(): boolean {
  return send({ type: 'escserial.get' });
}

export function requestEscSerialOpen(port: string, baud: number, dtrReset: boolean): boolean {
  passthroughState.escSerial.error = '';
  return send({ type: 'escserial.open', port, baud, dtrReset });
}

export function requestEscSerialClose(): boolean {
  return send({ type: 'escserial.close' });
}

export function requestEscSerialRequest(
  id: number,
  cmd: number,
  address: number,
  payloadHex: string,
  timeoutMs: number
): boolean {
  passthroughState.escSerial.busyId = id;
  return send({ type: 'escserial.request', id, cmd, address, payloadHex, timeoutMs });
}

// ---- PX4 链路电调直通（blheli.px4.*，SERIAL_CONTROL ESC0..7）----

export function requestPx4EscGet(): boolean {
  return send({ type: 'blheli.px4.get' });
}

export function requestPx4EscOpen(channel: number): boolean {
  passthroughState.px4Esc.error = '';
  return send({ type: 'blheli.px4.open', channel });
}

export function requestPx4EscClose(): boolean {
  return send({ type: 'blheli.px4.close' });
}

export function requestPx4EscRequest(
  id: number,
  cmd: number,
  address: number,
  payloadHex: string,
  timeoutMs: number
): boolean {
  passthroughState.px4Esc.busyId = id;
  return send({ type: 'blheli.px4.request', id, cmd, address, payloadHex, timeoutMs });
}
