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
