/**
 * 视频 HUD 遥测叠加（对标 QGC / MP 的 HUD 视频叠加）。
 *
 * 纯逻辑：从遥测快照按字段 id 读出数值，格式化为若干行文本；不依赖 DOM，便于单测。
 * 绘制函数单独放在 [drawOverlay]，VideoPanel 在每帧画完视频后调用它。
 *
 * 纪律（PITFALLS C3）：字段一律用数字 id（见 lib/fields.ts），不用显示名判断。
 * 没有数据的字段（hasSeen=false 或 NaN）显示 `--`，绝不显示 0 冒充真实值。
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
/** 可叠加的字段（用户可选择显示哪些）。 */
export type OverlayField =
  'alt' | 'speed' | 'airspeed' | 'heading' | 'battery' | 'gps' | 'mode' | 'attitude' | 'vz' | 'throttle';

/** 全部可选字段（顺序即默认显示顺序）。 */
export const ALL_OVERLAY_FIELDS: readonly OverlayField[] = [
  'mode',
  'attitude',
  'alt',
  'speed',
  'airspeed',
  'vz',
  'heading',
  'throttle',
  'battery',
  'gps'
];

export const OVERLAY_FIELD_LABELS: Record<OverlayField, string> = {
  get alt() {
    return tr('full.full-studio.videoOverlay.altitude');
  },
  get speed() {
    return tr('full.full-studio.videoOverlay.groundSpeed');
  },
  get airspeed() {
    return tr('full.full-studio.videoOverlay.airspeed');
  },
  get heading() {
    return tr('full.full-studio.videoOverlay.heading');
  },
  get battery() {
    return tr('full.full-studio.videoOverlay.battery');
  },
  gps: 'GPS',
  get mode() {
    return tr('full.full-studio.videoOverlay.mode');
  },
  get attitude() {
    return tr('full.full-studio.videoOverlay.attitude');
  },
  get vz() {
    return tr('full.full-studio.videoOverlay.verticalSpeed');
  },
  get throttle() {
    return tr('full.full-studio.videoOverlay.throttle');
  }
};

/** 字段 id（与 lib/fields.ts 一致）。 */
const ID = {
  roll: 1,
  pitch: 2,
  yaw: 3,
  altRel: 10,
  groundspeed: 15,
  airspeed: 16,
  throttle: 17,
  vz: 18,
  heading: 19,
  batteryV: 21,
  batteryPct: 23,
  gpsFix: 27,
  gpsSats: 28,
  armed: 36,
  customMode: 37
} as const;

const RAD2DEG = 180 / Math.PI;

/** 一行叠加文本。 */
export interface OverlayLine {
  label: string;
  value: string;
  /** 是否以告警色显示（低电量 / 无 GPS）。 */
  warn: boolean;
}

/** 遥测读取器：由调用方提供，隔离 telemetry 模块以便纯逻辑单测。 */
export interface OverlayReader {
  value(id: number): number;
  hasSeen(id: number): boolean;
  /** 飞行模式文本（来自状态控制帧）；可选。 */
  modeText?(): string;
}

function num(reader: OverlayReader, id: number, seen: boolean): number | null {
  if (!seen) return null;
  const v = reader.value(id);
  return Number.isFinite(v) ? v : null;
}

function fmt(v: number | null, digits: number, unit: string): string {
  if (v === null) return '--';
  return v.toFixed(digits) + unit;
}

/**
 * 生成叠加行。fields 为要显示的字段（按 ALL_OVERLAY_FIELDS 顺序归一化）。
 * 低电量（<20% 或电压<10V）与 GPS fix<2 时 warn=true。
 */
export function buildOverlayLines(reader: OverlayReader, fields: readonly OverlayField[]): OverlayLine[] {
  const chosen = new Set(fields);
  const seen = (id: number) => reader.hasSeen(id);
  const out: OverlayLine[] = [];

  for (const f of ALL_OVERLAY_FIELDS) {
    if (!chosen.has(f)) continue;
    switch (f) {
      case 'mode': {
        const armed = num(reader, ID.armed, seen(ID.armed));
        const text = reader.modeText?.() ?? '';
        const state =
          armed === 1
            ? tr('full.full-studio.videoOverlay.armed')
            : armed === 0
              ? tr('full.full-studio.videoOverlay.disarmed')
              : '';
        const value = [state, text].filter(Boolean).join(' · ');
        out.push({ label: tr('full.full-studio.videoOverlay.mode'), value: value || '--', warn: false });
        break;
      }
      case 'attitude': {
        const r = num(reader, ID.roll, seen(ID.roll));
        const p = num(reader, ID.pitch, seen(ID.pitch));
        const y = num(reader, ID.yaw, seen(ID.yaw));
        if (r === null || p === null) {
          out.push({ label: tr('full.full-studio.videoOverlay.attitude'), value: '--', warn: false });
        } else {
          const yaw = y === null ? '' : ' Y' + (y * RAD2DEG).toFixed(0) + '°';
          out.push({
            get label() {
              return tr('full.full-studio.videoOverlay.attitude');
            },
            value: `R${(r * RAD2DEG).toFixed(0)}° P${(p * RAD2DEG).toFixed(0)}°${yaw}`,
            warn: false
          });
        }
        break;
      }
      case 'alt':
        out.push({
          get label() {
            return tr('full.full-studio.videoOverlay.altitude');
          },
          value: fmt(num(reader, ID.altRel, seen(ID.altRel)), 1, ' m'),
          warn: false
        });
        break;
      case 'speed':
        out.push({
          get label() {
            return tr('full.full-studio.videoOverlay.groundSpeed');
          },
          value: fmt(num(reader, ID.groundspeed, seen(ID.groundspeed)), 1, ' m/s'),
          warn: false
        });
        break;
      case 'airspeed':
        out.push({
          get label() {
            return tr('full.full-studio.videoOverlay.airspeed');
          },
          value: fmt(num(reader, ID.airspeed, seen(ID.airspeed)), 1, ' m/s'),
          warn: false
        });
        break;
      case 'vz':
        out.push({
          get label() {
            return tr('full.full-studio.videoOverlay.verticalSpeed');
          },
          value: fmt(num(reader, ID.vz, seen(ID.vz)), 1, ' m/s'),
          warn: false
        });
        break;
      case 'heading':
        out.push({
          get label() {
            return tr('full.full-studio.videoOverlay.heading');
          },
          value: fmt(num(reader, ID.heading, seen(ID.heading)), 0, '°'),
          warn: false
        });
        break;
      case 'throttle':
        out.push({
          get label() {
            return tr('full.full-studio.videoOverlay.throttle');
          },
          value: fmt(num(reader, ID.throttle, seen(ID.throttle)), 0, '%'),
          warn: false
        });
        break;
      case 'battery': {
        const pct = num(reader, ID.batteryPct, seen(ID.batteryPct));
        const volt = num(reader, ID.batteryV, seen(ID.batteryV));
        // battery_voltage 原始值是毫伏：低于 10V 即 10000mV
        const low = (pct !== null && pct >= 0 && pct < 20) || (volt !== null && volt > 0 && volt < 10_000);
        let value = '--';
        if (pct !== null && pct >= 0) {
          value = pct.toFixed(0) + '%' + (volt !== null && volt > 0 ? ' · ' + (volt / 1000).toFixed(1) + 'V' : '');
        } else if (volt !== null && volt > 0) {
          value = (volt / 1000).toFixed(1) + 'V';
        }
        out.push({ label: tr('full.full-studio.videoOverlay.battery'), value, warn: low });
        break;
      }
      case 'gps': {
        const fix = num(reader, ID.gpsFix, seen(ID.gpsFix));
        const sats = num(reader, ID.gpsSats, seen(ID.gpsSats));
        const value =
          fix === null
            ? '--'
            : `fix ${fix.toFixed(0)}${sats !== null ? ' · ' + sats.toFixed(0) + tr('full.full-studio.videoOverlay.satSuffix') : ''}`;
        out.push({ label: 'GPS', value, warn: fix !== null && fix < 2 });
        break;
      }
    }
  }
  return out;
}

/** 叠加位置。 */
export type OverlayPosition = 'top-left' | 'top-right' | 'bottom-left' | 'bottom-right';

/** 在已画好视频的 2D 上下文上绘制叠加文本。w/h 为画布像素尺寸。 */
export function drawOverlay(
  ctx: CanvasRenderingContext2D,
  lines: readonly OverlayLine[],
  w: number,
  h: number,
  position: OverlayPosition,
  opacity: number,
  fontPx = 14
): void {
  if (lines.length === 0) return;
  const pad = Math.max(4, Math.round(fontPx * 0.6));
  const lineH = fontPx + 4;
  ctx.save();
  ctx.globalAlpha = Math.max(0, Math.min(1, opacity));
  ctx.font = `${fontPx}px ui-monospace, monospace`;
  ctx.textBaseline = 'top';

  const width = lines.reduce((m, l) => Math.max(m, ctx.measureText(l.label + '  ' + l.value).width), 0);
  const boxW = Math.min(w - 2 * pad, width + pad * 2);
  const boxH = lines.length * lineH + pad * 2;
  const left = position.endsWith('left') ? pad : w - boxW - pad;
  const top = position.startsWith('top') ? pad : h - boxH - pad;

  ctx.fillStyle = 'rgba(0,0,0,0.42)';
  ctx.fillRect(left, top, boxW, boxH);
  let y = top + pad;
  for (const l of lines) {
    ctx.fillStyle = '#8fb4cc';
    ctx.fillText(l.label, left + pad, y);
    const labelW = ctx.measureText(l.label).width;
    ctx.fillStyle = l.warn ? '#ff8f8f' : '#eaf4ff';
    ctx.fillText(l.value, left + pad + labelW + 10, y, boxW - labelW - pad * 2 - 10);
    y += lineH;
  }
  ctx.restore();
}
