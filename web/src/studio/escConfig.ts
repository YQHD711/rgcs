/**
 * 内置电调调参（BLHeli 4way）：AM32 与 BLHeli_S 的配置解析、校验与写入流程。
 *
 * 与传输无关：通过 `EscRequestFn` 接收 4way 请求/回复，可用于 ArduPilot AP_BLHeli 链路直通
 * （`crates/gcsd/src/blheli_link.rs`）、PX4 SERIAL_CONTROL ESC 通道桥接（`crates/gcsd/src/px4_esc.rs`）
 * 与本机独立串口（`crates/server/src/esc_serial.rs`）。本模块只做纯逻辑：
 *   - DeviceReset(0x35) → DeviceInitFlash(0x37) 的 4 字节回复解析出 MCU 签名 / 输入引脚 / 接口模式；
 *   - 按 MCU 找到参数区地址（SiLabs EFM8 / STM32 各不相同），用 DeviceRead(0x3A) 读出整块配置；
 *   - 按固件家族（AM32 / BLHeli_S）与布局版本解析成可编辑字段，并保留未识别字节；
 *   - 写入时只改动的字段，其他字节原样回写，再回读逐字节校验。
 *
 * 布局来源：esc-configurator（AM32 / BLHeli_S 布局）与 AM32 固件 `eeprom.h` / `main.c`。
 * 不支持：BLHeli_32（ARM 但非 AM32 布局）、Bluejay / JESC / BLHeli_M（BLHeli_S 变体布局）、
 * 旧版 Atmel BLHeli（接口模式 2/3）、固件刷写。检测到这些会明确拒绝写入，避免写坏配置。
 */

import { translate, type MessageKey, type UiLocale } from '../lib/i18n/translate.ts';

function tr(locale: UiLocale, key: MessageKey, params?: Record<string, string | number>): string {
  return translate(locale, key, params);
}

export type EscFamily = 'am32' | 'blheli_s';
export type EscFieldType = 'bool' | 'enum' | 'number';

export interface EscOption {
  value: number;
  label: string;
}

export interface EscFieldDef {
  key: string;
  label: string;
  group: string;
  type: EscFieldType;
  offset: number;
  size: 1 | 2;
  options?: readonly EscOption[];
  /** 数值字段的显示单位范围（不是原始字节值） */
  min?: number;
  max?: number;
  step?: number;
  /** 显示值 = 原始字节值 × scale + add */
  scale?: number;
  add?: number;
  unit?: string;
  hint?: string;
  /** 仅当另一字段取这些原始值时显示（隐藏字段仍原样保留） */
  visibleWhen?: { key: string; values: number[] };
}

export interface EscInitInfo {
  signature: number;
  input: number;
  interfaceMode: number;
}

export interface EscHardware {
  family: EscFamily;
  mcuName: string;
  address: number;
  layoutSize: number;
  /** BLHeli_S（SiLabs）写前需要按 512 字节页擦除的页号 */
  pageErase: number | null;
}

export interface EscConfigSnapshot {
  family: EscFamily;
  channel: number;
  init: EscInitInfo;
  hardware: EscHardware;
  /** 配置文件所在的完整原始区（读取时的字节，写入时作为底稿保留未改字节） */
  raw: Uint8Array;
  firmware: string;
  name: string;
  layoutRevision: number;
  layoutString: string;
  fields: EscFieldDef[];
  /** 原始字节值（bool/enum 直接是原始值；数值字段是原始字节值，显示时用 fieldDisplayValue） */
  values: Record<string, number>;
  writable: boolean;
  warning: string;
  displayName: string;
}

export interface EscReply {
  ok: boolean;
  payload: Uint8Array;
  ack: number;
  ackText: string;
  error: string;
}

export type EscRequestFn = (cmd: number, address: number, payload: Uint8Array, timeoutMs: number) => Promise<EscReply>;

const CMD_DEVICE_RESET = 0x35;
const CMD_DEVICE_INIT_FLASH = 0x37;
const CMD_DEVICE_PAGE_ERASE = 0x39;
const CMD_DEVICE_READ = 0x3a;
const CMD_DEVICE_WRITE = 0x3b;

const MODE_SILABS_BOOTLOADER = 1;
const MODE_ARM_BOOTLOADER = 4;

export const BLHELI_S_LAYOUT_SIZE = 0x70;
export const AM32_LAYOUT_SIZE = 0xb0;

/** AM32 引导模式已知输入引脚：PA2 / PB4 / PA6（esc-configurator 的 BOOT_LOADER_PINS） */
const AM32_BOOT_PINS: readonly number[] = [0x02, 0x14, 0x06];

const SILABS_MCUS: readonly { signature: number; name: string; address: number }[] = [
  { signature: 0xe8b1, name: 'EFM8BB10x', address: 0x1a00 },
  { signature: 0xe8b2, name: 'EFM8BB21x', address: 0x1a00 },
  { signature: 0xe8b5, name: 'EFM8BB51x', address: 0x3000 }
];

const ARM_MCUS: readonly { signature: number; name: string; address: number }[] = [
  { signature: 0x1f06, name: 'STM32F051', address: 0x7c00 },
  { signature: 0x3506, name: 'ARM64K', address: 0xf800 }
];

/** 解析 DeviceInitFlash(0x37) 的 4 字节回复：签名小端、输入引脚、接口模式 */
export function parseInitFlash(payload: Uint8Array): EscInitInfo | null {
  if (payload.length < 4) return null;
  return {
    signature: (payload[0] ?? 0) | ((payload[1] ?? 0) << 8),
    input: payload[2] ?? 0,
    interfaceMode: payload[3] ?? 0
  };
}

function formatHex(value: number, width: number): string {
  return value.toString(16).toUpperCase().padStart(width, '0');
}

/** 从签名 / 接口模式推断硬件家族与配置区地址；不支持的类型返回可读错误 */
export function resolveEscHardware(
  init: EscInitInfo,
  locale: UiLocale = 'zh-CN'
): { hardware: EscHardware | null; error: string } {
  if (init.interfaceMode === MODE_SILABS_BOOTLOADER) {
    const mcu = SILABS_MCUS.find((m) => m.signature === init.signature);
    if (!mcu) {
      return {
        hardware: null,
        error: tr(locale, 'full.full-studio.esc.sigSilabs', { hex: formatHex(init.signature, 4) })
      };
    }
    return {
      hardware: {
        family: 'blheli_s',
        mcuName: mcu.name,
        address: mcu.address,
        layoutSize: BLHELI_S_LAYOUT_SIZE,
        pageErase: mcu.address / 512
      },
      error: ''
    };
  }
  if (init.interfaceMode === MODE_ARM_BOOTLOADER) {
    const mcu = ARM_MCUS.find((m) => m.signature === init.signature);
    if (!mcu) {
      return {
        hardware: null,
        error: tr(locale, 'full.full-studio.esc.sigArm', { hex: formatHex(init.signature, 4) })
      };
    }
    return {
      hardware: {
        family: 'am32',
        mcuName: mcu.name,
        address: mcu.address,
        layoutSize: AM32_LAYOUT_SIZE,
        pageErase: null
      },
      error: ''
    };
  }
  return {
    hardware: null,
    error: tr(locale, 'full.full-studio.esc.ifaceMode', { mode: init.interfaceMode })
  };
}

function readAscii(bytes: Uint8Array, offset: number, size: number): string {
  let s = '';
  for (let i = 0; i < size; i += 1) {
    const b = bytes[offset + i] ?? 0;
    if (b === 0) break;
    if (b >= 0x20 && b <= 0x7e) s += String.fromCharCode(b);
    else s += ' ';
  }
  return s.trim();
}

function isAllByte(bytes: Uint8Array, value: number): boolean {
  for (const b of bytes) if (b !== value) return false;
  return true;
}

function readRaw(raw: Uint8Array, field: EscFieldDef): number {
  if (field.size === 1) return raw[field.offset] ?? 0;
  return ((raw[field.offset] ?? 0) << 8) | (raw[field.offset + 1] ?? 0);
}

function writeRaw(target: Uint8Array, field: EscFieldDef, value: number): void {
  if (field.size === 1) {
    target[field.offset] = value & 0xff;
  } else {
    target[field.offset] = (value >> 8) & 0xff;
    target[field.offset + 1] = value & 0xff;
  }
}

/** 字段显示值：数值字段按 scale/add 换算，bool/enum 原样返回 */
export function fieldDisplayValue(field: EscFieldDef, raw: number): number {
  if (field.type !== 'number') return raw;
  const scale = field.scale ?? 1;
  const add = field.add ?? 0;
  const display = raw * scale + add;
  // 避免 0.01 步长出现 3.3000000000000003 这类浮点噪声
  return Math.round(display * 1e6) / 1e6;
}

export function fieldRawValue(field: EscFieldDef, display: number): number {
  if (field.type !== 'number') return Math.round(display);
  const scale = field.scale ?? 1;
  const add = field.add ?? 0;
  if (scale === 0) return 0;
  return Math.round((display - add) / scale);
}

/** 原始字节值是否满足字段定义（未修改的历史值不强制校验） */
export function fieldRawValid(field: EscFieldDef, raw: number): boolean {
  if (!Number.isInteger(raw)) return false;
  const maxRaw = field.size === 1 ? 0xff : 0xffff;
  if (raw < 0 || raw > maxRaw) return false;
  if (field.type === 'bool') return raw === 0 || raw === 1;
  if (field.type === 'enum') return (field.options ?? []).some((o) => o.value === raw);
  const scale = field.scale ?? 1;
  const add = field.add ?? 0;
  const lo = Math.max(0, Math.ceil(((field.min ?? 0) - add) / scale - 1e-9));
  const hi = Math.min(maxRaw, Math.floor(((field.max ?? maxRaw) - add) / scale + 1e-9));
  return raw >= lo && raw <= hi;
}

export function fieldErrorText(field: EscFieldDef, raw: number, locale: UiLocale = 'zh-CN'): string {
  if (fieldRawValid(field, raw)) return '';
  if (field.type === 'bool') return tr(locale, 'full.full-studio.esc.boolOnly', { label: field.label });
  if (field.type === 'enum') return tr(locale, 'full.full-studio.esc.enumRange', { label: field.label });
  const min = field.min ?? 0;
  const max = field.max ?? 0;
  return tr(locale, 'full.full-studio.esc.outOfRange', {
    label: field.label,
    min,
    max,
    unit: field.unit ? ' ' + field.unit : ''
  });
}

function boolField(key: string, label: string, group: string, offset: number, hint = ''): EscFieldDef {
  return { key, label, group, type: 'bool', offset, size: 1, hint };
}

function enumField(
  key: string,
  label: string,
  group: string,
  offset: number,
  options: readonly EscOption[],
  hint = ''
): EscFieldDef {
  return { key, label, group, type: 'enum', offset, size: 1, options, hint };
}

function numberField(
  key: string,
  label: string,
  group: string,
  offset: number,
  opts: {
    min: number;
    max: number;
    step: number;
    scale?: number;
    add?: number;
    unit?: string;
    hint?: string;
  }
): EscFieldDef {
  return {
    key,
    label,
    group,
    type: 'number',
    offset,
    size: 1,
    min: opts.min,
    max: opts.max,
    step: opts.step,
    scale: opts.scale ?? 1,
    add: opts.add ?? 0,
    unit: opts.unit ?? '',
    hint: opts.hint ?? ''
  };
}

function withVisible(field: EscFieldDef, key: string, values: number[]): EscFieldDef {
  return { ...field, visibleWhen: { key, values } };
}

// ---------------------------------------------------------------------------
// AM32
// ---------------------------------------------------------------------------

function am32TimingField(rawValue: number, locale: UiLocale = 'zh-CN'): EscFieldDef {
  // AM32 1.90+ 把提前角编码成 10..42（每级 0.9375°，0..30°）；旧版 / 老配置工具写 0..3（每级 7.5°）。
  // 按读取到的实际编码生成选项，避免把新编码写回旧格式。
  let options: EscOption[];
  if (rawValue >= 10 && rawValue <= 42) {
    options = Array.from({ length: 33 }, (_, i) => {
      const deg = (i * 0.9375).toFixed(4).replace(/\.?0+$/, '');
      return { value: i + 10, label: `${deg}°` };
    });
  } else if (rawValue <= 3) {
    options = [0, 7.5, 15, 22.5].map((deg, i) => ({ value: i, label: `${deg}°` }));
  } else {
    options = [0, 7.5, 15, 22.5].map((deg, i) => ({
      value: i,
      label: tr(locale, 'full.full-studio.esc.timingLegacy', { deg })
    }));
    if (!options.some((o) => o.value === rawValue)) {
      options.push({ value: rawValue, label: tr(locale, 'full.full-studio.esc.timingCurrent', { value: rawValue }) });
    }
  }
  return enumField(
    'TIMING_ADVANCE',
    tr(locale, 'full.full-studio.esc.timingLabel'),
    tr(locale, 'full.full-studio.esc.groupMotor'),
    0x17,
    options,
    tr(locale, 'full.full-studio.esc.timingHint')
  );
}

function am32TemperatureField(rawValue: number, locale: UiLocale = 'zh-CN'): EscFieldDef {
  const options: EscOption[] = [];
  for (let deg = 70; deg <= 140; deg += 1) options.push({ value: deg, label: `${deg} °C` });
  options.push({ value: 255, label: tr(locale, 'full.full-studio.esc.off') });
  if (!options.some((o) => o.value === rawValue)) {
    options.push({
      value: rawValue,
      label:
        rawValue > 140 && rawValue <= 254
          ? tr(locale, 'full.full-studio.esc.tempOffRaw', { value: rawValue })
          : tr(locale, 'full.full-studio.esc.unknownValue', { value: rawValue })
    });
  }
  return enumField(
    'TEMPERATURE_LIMIT',
    tr(locale, 'full.full-studio.esc.tempLabel'),
    tr(locale, 'full.full-studio.esc.groupProtection'),
    0x2b,
    options,
    tr(locale, 'full.full-studio.esc.tempHint')
  );
}

function buildAm32Fields(raw: Uint8Array, locale: UiLocale = 'zh-CN'): EscFieldDef[] {
  const rev = Math.min(2, raw[0x01] ?? 0);
  const fields: EscFieldDef[] = [];
  const push = (f: EscFieldDef): void => {
    fields.push(f);
  };

  // ---- 方向与模式 ----
  push(
    boolField(
      'MOTOR_DIRECTION',
      tr(locale, 'full.full-studio.esc.label.motorDirReverse'),
      tr(locale, 'full.full-studio.esc.groupDirectionMode'),
      0x11,
      tr(locale, 'full.full-studio.esc.hint.motorDirReverse')
    )
  );
  push(
    boolField(
      'BIDIRECTIONAL_MODE',
      tr(locale, 'full.full-studio.esc.label.bidirDshot'),
      tr(locale, 'full.full-studio.esc.groupDirectionMode'),
      0x12,
      tr(locale, 'full.full-studio.esc.hint.bidirDshot')
    )
  );
  if (rev >= 2) {
    push(
      enumField(
        'ESC_PROTOCOL',
        tr(locale, 'full.full-studio.esc.label.inputProtocol'),
        tr(locale, 'full.full-studio.esc.groupDirectionMode'),
        0x2e,
        [
          { value: 0, label: tr(locale, 'full.full-studio.esc.label.auto') },
          { value: 1, label: 'DShot' },
          { value: 2, label: tr(locale, 'full.full-studio.esc.label.pwmServo') },
          { value: 3, label: tr(locale, 'full.full-studio.esc.label.serial') },
          { value: 4, label: 'EDT ARM' }
        ]
      )
    );
  }

  // ---- 电机 ----
  push(
    numberField(
      'MOTOR_KV',
      tr(locale, 'full.full-studio.esc.label.motorKv'),
      tr(locale, 'full.full-studio.esc.groupMotor'),
      0x1a,
      { min: 20, max: 10220, step: 40, scale: 40, add: 20 }
    )
  );
  push(
    numberField(
      'MOTOR_POLES',
      tr(locale, 'full.full-studio.esc.label.motorPoles'),
      tr(locale, 'full.full-studio.esc.groupMotor'),
      0x1b,
      { min: 2, max: 36, step: 1 }
    )
  );
  push(am32TimingField(raw[0x17] ?? 0, locale));
  const sine = boolField(
    'SINUSOIDAL_STARTUP',
    tr(locale, 'full.full-studio.esc.label.sineStartup'),
    tr(locale, 'full.full-studio.esc.groupMotor'),
    0x13
  );
  push(sine);
  if (rev >= 2) {
    push(
      withVisible(
        numberField(
          'SINE_MODE_RANGE',
          tr(locale, 'full.full-studio.esc.label.sineSwitch'),
          tr(locale, 'full.full-studio.esc.groupMotor'),
          0x28,
          { min: 5, max: 25, step: 1 }
        ),
        'SINUSOIDAL_STARTUP',
        [1]
      )
    );
    push(
      withVisible(
        numberField(
          'SINE_MODE_POWER',
          tr(locale, 'full.full-studio.esc.label.sinePower'),
          tr(locale, 'full.full-studio.esc.groupMotor'),
          0x2d,
          { min: 1, max: 10, step: 1 }
        ),
        'SINUSOIDAL_STARTUP',
        [1]
      )
    );
    push(
      boolField(
        'USE_HALL_SENSORS',
        tr(locale, 'full.full-studio.esc.label.hallSensors'),
        tr(locale, 'full.full-studio.esc.groupMotor'),
        0x27
      )
    );
  }

  // ---- 油门与 PWM ----
  push(
    numberField(
      'STARTUP_POWER',
      tr(locale, 'full.full-studio.esc.label.startupPower'),
      tr(locale, 'full.full-studio.esc.groupThrottlePwm'),
      0x19,
      { min: 50, max: 150, step: 1, unit: '%' }
    )
  );
  const varPwm = boolField(
    'VARIABLE_PWM_FREQUENCY',
    tr(locale, 'full.full-studio.esc.label.varPwmFreq'),
    tr(locale, 'full.full-studio.esc.groupThrottlePwm'),
    0x15
  );
  push(varPwm);
  push(
    withVisible(
      numberField(
        'PWM_FREQUENCY',
        tr(locale, 'full.full-studio.esc.label.pwmFreq'),
        tr(locale, 'full.full-studio.esc.groupThrottlePwm'),
        0x18,
        { min: 24, max: 48, step: 1, unit: 'kHz' }
      ),
      'VARIABLE_PWM_FREQUENCY',
      [0]
    )
  );
  push(
    boolField(
      'COMPLEMENTARY_PWM',
      tr(locale, 'full.full-studio.esc.label.complementaryPwm'),
      tr(locale, 'full.full-studio.esc.groupThrottlePwm'),
      0x14
    )
  );
  const brakeStop = boolField(
    'BRAKE_ON_STOP',
    tr(locale, 'full.full-studio.esc.label.brakeOnStop'),
    tr(locale, 'full.full-studio.esc.groupThrottlePwm'),
    0x1c
  );
  push(brakeStop);
  if (rev >= 2) {
    push(
      withVisible(
        numberField(
          'BRAKE_STRENGTH',
          tr(locale, 'full.full-studio.esc.label.brakeStrength'),
          tr(locale, 'full.full-studio.esc.groupThrottlePwm'),
          0x29,
          { min: 1, max: 10, step: 1 }
        ),
        'BRAKE_ON_STOP',
        [1]
      )
    );
    push(
      numberField(
        'RUNNING_BRAKE_LEVEL',
        tr(locale, 'full.full-studio.esc.label.runningBrake'),
        tr(locale, 'full.full-studio.esc.groupThrottlePwm'),
        0x2a,
        { min: 1, max: 10, step: 1 }
      )
    );
  }
  if (rev >= 1) {
    push(
      boolField(
        'RC_CAR_REVERSING',
        tr(locale, 'full.full-studio.esc.label.carReverse'),
        tr(locale, 'full.full-studio.esc.groupThrottlePwm'),
        0x26
      )
    );
  }

  // ---- 保护 ----
  push(
    boolField(
      'STUCK_ROTOR_PROTECTION',
      tr(locale, 'full.full-studio.esc.label.lockedRotor'),
      tr(locale, 'full.full-studio.esc.groupProtection'),
      0x16
    )
  );
  push(
    boolField(
      'STALL_PROTECTION',
      tr(locale, 'full.full-studio.esc.label.stallProtect'),
      tr(locale, 'full.full-studio.esc.groupProtection'),
      0x1d
    )
  );
  if (rev >= 2) {
    push(am32TemperatureField(raw[0x2b] ?? 0, locale));
    push(
      numberField(
        'CURRENT_LIMIT',
        tr(locale, 'full.full-studio.esc.label.currentLimit'),
        tr(locale, 'full.full-studio.esc.groupProtection'),
        0x2c,
        {
          min: 0,
          max: 200,
          step: 2,
          scale: 2,
          add: 0,
          unit: 'A',
          hint: tr(locale, 'full.full-studio.esc.hint.currentLimit')
        }
      )
    );
  }
  if (rev >= 1) {
    push(
      boolField(
        'LOW_VOLTAGE_CUTOFF',
        tr(locale, 'full.full-studio.esc.label.lowVoltage'),
        tr(locale, 'full.full-studio.esc.groupProtection'),
        0x24
      )
    );
    push(
      withVisible(
        numberField(
          'LOW_VOLTAGE_THRESHOLD',
          tr(locale, 'full.full-studio.esc.label.cellLowThreshold'),
          tr(locale, 'full.full-studio.esc.groupProtection'),
          0x25,
          {
            min: 2.5,
            max: 3.5,
            step: 0.05,
            scale: 0.01,
            add: 2.5,
            unit: 'V',
            hint: tr(locale, 'full.full-studio.esc.hint.cellLowThreshold')
          }
        ),
        'LOW_VOLTAGE_CUTOFF',
        [1]
      )
    );
  }

  // ---- 提示音与遥测 ----
  if (rev >= 1) {
    push(
      numberField(
        'BEEP_VOLUME',
        tr(locale, 'full.full-studio.esc.label.beepVolume'),
        tr(locale, 'full.full-studio.esc.groupBeepsTelemetry'),
        0x1e,
        { min: 0, max: 11, step: 1 }
      )
    );
    push(
      boolField(
        'INTERVAL_TELEMETRY',
        tr(locale, 'full.full-studio.esc.label.intervalTelemetry'),
        tr(locale, 'full.full-studio.esc.groupBeepsTelemetry'),
        0x1f
      )
    );
    push(
      numberField(
        'SERVO_NEUTRAL',
        tr(locale, 'full.full-studio.esc.label.servoNeutral'),
        tr(locale, 'full.full-studio.esc.groupBeepsTelemetry'),
        0x22,
        {
          min: 1374,
          max: 1629,
          step: 1,
          scale: 1,
          add: 1374,
          unit: 'μs'
        }
      )
    );
    push(
      numberField(
        'SERVO_DEAD_BAND',
        tr(locale, 'full.full-studio.esc.label.servoDeadband'),
        tr(locale, 'full.full-studio.esc.groupBeepsTelemetry'),
        0x23,
        { min: 0, max: 100, step: 1, unit: 'μs' }
      )
    );
    push(
      numberField(
        'SERVO_LOW_THRESHOLD',
        tr(locale, 'full.full-studio.esc.label.servoLowThreshold'),
        tr(locale, 'full.full-studio.esc.groupBeepsTelemetry'),
        0x20,
        {
          min: 750,
          max: 1250,
          step: 2,
          scale: 2,
          add: 750,
          unit: 'μs'
        }
      )
    );
    push(
      numberField(
        'SERVO_HIGH_THRESHOLD',
        tr(locale, 'full.full-studio.esc.label.servoHighThreshold'),
        tr(locale, 'full.full-studio.esc.groupBeepsTelemetry'),
        0x21,
        {
          min: 1750,
          max: 2250,
          step: 2,
          scale: 2,
          add: 1750,
          unit: 'μs'
        }
      )
    );
  }

  return fields;
}

// ---------------------------------------------------------------------------
// BLHeli_S（含布局 32 / 33）
// ---------------------------------------------------------------------------

const BLHELI_S_STARTUP_POWER: readonly EscOption[] = [
  { value: 1, label: '0.031' },
  { value: 2, label: '0.047' },
  { value: 3, label: '0.063' },
  { value: 4, label: '0.094' },
  { value: 5, label: '0.125' },
  { value: 6, label: '0.188' },
  { value: 7, label: '0.25' },
  { value: 8, label: '0.38' },
  { value: 9, label: '0.50' },
  { value: 10, label: '0.75' },
  { value: 11, label: '1.00' },
  { value: 12, label: '1.25' },
  { value: 13, label: '1.50' }
];

function BLHELI_S_TIMING(locale: UiLocale): readonly EscOption[] {
  return [
    { value: 1, label: tr(locale, 'full.full-studio.esc.timingLow') },
    { value: 2, label: tr(locale, 'full.full-studio.esc.timingMedLow') },
    { value: 3, label: tr(locale, 'full.full-studio.esc.timingMed') },
    { value: 4, label: tr(locale, 'full.full-studio.esc.timingMedHigh') },
    { value: 5, label: tr(locale, 'full.full-studio.esc.timingHigh') }
  ];
}

function BLHELI_S_DEMAG(locale: UiLocale): readonly EscOption[] {
  return [
    { value: 1, label: tr(locale, 'full.full-studio.esc.off') },
    { value: 2, label: tr(locale, 'full.full-studio.esc.demagLow') },
    { value: 3, label: tr(locale, 'full.full-studio.esc.demagHigh') }
  ];
}

function BLHELI_S_BEACON_DELAY(locale: UiLocale): readonly EscOption[] {
  return [
    { value: 1, label: tr(locale, 'full.full-studio.esc.beacon1') },
    { value: 2, label: tr(locale, 'full.full-studio.esc.beacon2') },
    { value: 3, label: tr(locale, 'full.full-studio.esc.beacon3') },
    { value: 4, label: tr(locale, 'full.full-studio.esc.beacon4') },
    { value: 5, label: tr(locale, 'full.full-studio.esc.beacon5') }
  ];
}

function BLHELI_S_LED(locale: UiLocale): readonly EscOption[] {
  return [
    { value: 0x00, label: tr(locale, 'full.full-studio.esc.off') },
    { value: 0x03, label: tr(locale, 'full.full-studio.esc.ledBlue') },
    { value: 0x0c, label: tr(locale, 'full.full-studio.esc.ledGreen') },
    { value: 0x30, label: tr(locale, 'full.full-studio.esc.ledRed') },
    { value: 0x0f, label: tr(locale, 'full.full-studio.esc.ledCyan') },
    { value: 0x33, label: tr(locale, 'full.full-studio.esc.ledMagenta') },
    { value: 0x3c, label: tr(locale, 'full.full-studio.esc.ledYellow') },
    { value: 0x3f, label: tr(locale, 'full.full-studio.esc.ledWhite') }
  ];
}

function blheliSMotorDirectionField(rawValue: number, locale: UiLocale = 'zh-CN'): EscFieldDef {
  const options: EscOption[] = [
    { value: 1, label: tr(locale, 'full.full-studio.esc.motorNormal') },
    { value: 2, label: tr(locale, 'full.full-studio.esc.motorReversed') },
    { value: 3, label: tr(locale, 'full.full-studio.esc.motorBidir3d') },
    { value: 4, label: tr(locale, 'full.full-studio.esc.motorBidir3dRev') }
  ];
  if (!options.some((o) => o.value === rawValue)) {
    options.push({ value: rawValue, label: tr(locale, 'full.full-studio.esc.unknownValue', { value: rawValue }) });
  }
  return enumField(
    'MOTOR_DIRECTION',
    tr(locale, 'full.full-studio.esc.motorDirection'),
    tr(locale, 'full.full-studio.esc.groupDirection'),
    0x0b,
    options
  );
}

function blheliSTemperatureField(rawValue: number, locale: UiLocale = 'zh-CN'): EscFieldDef {
  const options: EscOption[] = [{ value: 0, label: tr(locale, 'full.full-studio.esc.off') }];
  for (let code = 1; code <= 7; code += 1) options.push({ value: code, label: `${70 + code * 10} °C` });
  if (!options.some((o) => o.value === rawValue)) {
    options.push({ value: rawValue, label: tr(locale, 'full.full-studio.esc.unknownValue', { value: rawValue }) });
  }
  return enumField(
    'TEMPERATURE_PROTECTION',
    tr(locale, 'full.full-studio.esc.tempLabel'),
    tr(locale, 'full.full-studio.esc.groupProtection'),
    0x23,
    options,
    tr(locale, 'full.full-studio.esc.tempHintLayout')
  );
}

function buildBlheliSFields(raw: Uint8Array, layoutString: string, locale: UiLocale = 'zh-CN'): EscFieldDef[] {
  const fields: EscFieldDef[] = [];
  const push = (f: EscFieldDef): void => {
    fields.push(f);
  };

  push(blheliSMotorDirectionField(raw[0x0b] ?? 0));
  push(
    boolField(
      'PROGRAMMING_BY_TX',
      tr(locale, 'full.full-studio.esc.label.programmingTx'),
      tr(locale, 'full.full-studio.esc.groupDirection'),
      0x0f
    )
  );

  push(
    enumField(
      'STARTUP_POWER',
      tr(locale, 'full.full-studio.esc.label.startupPower'),
      tr(locale, 'full.full-studio.esc.groupMotorStartup'),
      0x09,
      BLHELI_S_STARTUP_POWER
    )
  );
  push(
    enumField(
      'COMMUTATION_TIMING',
      tr(locale, 'full.full-studio.esc.label.commutationTiming'),
      tr(locale, 'full.full-studio.esc.groupMotorStartup'),
      0x15,
      BLHELI_S_TIMING(locale)
    )
  );
  push(
    enumField(
      'DEMAG_COMPENSATION',
      tr(locale, 'full.full-studio.esc.label.demagComp'),
      tr(locale, 'full.full-studio.esc.groupMotorStartup'),
      0x1f,
      BLHELI_S_DEMAG(locale)
    )
  );
  push(
    boolField(
      'LOW_RPM_POWER_PROTECTION',
      tr(locale, 'full.full-studio.esc.label.lowRpmPower'),
      tr(locale, 'full.full-studio.esc.groupMotorStartup'),
      0x24
    )
  );
  push(blheliSTemperatureField(raw[0x23] ?? 0));

  push(
    boolField(
      'BRAKE_ON_STOP',
      tr(locale, 'full.full-studio.esc.label.brakeOnStop'),
      tr(locale, 'full.full-studio.esc.groupBrakeProtection'),
      0x27
    )
  );

  push(
    numberField(
      'BEEP_STRENGTH',
      tr(locale, 'full.full-studio.esc.label.beepStrength'),
      tr(locale, 'full.full-studio.esc.groupBeeps'),
      0x1b,
      { min: 1, max: 255, step: 1 }
    )
  );
  push(
    numberField(
      'BEACON_STRENGTH',
      tr(locale, 'full.full-studio.esc.label.beaconStrength'),
      tr(locale, 'full.full-studio.esc.groupBeeps'),
      0x1c,
      { min: 1, max: 255, step: 1 }
    )
  );
  push(
    enumField(
      'BEACON_DELAY',
      tr(locale, 'full.full-studio.esc.label.beaconDelay'),
      tr(locale, 'full.full-studio.esc.groupBeeps'),
      0x1d,
      BLHELI_S_BEACON_DELAY(locale)
    )
  );

  push(
    numberField(
      'PPM_MIN_THROTTLE',
      tr(locale, 'full.full-studio.esc.label.minThrottle'),
      tr(locale, 'full.full-studio.esc.groupPwmThrottle'),
      0x19,
      {
        min: 1000,
        max: 1500,
        step: 4,
        scale: 4,
        add: 1000,
        unit: 'μs'
      }
    )
  );
  push(
    numberField(
      'PPM_MAX_THROTTLE',
      tr(locale, 'full.full-studio.esc.label.maxThrottle'),
      tr(locale, 'full.full-studio.esc.groupPwmThrottle'),
      0x1a,
      {
        min: 1504,
        max: 2020,
        step: 4,
        scale: 4,
        add: 1000,
        unit: 'μs'
      }
    )
  );
  push(
    withVisible(
      numberField(
        'PPM_CENTER_THROTTLE',
        tr(locale, 'full.full-studio.esc.label.throttleCenter'),
        tr(locale, 'full.full-studio.esc.groupPwmThrottle'),
        0x21,
        {
          min: 1000,
          max: 2020,
          step: 4,
          scale: 4,
          add: 1000,
          unit: 'μs'
        }
      ),
      'MOTOR_DIRECTION',
      [3, 4]
    )
  );

  // LED 控制仅特定布局硬件有效（settings.js: LAYOUT[1] ∈ E/J/M/Q/U）
  const layoutCode = layoutString.charAt(1);
  if (['E', 'J', 'M', 'Q', 'U'].includes(layoutCode)) {
    push(
      enumField('LED_CONTROL', tr(locale, 'full.full-studio.esc.label.ledColor'), 'LED', 0x28, [
        ...BLHELI_S_LED(locale)
      ])
    );
  }

  return fields;
}

// ---------------------------------------------------------------------------
// 快照构建
// ---------------------------------------------------------------------------

function valuesOf(fields: EscFieldDef[], raw: Uint8Array): Record<string, number> {
  const values: Record<string, number> = {};
  for (const f of fields) values[f.key] = readRaw(raw, f);
  return values;
}

export function buildEscSnapshot(
  channel: number,
  init: EscInitInfo,
  hardware: EscHardware,
  payload: Uint8Array,
  locale: UiLocale = 'zh-CN'
): { snapshot: EscConfigSnapshot | null; error: string } {
  if (hardware.family === 'blheli_s') {
    if (payload.length < BLHELI_S_LAYOUT_SIZE) {
      return {
        snapshot: null,
        error: tr(locale, 'full.full-studio.esc.blheliLenShort', {
          expected: BLHELI_S_LAYOUT_SIZE,
          got: payload.length
        })
      };
    }
    const raw = payload.slice(0, BLHELI_S_LAYOUT_SIZE);
    if (isAllByte(raw, 0xff) || isAllByte(raw, 0x00)) {
      return { snapshot: null, error: tr(locale, 'full.full-studio.esc.allFf') };
    }
    const name = readAscii(raw, 0x60, 16);
    const layoutString = readAscii(raw, 0x40, 16);
    const layoutRevision = raw[0x02] ?? 0;
    const firmware = `BLHeli_S ${raw[0x00] ?? 0}.${raw[0x01] ?? 0}`;
    let writable = true;
    let warning = '';
    if (layoutRevision !== 32 && layoutRevision !== 33) {
      writable = false;
      warning = tr(locale, 'full.full-studio.esc.layoutWarn', { rev: layoutRevision });
    } else if (name !== '' && !name.startsWith('BLHeli_S')) {
      writable = false;
      warning = tr(locale, 'full.full-studio.esc.fwNameWarn', { name });
    }
    const fields = writable ? buildBlheliSFields(raw, layoutString, locale) : [];
    const snapshot: EscConfigSnapshot = {
      family: 'blheli_s',
      channel,
      init,
      hardware,
      raw,
      firmware,
      name: name || 'BLHeli_S',
      layoutRevision,
      layoutString,
      fields,
      values: valuesOf(fields, raw),
      writable,
      warning,
      displayName: tr(locale, 'full.full-studio.esc.displayBlheli', {
        name: name || 'BLHeli_S',
        firmware,
        mcu: hardware.mcuName,
        rev: layoutRevision
      })
    };
    return { snapshot, error: '' };
  }

  // AM32（ARM）
  if (payload.length < AM32_LAYOUT_SIZE) {
    return {
      snapshot: null,
      error: tr(locale, 'full.full-studio.esc.am32LenShort', {
        expected: AM32_LAYOUT_SIZE,
        got: payload.length
      })
    };
  }
  const raw = payload.slice(0, AM32_LAYOUT_SIZE);
  if (isAllByte(raw, 0xff) || isAllByte(raw, 0x00)) {
    return { snapshot: null, error: tr(locale, 'full.full-studio.esc.allFf') };
  }
  const nameText = readAscii(raw, 0x05, 12);
  const looksAm32 = nameText.toUpperCase().includes('AM32');
  if (!AM32_BOOT_PINS.includes(init.input) && !looksAm32) {
    return {
      snapshot: null,
      error: tr(locale, 'full.full-studio.esc.bootPin', { pin: formatHex(init.input, 2) })
    };
  }
  const layoutRevision = raw[0x01] ?? 0;
  const fields = buildAm32Fields(raw, locale);
  const snapshot: EscConfigSnapshot = {
    family: 'am32',
    channel,
    init,
    hardware,
    raw,
    firmware: tr(locale, 'full.full-studio.esc.am32Firmware', { rev: Math.min(2, layoutRevision) }),
    name: looksAm32 ? nameText : 'AM32',
    layoutRevision,
    layoutString: '',
    fields,
    values: valuesOf(fields, raw),
    writable: true,
    warning: layoutRevision > 2 ? tr(locale, 'full.full-studio.esc.versionWarn', { rev: layoutRevision }) : '',
    displayName: tr(locale, 'full.full-studio.esc.displayAm32', {
      mcu: hardware.mcuName,
      rev: Math.min(2, layoutRevision)
    })
  };
  return { snapshot, error: '' };
}

// ---------------------------------------------------------------------------
// 可见性 / 修改 / 序列化 / 校验
// ---------------------------------------------------------------------------

export function escFieldVisible(field: EscFieldDef, values: Record<string, number>): boolean {
  if (!field.visibleWhen) return true;
  return field.visibleWhen.values.includes(values[field.visibleWhen.key] ?? -1);
}

export function visibleEscFields(snapshot: EscConfigSnapshot, values: Record<string, number>): EscFieldDef[] {
  return snapshot.fields.filter((f) => escFieldVisible(f, values));
}

export function escFieldGroups(snapshot: EscConfigSnapshot): { name: string; fields: EscFieldDef[] }[] {
  const groups: { name: string; fields: EscFieldDef[] }[] = [];
  for (const f of snapshot.fields) {
    let g = groups.find((x) => x.name === f.group);
    if (!g) {
      g = { name: f.group, fields: [] };
      groups.push(g);
    }
    g.fields.push(f);
  }
  return groups;
}

export function escFieldChanged(
  snapshot: EscConfigSnapshot,
  field: EscFieldDef,
  values: Record<string, number>
): boolean {
  const v = values[field.key];
  if (v === undefined) return false;
  return v !== readRaw(snapshot.raw, field);
}

export function escChangedFields(snapshot: EscConfigSnapshot, values: Record<string, number>): EscFieldDef[] {
  return snapshot.fields.filter((f) => escFieldChanged(snapshot, f, values));
}

export interface EscSerializeResult {
  bytes: Uint8Array;
  changedKeys: string[];
  errors: string[];
}

/** 以读取时的原始区为底稿，只覆盖改动字段；未识别字节与未改字段原样保留 */
export function serializeEscValues(
  snapshot: EscConfigSnapshot,
  values: Record<string, number>,
  locale: UiLocale = 'zh-CN'
): EscSerializeResult {
  const bytes = new Uint8Array(snapshot.raw);
  const changedKeys: string[] = [];
  const errors: string[] = [];
  for (const f of snapshot.fields) {
    const value = values[f.key];
    if (value === undefined || !Number.isInteger(value)) {
      errors.push(tr(locale, 'full.full-studio.esc.missingInt', { label: f.label }));
      continue;
    }
    const old = readRaw(snapshot.raw, f);
    if (value === old) continue;
    const msg = fieldErrorText(f, value, locale);
    if (msg !== '') {
      errors.push(msg);
      continue;
    }
    writeRaw(bytes, f, value);
    changedKeys.push(f.key);
  }
  return { bytes, changedKeys, errors };
}

// ---------------------------------------------------------------------------
// 4way 读写流程（注入请求函数，便于单测）
// ---------------------------------------------------------------------------

function failed(r: EscReply, prefix: string, locale: UiLocale = 'zh-CN'): string {
  const why = r.error || r.ackText || `ACK 0x${r.ack.toString(16)}`;
  return tr(locale, 'full.full-studio.esc.failed', { prefix, why });
}

/** 读取单个通道的电调配置：DeviceReset → DeviceInitFlash → DeviceRead(配置区) */
export async function readEscConfigFrom(
  channel: number,
  req: EscRequestFn,
  locale: UiLocale = 'zh-CN'
): Promise<{ snapshot: EscConfigSnapshot | null; error: string }> {
  if (!Number.isInteger(channel) || channel < 0 || channel > 7) {
    return { snapshot: null, error: tr(locale, 'full.full-studio.esc.channelRange') };
  }
  const reset = await req(CMD_DEVICE_RESET, 0, new Uint8Array([channel]), 2500);
  if (!reset.ok)
    return {
      snapshot: null,
      error: failed(reset, tr(locale, 'full.full-studio.esc.channelReset', { channel }), locale)
    };

  const initReply = await req(CMD_DEVICE_INIT_FLASH, 0, new Uint8Array([channel]), 6000);
  if (!initReply.ok)
    return {
      snapshot: null,
      error: failed(initReply, tr(locale, 'full.full-studio.esc.channelSignature', { channel }), locale)
    };

  const init = parseInitFlash(initReply.payload);
  if (init === null) {
    return {
      snapshot: null,
      error: tr(locale, 'full.full-studio.esc.initFlashLen', {
        channel,
        got: initReply.payload.length
      })
    };
  }
  const hw = resolveEscHardware(init, locale);
  if (hw.hardware === null) return { snapshot: null, error: hw.error };

  const read = await req(CMD_DEVICE_READ, hw.hardware.address, new Uint8Array([hw.hardware.layoutSize & 0xff]), 6000);
  if (!read.ok)
    return {
      snapshot: null,
      error: failed(
        read,
        tr(locale, 'full.full-studio.esc.channelReadConfig', {
          channel,
          addr: formatHex(hw.hardware.address, 4)
        }),
        locale
      )
    };

  const built = buildEscSnapshot(channel, init, hw.hardware, read.payload, locale);
  if (built.snapshot === null) return { snapshot: null, error: built.error };
  return { snapshot: built.snapshot, error: '' };
}

export interface EscWriteResult {
  ok: boolean;
  error: string;
  changedKeys: string[];
  snapshot: EscConfigSnapshot | null;
  /**
   * 擦页或写入已发出后失败 / 回读不一致：电调配置区可能处于部分擦写状态，内存里的旧快照不再可信。
   * 前端应提示用户重新读取后再操作（不要让用户拿旧快照直接再点保存）。
   */
  needsReread: boolean;
}

/**
 * 写入单个通道的电调配置：校验 → 重新 InitFlash →（BLHeli_S 先擦配置页）→ DeviceWrite → DeviceRead 回读校验。
 * 写入前必须调用方确认已拆桨。
 */
export async function writeEscConfigTo(
  snapshot: EscConfigSnapshot,
  values: Record<string, number>,
  req: EscRequestFn,
  locale: UiLocale = 'zh-CN'
): Promise<EscWriteResult> {
  if (!snapshot.writable) {
    return {
      ok: false,
      error: snapshot.warning || tr(locale, 'full.full-studio.esc.unsupportedWrite'),
      changedKeys: [],
      snapshot,
      needsReread: false
    };
  }
  const { bytes, changedKeys, errors } = serializeEscValues(snapshot, values, locale);
  if (errors.length > 0) {
    return {
      ok: false,
      error: errors[0] ?? tr(locale, 'full.full-studio.esc.validateFailed'),
      changedKeys: [],
      snapshot,
      needsReread: false
    };
  }
  if (changedKeys.length === 0) {
    return { ok: true, error: '', changedKeys: [], snapshot, needsReread: false };
  }
  const channel = snapshot.channel;

  // 重新初始化一次，确保仍在引导程序且硬件没有变化
  const initReply = await req(CMD_DEVICE_INIT_FLASH, 0, new Uint8Array([channel]), 6000);
  if (!initReply.ok) {
    return {
      ok: false,
      error: failed(initReply, tr(locale, 'full.full-studio.esc.channelReinit', { channel }), locale),
      changedKeys: [],
      snapshot,
      needsReread: false
    };
  }
  const init = parseInitFlash(initReply.payload);
  if (
    init === null ||
    init.signature !== snapshot.init.signature ||
    init.interfaceMode !== snapshot.init.interfaceMode
  ) {
    return {
      ok: false,
      error: tr(locale, 'full.full-studio.esc.channelMismatch', { channel }),
      changedKeys: [],
      snapshot,
      needsReread: false
    };
  }
  const hw = resolveEscHardware(init, locale);
  if (
    hw.hardware === null ||
    hw.hardware.family !== snapshot.hardware.family ||
    hw.hardware.address !== snapshot.hardware.address
  ) {
    return {
      ok: false,
      error: hw.error || tr(locale, 'full.full-studio.esc.hwMismatch'),
      changedKeys: [],
      snapshot,
      needsReread: false
    };
  }

  // BLHeli_S（SiLabs）：先擦除配置所在的 512 字节页；AM32（ARM）直接写 EEPROM 区
  if (snapshot.family === 'blheli_s') {
    const page = snapshot.hardware.pageErase ?? snapshot.hardware.address / 512;
    const erase = await req(CMD_DEVICE_PAGE_ERASE, 0, new Uint8Array([page & 0xff]), 5000);
    if (!erase.ok) {
      return {
        ok: false,
        error: failed(erase, tr(locale, 'full.full-studio.esc.erasePage', { page }), locale),
        changedKeys: [],
        snapshot,
        needsReread: true
      };
    }
  }

  const write = await req(CMD_DEVICE_WRITE, snapshot.hardware.address, bytes, 8000);
  if (!write.ok) {
    return {
      ok: false,
      error: failed(write, tr(locale, 'full.full-studio.esc.writeFailed'), locale),
      changedKeys: [],
      snapshot,
      needsReread: true
    };
  }

  const readback = await req(
    CMD_DEVICE_READ,
    snapshot.hardware.address,
    new Uint8Array([snapshot.hardware.layoutSize & 0xff]),
    6000
  );
  if (!readback.ok) {
    return {
      ok: false,
      error: failed(readback, tr(locale, 'full.full-studio.esc.readbackFailed'), locale),
      changedKeys: [],
      snapshot,
      needsReread: true
    };
  }
  const wantLen = snapshot.hardware.layoutSize;
  let mismatchAt = -1;
  if (readback.payload.length < wantLen) {
    mismatchAt = readback.payload.length;
  } else {
    for (let i = 0; i < wantLen; i += 1) {
      if ((readback.payload[i] ?? 0) !== (bytes[i] ?? 0)) {
        mismatchAt = i;
        break;
      }
    }
  }
  if (mismatchAt >= 0) {
    return {
      ok: false,
      error: tr(locale, 'full.full-studio.esc.readbackMismatch', { index: mismatchAt }),
      changedKeys: [],
      snapshot,
      needsReread: true
    };
  }

  const built = buildEscSnapshot(channel, init, hw.hardware, readback.payload, locale);
  if (built.snapshot === null) {
    return { ok: false, error: built.error, changedKeys: [], snapshot, needsReread: true };
  }
  return { ok: true, error: '', changedKeys, snapshot: built.snapshot, needsReread: false };
}
