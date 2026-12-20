import { ROI_COMMAND, ROI_MODE_LOCATION } from './roi.ts';

interface ParamRule {
  min: number;
  max?: number;
  int?: boolean;
  hint: string;
}

const positive: ParamRule = { min: 0, hint: '不能为负' };
const index: ParamRule = { ...positive, int: true };
const flag: ParamRule = { min: 0, max: 1, int: true, hint: '0 关闭，1 开启' };
const utc: ParamRule = { min: -1, max: 59, int: true, hint: '-1 忽略，否则填 0 到 59' };
const video: ParamRule = { min: 0, max: 2, int: true, hint: '0 关闭，1 压缩，2 原始' };
const speed: ParamRule = { min: -2, hint: '仅支持非负值、-1 保持或 -2 恢复默认' };

// MAVLink common.xml 的 P1..P4。无范围定义的槽位仍需通过有限数检查。
const rules: Record<number, (ParamRule | null)[]> = {
  16: [positive, positive],
  18: [positive, flag, null, flag],
  19: [positive, flag, null, flag],
  21: [null, { min: 0, max: 2, int: true, hint: '0 普通，1 可选精准，2 强制精准' }],
  22: [{ min: -90, max: 90, hint: '俯仰范围 -90 到 90 度' }, null, index],
  82: [positive],
  93: [
    { min: -1, int: true, hint: '-1 使用 UTC，否则为等待秒数' },
    { ...utc, max: 23, hint: '-1 忽略，否则填 0 到 23' },
    utc,
    utc
  ],
  112: [positive],
  177: [
    { min: 1, int: true, hint: '目标序号从 1 开始' },
    { min: -1, max: 10000, int: true, hint: '-1 无限重复，或填 0 到 10000' }
  ],
  178: [
    { min: 0, max: 3, int: true, hint: '0 空速，1 地速，2 爬升，3 下降' },
    speed,
    { ...speed, max: 100, hint: '0 到 100%，或 -1 保持、-2 恢复默认' }
  ],
  181: [{ min: 0, max: 15, int: true, hint: '继电器号 0 到 15' }, flag],
  183: [
    { min: 1, max: 16, int: true, hint: '舵机通道 1 到 16' },
    { min: 800, max: 2200, int: true, hint: 'PWM 范围 800 到 2200 µs' }
  ],
  200: [{ min: -1, int: true, hint: '-1 表示所有相机' }, video, positive, video],
  [ROI_COMMAND]: [{ ...index, max: 4, hint: 'ROI 模式 0 到 4' }, index, index],
  206: [
    positive,
    { min: -1, int: true, hint: '-1 或 0 忽略快门时间' },
    flag,
    { ...index, max: 255, hint: '相机 ID 范围 0 到 255' }
  ]
};

export function ruleOf(command: number, i: number): ParamRule | null {
  return rules[command]?.[i] ?? null;
}

export function checkParam(command: number, i: number, v: number): string {
  if (!Number.isFinite(Math.fround(v))) return '请输入有效数字';
  const rule = ruleOf(command, i);
  if (!rule) return '';
  if (rule.int && !Number.isInteger(v)) return rule.hint + '（必须填整数）';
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
