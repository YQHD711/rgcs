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
import { ROI_COMMAND, ROI_MODE_LOCATION } from './roi.ts';

interface ParamRule {
  min: number;
  max?: number;
  int?: boolean;
  hint: string;
}

const positive: ParamRule = { min: 0, hint: tr('full.full-studio.missionParams.cannotBeNegative') };
const index: ParamRule = { ...positive, int: true };
const flag: ParamRule = { min: 0, max: 1, int: true, hint: tr('full.full-studio.missionParams.m0Off1On') };
const utc: ParamRule = { min: -1, max: 59, int: true, hint: tr('full.full-studio.missionParams.m1IgnoreOtherwise0To') };
const video: ParamRule = { min: 0, max: 2, int: true, hint: tr('full.full-studio.missionParams.m0Off1Compressed2') };
const speed: ParamRule = { min: -2, hint: tr('full.full-studio.missionParams.onlyNonNegativeValues1') };

// MAVLink common.xml 的 P1..P4。无范围定义的槽位仍需通过有限数检查。
const rules: Record<number, (ParamRule | null)[]> = {
  16: [positive, positive],
  18: [positive, flag, null, flag],
  19: [positive, flag, null, flag],
  21: [null, { min: 0, max: 2, int: true, hint: tr('full.full-studio.missionParams.m0Normal1OptionalPrecision') }],
  22: [{ min: -90, max: 90, hint: tr('full.full-studio.missionParams.pitchRange90To90') }, null, index],
  82: [positive],
  93: [
    { min: -1, int: true, hint: tr('full.full-studio.missionParams.m1UsesUtcOtherwiseSeconds') },
    { ...utc, max: 23, hint: tr('full.full-studio.missionParams.m1IgnoreOtherwise0To2') },
    utc,
    utc
  ],
  112: [positive],
  177: [
    { min: 1, int: true, hint: tr('full.full-studio.missionParams.targetSequenceNumbersStartAt') },
    { min: -1, max: 10000, int: true, hint: tr('full.full-studio.missionParams.m1RepeatForeverOr0') }
  ],
  178: [
    { min: 0, max: 3, int: true, hint: tr('full.full-studio.missionParams.m0Airspeed1GroundSpeed') },
    speed,
    { ...speed, max: 100, hint: tr('full.full-studio.missionParams.m0To100Or1') }
  ],
  181: [{ min: 0, max: 15, int: true, hint: tr('full.full-studio.missionParams.relayNumber0To15') }, flag],
  183: [
    { min: 1, max: 16, int: true, hint: tr('full.full-studio.missionParams.servoChannel1To16') },
    { min: 800, max: 2200, int: true, hint: tr('full.full-studio.missionParams.pwmRange800To2200') }
  ],
  200: [{ min: -1, int: true, hint: tr('full.full-studio.missionParams.m1MeansAllCameras') }, video, positive, video],
  [ROI_COMMAND]: [{ ...index, max: 4, hint: tr('full.full-studio.missionParams.roiMode0To4') }, index, index],
  206: [
    positive,
    { min: -1, int: true, hint: tr('full.full-studio.missionParams.m1Or0IgnoresShutter') },
    flag,
    { ...index, max: 255, hint: tr('full.full-studio.missionParams.cameraIdRange0To') }
  ]
};

export function ruleOf(command: number, i: number): ParamRule | null {
  return rules[command]?.[i] ?? null;
}

export function checkParam(command: number, i: number, v: number): string {
  if (!Number.isFinite(Math.fround(v))) return tr('full.full-studio.missionParams.enterAValidNumber');
  const rule = ruleOf(command, i);
  if (!rule) return '';
  if (rule.int && !Number.isInteger(v)) return rule.hint + tr('full.full-studio.missionParams.mustBeAnInteger');
  if (v < rule.min || (rule.max !== undefined && v > rule.max)) return rule.hint;
  if (command === 178 && (i === 1 || i === 2) && v < 0 && !Number.isInteger(v)) return rule.hint;
  return '';
}

// 只在主动切换动作时应用。已有任务的参数不做迁移。
export function defaultParams(command: number): number[] {
  switch (command) {
    case 177:
      return [1, 0, 0, 0];
    case 178:
      return [1, 5, -1, 0];
    case 181:
      return [0, 1, 0, 0];
    case 183:
      return [1, 1500, 0, 0];
    case 18:
    case 93:
    case 112:
      return [1, 0, 0, 0];
    case ROI_COMMAND:
      return [ROI_MODE_LOCATION, 0, 0, 0];
    default:
      return [0, 0, 0, 0];
  }
}
