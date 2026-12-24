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
import { F_ARMED, readAutopilot } from '../lib/vehicleMode';
import { getWriteBuffer, hasSeen } from '../state/telemetry';
import { commandState, sendCommand, type CommandRun } from './commandFeed';
import { isWriteBusy } from './paramsFeed';

export function calibrationBlock(locale: UiLocale = runtimeLocale()): string {
  if (!commandState.available)
    return translate(locale, 'full.full-studio.calibrationGuard.waitingForFlightControllerConnection');
  if (![3, 12].includes(readAutopilot()))
    return translate(locale, 'full.full-studio.calibrationGuard.waitingToIdentifyFlightController');
  if (!hasSeen(F_ARMED)) return translate(locale, 'full.full-studio.calibrationGuard.waitingForArmingState');
  if (getWriteBuffer()[F_ARMED] !== 0)
    return translate(locale, 'full.full-studio.calibrationGuard.flightControllerIsNotDisarmed');
  if (isWriteBusy()) return translate(locale, 'full.full-studio.calibrationGuard.parametersAreBeingWritten');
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
      return { ...run, result: -1, error: tr('full.full-studio.calibrationGuard.replyCouldNotBeMatched') };
    }
  };
}
