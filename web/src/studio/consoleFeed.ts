/**
 * MAVLink Console 通道（proto/console.md）。
 *
 * 服务端不做命令白名单：用户输入什么就原样透传给飞控 nsh/shell。这里只负责
 * 展示回显、错误与发送状态；唯一会被拒绝的是空命令或待发送队列已满。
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
export interface ConsoleState {
  text: string;
  /** 最近一次被服务端拒绝的命令与原因（空命令 / 队列已满） */
  denied: { cmd: string; reason: string } | null;
  error: string;
  available: boolean;
}

export const consoleState: ConsoleState = {
  text: '',
  denied: null,
  error: '',
  available: false
};

const MAX_TEXT = 64 * 1024;

let transport: ((text: string) => boolean) | null = null;

export function setConsoleTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

export function setConsoleAvailable(v: boolean): void {
  consoleState.available = v;
}

function appendLocal(line: string): void {
  consoleState.text += line;
  if (consoleState.text.length > MAX_TEXT) {
    consoleState.text = consoleState.text.slice(consoleState.text.length - MAX_TEXT);
  }
}

export function ingestConsoleFrame(frame: { type: string } & Record<string, unknown>): boolean {
  switch (frame.type) {
    case 'console.output':
      appendLocal(String(frame.text ?? ''));
      return true;
    case 'console.denied':
      consoleState.denied = { cmd: String(frame.cmd ?? ''), reason: String(frame.reason ?? '') };
      return true;
    case 'console.sent':
      consoleState.denied = null;
      return true;
    case 'console.cleared':
      consoleState.text = '';
      return true;
    case 'console.error':
      consoleState.error = String(frame.message ?? frame.code ?? tr('full.full-studio.consoleFeed.consoleError'));
      return true;
    default:
      return false;
  }
}

function send(obj: Record<string, unknown>): boolean {
  if (transport === null) {
    consoleState.error = tr('full.full-studio.consoleFeed.notConnectedCannotSendConsole');
    return false;
  }
  consoleState.error = '';
  if (!transport(JSON.stringify(obj))) {
    consoleState.error = tr('full.full-studio.consoleFeed.connectionUnavailableCommandNotSent');
    return false;
  }
  return true;
}

export function requestConsoleExec(cmd: string): boolean {
  const c = cmd.trim();
  if (c === '') return false;
  if (!send({ type: 'console.exec', cmd: c })) return false;
  // 发送成功后再本地回显，避免发送失败时误显示成已执行
  appendLocal('\n> ' + c + '\n');
  return true;
}

export function requestConsoleClear(): boolean {
  if (!send({ type: 'console.clear' })) return false;
  consoleState.text = '';
  return true;
}
