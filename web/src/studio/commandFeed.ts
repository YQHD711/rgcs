/**
 * 命令通道（proto/command.md）。
 *
 * 三条铁律：
 *   1. **白名单在服务端**，前端隐藏按钮不算安全措施（§4 规则 1）；
 *   2. **一次只允许一条命令在途**（§4 规则 4），busy 是正常返回不是异常；
 *   3. **IN_PROGRESS(5) 不结束等待**（§4 规则 3）：校准先回 5 再回 0，
 *      前端必须能显示"进行中"，否则用户会以为已经完成了。
 */

import { encodeCommandSend, type ControlFrame } from '../lib/decode.ts';

/** MAV_RESULT → 人话 */
export const RESULT_NAMES: Record<number, string> = {
  0: '已接受',
  1: '暂时拒绝',
  2: '被拒绝',
  3: '不支持',
  4: '执行失败',
  5: '进行中',
  6: '已取消'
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
      error: '连接断开，命令结果未知',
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
      error: '没有可用的连接',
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
      error: '上一条命令还没回执（一次只允许一条在途）',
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
    run.error = '控制帧发送失败';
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
      if (frame.result !== 0) run.error = '飞控返回：' + (RESULT_NAMES[frame.result] ?? 'result=' + frame.result);
      commandState.inFlight = null;
      commandState.last = run;
      return true;
    }
    case 'command.error': {
      const run = commandState.inFlight;
      const msg = frame.code + (frame.message ? '：' + frame.message : '');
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
