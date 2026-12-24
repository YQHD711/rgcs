/**
 * ROI（兴趣点）地图工具的纯逻辑：字段构造、参数校验、草稿 upsert。
 *
 * 命令号必须是 201，而不是 205：
 *   MAV_CMD_DO_SET_ROI      = 201  —— 设置兴趣点
 *   MAV_CMD_DO_MOUNT_CONTROL = 205  —— 云台控制（另一个命令）
 * 仓库的 ardupilotmega 方言、crates/gcsd/src/mission_link.rs 的回归测试都按这个编号。
 * 把 ROI 写成 205 会让飞控执行云台控制而不是指向兴趣点。
 *
 * 字段约定（固定坐标 ROI）：
 *   command = 201，frame = 6（GLOBAL_RELATIVE_ALT_INT，与航点同一高度基准）
 *   param1 = 3（MAV_ROI_LOCATION），param2..4 = 0
 *   lat/lon/alt 分别写 MISSION_ITEM_INT.x / y / z（gcsd 负责 ×1e7 与字段映射）。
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
import type { MissionItem } from './missionFeed';

/** MAV_CMD_DO_SET_ROI */
export const ROI_COMMAND = 201;
/** MAV_FRAME_GLOBAL_RELATIVE_ALT_INT：高度相对 home（米） */
export const ROI_FRAME = 6;
/** MAV_ROI_LOCATION：ROI 坐标由本条 item 的 x/y/z 给出 */
export const ROI_MODE_LOCATION = 3;
/** 新建 ROI 时的默认相对高度（米） */
export const ROI_DEFAULT_ALT = 50;

export interface RoiPoint {
  lat: number;
  lon: number;
  alt: number;
}

export type RoiUpsertResult =
  { ok: true; items: MissionItem[]; seq: number; replaced: boolean } | { ok: false; error: string };

/** 是否为 ROI 任务项（只认 201；205 是云台控制，不是 ROI） */
export function isRoiItem(item: Pick<MissionItem, 'command'> | null | undefined): boolean {
  return item !== null && item !== undefined && item.command === ROI_COMMAND;
}

/** 草稿里的第一个 ROI；没有则返回 undefined */
export function findRoiItem(items: readonly MissionItem[]): MissionItem | undefined {
  return items.find((it) => isRoiItem(it));
}

/** 返回空串表示合法；否则是给人看的原因。 */
export function validateRoiPoint(point: RoiPoint): string {
  if (!Number.isFinite(point.lat) || !Number.isFinite(point.lon))
    return tr('full.full-studio.roi.roiLatitudeLongitudeMustBe');
  if (point.lat < -90 || point.lat > 90) return tr('full.full-studio.roi.roiLatitudeMustBeWithin');
  if (point.lon < -180 || point.lon > 180) return tr('full.full-studio.roi.roiLongitudeMustBeWithin');
  if (!Number.isFinite(point.alt)) return tr('full.full-studio.roi.roiAltitudeMustBeA');
  return '';
}

function makeRoiItem(point: RoiPoint, seq: number): MissionItem {
  return {
    seq,
    command: ROI_COMMAND,
    frame: ROI_FRAME,
    lat: point.lat,
    lon: point.lon,
    alt: point.alt,
    param1: ROI_MODE_LOCATION,
    param2: 0,
    param3: 0,
    param4: 0,
    current: false,
    autocontinue: true
  };
}

/**
 * 在地图上选了一个 ROI 位置后，产生新的本地草稿（不修改传入数组/对象）。
 *
 * 规则（确定且可测）：
 *   - 草稿里没有 ROI：追加到末尾。
 *   - 已有 ROI：更新第一个 ROI 所在位置的那一项（保持它相对其它任务的先后次序）；
 *     如果草稿里意外有多个 ROI，多余的旧 ROI 会被去掉，最终只保留一个 ROI，
 *     不会每点一次地图就多叠一条。
 *   - 其它航点/动作原样保留，所有条目的 seq 统一重排为 1..N（本地草稿约定，不含 home）。
 */
export function upsertRoi(items: readonly MissionItem[], point: RoiPoint): RoiUpsertResult {
  const error = validateRoiPoint(point);
  if (error !== '') return { ok: false, error };

  const out: MissionItem[] = [];
  let replaced = false;
  let seq = 0;
  for (const it of items) {
    if (isRoiItem(it)) {
      if (!replaced) {
        seq = out.length + 1;
        out.push(makeRoiItem(point, seq));
        replaced = true;
      }
      continue;
    }
    out.push({ ...it, seq: out.length + 1 });
  }
  if (!replaced) {
    seq = out.length + 1;
    out.push(makeRoiItem(point, seq));
  }
  return { ok: true, items: out, seq, replaced };
}
