/** 顶栏/地图 HUD 的链路流量显示口径（与 proto/frames.md `stats` 一致）。 */
import { translate, type UiLocale } from './i18n/translate.ts';

export interface LinkTraffic {
  rxBytesPerS: number;
  rxFramesPerS: number;
  txBytesPerS: number;
  txFramesPerS: number;
}

/** 页面内部计数器——只留在悬停详情/诊断面板，不再上顶栏。 */
export interface PageDebugSnapshot {
  fps: number;
  seq: number;
  drop: number;
  seen: number;
}

/** KB/s 用 1024 字节，固定一位小数；null/undefined 表示当前没有可显示的链路数据。 */
export function kbPerSecond(bytesPerSecond: number | null | undefined): string {
  if (bytesPerSecond == null || !Number.isFinite(bytesPerSecond) || bytesPerSecond < 0) return '—';
  const text = (bytesPerSecond / 1024).toFixed(1);
  // 心跳只有 ~17 B/s：四舍五入成 0.0 会像一个没在发数的假 0。显示 <0.1。
  return text === '0.0' && bytesPerSecond > 0 ? '<0.1' : text;
}

/** 帧/s 取整；null/undefined 表示无数据。 */
export function framesPerSecond(framesPerSecond: number | null | undefined): string {
  if (framesPerSecond == null || !Number.isFinite(framesPerSecond) || framesPerSecond < 0) return '—';
  return String(Math.round(framesPerSecond));
}

/** 顶栏 HUD 的悬停详情：先解释上下行口径，再把旧的页面调试数字放这里（P1 接入 locale，默认 zh-CN 保持旧输出）。 */
export function trafficTooltip(link: LinkTraffic, page: PageDebugSnapshot, locale: UiLocale = 'zh-CN'): string {
  return [
    translate(locale, 'shell.traffic.tip.head'),
    translate(locale, 'shell.traffic.tip.rx', {
      kb: kbPerSecond(link.rxBytesPerS),
      fps: framesPerSecond(link.rxFramesPerS)
    }),
    translate(locale, 'shell.traffic.tip.tx', {
      kb: kbPerSecond(link.txBytesPerS),
      fps: framesPerSecond(link.txFramesPerS)
    }),
    '',
    translate(locale, 'shell.traffic.tip.page', {
      fps: Math.round(page.fps),
      seq: page.seq < 0 ? '—' : page.seq
    }),
    translate(locale, 'shell.traffic.tip.page2', { drop: page.drop, seen: page.seen })
  ].join('\n');
}
