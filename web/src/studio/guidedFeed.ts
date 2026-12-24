/**
 * GUIDED 位置目标的状态（当前在飞向哪里、最后一次错误）。
 *
 * 为什么单独一个模块而不是放在面板里：
 * 地图面板要画目标点，状态栏可能也要显示，而**面板卸载后目标还在飞**——
 * 状态必须活得比面板长。
 *
 * 注意：`ack` 只代表帧已投递到出站队列，**飞控不 ACK 位置目标**。
 * 所以这里没有「已到达」，只有「已发送 / 已取消」。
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
import type { GuidedAckFrame, GuidedCancelledFrame, GuidedErrorFrame } from '../lib/decode';

export interface GuidedTarget {
  lat: number;
  lon: number;
  /** 相对高度，米 */
  alt: number;
  /** 本地发送时间（performance.now），用来算「已飞了多久」 */
  setAt: number;
}

export const guidedState = {
  /** 当前目标（飞控已收到）；null = 没有在飞 */
  target: null as GuidedTarget | null,
  /**
   * 本地刚投递、还没等到 ack 的目标。
   *
   * 为什么要它：`guided.ack` 只说明帧进了出站队列，链路慢时要几百毫秒才回来。
   * 这段时间如果地图上什么都不显示，用户会再点一次（连点两次就飞向两个目标）。
   * 于是点击成功就先把标了「待确认」的标画在那个位置，ack 回来再换成实心。
   */
  pending: null as GuidedTarget | null,
  /** 最后一次错误（成功后清空） */
  error: '',
  /** 最后一条状态说明，给界面显示 */
  note: ''
};

const listeners = new Set<() => void>();

function fire(): void {
  for (const l of listeners) l();
}

export function onGuided(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/**
 * 本地已投递、等待 ack 的目标。
 *
 * **不判断模式/解锁**：那是调用方（飞前检查）的事；这里只负责"点了就有标"。
 */
export function setGuidedPending(lat: number, lon: number, alt: number): void {
  guidedState.pending = { lat, lon, alt, setAt: performance.now() };
  fire();
}

export function ingestGuidedAck(f: GuidedAckFrame): void {
  guidedState.target = { lat: f.lat, lon: f.lon, alt: f.alt, setAt: performance.now() };
  // ack 到了：本地的「待确认」标换成实心标，别留两个重叠的标
  guidedState.pending = null;
  guidedState.error = '';
  guidedState.note =
    tr('full.full-studio.guidedFeed.sent') + f.lat.toFixed(6) + ', ' + f.lon.toFixed(6) + ' @ ' + f.alt + ' m';
  fire();
}

export function ingestGuidedError(f: GuidedErrorFrame): void {
  // 目标没被接受：把待确认的标撤掉，否则地图上会留一个永不兑现的点
  guidedState.pending = null;
  guidedState.error = f.message !== '' ? f.message : f.code;
  guidedState.note = guidedState.error;
  fire();
}

export function ingestGuidedCancelled(f: GuidedCancelledFrame): void {
  guidedState.target = null;
  guidedState.pending = null;
  guidedState.note =
    f.reason === 'timeout'
      ? tr('full.full-studio.guidedFeed.targetTimedOutNotUpdated')
      : tr('full.full-studio.guidedFeed.leftGuidedModeTargetCancelled');
  fire();
}
