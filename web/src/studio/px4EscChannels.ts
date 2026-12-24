/**
 * PX4 SERIAL_CONTROL ESC 通道（设备 20..27 / ESC0..7）与输出通道、电机映射的展示辅助（纯函数）。
 *
 * PX4 `serialpassthrough` 驱动把 ESC 通道号当作 `DIRECT_PWM_OUTPUT_CHANNELS` 的 0 起下标：
 * 通道 0 = 第 1 路 FMU 输出 … 通道 7 = 第 8 路 FMU 输出。它不是电机号：例如执行器里
 * AUX1→电机 2 / AUX2→电机 3 / AUX3→电机 4 / AUX4→电机 1 时，电机 1 对应通道 3（设备 23）。
 * 带 IO 板的 FMU 输出为 AUX1..AUX8（参数 PWM_AUX_FUNCn），无 IO 板的 FMU 输出为 MAIN1..MAIN8。
 * 输出必须已在「执行器」里分配给某个电机，否则 PX4 拒绝该通道。
 *
 * 另外提供两个纯函数解析 PX4 侧诊断信息（经 MAVLink shell 取得）：
 *   - `parseSerialPassthroughStatus`：解析 `serialpassthrough status` 的输出，确认 PX4 是否真的
 *     为该通道启动了 bit-bang 直通实例（PX4 对 SERIAL_CONTROL 没有 ACK，实例起不来时数据被静默丢弃）；
 *   - `filterPassthroughLog`：从 `dmesg` 输出里筛出与 ESC 直通 / bit-bang 相关的日志行。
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
export interface Px4EscChannelHint {
  /** 输出口名，如 AUX1 / MAIN2；参数未加载时为「第 N 路输出」 */
  output: string;
  /** 该输出当前分配的电机号（1..8）；未分配或功能不是电机时为 null */
  motor: number | null;
  /** 是否读到了该路的 PWM_x_FUNCn 参数（false 表示参数缓存里还没有，motor=null 只是「未知」） */
  known: boolean;
}

/** PX4 输出功能参数值：101..108 = 电机 1..8（PWM_x_FUNCn） */
const PX4_MOTOR_FN_BASE = 101;

export function px4MotorNoOfFunction(fn: number | null): number | null {
  if (fn === null || !Number.isFinite(fn)) return null;
  const v = Math.round(fn);
  if (v < PX4_MOTOR_FN_BASE || v > PX4_MOTOR_FN_BASE + 7) return null;
  return v - PX4_MOTOR_FN_BASE + 1;
}

/** 解析一个 ESC 通道（0..7）当前对应的输出口与电机 */
export function describePx4EscChannel(channel: number, read: (name: string) => number | null): Px4EscChannelHint {
  const idx = Math.max(0, Math.min(7, Math.trunc(channel))) + 1;
  const auxFn = read(`PWM_AUX_FUNC${idx}`);
  const mainFn = read(`PWM_MAIN_FUNC${idx}`);
  // 有 AUX 参数时 AUX 就是 FMU 直出（带 IO 板的板子）；否则看 MAIN（无 IO 板）
  if (auxFn !== null) return { output: `AUX${idx}`, motor: px4MotorNoOfFunction(auxFn), known: true };
  if (mainFn !== null) return { output: `MAIN${idx}`, motor: px4MotorNoOfFunction(mainFn), known: true };
  return { output: tr('full.full-studio.px4EscChannels.output', { p0: idx }), motor: null, known: false };
}

/** 下拉框/提示用的一行文字：通道 0（设备 20 · AUX1 → 电机 2） */
export function px4EscChannelOption(channel: number, hint: Px4EscChannelHint): string {
  const ch = Math.max(0, Math.min(7, Math.trunc(channel)));
  const out =
    hint.motor !== null
      ? tr('full.full-studio.px4EscChannels.motor', { p0: hint.output, p1: hint.motor })
      : hint.output;
  return tr('full.full-studio.px4EscChannels.channelDevice', { p0: ch, p1: 20 + ch, p2: out });
}

/** 状态徽标用的一行文字：通道 0 · AUX1 → 电机 2 */
export function px4EscChannelShort(channel: number, hint: Px4EscChannelHint): string {
  const ch = Math.max(0, Math.min(7, Math.trunc(channel)));
  const out =
    hint.motor !== null
      ? tr('full.full-studio.px4EscChannels.motor', { p0: hint.output, p1: hint.motor })
      : hint.output;
  return tr('full.full-studio.px4EscChannels.channel', { p0: ch, p1: out });
}

// ---------------------------------------------------------------------------
// PX4 侧诊断信息解析
// ---------------------------------------------------------------------------

/**
 * - `instance`：当前通道的直通实例在运行；
 * - `other`：有实例，但设备号不是当前通道；
 * - `none`：驱动在固件里，但没有运行中的实例（多半是 PASSTHRU_EN 没生效 / 通道未分配电机 / 已解锁）；
 * - `missing`：固件里根本没有 `serialpassthrough` 驱动（nsh 回 `serialpassthrough: command not found`）；
 * - `unknown`：没收到有效输出。
 */
export type Px4PassthroughStatusKind = 'instance' | 'other' | 'none' | 'missing' | 'unknown';

export interface Px4PassthroughStatus {
  kind: Px4PassthroughStatusKind;
  /** 找到的运行中实例对应的 SERIAL_CONTROL 设备号（按出现顺序取最后一个） */
  deviceId: number | null;
  /** 实例的 ESC 通道号（0..7） */
  channel: number | null;
  baud: number | null;
}

/**
 * 解析 `serialpassthrough status` 的 PX4 输出。
 *
 * 实例行形如（PX4 `SerialPassthrough::print_status_all`）：
 *   `INFO  [serialpassthrough] [0] device_id=23  dev=  baud=19200  esc_ch=3  swap=0  single=0`
 * 没有实例时：`... serialpassthrough: no instances running`
 */
export function parseSerialPassthroughStatus(text: string, wantDeviceId: number): Px4PassthroughStatus {
  const re = /device_id=(\d+)\s+dev=\S*\s+baud=(\d+)\s+esc_ch=(-?\d+)/g;
  let last: Px4PassthroughStatus | null = null;
  const s = String(text ?? '');
  let m: RegExpExecArray | null;
  while ((m = re.exec(s)) !== null) {
    const deviceId = Number(m[1]);
    const baud = Number(m[2]);
    const channel = Number(m[3]);
    const hit: Px4PassthroughStatus = {
      kind: deviceId === wantDeviceId ? 'instance' : 'other',
      deviceId,
      channel: Number.isFinite(channel) && channel >= 0 ? channel : null,
      baud: Number.isFinite(baud) && baud > 0 ? baud : null
    };
    if (hit.kind === 'instance') return hit;
    last = hit;
  }
  if (last !== null) return last;
  if (/serial_?passthrough/i.test(s) && /(command not found|unknown command|not found)/i.test(s)) {
    return { kind: 'missing', deviceId: null, channel: null, baud: null };
  }
  if (/no instances running/i.test(s)) {
    return { kind: 'none', deviceId: null, channel: null, baud: null };
  }
  return { kind: 'unknown', deviceId: null, channel: null, baud: null };
}

/** 一行 PX4 日志是否与 ESC 直通 / bit-bang 相关 */
export function isPassthroughLogLine(line: string): boolean {
  return /serialpassthrough|serial_passthrough|bitbang|bit-bang|bc_uart|esc_channel|ESC channel|not assigned to a motor|esc_4way|PASSTHRU/i.test(
    line
  );
}

/** 从 `dmesg` 输出里筛出与 ESC 直通相关的日志行（去重，最多 maxLines 行） */
export function filterPassthroughLog(text: string, maxLines = 12): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of String(text ?? '').split(/\r?\n/)) {
    const line = raw.trim();
    if (line === '' || !isPassthroughLogLine(line)) continue;
    // shell 回显里可能有本地 `> dmesg` 之类的命令行，不含关键字时已被过滤
    if (seen.has(line)) continue;
    seen.add(line);
    out.push(line);
    if (out.length >= maxLines) break;
  }
  return out;
}
