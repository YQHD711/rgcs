/**
 * 命令通道（proto/command.md）。
 *
 * 三条铁律：
 *   1. **白名单在服务端**，前端隐藏按钮不算安全措施（§4 规则 1）；
 *   2. **一次只允许一条命令在途**（§4 规则 4），busy 是正常返回不是异常；
 *   3. **IN_PROGRESS(5) 不结束等待**（§4 规则 3）：校准先回 5 再回 0，
 *      前端必须能显示"进行中"，否则用户会以为已经完成了。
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
import { encodeCommandSend, type ControlFrame } from '../lib/decode.ts';

/** MAV_RESULT → 人话 */
export const RESULT_NAMES: Record<number, string> = {
  get 0() {
    return tr('full.full-studio.commandFeed.accepted');
  },
  get 1() {
    return tr('full.full-studio.commandFeed.temporarilyRejected');
  },
  get 2() {
    return tr('full.full-studio.commandFeed.rejected');
  },
  get 3() {
    return tr('full.full-studio.commandFeed.unsupported');
  },
  get 4() {
    return tr('full.full-studio.commandFeed.executionFailed');
  },
  get 5() {
    return tr('full.full-studio.commandFeed.inProgress');
  },
  get 6() {
    return tr('full.full-studio.commandFeed.cancelled');
  }
};

export interface CommandRun {
  command: number;
  label: string;
  sentAt: number;
  /** 最后一次收到的 result；-1 表示还没收到 */
  result: number;
  done: boolean;
  error: string;
  elapsedMs: number;
}

export const commandState = {
  available: false,
  /** 在途命令（null = 空闲） */
  inFlight: null as CommandRun | null,
  /** 最近一次结束的命令 */
  last: null as CommandRun | null
};

let transport: ((text: string) => boolean) | null = null;

/**
 * 发送一条**自定义**控制帧（不是 `COMMAND_LONG`）。
 *
 * 为什么需要：`COMMAND_LONG` 是排队 + 等 ACK 的语义，而有些帧不是命令——
 * 比如 `guided.goto`（位置目标）和 `manual.control`（杆量流）。
 * 把它们塞进命令队列会让「命令在途」的判定被这些流污染。
 *
 * 返回 false 表示没有可用链路（调用方据此提示用户，不要假装成功）。
 */
export function sendRawFrame(frame: Record<string, unknown>): boolean {
  if (transport === null) return false;
  return transport(JSON.stringify(frame));
}

export function setCommandTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
}

export function setCommandAvailable(v: boolean): void {
  commandState.available = v;
  const run = commandState.inFlight;
  if (!v && run) {
    commandState.last = {
      ...run,
      done: true,
      get error() {
        return tr('full.full-studio.commandFeed.connectionLostCommandResultUnknown');
      },
      elapsedMs: Math.round(performance.now() - run.sentAt)
    };
    commandState.inFlight = null;
  }
}

export function isBusy(): boolean {
  return commandState.inFlight !== null;
}

export function sendCommand(command: number, params: Record<string, number>, label: string): boolean {
  if (transport === null) {
    commandState.last = {
      command,
      label,
      sentAt: performance.now(),
      result: -1,
      done: true,
      get error() {
        return tr('full.full-studio.commandFeed.noConnectionAvailable');
      },
      elapsedMs: 0
    };
    return false;
  }
  if (commandState.inFlight !== null) {
    commandState.last = {
      command,
      label,
      sentAt: performance.now(),
      result: -1,
      done: true,
      get error() {
        return tr('full.full-studio.commandFeed.thePreviousCommandHasNot');
      },
      elapsedMs: 0
    };
    return false;
  }
  const run: CommandRun = {
    command,
    label,
    sentAt: performance.now(),
    result: -1,
    done: false,
    error: '',
    elapsedMs: 0
  };
  commandState.inFlight = run;
  const ok = transport(encodeCommandSend(command, params));
  if (!ok) {
    run.done = true;
    run.error = tr('full.full-studio.commandFeed.failedToSendControlFrame');
    commandState.inFlight = null;
    commandState.last = run;
  }
  return ok;
}

export function ingestCommandFrame(frame: ControlFrame): boolean {
  switch (frame.type) {
    case 'command.ack': {
      const run = commandState.inFlight;
      if (run === null || frame.command !== run.command) return true;
      run.result = frame.result;
      run.elapsedMs = Math.round(performance.now() - run.sentAt);
      if (frame.result === 5) {
        // IN_PROGRESS：**不结束**，继续等最终结果（校准可能几十秒）
        return true;
      }
      run.done = true;
      if (frame.result !== 0)
        run.error =
          tr('full.full-studio.commandFeed.flightControllerReturned') +
          (RESULT_NAMES[frame.result] ?? 'result=' + frame.result);
      commandState.inFlight = null;
      commandState.last = run;
      return true;
    }
    case 'command.error': {
      const run = commandState.inFlight;
      // 已知 code 的文案由前端词典渲染（D-031）：后端 message 仍为英文回退/未知 code 兜底。
      const known: Record<string, MessageKey> = {
        not_supported: 'errors.command.not_supported',
        busy: 'errors.command.busy',
        armed: 'errors.command.armed'
      };
      const text = known[frame.code] !== undefined ? tr(known[frame.code]!) : frame.message;
      const msg = frame.code + (text ? tr('full.full-studio.commandFeed.msg') + text : '');
      if (run !== null) {
        run.done = true;
        run.error = msg;
        run.elapsedMs = Math.round(performance.now() - run.sentAt);
        commandState.inFlight = null;
        commandState.last = run;
      } else {
        commandState.last = {
          command: 0,
          label: '',
          sentAt: performance.now(),
          result: -1,
          done: true,
          error: msg,
          elapsedMs: 0
        };
      }
      return true;
    }
    default:
      return false;
  }
}
