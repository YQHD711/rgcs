import { translate, type UiLocale } from '../lib/i18n/translate.ts';

/** 纯模块不在 Svelte 运行时里：优先显式 locale；省略时读 setLang 写入的 rgcs.lang（Node/测试下回退 zh-CN）。 */
function runtimeLocale(): UiLocale {
  try {
    const ls = (globalThis as { localStorage?: { getItem(k: string): string | null } }).localStorage;
    return ls?.getItem('rgcs.lang') === 'en' ? 'en' : 'zh-CN';
  } catch {
    return 'zh-CN';
  }
}
// 仅选择飞控实际提供的名称，范围、单位和读写都跟随该名称。
const legacy: Record<string, string> = {
  PSC_NE_POS_P: 'PSC_POSXY_P',
  PSC_NE_VEL_P: 'PSC_VELXY_P',
  PSC_NE_VEL_I: 'PSC_VELXY_I',
  PSC_NE_VEL_IMAX: 'PSC_VELXY_IMAX',
  PSC_NE_VEL_D: 'PSC_VELXY_D',
  PSC_NE_VEL_FLTD: 'PSC_VELXY_D_FILT',
  PSC_D_POS_P: 'PSC_POSZ_P',
  PSC_D_VEL_P: 'PSC_VELZ_P',
  PSC_D_VEL_I: 'PSC_VELZ_I',
  PSC_D_ACC_P: 'PSC_ACCZ_P',
  LOIT_ACC_MAX_M: 'LOIT_ACC_MAX',
  LOIT_BRK_ACC_M: 'LOIT_BRK_ACCEL',
  LOIT_BRK_JRK_M: 'LOIT_BRK_JERK'
};

export function pidName(name: string, get: (key: string) => number | null): string {
  const old = legacy[name];
  return old && get(name) === null && get(old) !== null ? old : name;
}

export function pidPeer(name: string): string | null {
  if (/^ATC_(RAT|ANG)_(RLL|PIT)_/.test(name)) {
    return name.includes('_RLL_') ? name.replace('_RLL_', '_PIT_') : name.replace('_PIT_', '_RLL_');
  }
  if (/^MC_(ROLL|PITCH)(RATE)?_(P|I|D|FF|K)$/.test(name)) {
    return name.includes('ROLL') ? name.replace('ROLL', 'PITCH') : name.replace('PITCH', 'ROLL');
  }
  return null;
}

export function pidValid(value: number | null, min: number, max: number): value is number {
  return value !== null && Number.isFinite(value) && value >= min && value <= max;
}

export function pidMatches(requested: number, actual: number | null): boolean {
  return actual !== null && Number.isFinite(actual) && Math.fround(requested) === Math.fround(actual);
}

export type PidItem = { name: string; before: number; value: number };

export function checkPidBatch(
  items: PidItem[],
  px4: boolean,
  get: (name: string) => number | null,
  range: (name: string) => { min: number; max: number },
  drafts: Record<string, unknown>,
  locale: UiLocale = runtimeLocale()
): string {
  for (const { name, before, value } of items) {
    if (px4 !== /^(MC_|MPC_)/.test(name)) return translate(locale, 'full.full-studio.pid.firmwareDoesNotMatchThe');
    if (name in drafts) return name + translate(locale, 'full.full-studio.pid.alreadyHasADraftResolve');
    if (!pidMatches(before, get(name))) return name + translate(locale, 'full.full-studio.pid.wasNotReadOrIts');
    const { min, max } = range(name);
    if (!Number.isFinite(value) || (!pidMatches(before, value) && !pidValid(value, min, max)))
      return name + translate(locale, 'full.full-studio.pid.valueIsInvalidOrOut');
  }
  return '';
}

export function outerParams(layer: string, axis: string, px: boolean): string[] {
  if (layer === 'angle') {
    const code = px ? axis.toUpperCase() : ({ roll: 'RLL', pitch: 'PIT', yaw: 'YAW' } as Record<string, string>)[axis];
    return [(px ? 'MC_' : 'ATC_ANG_') + code + '_P'];
  }
  const vertical = axis === 'down';
  const base = px ? (vertical ? 'MPC_Z' : 'MPC_XY') : vertical ? 'PSC_D' : 'PSC_NE';
  if (layer === 'position') return [base + (px ? '_P' : '_POS_P')];
  return (vertical && !px ? ['P', 'I'] : ['P', 'I', 'D']).map((k) => base + '_VEL_' + k + (px ? '_ACC' : ''));
}
