/**
 * 任务面板的草稿与上传安全复核（纯逻辑，不依赖 Svelte / DOM）。
 *
 * 从 MapPanel.svelte 抽出，便于 node --test 覆盖：
 *   - badMissionParams：只检查已经写进航点的 param1..4（不把未应用的草稿算进来）；
 *   - reviewUpload / confirmUpload：上传前的 gate、参数越界、确认期间快照/连接变化；
 *   - draftFromItem / validateParamDrafts / draftParamValues：草稿回填与校验。
 * 文案与判定顺序与 MapPanel 原实现逐字保持一致。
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
import { CMD_NAMES, paramLabels, type MissionItem } from './missionFeed.ts';
import { checkParam } from './missionParams.ts';

/** 上传复核所需的任务状态切片（missionState 可结构赋值给它）。 */
export interface UploadState {
  lastDownloadAt: number;
  local: readonly MissionItem[];
  remote: readonly MissionItem[];
  available: boolean;
}

export interface UploadGate {
  ok: boolean;
  reason: string;
}

export type UploadReview = { ok: true; snapshot: string } | { ok: false; has: 'gate' | 'params'; reason: string };

export type UploadConfirm = { ok: true } | { ok: false; reason: string };

/** 确认期间任务或连接变化时的固定提示（与原 MapPanel.doUpload 一致）。 */
export const UPLOAD_CHANGED_REASON = tr('full.full-studio.missionDraft.theMissionOrConnectionHas');

/**
 * 全任务的参数越界清单：只看已经写进航点的值，不看卡片里尚未「应用参数」的草稿。
 * 文案格式：`#<seq> <动作名> · <参数名>：<原因>`。
 */
export function badMissionParams(items: readonly MissionItem[]): string[] {
  const out: string[] = [];
  for (const it of items) {
    const labels = paramLabels(it.command);
    const vals = [it.param1, it.param2, it.param3, it.param4];
    for (let i = 0; i < 4; i++) {
      if (labels[i] === '') continue;
      const err = checkParam(it.command, i, vals[i] ?? 0);
      if (err !== '') {
        out.push(
          '#' +
            it.seq +
            ' ' +
            (CMD_NAMES[it.command] ?? String(it.command)) +
            ' · ' +
            labels[i] +
            tr('full.full-studio.missionDraft.msg') +
            err
        );
      }
    }
  }
  return out;
}

/** 确认上传前对比的快照：下载时刻 + 本地草稿 + 上次下载的远端任务。 */
export function uploadSnapshot(state: Pick<UploadState, 'lastDownloadAt' | 'local' | 'remote'>): string {
  return JSON.stringify([state.lastDownloadAt, state.local, state.remote]);
}

/**
 * 点击上传时：先看传输 gate（未下载 / 传输中），再看参数越界；通过后返回本次复核快照。
 * gate 来自 missionFeed.canUpload()，这里保留其文案与优先级。
 */
export function reviewUpload(state: UploadState, gate: UploadGate, badParams: readonly string[]): UploadReview {
  if (!gate.ok) return { ok: false, has: 'gate', reason: gate.reason };
  // 参数越界一律挡住上传：这一段在飞控眼里就是命令，发出去之后没人再拦
  if (badParams.length > 0) {
    return {
      ok: false,
      has: 'params',
      reason:
        tr('full.full-studio.missionDraft.thereAre') +
        badParams.length +
        tr('full.full-studio.missionDraft.parameterValuesOutOfRange') +
        String(badParams[0])
    };
  }
  return { ok: true, snapshot: uploadSnapshot(state) };
}

/**
 * 确认上传时：复核快照未变、参数仍合法、且任务通道仍可用才放行。
 * 任一不满足都返回同一提示（与原 MapPanel.doUpload 的判定顺序一致）。
 */
export function confirmUpload(reviewed: string, state: UploadState, badParams: readonly string[]): UploadConfirm {
  if (reviewed !== uploadSnapshot(state) || badParams.length > 0 || !state.available) {
    return { ok: false, reason: UPLOAD_CHANGED_REASON };
  }
  return { ok: true };
}

/** 草稿字符串 → 数字。空串按 0（= 清空这一位），非法输入返回 NaN 交给校验去报。 */
export function draftNumber(raw: string): number {
  const s = raw.trim();
  if (s === '') return 0;
  return Number(s);
}

/** 卡片里 param1..4 的校验结果（下标 = 位号，'' = 通过）；空标签的位不校验。 */
export function validateParamDrafts(command: number, raw: readonly string[]): [string, string, string, string] {
  const labels = paramLabels(command);
  const out: [string, string, string, string] = ['', '', '', ''];
  for (let i = 0; i < 4; i++) {
    if (labels[i] === '') continue;
    out[i] = checkParam(command, i, draftNumber(raw[i] ?? ''));
  }
  return out;
}

/** 草稿 → 写入值：空串/非法/非有限一律按 0（调用前应已通过 validateParamDrafts）。 */
export function draftParamValues(raw: readonly string[]): [number, number, number, number] {
  const out: [number, number, number, number] = [0, 0, 0, 0];
  for (let i = 0; i < 4; i++) {
    const n = draftNumber(raw[i] ?? '');
    out[i] = Number.isFinite(n) ? n : 0;
  }
  return out;
}

export interface ParamDraft {
  key: string;
  alt: string;
  lat: string;
  lon: string;
  params: [string, string, string, string];
}

/**
 * 由选中航点生成输入框草稿；key = `seq:command`。
 * 只有 key 变化才返回新草稿（返回 null 表示保留用户正在编辑的内容），
 * 这样 200 ms 轮询不会在用户点「应用参数」的瞬间覆盖输入框。
 */
export function draftFromItem(item: MissionItem | null, prevKey: string): ParamDraft | null {
  if (item === null) return null;
  const key = item.seq + ':' + item.command;
  if (key === prevKey) return null;
  return {
    key,
    alt: String(item.alt),
    lat: item.lat.toFixed(7),
    lon: item.lon.toFixed(7),
    params: [String(item.param1), String(item.param2), String(item.param3), String(item.param4)]
  };
}
