import { F_ARMED, readAutopilot } from '../lib/vehicleMode';
import { getWriteBuffer, hasSeen } from '../state/telemetry';
import { commandState, sendCommand, type CommandRun } from './commandFeed';
import { isWriteBusy } from './paramsFeed';

export function calibrationBlock(): string {
  if (!commandState.available) return '等待飞控连接';
  if (![3, 12].includes(readAutopilot())) return '等待识别飞控固件';
  if (!hasSeen(F_ARMED)) return '等待锁定状态';
  if (getWriteBuffer()[F_ARMED] !== 0) return '飞控未锁定';
  if (isWriteBusy()) return '参数写入中';
  return '';
}

export function calibrationCommand() {
  let pending: CommandRun | null = null;
  return {
    send(command: number, params: Record<string, number>, label: string) {
      if (pending || !sendCommand(command, params, label)) return false;
      pending = commandState.inFlight;
      return true;
    },
    poll() {
      if (!pending || commandState.inFlight === pending) return null;
      const run = pending;
      pending = null;
      const ack = commandState.last;
      if (ack && ack.sentAt === run.sentAt && ack.label === run.label && ack.command === run.command) return ack;
      return { ...run, result: -1, error: '回执无法匹配，请核对飞控消息' };
    }
  };
}
